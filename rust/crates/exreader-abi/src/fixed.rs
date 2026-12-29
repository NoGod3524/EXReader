// SPDX-License-Identifier: MIT
//! Fixed document lifecycle and host provider adaptation.
use crate::{
    base::bitmap_owned,
    draw::{matrix_input, sink_input, with_sink},
    fixed_text::region_view,
    formats::{metadata_view, owned_metadata},
    raw::*,
    support::*,
};
use exreader_core::{
    bitmap::Bitmap,
    error::{Control, Error, Limits, Result, check_cancelled},
    fixed::*,
    text::MetadataEntry,
    viewport::PageGeometry,
};
use exreader_reflow::graphics::{Canvas, CanvasConfig};
use std::{
    cell::{Cell, OnceCell},
    collections::HashSet,
    ffi::{c_char, c_void},
    mem::offset_of,
    ptr::{null, null_mut},
    rc::Rc,
};

pub(crate) enum Sink<'a> {
    Base(&'a exr_draw_sink),
    Extended(&'a exr_draw_sink_ex),
}
pub(crate) trait Backend: FixedDocument + std::any::Any {
    fn page_info(&self, index: usize, _c: Option<&Control<'_>>) -> Result<FixedPage> {
        self.page_at(index)
    }
    fn has_text_provider(&self) -> bool {
        true
    }
    fn draw(
        &self,
        page: usize,
        matrix: [f64; 6],
        sink: Sink<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<()>;
    fn memory_size(&self) -> usize;
}

#[derive(Default)]
pub(crate) struct Gate(Cell<Option<*const exr_control>>);
struct Active<'a>(&'a Gate);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.0.set(None)
    }
}
impl Gate {
    fn enter(&self, control: *const exr_control) -> Result<Active<'_>> {
        if self.0.get().is_some() {
            return Err(Error::argument("Reentrant fixed document operation"));
        }
        self.0.set(Some(control));
        Ok(Active(self))
    }
    fn control(&self) -> *const exr_control {
        self.0.get().unwrap_or(null())
    }
}

struct PageView {
    info: exr_fixed_page,
    arena: Arena,
}
pub(crate) struct Fixed {
    pub(crate) backend: Box<dyn Backend>,
    gate: Rc<Gate>,
    title: *const c_char,
    arena: Arena,
    pages: Vec<OnceCell<PageView>>,
    directory: OnceCell<Vec<exr_fixed_page>>,
    search: Cell<FixedSearchCursor>,
}
impl Handle for exr_fixed_document {
    type Data = Fixed;
}

pub(crate) fn give_fixed(backend: Box<dyn Backend>, gate: Rc<Gate>) -> *mut exr_fixed_document {
    let mut arena = Arena::default();
    let title = arena.string(backend.title());
    let pages = (0..backend.page_count()).map(|_| OnceCell::new()).collect();
    give::<exr_fixed_document>(Fixed {
        backend,
        gate,
        title,
        arena,
        pages,
        directory: OnceCell::new(),
        search: Cell::default(),
    })
}
impl Fixed {
    fn page(&self, index: usize, c: Option<&Control<'_>>) -> Result<&exr_fixed_page> {
        let cache = self
            .pages
            .get(index)
            .ok_or_else(|| Error::argument("Invalid page index"))?;
        if cache.get().is_none() {
            let p = self.backend.page_info(index, c)?;
            let mut arena = Arena::default();
            let g = p.geometry;
            let info = exr_fixed_page {
                id: arena.string(&p.id),
                label: arena.string(&p.label),
                geometry: exr_page_geometry {
                    bounds: g.bounds,
                    unit_scale: g.unit_scale,
                    rotation: g.rotation,
                    y_down: g.y_down.into(),
                },
            };
            let _ = cache.set(PageView { info, arena });
        }
        Ok(&cache
            .get()
            .ok_or_else(|| Error::format("Page cache unavailable"))?
            .info)
    }
    fn directory(&self) -> Result<&[exr_fixed_page]> {
        if self.directory.get().is_none() {
            let pages = (0..self.pages.len())
                .map(|i| self.page(i, None).copied())
                .collect::<Result<Vec<_>>>()?;
            let _ = self.directory.set(pages);
        }
        Ok(self.directory.get().map_or(&[], Vec::as_slice))
    }
    fn memory_size(&self) -> usize {
        size_of::<Self>()
            + self.backend.memory_size()
            + self.arena.size()
            + self.pages.capacity() * size_of::<OnceCell<PageView>>()
            + self
                .directory
                .get()
                .map_or(0, |v| v.capacity() * size_of::<exr_fixed_page>())
            + self
                .pages
                .iter()
                .filter_map(OnceCell::get)
                .map(|p| p.arena.size())
                .sum::<usize>()
    }
}

