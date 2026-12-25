// SPDX-License-Identifier: MIT
use crate::{raw::*, support::*};
use exreader_core::error::Error;
use exreader_dictionary::Dictionary;
use exreader_opds::{expand_search_url, parse_opds, parse_opensearch, resolve_url};
use std::ffi::{c_char, c_void};

fn feed_key(feed: &exr_opds_feed) -> *mut c_char {
    [
        feed.entries.cast(),
        feed.title,
        feed.next_url,
        feed.search_template,
        feed.search_description_url,
    ]
    .into_iter()
    .find(|p| !p.is_null())
    .unwrap_or_default()
}

pub(crate) struct Dict {
    dictionary: Dictionary,
    info: exr_dictionary_info,
    _arena: Arena,
}
impl Handle for exr_dictionary {
    type Data = Dict;
}

const _: crate::contracts::exr_opds_feed_free = exr_opds_feed_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_opds_feed_free(feed: *mut exr_opds_feed) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            release(feed_key(input(feed)?));
            set(feed, exr_opds_feed::default());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_opds_parse = exr_opds_parse;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_opds_parse(
    data: *const c_void,
    size: usize,
    base_url: *const c_char,
    out: *mut exr_opds_feed,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let feed = parse_opds(
                slice(data.cast::<u8>(), size, 16 * 1024 * 1024)?,
                optional(base_url)?,
            )?;
            let mut a = Arena::default();
            let entries = feed
                .entries
                .iter()
                .map(|e| exr_opds_entry {
                    title: a.optional(e.title.as_deref()),
                    author: a.optional(e.author.as_deref()),
                    summary: a.optional(e.summary.as_deref()),
                    cover_url: a.optional(e.cover_url.as_deref()),
                    download_url: a.optional(e.download_url.as_deref()),
                    format: a.optional(e.format.as_deref()),
                    detail_url: a.optional(e.detail_url.as_deref()),
                    size: e.size,
                })
                .collect();
            *out = exr_opds_feed {
                entries: a.slice(entries),
                entry_count: feed.entries.len(),
                title: a.optional(feed.title.as_deref()),
                next_url: a.optional(feed.next_url.as_deref()),
                search_template: a.optional(feed.search_template.as_deref()),
                search_description_url: a.optional(feed.search_description_url.as_deref()),
            };
            a.publish(feed_key(out));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_opds_parse_search = exr_opds_parse_search;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_opds_parse_search(
    data: *const c_void,
    size: usize,
    base_url: *const c_char,
    template_url: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(template_url)?;
            *out = owned_string(&parse_opensearch(
                slice(data.cast::<u8>(), size, 16 * 1024 * 1024)?,
                optional(base_url)?,
            )?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_opds_resolve_url = exr_opds_resolve_url;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_opds_resolve_url(
    base_url: *const c_char,
    reference: *const c_char,
    out: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = owned_string(&resolve_url(optional(base_url)?, string(reference)?)?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_opds_search_url = exr_opds_search_url;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_opds_search_url(
    template_url: *const c_char,
    query: *const c_char,
    out: *mut *mut c_char,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            *out = owned_string(&expand_search_url(string(template_url)?, string(query)?)?);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_dictionary_open = exr_dictionary_open;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_dictionary_open(
    path: *const c_char,
    out: *mut *mut exr_dictionary,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(out)?;
            let dictionary = Dictionary::open(string(path)?)?;
            let i = dictionary.info();
            let mut a = Arena::default();
            let info = exr_dictionary_info {
                bookname: a.string(&i.bookname),
                version: a.string(&i.version),
                sametypesequence: a.string(&i.sametypesequence),
                wordcount: i.wordcount,
                synwordcount: i.synwordcount,
                idxfilesize: i.idxfilesize,
                data_size: i.data_size,
                idxoffsetbits: i.idxoffsetbits,
                chunk_length: i.chunk_length,
                chunk_count: i.chunk_count,
            };
            *out = give::<exr_dictionary>(Dict {
                dictionary,
                info,
                _arena: a,
            });
            Ok(())
        })
    }
}

const _: crate::contracts::exr_dictionary_free = exr_dictionary_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_dictionary_free(dictionary: *mut exr_dictionary) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            drop(take(dictionary));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_dictionary_get_info = exr_dictionary_get_info;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_dictionary_get_info(
    dictionary: *const exr_dictionary,
) -> *const exr_dictionary_info {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(std::ptr::null(), || Ok(&raw const get(dictionary)?.info)) }
}

const _: crate::contracts::exr_dictionary_get_io = exr_dictionary_get_io;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_dictionary_get_io(
    dictionary: *const exr_dictionary,
) -> exr_dictionary_io {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(exr_dictionary_io::default(), || {
            let io = get(dictionary)?.dictionary.io();
            Ok(exr_dictionary_io {
                blocks_inflated: io.blocks_inflated,
                compressed_bytes_read: io.compressed_bytes_read,
                bytes_inflated: io.bytes_inflated,
            })
        })
    }
}

const _: crate::contracts::exr_dictionary_query = exr_dictionary_query;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_dictionary_query(
    dictionaries: *const *mut exr_dictionary,
    count: usize,
    query: *const c_char,
    limit: usize,
    out: *mut *mut exr_dictionary_result,
    result_count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (out, n) = pair(out, result_count)?;
            if count > 64 {
                return Err(Error::argument("Too many dictionaries"));
            }
            let dicts = slice(dictionaries, count, 64)?
                .iter()
                .map(|&p| Ok(&get(p)?.dictionary))
                .collect::<Result<Vec<_>, Error>>()?;
            let results = Dictionary::query(&dicts, string(query)?, limit)?;
            let mut a = Arena::default();
            let items = results
                .iter()
                .map(|r| exr_dictionary_result {
                    word: a.string(&r.word),
                    definition: a.string(&r.definition),
                    part_of_speech: a.string(&r.part_of_speech),
                    dictionary: a.string(&r.dictionary),
                    dictionary_index: r.dictionary_index,
                    entry_index: r.entry_index,
                    match_: r.match_kind as exr_dictionary_match,
                })
                .collect();
            let root = a.slice(items);
            *out = a.publish(root);
            *n = results.len();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_dictionary_results_free = exr_dictionary_results_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_dictionary_results_free(
    results: *mut exr_dictionary_result,
    count: usize,
) {
    value((), || {
        let _ = count;
        release(results);
        Ok(())
    })
}
