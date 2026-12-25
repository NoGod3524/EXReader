// SPDX-License-Identifier: MIT
use crate::{raw::*, support::*};
use exreader_core::{
    anchor::{Anchor, TextAnnotation},
    cfi::{Cfi, CfiPoint, CfiRange},
    error::{Error, Limits, Result},
    fixed::AnchorMatch,
};
use std::ffi::{CStr, c_char, c_int, c_void};

pub(crate) fn anchor_view(a: &mut Arena, v: &Anchor) -> exr_anchor {
    exr_anchor {
        start: v.start.unwrap_or(usize::MAX),
        end: v.end.unwrap_or(usize::MAX),
        exact: a.optional(v.exact.as_deref()),
        prefix: a.optional(v.prefix.as_deref()),
        suffix: a.optional(v.suffix.as_deref()),
        chapter: a.optional(v.chapter.as_deref()),
    }
}
pub(crate) unsafe fn anchor_input(v: &exr_anchor) -> Result<Anchor> {
    // SAFETY: host-owned selectors supply C strings or NULL for absent fields.
    unsafe {
        let bounded = |p, limit| -> Result<Option<String>> {
            let value = optional(p)?;
            if value.is_some_and(|s| s.len() > limit) {
                return Err(Error::limit("Anchor selector exceeds limit"));
            }
            Ok(value.map(str::to_owned))
        };
        Ok(Anchor {
            start: (v.start != usize::MAX).then_some(v.start),
            end: (v.end != usize::MAX).then_some(v.end),
            exact: bounded(v.exact, Limits::ANCHOR_QUOTE_LIMIT)?,
            prefix: bounded(v.prefix, Limits::ANCHOR_CONTEXT_BYTES)?,
            suffix: bounded(v.suffix, Limits::ANCHOR_CONTEXT_BYTES)?,
            chapter: bounded(v.chapter, 2046)?,
        })
    }
}
pub(crate) fn anchor_match(m: AnchorMatch) -> exr_anchor_match {
    let (start, end) = m.range.unwrap_or((usize::MAX, usize::MAX));
    exr_anchor_match {
        state: m.state as exr_anchor_state,
        start,
        end,
    }
}
impl Handle for exr_cfi {
    type Data = Cfi;
}
pub(crate) fn point_input(p: &exr_cfi_point) -> Result<CfiPoint> {
    if p.side > 2 {
        return Err(Error::argument("Invalid CFI side bias"));
    }
    Ok(CfiPoint {
        node: p.node,
        offset: (p.offset != usize::MAX).then_some(p.offset),
        side: p.side as u8,
    })
}
const NO_POINT: exr_cfi_point = exr_cfi_point {
    node: usize::MAX,
    offset: usize::MAX,
    side: 0,
};
/// A failed query leaves an absent location, not node zero.
pub(crate) unsafe fn point_output<'a>(p: *mut exr_cfi_point) -> Result<&'a mut exr_cfi_point> {
    // SAFETY: the caller supplies an exclusive writable result slot.
    let out = unsafe { output(p)? };
    *out = NO_POINT;
    Ok(out)
}
pub(crate) fn point_view(p: CfiPoint) -> exr_cfi_point {
    exr_cfi_point {
        node: p.node,
        offset: p.offset.unwrap_or(usize::MAX),
        side: p.side.into(),
    }
}

