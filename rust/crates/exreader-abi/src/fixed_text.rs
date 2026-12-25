// SPDX-License-Identifier: MIT
use crate::{raw::*, selectors::anchor_match, support::*};
use exreader_core::{
    error::{Error, Limits},
    fixed::{FixedAnchor, FixedText, TextRegion},
};
use std::{
    ffi::{c_char, c_uint},
    mem::{align_of, offset_of, size_of_val},
    ptr::null,
};

impl Handle for exr_fixed_text {
    type Data = FixedText;
}

// The borrowed C region array is valid for the lifetime of the immutable
// snapshot. Both types use repr(C), with identical primitive field types.
const _: () = {
    assert!(size_of::<TextRegion>() == size_of::<exr_text_region>());
    assert!(align_of::<TextRegion>() == align_of::<exr_text_region>());
    assert!(offset_of!(TextRegion, start) == offset_of!(exr_text_region, start));
    assert!(offset_of!(TextRegion, end) == offset_of!(exr_text_region, end));
    assert!(offset_of!(TextRegion, quad) == offset_of!(exr_text_region, quad));
    assert!(offset_of!(TextRegion, flags) == offset_of!(exr_text_region, flags));
};
pub(crate) fn region_view(r: TextRegion) -> exr_text_region {
    exr_text_region {
        start: r.start,
        end: r.end,
        quad: r.quad,
        flags: r.flags,
    }
}
const _: crate::contracts::exr_fixed_text_create = exr_fixed_text_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_text_create(
    utf8: *const c_char,
    size: usize,
    regions: *const exr_text_region,
    count: usize,
    control: *const exr_control,
    out: *mut *mut exr_fixed_text,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let t = controlled(control, |c| {
                let budget = Limits::MAX_FIXED_TEXT_SNAPSHOT_BYTES
                    .saturating_sub(size_of::<FixedText>() + 1)
                    .saturating_sub(size);
                if count > budget / size_of::<TextRegion>() {
                    return Err(Error::limit("Fixed text snapshot exceeds limit"));
                }
                let s = text(utf8, size, Limits::MAX_TEXT)?;
                let source = slice(regions, count, Limits::MAX_ITEMS)?;
                let mut items = Vec::<TextRegion>::with_capacity(count);
                // Preserve the complete C representation, including padding
                // that callers may compare with memcmp. The layout assertions
                // above cover each scalar field; no pointers are retained.
                std::ptr::copy_nonoverlapping(
                    source.as_ptr().cast::<TextRegion>(),
                    items.as_mut_ptr(),
                    count,
                );
                items.set_len(count);
                FixedText::new(s.to_owned(), items, Vec::new(), c)
            })?;
            *out = give::<exr_fixed_text>(t);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_text_free = exr_fixed_text_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_text_free(text: *mut exr_fixed_text) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            drop(take(text));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_text_memory_size = exr_fixed_text_memory_size;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_text_memory_size(text: *const exr_fixed_text) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(0, || {
            // The C budget charges the five-word snapshot header, sized
            // payload and trailing NUL. Internal indexing is accounted for
            // separately by the core's allocation budget.
            let t = get(text)?;
            Ok(5 * size_of::<usize>()
                + t.as_str().len()
                + 1
                + size_of_val(t.regions())
                + size_of_val(t.mcids()))
        })
    }
}

const _: crate::contracts::exr_fixed_text_string = exr_fixed_text_string;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_text_string(
    text: *const exr_fixed_text,
    size: *mut usize,
) -> *const c_char {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(size, 0);
            let t = get(text)?;
            set(size, t.as_bytes().len());
            Ok(t.as_bytes_with_nul().as_ptr().cast())
        })
    }
}

const _: crate::contracts::exr_fixed_text_regions = exr_fixed_text_regions;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_text_regions(
    text: *const exr_fixed_text,
    count: *mut usize,
) -> *const exr_text_region {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(null(), || {
            set(count, 0);
            let r = get(text)?.regions();
            set(count, r.len());
            Ok(array_ptr(r).cast())
        })
    }
}