pub(crate) unsafe fn operation<T>(
    doc: *const exr_fixed_document,
    control: *const exr_control,
    call: impl FnOnce(&Fixed, Option<&Control<'_>>) -> Result<T>,
) -> Result<T> {
    // SAFETY: this handle is live for the call. The gate encloses even the
    // first cancellation poll, and resets on normal, error and unwind exits.
    unsafe {
        let d = get(doc)?;
        let _active = d.gate.enter(control)?;
        controlled(control, |c| {
            let v = call(d, c)?;
            check_cancelled(c)?;
            Ok(v)
        })
    }
}

struct Host {
    title: String,
    pages: Vec<FixedPage>,
    gate: Rc<Gate>,
    context: *mut c_void,
    release: exr_context_release_fn,
    draw: exr_fixed_draw_fn,
    draw_ex: exr_fixed_draw_ex_fn,
    text: exr_fixed_text_fn,
    metadata: exr_fixed_metadata_fn,
    annotations: exr_fixed_annotations_fn,
}
impl Drop for Host {
    fn drop(&mut self) {
        if let Some(f) = self.release {
            // SAFETY: only the owner of a successfully created provider invokes release.
            unsafe { f(self.context) }
        }
    }
}

fn charge(budget: &mut usize, n: usize) -> Result<()> {
    *budget = budget
        .checked_sub(n)
        .ok_or_else(|| Error::limit("Snapshot exceeds byte budget"))?;
    Ok(())
}
fn copy_field(s: &str, budget: &mut usize) -> Result<String> {
    if s.len() > Limits::MAX_PAGE_STRING_BYTES {
        return Err(Error::limit("Provider string exceeds limit"));
    }
    charge(budget, s.len() + 1)?;
    Ok(s.to_owned())
}
unsafe fn make_host(input_ptr: *const exr_fixed_input) -> Result<*mut exr_fixed_document> {
    // SAFETY: the host guarantees the indicated prefix and page directory
    // remain readable during construction. No pointer into the directory escapes.
    unsafe {
        let v = versioned(
            input_ptr,
            &[
                offset_of!(exr_fixed_input, text),
                offset_of!(exr_fixed_input, metadata),
                offset_of!(exr_fixed_input, annotations),
                offset_of!(exr_fixed_input, draw_ex),
                size_of::<exr_fixed_input>(),
            ],
        )?;
        if v.draw.is_none() {
            return Err(Error::argument("A draw callback is required"));
        }
        let mut budget = Limits::MAX_DIRECTORY_STRING_BYTES;
        let title = copy_field(optional(v.title)?.unwrap_or_default(), &mut budget)?;
        let mut pages = Vec::new();
        let mut ids = HashSet::new();
        for (i, p) in slice(v.pages, v.page_count, Limits::MAX_PAGES)?
            .iter()
            .enumerate()
        {
            let mut id = copy_field(optional(p.id)?.unwrap_or_default(), &mut budget)?;
            if id.is_empty() {
                id = format!("page-{}", i + 1);
                charge(&mut budget, id.len())?
            }
            if !ids.insert(id.clone()) {
                return Err(Error::argument("Duplicate fixed page ID"));
            }
            let label = copy_field(optional(p.label)?.unwrap_or_default(), &mut budget)?;
            let g = p.geometry;
            if g.y_down > 1 {
                return Err(Error::argument("Invalid Y direction"));
            }
            let geometry = PageGeometry {
                bounds: g.bounds,
                unit_scale: g.unit_scale,
                rotation: g.rotation,
                y_down: g.y_down != 0,
            };
            geometry.validate()?;
            pages.push(FixedPage {
                id,
                label,
                geometry,
            })
        }
        let gate = Rc::new(Gate::default());
        let host = Host {
            title,
            pages,
            gate: gate.clone(),
            context: v.context,
            release: v.release,
            draw: v.draw,
            draw_ex: v.draw_ex,
            text: v.text,
            metadata: v.metadata,
            annotations: v.annotations,
        };
        Ok(give_fixed(Box::new(host), gate))
    }
}

unsafe fn copy_metadata(
    ptr: *const exr_metadata_entry,
    n: usize,
    budget: &mut usize,
) -> Result<Vec<MetadataEntry>> {
    if n != 0 && ptr.is_null() {
        return Err(Error::format("Missing provider metadata"));
    }
    charge(budget, n.saturating_mul(size_of::<exr_metadata_entry>()))?;
    let mut items = Vec::new();
    // SAFETY: the synchronous provider owns these entries until its next call.
    unsafe {
        for e in slice(ptr, n, Limits::MAX_METADATA_ENTRIES)? {
            let k = optional(e.key)?
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::format("Missing metadata key"))?;
            let v = optional(e.value)?.ok_or_else(|| Error::format("Missing metadata value"))?;
            items.push(MetadataEntry {
                key: copy_field(k, budget)?,
                value: copy_field(v, budget)?,
            })
        }
    }
    Ok(items)
}

