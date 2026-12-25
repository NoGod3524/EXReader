// SPDX-License-Identifier: MIT
//! Synchronous hyphenation providers and immutable independent snapshots.
use crate::{raw::*, support::*};
use exreader_core::error::{Error, Result};
use exreader_reflow::text::{HyphenBreak, HyphenCasePolicy, HyphenPatternInput, Hyphenator};
use std::{
    ffi::{CString, c_char, c_int, c_uchar, c_uint, c_void},
    sync::{
        Arc,
        atomic::{AtomicPtr, Ordering},
    },
};
pub(crate) struct Snapshot {
    arena: Arena,
    items: Vec<exr_hyphen_break>,
}
impl Handle for exr_hyphenation {
    type Data = Snapshot;
}
pub(crate) struct Dictionary {
    pub(crate) dictionary: Arc<Hyphenator>,
    active: Arc<AtomicPtr<exr_control>>,
}
impl Handle for exr_hyphenator {
    type Data = Dictionary;
}
struct Active<'a>(&'a AtomicPtr<exr_control>, *mut exr_control);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.store(self.1, Ordering::Relaxed);
    }
}
impl Dictionary {
    fn enter(&self, p: *const exr_control) -> Active<'_> {
        Active(
            &self.active,
            self.active.swap(p.cast_mut(), Ordering::Relaxed),
        )
    }
}
fn native(dictionary: Hyphenator) -> *mut exr_hyphenator {
    give(Dictionary {
        dictionary: Arc::new(dictionary),
        active: Default::default(),
    })
}
// Provider closures are called only synchronously on the invoking host thread.
// The owning dictionary is never shared between parallel SDK calls.
struct Provider {
    context: AtomicPtr<c_void>,
    release: exr_context_release_fn,
    control: Arc<AtomicPtr<exr_control>>,
}
impl Provider {
    fn new(context: *mut c_void, release: exr_context_release_fn) -> Self {
        Self {
            context: AtomicPtr::new(context),
            release,
            control: Default::default(),
        }
    }
    fn context(&self) -> *mut c_void {
        self.context.load(Ordering::Relaxed)
    }
    fn control(&self) -> *const exr_control {
        self.control.load(Ordering::Relaxed)
    }
}
impl Drop for Provider {
    fn drop(&mut self) {
        if let Some(f) = self.release {
            // SAFETY: ownership transfers on create. Exactly one callback closure owns the provider.
            unsafe { f(self.context()) }
        }
    }
}
fn provider_status(code: exr_status, e: &exr_error) -> Result<()> {
    if code == EXR_OK {
        return Ok(());
    }
    if !(EXR_OK..=EXR_DRM_LICENSE_INVALID).contains(&code) {
        return Err(Error::format("Invalid hyphen provider status"));
    }
    callback(code, e)
}
#[derive(Default)]
struct Emitter {
    items: Vec<HyphenBreak>,
    failure: Option<Error>,
}
unsafe extern "C" fn emit(
    context: *mut c_void,
    item: *const exr_hyphen_break,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: emission is serialized and confined to one provider invocation.
    // Copy the provider strings before returning, including empty slices.
    unsafe {
        status(error, || {
            let state = &mut *context.cast::<Emitter>();
            if let Some(e) = &state.failure {
                return Err(e.clone());
            }
            let result = (|| {
                if state.items.len() >= 255 {
                    return Err(Error::limit("Too many discretionary breaks"));
                }
                let i = input(item)?;
                let before = text(i.before, i.before_size, 512)?;
                let after = text(i.after, i.after_size, 512 - before.len())?;
                if before.chars().count() + after.chars().count() > 128 {
                    return Err(Error::limit("Discretionary text too long"));
                }
                state.items.push(HyphenBreak {
                    point: i.point,
                    start: i.start,
                    end: i.end,
                    before: before.into(),
                    after: after.into(),
                });
                Ok(())
            })();
            result.inspect_err(|e| state.failure = Some(e.clone()))
        })
    }
}
unsafe fn patterns(
    p: *const exr_hyphen_pattern_input,
    n: usize,
) -> Result<Vec<HyphenPatternInput>> {
    if !(1..=64).contains(&n) {
        return Err(Error::argument("Invalid dictionary count"));
    }
    let mut budget = 32 * 1024 * 1024;
    // SAFETY: each input and dictionary payload is live through construction.
    unsafe {
        slice(p, n, 64)?
            .iter()
            .map(|v| {
                if v.struct_size != size_of::<exr_hyphen_pattern_input>() {
                    return Err(Error::argument("Invalid pattern input size"));
                }
                let patterns =
                    text(v.patterns.cast(), v.size, budget.min(8 * 1024 * 1024))?.to_owned();
                budget -= patterns.len();
                Ok(HyphenPatternInput {
                    language: optional(v.language)?.unwrap_or_default().into(),
                    patterns,
                    left_min: v.left_min,
                    right_min: v.right_min,
                })
            })
            .collect()
    }
}

