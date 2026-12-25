// SPDX-License-Identifier: MIT
//! The native and editable pagers each own one LRU. The C projections
//! follow that cache and keep shared, immutable layout references.
use crate::{
    formats::source_input,
    layout::{LayoutHandle, configuration, font_arc, give_layout},
    raw::*,
    selectors::{anchor_input, anchor_match, anchor_view, point_input, point_output, point_view},
    support::*,
};
use exreader_core::error::{Error, Result};
use exreader_reflow::{
    layout::Layout,
    pager::{ChapterOptions, Pager, PagerCacheStats},
    reflow::EditPager,
};
use std::{
    cell::{Ref, RefCell, RefMut},
    ffi::{c_char, c_void},
    sync::Arc,
};

enum Engine {
    Flow(Box<Pager>),
    Edit(Box<EditPager>),
}

struct PageView {
    number: usize,
    handle: *mut exr_layout,
}
impl Drop for PageView {
    fn drop(&mut self) {
        // SAFETY: cached layouts are borrowed by the caller and owned by this entry.
        unsafe { drop(take(self.handle)) }
    }
}
pub(crate) struct PagerHandle {
    engine: Engine,
    font: *mut exr_font,
    pub(crate) control: exr_control,
    views: Vec<PageView>,
    source: Option<exr_source>,
}
impl Handle for exr_pager {
    type Data = RefCell<PagerHandle>;
}
pub(crate) unsafe fn borrow_pager<'a>(p: *const exr_pager) -> Result<Ref<'a, PagerHandle>> {
    // SAFETY: the checked handle stays live throughout this serialized request.
    unsafe { get(p)? }
        .try_borrow()
        .map_err(|_| Error::argument("Reentrant pager request"))
}
pub(crate) unsafe fn borrow_pager_mut<'a>(p: *mut exr_pager) -> Result<RefMut<'a, PagerHandle>> {
    // SAFETY: the checked handle stays live throughout this serialized request.
    unsafe { get(p)? }
        .try_borrow_mut()
        .map_err(|_| Error::argument("Reentrant pager request"))
}
impl Drop for PagerHandle {
    fn drop(&mut self) {
        if let Some(s) = self.source.take()
            && let Some(release) = s.release
        {
            // SAFETY: the successful TXT pager creation transferred this reference.
            unsafe { release(s.context) }
        }
    }
}
impl PagerHandle {
    pub(crate) fn from_edit(engine: EditPager, font: *mut exr_font, control: exr_control) -> Self {
        Self {
            engine: Engine::Edit(Box::new(engine)),
            control,
            font,
            views: Vec::new(),
            source: None,
        }
    }
    fn flow(engine: Pager, font: *mut exr_font, control: exr_control) -> Self {
        Self {
            engine: Engine::Flow(Box::new(engine)),
            control,
            font,
            views: Vec::new(),
            source: None,
        }
    }
    pub(crate) fn edit(&self) -> Result<&EditPager> {
        match &self.engine {
            Engine::Edit(p) => Ok(p),
            Engine::Flow(_) => Err(Error::argument("Expected an editing pager")),
        }
    }
    pub(crate) fn edit_mut(&mut self) -> Result<&mut EditPager> {
        match &mut self.engine {
            Engine::Edit(p) => Ok(p),
            Engine::Flow(_) => Err(Error::argument("Expected an editing pager")),
        }
    }
    fn regular(&self) -> Result<&Pager> {
        match &self.engine {
            Engine::Flow(p) => Ok(p),
            Engine::Edit(_) => Err(Error::argument("Expected a document pager")),
        }
    }
    fn regular_mut(&mut self) -> Result<&mut Pager> {
        match &mut self.engine {
            Engine::Flow(p) => Ok(p),
            Engine::Edit(_) => Err(Error::argument("Expected a document pager")),
        }
    }
    fn stats(&self) -> exr_pager_cache_stats {
        let PagerCacheStats {
            requests,
            hits,
            misses,
        } = match &self.engine {
            Engine::Flow(p) => p.cache_stats(),
            Engine::Edit(p) => p.cache_stats(),
        };
        exr_pager_cache_stats {
            struct_size: size_of::<exr_pager_cache_stats>(),
            requests,
            hits,
            misses,
        }
    }
    fn sync(&mut self) {
        match &self.engine {
            Engine::Flow(p) => sync_views(&mut self.views, p.resident_pages(), self.font),
            Engine::Edit(p) => sync_views(&mut self.views, &p.resident_pages(), self.font),
        }
    }
    pub(crate) fn refresh_edit(&mut self, old_page_count: usize) {
        let Engine::Edit(p) = &self.engine else {
            return;
        };
        let work = p.work_statistics();
        let new_count = p.page_count();
        self.views.retain_mut(|v| {
            if v.number < work.prefix_pages {
                return true;
            }
            let back = old_page_count.saturating_sub(v.number);
            if back == 0 || back > work.suffix_pages || back > new_count {
                return false;
            }
            v.number = new_count - back;
            true
        });
        self.sync();
    }
}
fn sync_views(views: &mut Vec<PageView>, pages: &[(usize, Arc<Layout>)], font: *mut exr_font) {
    views.retain(|v| pages.iter().any(|(number, _)| v.number == *number));
    for (number, page) in pages {
        if let Some(v) = views.iter().find(|v| v.number == *number) {
            // SAFETY: the host cannot reenter the active pager. The entry owns
            // the registered layout slot until it is evicted.
            if let Ok(h) = unsafe { get_mut(v.handle) } {
                if !Arc::ptr_eq(&h.layout, page) {
                    *h = LayoutHandle::new(page.clone(), font)
                }
                continue;
            }
        }
        views.push(PageView {
            number: *number,
            handle: give(LayoutHandle::new(page.clone(), font)),
        });
    }
}

