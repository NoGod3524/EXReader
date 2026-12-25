// SPDX-License-Identifier: MIT
//! Streaming text index providers and borrowed literal-query hits.
//! A RefCell guard rejects callback reentry before accessing SQLite. An
//! independent reader can still observe the last committed WAL snapshot.

use crate::{raw::*, support::*};
use exreader_core::error::{Error, Limits, Result};
use exreader_library::{TextIndex, TextQuery};
use std::{
    cell::RefCell,
    ffi::{c_char, c_int, c_void},
};

pub(crate) struct Query {
    engine: TextQuery,
    control: exr_control,
    hit: Arena,
}
impl Handle for exr_text_index {
    type Data = RefCell<TextIndex>;
}
impl Handle for exr_text_query {
    type Data = RefCell<Query>;
}

fn busy<T>(_: T) -> Error {
    Error::argument("Reentrant text index operation")
}

/// The provider has no implied ownership of its context. Each range is copied
/// before any further callback, and the first error terminates the iterator.
unsafe fn fetch(
    provider: exr_text_part_fn,
    context: *mut c_void,
    at: usize,
) -> Result<Option<(String, Vec<u8>)>> {
    let mut part = exr_text_part::default();
    let mut found = 0;
    let mut error = exr_error::default();
    let next = provider.ok_or_else(|| Error::argument("Missing text provider"))?;
    // SAFETY: context is passed through verbatim. The provider initializes
    // only the output records that correspond to its status and found flag.
    let status = unsafe { next(context, at, &mut part, &mut found, &mut error) };
    callback(status, &error)?;
    match found {
        0 => Ok(None),
        1 => {
            if at >= 100_000 || part.size >= Limits::MAX_TEXT {
                return Err(Error::limit("Text source exceeds part count or byte limit"));
            }
            // SAFETY: borrowed ranges remain valid until the next provider
            // invocation. Both are copied while the callback is suspended.
            unsafe {
                let body = slice(part.text.cast::<u8>(), part.size, Limits::MAX_TEXT - 1)?;
                let id = string(part.id)?;
                if id.len() > 4096 {
                    return Err(Error::limit("Part identifier exceeds 4096 bytes"));
                }
                Ok(Some((id.to_owned(), body.to_vec())))
            }
        }
        _ => Err(Error::argument("Invalid text provider found flag")),
    }
}

const _: crate::contracts::exr_text_index_available = exr_text_index_available;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_text_index_available() -> c_int {
    value(0, || Ok(TextIndex::available().into()))
}

const _: crate::contracts::exr_text_index_close = exr_text_index_close;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_text_index_close(index: *mut exr_text_index) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            if get(index)?.try_borrow_mut().is_ok() {
                drop(take(index));
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_text_index_open = exr_text_index_open;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_text_index_open(
    path: *const c_char,
    index: *mut *mut exr_text_index,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let out = output(index)?;
            *out = give(RefCell::new(TextIndex::open(string(path)?)?));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_text_index_put = exr_text_index_put;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_text_index_put(
    index: *mut exr_text_index,
    source: *const c_char,
    part: *const c_char,
    text: *const c_void,
    size: usize,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let index = get(index)?.try_borrow_mut().map_err(busy)?;
            let body = slice(text.cast::<u8>(), size, Limits::MAX_TEXT - 1)?;
            with_control(control, |c| {
                index.put(string(source)?, string(part)?, body, c)
            })
        })
    }
}

const _: crate::contracts::exr_text_index_remove = exr_text_index_remove;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_text_index_remove(
    index: *mut exr_text_index,
    source: *const c_char,
    part: *const c_char,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let index = get(index)?.try_borrow_mut().map_err(busy)?;
            with_control(control, |c| {
                index.remove(string(source)?, optional(part)?, c)
            })
        })
    }
}

const _: crate::contracts::exr_text_index_replace = exr_text_index_replace;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_text_index_replace(
    index: *mut exr_text_index,
    source: *const c_char,
    provider: exr_text_part_fn,
    context: *mut c_void,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let index = get(index)?.try_borrow_mut().map_err(busy)?;
            if provider.is_none() {
                return Err(Error::argument("Missing text provider"));
            }
            let id = string(source)?.to_owned();
            let mut at = 0;
            let items = std::iter::from_fn(|| {
                let result = fetch(provider, context, at).transpose();
                at += 1;
                result
            });
            with_control(control, |c| index.replace(&id, items, c))
        })
    }
}

const _: crate::contracts::exr_text_index_query = exr_text_index_query;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_text_index_query(
    index: *mut exr_text_index,
    source: *const c_char,
    query: *const c_void,
    size: usize,
    control: *const exr_control,
    out: *mut *mut exr_text_query,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let index = get(index)?.try_borrow_mut().map_err(busy)?;
            let needle = slice(query.cast::<u8>(), size, 4096)?;
            let control = if control.is_null() {
                exr_control::default()
            } else {
                *input(control)?
            };
            let engine = with_control(&control, |c| index.query(optional(source)?, needle, c))?;
            *out = give(RefCell::new(Query {
                engine,
                control,
                hit: Arena::default(),
            }));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_text_query_next = exr_text_query_next;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_text_query_next(
    query: *mut exr_text_query,
    hit: *mut exr_text_hit,
    found: *mut c_int,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        status(error, || {
            let (slot, found) = (output(hit), output(found));
            let slot = slot?;
            slot.start = usize::MAX;
            slot.end = usize::MAX;
            let found = found?;
            let mut q = get(query)?.try_borrow_mut().map_err(busy)?;
            q.hit = Arena::default();
            let control = q.control;
            if let Some(item) = with_control(&control, |c| q.engine.next_hit(c))? {
                *slot = exr_text_hit {
                    source: q.hit.string(&item.source),
                    part: q.hit.string(&item.part),
                    text: q.hit.string(&item.text),
                    text_size: item.text.len(),
                    start: item.start,
                    end: item.end,
                };
                *found = 1;
            }
            Ok(())
        })
    }
}

const _: crate::contracts::exr_text_query_free = exr_text_query_free;
/// # Safety
/// Follow the serialized access and pointer lifetime rules in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_text_query_free(query: *mut exr_text_query) {
    // SAFETY: The host serializes handle access and supplies live input ranges, callback contexts and exclusive output slots per the SDK header.
    unsafe {
        value((), || {
            if get(query)?.try_borrow_mut().is_ok() {
                drop(take(query));
            }
            Ok(())
        })
    }
}