const _: crate::contracts::exr_hyphenator_free = exr_hyphenator_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_hyphenator_free(hyphenator: *mut exr_hyphenator) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            drop(take(hyphenator));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_hyphenation_free = exr_hyphenation_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_hyphenation_free(result: *mut exr_hyphenation) {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value((), || {
            drop(take(result));
            Ok(())
        })
    }
}

const _: crate::contracts::exr_hyphenator_memory_size = exr_hyphenator_memory_size;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_hyphenator_memory_size(hyphenator: *const exr_hyphenator) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe { value(0, || Ok(get(hyphenator)?.dictionary.memory_size())) }
}

const _: crate::contracts::exr_hyphenation_memory_size = exr_hyphenation_memory_size;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_hyphenation_memory_size(result: *const exr_hyphenation) -> usize {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(0, || {
            let h = get(result)?;
            Ok(size_of::<Snapshot>() + std::mem::size_of_val(h.items.as_slice()) + h.arena.size())
        })
    }
}

const _: crate::contracts::exr_hyphenation_breaks = exr_hyphenation_breaks;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_hyphenation_breaks(
    result: *const exr_hyphenation,
    count: *mut usize,
) -> *const exr_hyphen_break {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(std::ptr::null(), || {
            set(count, 0);
            let h = get(result)?;
            set(count, h.items.len());
            Ok(array_ptr(&h.items))
        })
    }
}

const _: crate::contracts::exr_hyphenator_create_builtin = exr_hyphenator_create_builtin;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_hyphenator_create_builtin(
    left_min: c_uint,
    right_min: c_uint,
    auto_default: c_int,
    control: *const exr_control,
    out: *mut *mut exr_hyphenator,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let h = with_control(control, |c| {
                Hyphenator::builtin_with_control(left_min, right_min, auto_default != 0, c)
            })?;
            *p = native(h);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_hyphenator_create = exr_hyphenator_create;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_hyphenator_create(
    provider: *const exr_hyphen_provider,
    out: *mut *mut exr_hyphenator,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let v = versioned(provider, &[size_of::<exr_hyphen_provider>()])?;
            let f = v
                .hyphenate
                .ok_or_else(|| Error::argument("Missing hyphen callback"))?;
            let provider = Provider::new(v.context, v.release);
            let active = provider.control.clone();
            let dictionary = Hyphenator::from_callback(Arc::new(move |lang, word, breaks, _| {
                let lang = CString::new(lang).map_err(|_| Error::argument("Invalid language"))?;
                let mut e = exr_error::default();
                let code = f(
                    provider.context(),
                    lang.as_ptr(),
                    word.as_ptr().cast(),
                    word.len(),
                    breaks.as_mut_ptr(),
                    provider.control(),
                    &mut e,
                );
                provider_status(code, &e)
            }));
            *p = give(Dictionary {
                dictionary: Arc::new(dictionary),
                active,
            });
            Ok(())
        })
    }
}