pub(crate) unsafe fn copy_annotations(
    ptr: *const exr_page_annotation,
    n: usize,
) -> Result<Vec<PageAnnotation>> {
    if n != 0 && ptr.is_null() {
        return Err(Error::format("Missing provider annotations"));
    }
    let mut budget = Limits::MAX_ANNOTATION_BYTES;
    charge(
        &mut budget,
        n.saturating_mul(size_of::<exr_page_annotation>()),
    )?;
    let mut items = Vec::new();
    let valid = |v: &f64| v.is_finite() && v.abs() <= Limits::MAX_COORD;
    // SAFETY: all nested borrowed views are consumed while the provider is idle.
    unsafe {
        for x in slice(ptr, n, Limits::MAX_ANNOTATIONS)? {
            let kind = optional(x.kind)?
                .filter(|v| !v.is_empty())
                .ok_or_else(|| Error::format("Missing annotation kind"))?;
            if !x.bounds.iter().all(valid) || x.bounds[2] < x.bounds[0] || x.bounds[3] < x.bounds[1]
            {
                return Err(Error::format("Invalid annotation bounds"));
            }
            charge(
                &mut budget,
                x.quad_count.saturating_mul(size_of::<[f64; 8]>()),
            )?;
            if x.quad_count != 0 && x.quads.is_null() {
                return Err(Error::format("Missing annotation quads"));
            }
            let quads = slice(x.quads.cast::<[f64; 8]>(), x.quad_count, Limits::MAX_ITEMS)?;
            if !quads.iter().flatten().all(valid) {
                return Err(Error::format("Invalid annotation quad"));
            }
            items.push(PageAnnotation {
                id: copy_field(optional(x.id)?.unwrap_or_default(), &mut budget)?,
                kind: copy_field(kind, &mut budget)?,
                bounds: x.bounds,
                quads: quads.to_vec(),
                properties: copy_metadata(x.properties, x.property_count, &mut budget)?,
            })
        }
    }
    Ok(items)
}
fn annotations_owned(items: &[PageAnnotation]) -> *mut exr_page_annotation {
    let mut a = Arena::default();
    let entries = items
        .iter()
        .map(|v| exr_page_annotation {
            id: a.string(&v.id),
            kind: a.string(&v.kind),
            bounds: v.bounds,
            quads: a.slice(v.quads.clone()).cast(),
            quad_count: v.quads.len(),
            properties: metadata_view(&mut a, &v.properties),
            property_count: v.properties.len(),
        })
        .collect();
    let root = a.slice(entries);
    a.publish(root)
}