const _: crate::contracts::exr_anchor_create = exr_anchor_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_anchor_create(
    doc: *const exr_document,
    start: usize,
    end: usize,
    out: *mut exr_anchor,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let mut a = Arena::default();
            *out = anchor_view(&mut a, &Anchor::create(&get(doc)?.doc, start, end)?);
            a.publish(out.exact);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_anchor_free = exr_anchor_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_anchor_free(anchor: *mut exr_anchor) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            release(input(anchor)?.exact);
            set(anchor, exr_anchor::default());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_anchor_resolve = exr_anchor_resolve;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_anchor_resolve(
    doc: *const exr_document,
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
            *out = anchor_match(anchor_input(input(anchor)?)?.resolve(&get(doc)?.doc, None)?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_anchor_resolve_ex = exr_anchor_resolve_ex;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_anchor_resolve_ex(
    doc: *const exr_document,
    anchor: *const exr_anchor,
    control: *const exr_control,
    match_: *mut exr_anchor_match,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(match_)?;
            out.start = usize::MAX;
            out.end = usize::MAX;
            *out = anchor_match(controlled(control, |c| {
                anchor_input(input(anchor)?)?.resolve(&get(doc)?.doc, c)
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_text_annotation_export = exr_text_annotation_export;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_text_annotation_export(
    annotation: *const exr_text_annotation,
    json: *mut *mut c_char,
    size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(json, size)?;
            let v = input(annotation)?;
            let (id, source, body) = (optional(v.id)?, string(v.source)?, string(v.text)?);
            if source.len() > 4096 || id.is_some_and(|s| s.len() > 4096) || body.len() > 1024 * 1024
            {
                return Err(Error::argument("Invalid text annotation metadata size"));
            }
            let b = TextAnnotation {
                id: id.map(str::to_owned),
                source: source.to_owned(),
                text: body.to_owned(),
                anchor: anchor_input(&v.anchor)?,
            }
            .export_json()?;
            *n = b.len();
            *out = owned_string(&b);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_text_annotation_import = exr_text_annotation_import;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_text_annotation_import(
    json: *const c_void,
    size: usize,
    annotation: *mut exr_text_annotation,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(annotation)?;
            let v = TextAnnotation::import_json(slice(json.cast::<u8>(), size, 1024 * 1024)?)?;
            let mut a = Arena::default();
            *out = exr_text_annotation {
                id: a.optional(v.id.as_deref()),
                source: a.string(&v.source),
                text: a.string(&v.text),
                anchor: anchor_view(&mut a, &v.anchor),
            };
            a.publish(out.source);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_text_annotation_free = exr_text_annotation_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_text_annotation_free(annotation: *mut exr_text_annotation) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            release(input(annotation)?.source);
            set(annotation, exr_text_annotation::default());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_cfi_parse = exr_cfi_parse;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_cfi_parse(
    text: *const c_char,
    out: *mut *mut exr_cfi,
    diagnostic: *mut exr_cfi_diagnostic,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            set(diagnostic, exr_cfi_diagnostic::default());
            if text.is_null() {
                return Err(Error::argument("Missing CFI"));
            }
            let s = CStr::from_ptr(text).to_str().map_err(|e| {
                set(
                    diagnostic,
                    exr_cfi_diagnostic {
                        code: EXR_CFI_ENCODING,
                        byte: e.valid_up_to(),
                    },
                );
                Error::encoding("Invalid UTF-8 in CFI")
            })?;
            let value = Cfi::parse(s).map_err(|(d, e)| {
                set(
                    diagnostic,
                    exr_cfi_diagnostic {
                        code: d.code as exr_cfi_error_code,
                        byte: d.byte,
                    },
                );
                e
            })?;
            *out = give::<exr_cfi>(value);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_cfi_serialize = exr_cfi_serialize;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_cfi_serialize(
    cfi: *const exr_cfi,
    out: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = owned_string(&get(cfi)?.serialize());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_cfi_is_range = exr_cfi_is_range;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_cfi_is_range(cfi: *const exr_cfi) -> c_int {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(get(cfi)?.is_range().into())) }
}

const _: crate::contracts::exr_cfi_endpoints = exr_cfi_endpoints;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_cfi_endpoints(
    cfi: *const exr_cfi,
    start: *mut *mut c_char,
    end: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let start = output(start)?;
            let end = output(end)?;
            let (s, e) = get(cfi)?.endpoints();
            *start = owned_string(&s);
            *end = owned_string(&e);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_cfi_free = exr_cfi_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_cfi_free(cfi: *mut exr_cfi) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            drop(take(cfi));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_cfi_point_at = exr_document_cfi_point_at;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_cfi_point_at(
    doc: *const exr_document,
    chapter: usize,
    offset: usize,
    control: *const exr_control,
    out: *mut exr_cfi_point,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = point_output(out)?;
            *out = point_view(controlled(control, |c| {
                get(doc)?.doc.cfi_point_at(chapter, offset, c)
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_cfi_point_offset = exr_document_cfi_point_offset;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_cfi_point_offset(
    doc: *const exr_document,
    chapter: usize,
    point: *const exr_cfi_point,
    control: *const exr_control,
    offset: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(offset)?;
            *out = usize::MAX;
            *out = controlled(control, |c| {
                get(doc)?
                    .doc
                    .cfi_point_offset(chapter, point_input(input(point)?)?, c)
            })?;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_cfi_create = exr_document_cfi_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_cfi_create(
    doc: *const exr_document,
    chapter: usize,
    point: *const exr_cfi_point,
    control: *const exr_control,
    cfi: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(cfi)?;
            *out = owned_string(&controlled(control, |c| {
                get(doc)?
                    .doc
                    .cfi_create(chapter, point_input(input(point)?)?, c)
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_cfi_create_quoted = exr_document_cfi_create_quoted;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_cfi_create_quoted(
    doc: *const exr_document,
    chapter: usize,
    point: *const exr_cfi_point,
    context_scalars: usize,
    control: *const exr_control,
    cfi: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(cfi)?;
            *out = owned_string(&controlled(control, |c| {
                get(doc)?.doc.cfi_create_quoted(
                    chapter,
                    point_input(input(point)?)?,
                    context_scalars,
                    c,
                )
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_cfi_path_create = exr_document_cfi_path_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_cfi_path_create(
    doc: *const exr_document,
    chapter: usize,
    point: *const exr_cfi_point,
    control: *const exr_control,
    path: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(path)?;
            *out = owned_string(&controlled(control, |c| {
                get(doc)?
                    .doc
                    .cfi_path_create(chapter, point_input(input(point)?)?, c)
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_cfi_path_create_quoted =
    exr_document_cfi_path_create_quoted;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_cfi_path_create_quoted(
    doc: *const exr_document,
    chapter: usize,
    point: *const exr_cfi_point,
    context_scalars: usize,
    control: *const exr_control,
    path: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(path)?;
            *out = owned_string(&controlled(control, |c| {
                get(doc)?.doc.cfi_path_create_quoted(
                    chapter,
                    point_input(input(point)?)?,
                    context_scalars,
                    c,
                )
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_cfi_path_resolve = exr_document_cfi_path_resolve;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_cfi_path_resolve(
    doc: *const exr_document,
    chapter: usize,
    path: *const c_char,
    control: *const exr_control,
    point: *mut exr_cfi_point,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = point_output(point)?;
            *out = point_view(controlled(control, |c| {
                get(doc)?.doc.cfi_path_resolve(chapter, string(path)?, c)
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_cfi_resolve = exr_document_cfi_resolve;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_cfi_resolve(
    doc: *const exr_document,
    cfi: *const c_char,
    control: *const exr_control,
    chapter: *mut usize,
    point: *mut exr_cfi_point,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let chapter = output(chapter)?;
            *chapter = usize::MAX;
            let point = point_output(point)?;
            let (i, p) = controlled(control, |c| get(doc)?.doc.cfi_resolve(string(cfi)?, c))?;
            *chapter = i;
            *point = point_view(p);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_cfi_range_create = exr_document_cfi_range_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_cfi_range_create(
    doc: *const exr_document,
    range: *const exr_cfi_range,
    control: *const exr_control,
    cfi: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(cfi)?;
            let r = input(range)?;
            *out = owned_string(&controlled(control, |c| {
                get(doc)?.doc.cfi_range_create(
                    CfiRange {
                        start_chapter: r.start_chapter,
                        end_chapter: r.end_chapter,
                        start: point_input(&r.start)?,
                        end: point_input(&r.end)?,
                    },
                    c,
                )
            })?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_document_cfi_range_resolve = exr_document_cfi_range_resolve;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_document_cfi_range_resolve(
    doc: *const exr_document,
    cfi: *const c_char,
    control: *const exr_control,
    range: *mut exr_cfi_range,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(range)?;
            *out = exr_cfi_range {
                start_chapter: usize::MAX,
                end_chapter: usize::MAX,
                start: NO_POINT,
                end: NO_POINT,
            };
            let r = controlled(control, |c| {
                get(doc)?.doc.cfi_range_resolve(string(cfi)?, c)
            })?;
            *out = exr_cfi_range {
                start_chapter: r.start_chapter,
                end_chapter: r.end_chapter,
                start: point_view(r.start),
                end: point_view(r.end),
            };
            Ok(())
        })
    }
}