const _: crate::contracts::exr_fixed_text_find = exr_fixed_text_find;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_text_find(
    text: *const exr_fixed_text,
    query: *const c_char,
    query_size: usize,
    from: usize,
    control: *const exr_control,
    start: *mut usize,
    end: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            set(start, usize::MAX);
            set(end, usize::MAX);
            if start.is_null() || end.is_null() {
                return Err(Error::argument("Missing match range"));
            }
            if let Some((a, b)) = controlled(control, |c| {
                get(text)?.find(
                    crate::support::text(query, query_size, Limits::MAX_QUERY)?,
                    from,
                    c,
                )
            })? {
                set(start, a);
                set(end, b)
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_text_select = exr_fixed_text_select;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_text_select(
    text: *const exr_fixed_text,
    start: usize,
    end: usize,
    control: *const exr_control,
    regions: *mut *mut exr_text_region,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(regions, count)?;
            let r = controlled(control, |c| get(text)?.select(start, end, c))?;
            *n = r.len();
            *out = owned_slice(r.into_iter().map(region_view).collect());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_text_hit = exr_fixed_text_hit;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_text_hit(
    text: *const exr_fixed_text,
    x: f64,
    y: f64,
    max_distance: f64,
    exclude_flags: c_uint,
    control: *const exr_control,
    region: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(region)?;
            *out = usize::MAX;
            if let Some(i) = controlled(control, |c| {
                get(text)?.hit(x, y, max_distance, exclude_flags, c)
            })? {
                *out = i
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_text_words = exr_fixed_text_words;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_text_words(
    text: *const exr_fixed_text,
    words: *mut *mut exr_text_region,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(words, count)?;
            let words = get(text)?.words();
            *n = words.len();
            *out = owned_slice(words.into_iter().map(region_view).collect());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_text_reading_order = exr_fixed_text_reading_order;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_text_reading_order(
    text: *const exr_fixed_text,
    flags: c_uint,
    order: *mut *mut exr_reading_item,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(order, count)?;
            let items = get(text)?.reading_order(flags)?;
            *n = items.len();
            *out = owned_slice(
                items
                    .into_iter()
                    .map(|i| exr_reading_item {
                        word: i.word,
                        line: i.line,
                        column: i.column.unwrap_or(usize::MAX),
                    })
                    .collect(),
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_anchor_create = exr_fixed_anchor_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_anchor_create(
    page_id: *const c_char,
    text: *const exr_fixed_text,
    start: usize,
    end: usize,
    out: *mut exr_fixed_anchor,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let v = FixedAnchor::create(string(page_id)?, get(text)?, start, end)?;
            let mut a = Arena::default();
            *out = exr_fixed_anchor {
                start,
                end,
                page_id: a.string(&v.page_id),
                exact: a.string(&v.exact),
                prefix: a.string(&v.prefix),
                suffix: a.string(&v.suffix),
                exact_size: v.exact.len(),
                prefix_size: v.prefix.len(),
                suffix_size: v.suffix.len(),
            };
            a.publish(out.page_id);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_anchor_free = exr_fixed_anchor_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_anchor_free(anchor: *mut exr_fixed_anchor) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            release(input(anchor)?.page_id);
            set(anchor, exr_fixed_anchor::default());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_fixed_anchor_resolve = exr_fixed_anchor_resolve;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_fixed_anchor_resolve(
    page_id: *const c_char,
    text: *const exr_fixed_text,
    anchor: *const exr_fixed_anchor,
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
            *out = anchor_match(with_control(control, |c| {
                let v = input(anchor)?;
                let limit = 4 * Limits::ANCHOR_CONTEXT_SCALARS;
                let a = FixedAnchor {
                    start: v.start,
                    end: v.end,
                    page_id: string(v.page_id)?.to_owned(),
                    exact: crate::support::text(v.exact, v.exact_size, Limits::ANCHOR_QUOTE_LIMIT)?
                        .to_owned(),
                    prefix: crate::support::text(v.prefix, v.prefix_size, limit)?.to_owned(),
                    suffix: crate::support::text(v.suffix, v.suffix_size, limit)?.to_owned(),
                };
                a.resolve(string(page_id)?, get(text)?, c)
            })?);
            Ok(())
        })
    }
}