impl Host {
    fn check_page(&self, page: usize) -> Result<()> {
        if page >= self.pages.len() {
            return Err(Error::argument("Invalid page index"));
        }
        Ok(())
    }
    fn paint(
        &self,
        page: usize,
        scale: f64,
        tile: Option<TileRect>,
        o: &RenderOptions,
        c: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        let view = self.viewport(page, scale)?;
        let w = view.width.ceil() as u32;
        let h = view.height.ceil() as u32;
        let t = tile.unwrap_or(TileRect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        });
        if t.width == 0
            || t.height == 0
            || t.width > w
            || t.height > h
            || t.x > w - t.width
            || t.y > h - t.height
        {
            return Err(Error::argument("Tile outside viewport"));
        }
        if t.width > Limits::MAX_BITMAP_DIM || t.height > Limits::MAX_BITMAP_DIM {
            return Err(Error::limit("Fixed page exceeds bitmap dimensions"));
        }
        let mut m = view.matrix;
        m[4] -= f64::from(t.x);
        m[5] -= f64::from(t.y);
        let mut canvas = Canvas::create_with_control(
            &CanvasConfig {
                width: t.width,
                height: t.height,
                channels: o.channels,
                background: o.background,
                mask_budget: o.mask_budget,
            },
            c,
        )?;
        canvas.set_layer_budget(o.layer_budget)?;
        canvas.set_work_budget(o.work_budget)?;
        canvas.set_image_origin(t.x, t.y);
        with_sink(&mut canvas, |sink| {
            self.draw(page, m, Sink::Extended(sink), c)
        })?;
        canvas.take()
    }
}
impl Backend for Host {
    fn has_text_provider(&self) -> bool {
        self.text.is_some()
    }
    fn memory_size(&self) -> usize {
        size_of::<Self>()
            + self.title.capacity()
            + self.pages.capacity() * size_of::<FixedPage>()
            + self
                .pages
                .iter()
                .map(|p| p.id.capacity() + p.label.capacity())
                .sum::<usize>()
    }
    fn draw(
        &self,
        page: usize,
        matrix: [f64; 6],
        sink: Sink<'_>,
        c: Option<&Control<'_>>,
    ) -> Result<()> {
        self.check_page(page)?;
        check_cancelled(c)?;
        let mut e = exr_error::default();
        let control = self.gate.control();
        let draw = self
            .draw
            .ok_or_else(|| Error::argument("Missing draw provider"))?;
        // SAFETY: drawing is synchronous. The gate keeps the original control,
        // host context, stack matrix and sink alive for the whole callback.
        let code = unsafe {
            match (sink, self.draw_ex) {
                (Sink::Extended(s), Some(f)) => {
                    f(self.context, page, matrix.as_ptr(), s, control, &mut e)
                }
                (Sink::Extended(s), None) => draw(
                    self.context,
                    page,
                    matrix.as_ptr(),
                    &s.base,
                    control,
                    &mut e,
                ),
                (Sink::Base(s), _) => draw(self.context, page, matrix.as_ptr(), s, control, &mut e),
            }
        };
        callback(code, &e)?;
        check_cancelled(c)
    }
}
impl FixedDocument for Host {
    fn title(&self) -> &str {
        &self.title
    }
    fn page_count(&self) -> usize {
        self.pages.len()
    }
    fn page_at(&self, page: usize) -> Result<FixedPage> {
        self.check_page(page)?;
        Ok(self.pages[page].clone())
    }
    fn render(
        &self,
        page: usize,
        scale: f64,
        o: &RenderOptions,
        c: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        self.paint(page, scale, None, o, c)
    }
    fn render_tile(
        &self,
        page: usize,
        scale: f64,
        tile: TileRect,
        o: &RenderOptions,
        c: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        self.paint(page, scale, Some(tile), o, c)
    }
    fn load_text(&self, page: usize, c: Option<&Control<'_>>) -> Result<FixedText> {
        self.check_page(page)?;
        check_cancelled(c)?;
        let f = self
            .text
            .ok_or_else(|| Error::unsupported("Missing text provider"))?;
        let mut p = null_mut();
        let mut e = exr_error::default();
        // SAFETY: ownership of a returned snapshot transfers to this call, even
        // when the host reports failure. Only SDK-owned handles can be consumed.
        unsafe {
            let code = f(self.context, page, self.gate.control(), &mut p, &mut e);
            let snapshot = take(p);
            callback(code, &e)?;
            check_cancelled(c)?;
            snapshot
                .map(|t| *t)
                .ok_or_else(|| Error::format("Provider returned no fixed text"))
        }
    }
    fn load_metadata(&self, c: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
        check_cancelled(c)?;
        let f = self
            .metadata
            .ok_or_else(|| Error::format("Missing metadata provider"))?;
        let mut p = null();
        let mut n = 0;
        let mut e = exr_error::default();
        // SAFETY: provider outputs remain borrowed until copied below.
        unsafe {
            let code = f(self.context, self.gate.control(), &mut p, &mut n, &mut e);
            callback(code, &e)?;
            check_cancelled(c)?;
            let mut budget = Limits::MAX_METADATA_BYTES;
            copy_metadata(p, n, &mut budget)
        }
    }
    fn load_annotations(
        &self,
        page: usize,
        c: Option<&Control<'_>>,
    ) -> Result<Vec<PageAnnotation>> {
        self.check_page(page)?;
        check_cancelled(c)?;
        let f = self
            .annotations
            .ok_or_else(|| Error::format("Missing annotations provider"))?;
        let mut p = null();
        let mut n = 0;
        let mut e = exr_error::default();
        // SAFETY: all annotation fields are copied before another provider call.
        unsafe {
            let code = f(
                self.context,
                page,
                self.gate.control(),
                &mut p,
                &mut n,
                &mut e,
            );
            callback(code, &e)?;
            check_cancelled(c)?;
            copy_annotations(p, n)
        }
    }
}