const _: crate::contracts::exr_pager_create = exr_pager_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_create(
    doc: *const exr_document,
    font: *mut exr_font,
    config: *const exr_layout_config,
    out: *mut *mut exr_pager,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            if font.is_null() {
                return Err(Error::argument("Missing font"));
            }
            let (mut cfg, ctl) = configuration(config)?;
            let document = get(doc)?;
            document.configure_flow(&mut cfg);
            let engine = controlled(&ctl, |_| {
                Pager::create(document.doc.clone(), font_arc(font)?, &cfg)
            })?;
            *p = give(RefCell::new(PagerHandle::flow(engine, font, ctl)));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_txt_pager_create = exr_txt_pager_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_txt_pager_create(
    source: *const exr_source,
    font: *mut exr_font,
    config: *const exr_layout_config,
    out: *mut *mut exr_pager,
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
            let s = source_input(source)?;
            let engine = controlled(&ctl, |c| {
                Pager::create_txt_with_control(Arc::new(s), font_arc(font)?, &cfg, c)
            })?;
            let mut h = PagerHandle::flow(engine, font, ctl);
            h.source = Some(*input(source)?);
            *p = give(RefCell::new(h));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_chapter_options_defaults = exr_chapter_options_defaults;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_chapter_options_defaults() -> exr_chapter_options {
    value(Default::default(), || {
        let o = ChapterOptions::default();
        Ok(exr_chapter_options {
            size: size_of::<exr_chapter_options>(),
            workspace_budget: o.workspace_budget,
            window_bytes: o.window_bytes,
        })
    })
}

const _: crate::contracts::exr_publication_pager_create = exr_publication_pager_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_publication_pager_create(
    publication: *mut exr_publication,
    part: usize,
    font: *mut exr_font,
    config: *const exr_layout_config,
    options: *const exr_chapter_options,
    out: *mut *mut exr_pager,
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
            let opt = if options.is_null() {
                None
            } else {
                let o = versioned(options, &[size_of::<exr_chapter_options>()])?;
                Some(ChapterOptions {
                    workspace_budget: o.workspace_budget,
                    window_bytes: o.window_bytes,
                })
            };
            let engine = controlled(&ctl, |c| {
                Pager::create_publication_chapter_with_control(
                    &crate::layout_book::borrow_book(publication)?.book,
                    part,
                    font_arc(font)?,
                    &cfg,
                    opt,
                    c,
                )
            })?;
            *p = give(RefCell::new(PagerHandle::flow(engine, font, ctl)));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pager_set_cache = exr_pager_set_cache;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_set_cache(
    pager: *mut exr_pager,
    capacity: usize,
    byte_budget: usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let mut h = borrow_pager_mut(pager)?;
            match &mut h.engine {
                Engine::Flow(p) => p.set_cache(capacity, byte_budget)?,
                Engine::Edit(p) => p.set_cache(capacity, byte_budget)?,
            };
            h.sync();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pager_set_checkpoints = exr_pager_set_checkpoints;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_set_checkpoints(
    pager: *mut exr_pager,
    capacity: usize,
    byte_budget: usize,
    interval: usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            borrow_pager_mut(pager)?
                .regular_mut()?
                .set_checkpoints(capacity, byte_budget, interval)
        })
    }
}

const _: crate::contracts::exr_pager_set_control = exr_pager_set_control;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_set_control(
    pager: *mut exr_pager,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            borrow_pager_mut(pager)?.control = if control.is_null() {
                Default::default()
            } else {
                *input(control)?
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pager_set_hyphenator = exr_pager_set_hyphenator;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_set_hyphenator(
    pager: *mut exr_pager,
    hyphenator: *mut exr_hyphenator,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let hy = if hyphenator.is_null() {
                None
            } else {
                Some(get(hyphenator)?.dictionary.clone())
            };
            borrow_pager_mut(pager)?.regular_mut()?.set_hyphenator(hy)
        })
    }
}