const _: crate::contracts::exr_hyphenator_create_discretionary =
    exr_hyphenator_create_discretionary;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_hyphenator_create_discretionary(
    provider: *const exr_hyphen_discretionary_provider,
    out: *mut *mut exr_hyphenator,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let v = versioned(provider, &[size_of::<exr_hyphen_discretionary_provider>()])?;
            let f = v
                .hyphenate
                .ok_or_else(|| Error::argument("Missing discretionary callback"))?;
            let provider = Provider::new(v.context, v.release);
            let active = provider.control.clone();
            let dictionary = Hyphenator::from_discretionary(Arc::new(move |lang, word, _| {
                let lang = CString::new(lang).map_err(|_| Error::argument("Invalid language"))?;
                let mut e = exr_error::default();
                let mut state = Emitter::default();
                let code = f(
                    provider.context(),
                    lang.as_ptr(),
                    word.as_ptr().cast(),
                    word.len(),
                    Some(emit),
                    (&raw mut state).cast(),
                    provider.control(),
                    &mut e,
                );
                if let Some(e) = state.failure {
                    return Err(e);
                }
                provider_status(code, &e)?;
                Ok(state.items)
            }));
            *p = give(Dictionary {
                dictionary: Arc::new(dictionary),
                active,
            });
            Ok(())
        })
    }
}

const _: crate::contracts::exr_hyphenator_breaks = exr_hyphenator_breaks;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_hyphenator_breaks(
    hyphenator: *mut exr_hyphenator,
    language: *const c_char,
    word: *const c_char,
    size: usize,
    breaks: *mut c_uchar,
    control: *const exr_control,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            if size > 1024 {
                return Err(Error::limit("Hyphenation word too long"));
            }
            if breaks.is_null() {
                return Err(Error::argument("Missing break map"));
            }
            breaks.write_bytes(0, size + 1);
            let d = get(hyphenator)?;
            let _guard = d.enter(control);
            let map = with_control(control, |c| {
                d.dictionary.breaks(
                    optional(language)?.unwrap_or_default(),
                    text(word, size, 1024)?,
                    c,
                )
            })?;
            std::ptr::copy_nonoverlapping(map.as_ptr(), breaks, map.len());
            Ok(())
        })
    }
}

const _: crate::contracts::exr_hyphenator_query = exr_hyphenator_query;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_hyphenator_query(
    hyphenator: *mut exr_hyphenator,
    language: *const c_char,
    word: *const c_char,
    size: usize,
    control: *const exr_control,
    out: *mut *mut exr_hyphenation,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let d = get(hyphenator)?;
            let _guard = d.enter(control);
            let result = with_control(control, |c| {
                d.dictionary.query(
                    optional(language)?.unwrap_or_default(),
                    text(word, size, 1024)?,
                    c,
                )
            })?;
            let mut arena = Arena::default();
            let items = result
                .into_iter()
                .map(|i| exr_hyphen_break {
                    point: i.point,
                    start: i.start,
                    end: i.end,
                    before: arena.string(&i.before),
                    after: arena.string(&i.after),
                    before_size: i.before.len(),
                    after_size: i.after.len(),
                })
                .collect();
            *p = give(Snapshot { arena, items });
            Ok(())
        })
    }
}

const _: crate::contracts::exr_hyphenator_create_patterns = exr_hyphenator_create_patterns;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_hyphenator_create_patterns(
    inputs: *const exr_hyphen_pattern_input,
    count: usize,
    byte_budget: usize,
    control: *const exr_control,
    out: *mut *mut exr_hyphenator,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let policy = HyphenCasePolicy::Literal;
            let h = with_control(control, |c| {
                Hyphenator::from_patterns_with_control(
                    &patterns(inputs, count)?,
                    byte_budget,
                    policy,
                    c,
                )
            })?;
            *p = native(h);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_hyphenator_create_patterns_ex = exr_hyphenator_create_patterns_ex;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_hyphenator_create_patterns_ex(
    inputs: *const exr_hyphen_pattern_input,
    count: usize,
    byte_budget: usize,
    case_policy: exr_hyphen_case_policy,
    control: *const exr_control,
    out: *mut *mut exr_hyphenator,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let policy = match case_policy {
                EXR_HYPHEN_CASE_LITERAL => HyphenCasePolicy::Literal,
                EXR_HYPHEN_CASE_WORD => HyphenCasePolicy::Word,
                _ => return Err(Error::argument("Invalid hyphenation case policy")),
            };
            let h = with_control(control, |c| {
                Hyphenator::from_patterns_with_control(
                    &patterns(inputs, count)?,
                    byte_budget,
                    policy,
                    c,
                )
            })?;
            *p = native(h);
            Ok(())
        })
    }
}