unsafe fn render_page(
    document: *mut exr_fixed_document,
    page: usize,
    scale: f64,
    options: *const exr_fixed_render_options,
    tile: Option<TileRect>,
    extended: bool,
) -> Result<exr_bitmap> {
    let mut o = RenderOptions::default();
    let mut control = null();
    // SAFETY: the original render function accepts the historical prefix.
    // Read fields individually without creating a reference to a larger object.
    unsafe {
        if !options.is_null() {
            if !options.is_aligned() {
                return Err(Error::argument("Unaligned render options"));
            }
            o.channels = match (*options).channels {
                0 => 4,
                n => n,
            };
            o.background = (*options).background;
            o.mask_budget = (*options).mask_budget;
            control = &raw const (*options).control;
            if extended {
                o.layer_budget = (*options).layer_budget;
                o.work_budget = (*options).work_budget
            }
        }
        operation(document, control, |d, c| {
            if let Some(t) = tile {
                d.backend.render_tile(page, scale, t, &o, c)
            } else {
                d.backend.render(page, scale, &o, c)
            }
        })
        .map(bitmap_owned)
    }
}

const _: crate::contracts::exr_fixed_create = exr_fixed_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_create(
    input: *const exr_fixed_input,
    out: *mut *mut exr_fixed_document,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = make_host(input)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_free = exr_fixed_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_free(document: *mut exr_fixed_document) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            if get(document)?.gate.0.get().is_none() {
                drop(take(document))
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_title = exr_fixed_title;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_title(document: *const exr_fixed_document) -> *const c_char {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(c"".as_ptr(), || Ok(get(document)?.title)) }
}

const _: crate::contracts::exr_fixed_page_count = exr_fixed_page_count;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_page_count(document: *const exr_fixed_document) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(get(document)?.pages.len())) }
}