const _: crate::contracts::exr_pager_cached_count = exr_pager_cached_count;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_cached_count(pager: *const exr_pager) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(0, || {
            let h = borrow_pager(pager)?;
            Ok(match &h.engine {
                Engine::Flow(p) => p.cached_count(),
                Engine::Edit(p) => p.cached_count(),
            })
        })
    }
}

const _: crate::contracts::exr_pager_cached_bytes = exr_pager_cached_bytes;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_cached_bytes(pager: *const exr_pager) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(0, || {
            let h = borrow_pager(pager)?;
            Ok(match &h.engine {
                Engine::Flow(p) => p.cached_bytes(),
                Engine::Edit(p) => p.cached_bytes(),
            })
        })
    }
}

const _: crate::contracts::exr_pager_position = exr_pager_position;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_position(pager: *const exr_pager) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(borrow_pager(pager)?.regular()?.position())) }
}

const _: crate::contracts::exr_pager_statistics = exr_pager_statistics;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_statistics(pager: *const exr_pager) -> exr_pager_stats {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(Default::default(), || {
            let s = borrow_pager(pager)?.regular()?.stats();
            Ok(exr_pager_stats {
                generated_pages: s.generated_pages,
                checkpoint_count: s.checkpoint_count,
                checkpoint_bytes: s.checkpoint_bytes,
                restored_checkpoints: s.restored_checkpoints,
            })
        })
    }
}

const _: crate::contracts::exr_pager_chapter_statistics = exr_pager_chapter_statistics;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_chapter_statistics(
    pager: *const exr_pager,
) -> exr_chapter_stats {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(Default::default(), || {
            let s = borrow_pager(pager)?.regular()?.chapter_statistics();
            Ok(exr_chapter_stats {
                book_bytes: s.book_bytes,
                index_bytes: s.index_bytes,
                parse_workspace_bytes: s.parse_workspace_bytes,
                peak_parse_workspace_bytes: s.peak_parse_workspace_bytes,
                node_count: s.node_count,
                projection_bytes: s.projection_bytes,
                page_cache_bytes: s.page_cache_bytes,
                checkpoint_bytes: s.checkpoint_bytes,
                explicit_snapshot_bytes: s.explicit_snapshot_bytes,
                windows_loaded: s.windows_loaded,
                windows_evicted: s.windows_evicted,
            })
        })
    }
}

const _: crate::contracts::exr_pager_cache_statistics = exr_pager_cache_statistics;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_cache_statistics(
    pager: *const exr_pager,
) -> exr_pager_cache_stats {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(
            exr_pager_cache_stats {
                struct_size: size_of::<exr_pager_cache_stats>(),
                ..Default::default()
            },
            || Ok(borrow_pager(pager)?.stats()),
        )
    }
}

const _: crate::contracts::exr_pager_cache_stats_get = exr_pager_cache_stats_get;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_cache_stats_get(
    pager: *const exr_pager,
    out: *mut exr_pager_cache_stats,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = sized_output(out)?;
            *o = borrow_pager(pager)?.stats();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pager_get = exr_pager_get;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_get(
    pager: *mut exr_pager,
    page: usize,
    out: *mut *const exr_layout,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(out)?;
            let mut h = borrow_pager_mut(pager)?;
            let ctl = h.control;
            with_control(&ctl, |c| {
                match &mut h.engine {
                    Engine::Flow(p) => p.get(page, c)?,
                    Engine::Edit(p) => p.get_cached_with_control(page, c)?,
                };
                Ok(())
            })?;
            h.sync();
            *o = h
                .views
                .iter()
                .find(|v| v.number == page)
                .ok_or_else(|| Error::format("Requested page absent from cache"))?
                .handle;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pager_next = exr_pager_next;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_next(
    pager: *mut exr_pager,
    out: *mut *mut exr_layout,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(out)?;
            let mut h = borrow_pager_mut(pager)?;
            let ctl = h.control;
            if let Some(layout) = with_control(&ctl, |c| h.regular_mut()?.next(c))? {
                *o = give_layout(layout, h.font)
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pager_free = exr_pager_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_free(pager: *mut exr_pager) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            // A callback of an active request must not free its own pager.
            drop(borrow_pager_mut(pager)?);
            drop(take(pager));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pager_read_text = exr_pager_read_text;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_read_text(
    pager: *mut exr_pager,
    start: usize,
    end: usize,
    sink: exr_text_sink_fn,
    context: *mut c_void,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let send = sink.ok_or_else(|| Error::argument("Missing text sink"))?;
            controlled(control, |c| {
                borrow_pager(pager)?.regular()?.read_text(
                    start,
                    end,
                    |s| {
                        let mut e = exr_error::default();
                        // The sink may reuse this slot for its own SDK calls, so
                        // only the returned status decides.
                        match send(context, s.as_ptr().cast(), s.len(), &mut e) {
                            EXR_OK => Ok(()),
                            code => callback(code, &e),
                        }
                    },
                    c,
                )
            })
        })
    }
}

const _: crate::contracts::exr_pager_anchor_create = exr_pager_anchor_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_anchor_create(
    pager: *mut exr_pager,
    start: usize,
    end: usize,
    control: *const exr_control,
    anchor: *mut exr_anchor,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(anchor)?;
            let mut a = Arena::default();
            let v = controlled(control, |c| {
                borrow_pager(pager)?
                    .regular()?
                    .anchor_create_with_control(start, end, c)
            })?;
            *p = anchor_view(&mut a, &v);
            a.publish(p.exact);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pager_anchor_resolve = exr_pager_anchor_resolve;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_anchor_resolve(
    pager: *mut exr_pager,
    anchor: *const exr_anchor,
    control: *const exr_control,
    match_: *mut exr_anchor_match,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = output(match_)?;
            *o = anchor_match(controlled(control, |c| {
                borrow_pager(pager)?
                    .regular()?
                    .anchor_resolve(&anchor_input(input(anchor)?)?, c)
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pager_cfi_create = exr_pager_cfi_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_cfi_create(
    pager: *mut exr_pager,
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
            *o = owned_string(&controlled(control, |c| {
                borrow_pager(pager)?.regular()?.cfi_create(
                    point_input(input(point)?)?,
                    context_scalars,
                    c,
                )
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pager_cfi_resolve = exr_pager_cfi_resolve;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pager_cfi_resolve(
    pager: *mut exr_pager,
    cfi: *const c_char,
    control: *const exr_control,
    point: *mut exr_cfi_point,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let o = point_output(point)?;
            *o = point_view(controlled(control, |c| {
                borrow_pager(pager)?.regular()?.cfi_resolve(string(cfi)?, c)
            })?);
            Ok(())
        })
    }
}