const _: crate::contracts::exr_fixed_page_at = exr_fixed_page_at;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_page_at(
    document: *mut exr_fixed_document,
    page: usize,
    control: *const exr_control,
    out: *mut *const exr_fixed_page,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = operation(document, control, |d, c| Ok(d.page(page, c)? as *const _))?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_pages = exr_fixed_pages;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_pages(
    document: *const exr_fixed_document,
    count: *mut usize,
) -> *const exr_fixed_page {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            // A published directory is immutable and safe to inspect from
            // a draw callback without re-entering the backend.
            if let Some(pages) = get(document)?.directory.get() {
                set(count, pages.len());
                return Ok(array_ptr(pages));
            }
            operation(document, null(), |d, _| {
                let pages = d.directory()?;
                set(count, pages.len());
                Ok(array_ptr(pages))
            })
        })
    }
}

const _: crate::contracts::exr_fixed_memory_size = exr_fixed_memory_size;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_memory_size(document: *const exr_fixed_document) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(get(document)?.memory_size())) }
}

/// Validate the page and provider before polling. Only the original snapshot
/// getter classifies a missing callback as a format error.
unsafe fn text_operation<T>(
    document: *const exr_fixed_document,
    page: usize,
    control: *const exr_control,
    legacy: bool,
    call: impl FnOnce(&dyn Backend, Option<&Control<'_>>) -> Result<T>,
) -> Result<T> {
    // SAFETY: document and control are live for this synchronous operation.
    unsafe {
        let d = get(document)?;
        let _active = d.gate.enter(control)?;
        if page >= d.pages.len() {
            return Err(Error::argument("Invalid fixed text page"));
        }
        if !d.backend.has_text_provider() {
            return Err(if legacy {
                Error::format("Fixed document has no text provider")
            } else {
                Error::unsupported("Fixed document has no text provider")
            });
        }
        controlled(control, |c| {
            let result = call(&*d.backend, c)?;
            check_cancelled(c)?;
            Ok(result)
        })
    }
}

const _: crate::contracts::exr_fixed_load_text = exr_fixed_load_text;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_load_text(
    document: *mut exr_fixed_document,
    page: usize,
    control: *const exr_control,
    out: *mut *mut exr_fixed_text,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let t = text_operation(document, page, control, true, |backend, c| {
                backend.load_text(page, c)
            })?;
            *out = give::<exr_fixed_text>(t);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_page_text = exr_fixed_page_text;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_page_text(
    document: *mut exr_fixed_document,
    page: usize,
    control: *const exr_control,
    out: *mut *mut exr_fixed_text,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let t = text_operation(document, page, control, false, |backend, c| {
                backend.page_text(page, c)
            })?;
            *out = give::<exr_fixed_text>(t);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_load_annotations = exr_fixed_load_annotations;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_load_annotations(
    document: *mut exr_fixed_document,
    page: usize,
    control: *const exr_control,
    annotations: *mut *mut exr_page_annotation,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(annotations, count)?;
            let v = operation(document, control, |d, c| {
                d.backend.load_annotations(page, c)
            })?;
            *out = annotations_owned(&v);
            *n = v.len();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_load_metadata = exr_fixed_load_metadata;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_load_metadata(
    document: *mut exr_fixed_document,
    control: *const exr_control,
    entries: *mut *mut exr_metadata_entry,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(entries, count)?;
            let v = operation(document, control, |d, c| d.backend.load_metadata(c))?;
            *out = owned_metadata(&v);
            *n = v.len();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_page_annotations_free = exr_page_annotations_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_page_annotations_free(
    annotations: *mut exr_page_annotation,
    count: usize,
) {
    value((), || {
        let _ = count;
        release(annotations);
        Ok(())
    })
}

const _: crate::contracts::exr_fixed_character_at = exr_fixed_character_at;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_character_at(
    document: *mut exr_fixed_document,
    page: usize,
    x: f64,
    y: f64,
    control: *const exr_control,
    region: *mut exr_text_region,
    character: *mut u32,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, ch) = (output(region), output(character));
            let out = out?;
            out.start = usize::MAX;
            out.end = usize::MAX;
            let ch = ch?;
            if !x.is_finite()
                || !y.is_finite()
                || x.abs() > Limits::MAX_COORD
                || y.abs() > Limits::MAX_COORD
            {
                return Err(Error::argument("Invalid character hit input/output"));
            }
            let (r, v) = text_operation(document, page, control, false, |backend, c| {
                backend.character_at(page, x, y, c)
            })?;
            *out = region_view(r);
            *ch = v.into();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_search = exr_document_search;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_search(
    document: *mut exr_fixed_document,
    offset: usize,
    needle: *const c_char,
    control: *const exr_control,
    match_: *mut exr_search_match,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(match_)?;
            *out = exr_search_match {
                start: usize::MAX,
                end: usize::MAX,
                start_page: usize::MAX,
                start_offset: usize::MAX,
                end_page: usize::MAX,
                end_offset: usize::MAX,
            };
            let d = get(document)?;
            let _active = d.gate.enter(control)?;
            if needle.is_null() || *needle == 0 {
                return Err(Error::argument("Missing or empty search query"));
            }
            // Check the byte limit before cancellation or UTF-8 validation.
            let len = (1..=Limits::MAX_QUERY)
                .find(|&i| *needle.add(i) == 0)
                .ok_or_else(|| Error::limit("Search query exceeds 1 MiB"))?;
            // Keep the continuation on this handle. Errors, including a
            // cancellation at entry, leave the next call with a fresh cursor.
            let mut cursor = d.search.take();
            if let Some(m) = controlled(control, |c| {
                let query = text(needle, len, Limits::MAX_QUERY)?;
                if !d.backend.has_text_provider() {
                    return Err(Error::unsupported("Fixed document has no text provider"));
                }
                let result = cursor.find(&*d.backend, offset, query, c)?;
                check_cancelled(c)?;
                d.search.set(cursor);
                Ok(result)
            })? {
                *out = exr_search_match {
                    start: m.start,
                    end: m.end,
                    start_page: m.start_page,
                    start_offset: m.start_offset,
                    end_page: m.end_page,
                    end_offset: m.end_offset,
                }
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_draw = exr_fixed_draw;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_draw(
    document: *mut exr_fixed_document,
    page: usize,
    matrix: *const f64,
    sink: *const exr_draw_sink,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            operation(document, control, |d, c| {
                d.backend
                    .draw(page, matrix_input(matrix)?, Sink::Base(input(sink)?), c)
            })
        })
    }
}

const _: crate::contracts::exr_fixed_draw_ex = exr_fixed_draw_ex;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_draw_ex(
    document: *mut exr_fixed_document,
    page: usize,
    matrix: *const f64,
    sink: *const exr_draw_sink_ex,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            operation(document, control, |d, c| {
                d.backend.draw(
                    page,
                    matrix_input(matrix)?,
                    Sink::Extended(&sink_input(sink)?),
                    c,
                )
            })
        })
    }
}

const _: crate::contracts::exr_fixed_render = exr_fixed_render;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_render(
    document: *mut exr_fixed_document,
    page: usize,
    scale: f64,
    options: *const exr_fixed_render_options,
    out: *mut exr_bitmap,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = render_page(document, page, scale, options, None, false)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_render_ex = exr_fixed_render_ex;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_render_ex(
    document: *mut exr_fixed_document,
    page: usize,
    scale: f64,
    options: *const exr_fixed_render_options,
    out: *mut exr_bitmap,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = render_page(document, page, scale, options, None, true)?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_render_tile = exr_fixed_render_tile;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_render_tile(
    document: *mut exr_fixed_document,
    page: usize,
    scale: f64,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    options: *const exr_fixed_render_options,
    out: *mut exr_bitmap,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = render_page(
                document,
                page,
                scale,
                options,
                Some(TileRect {
                    x,
                    y,
                    width,
                    height,
                }),
                true,
            )?;
            Ok(())
        })
    }
}
