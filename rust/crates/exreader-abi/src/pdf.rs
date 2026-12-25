// SPDX-License-Identifier: MIT
//! PDF inspection snapshots. Each owned array and its strings form a
//! single allocation group, released by its documented SDK destructor.
use crate::{fixed::operation, raw::*, support::*};
use exreader_core::{
    error::{Error, Result},
    fixed::{McidRange, McidRef, NavigationItem},
};
use exreader_pdf::*;
use std::{
    ffi::{c_char, c_int, c_void},
    mem::offset_of,
};

macro_rules! pdf {
    ($d:expr,$p:ident=>$call:expr) => {{
        let backend = &*$d.backend as &dyn std::any::Any;
        if let Some($p) = backend.downcast_ref::<exreader_pdf::PdfDocument>() {
            $call
        } else if let Some($p) = backend.downcast_ref::<exreader_pdf::PdfSourceDocument<'static>>()
        {
            $call
        } else {
            Err(exreader_core::error::Error::argument(
                "Expected a PDF document",
            ))
        }
    }};
}
pub(crate) use pdf;

// McidRange and exr_pdf_mcid_range are repr(C) with identical scalar types.
// The borrowed range follows the immutable fixed-text handle's lifetime.
const _: () = {
    assert!(size_of::<McidRange>() == size_of::<exr_pdf_mcid_range>());
    assert!(align_of::<McidRange>() == align_of::<exr_pdf_mcid_range>());
    assert!(offset_of!(McidRange, start) == offset_of!(exr_pdf_mcid_range, start));
    assert!(offset_of!(McidRange, end) == offset_of!(exr_pdf_mcid_range, end));
    assert!(offset_of!(McidRange, mcid) == offset_of!(exr_pdf_mcid_range, mcid));
    assert!(offset_of!(McidRange, stream) == offset_of!(exr_pdf_mcid_range, stream));
};
pub(crate) fn buffer<const N: usize>(s: &str) -> [c_char; N] {
    let mut out = [0; N];
    let mut n = s.len().min(N.saturating_sub(1));
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    for (d, b) in out.iter_mut().zip(s.bytes().take(n)) {
        *d = b as c_char
    }
    out
}
fn navigation(data: &[u8]) -> Result<(Vec<NavigationItem>, Vec<McidRef>)> {
    let d = PdfDocument::open_memory(data, &PdfOpenOptions::default(), None)?;
    if d.security_info().encrypted {
        return Err(Error::password(
            "Use an opened PDF to read protected navigation",
        ));
    }
    d.navigation(None)
}
fn owned_navigation(items: Vec<NavigationItem>) -> *mut exr_pdf_navigation_item {
    let mut a = Arena::default();
    let values = items
        .into_iter()
        .map(|x| exr_pdf_navigation_item {
            parent: x.parent.unwrap_or(usize::MAX),
            page: x.page.unwrap_or(usize::MAX),
            title: a.optional(x.title.as_deref()),
            alt: a.optional(x.alt.as_deref()),
            role: buffer(&x.role),
            tagged: x.tagged.into(),
        })
        .collect();
    let p = a.slice(values);
    a.publish(p)
}
fn owned_ocgs(items: Vec<OcgItem>) -> *mut exr_pdf_ocg_item {
    let mut a = Arena::default();
    let values = items
        .into_iter()
        .map(|x| exr_pdf_ocg_item {
            object_number: x.object_number,
            parent: x.parent.unwrap_or(usize::MAX),
            name: a.optional(x.name.as_deref()),
            intent: a.optional(x.intent.as_deref()),
            visible: x.visible.into(),
            locked: x.locked.into(),
        })
        .collect();
    let p = a.slice(values);
    a.publish(p)
}
fn owned_signatures(items: Vec<PdfSignatureInfo>) -> *mut exr_pdf_signature_info {
    let mut a = Arena::default();
    let values = items
        .into_iter()
        .map(|x| exr_pdf_signature_info {
            field_name: a.string(&x.field_name),
            filter: a.optional(x.filter.as_deref()),
            sub_filter: a.optional(x.sub_filter.as_deref()),
            signer_name: a.optional(x.signer_name.as_deref()),
            reason: a.optional(x.reason.as_deref()),
            location: a.optional(x.location.as_deref()),
            signing_time: a.optional(x.signing_time.as_deref()),
            page: x.page.unwrap_or(usize::MAX),
            bounds: x.bounds,
            byte_range: x.byte_range,
            contents_size: x.contents_size,
            has_value: x.has_value.into(),
            covers_document: x.covers_document.into(),
        })
        .collect();
    let p = a.slice(values);
    a.publish(p)
}
unsafe fn trust(p: *const exr_pdf_trust_options) -> Result<Option<PdfTrustOptions>> {
    if p.is_null() {
        return Ok(None);
    }
    // SAFETY: the caller owns the two DER bundles through this verification.
    unsafe {
        let v = versioned(p, &[size_of::<exr_pdf_trust_options>()])?;
        if v.anchors_size > 4 * 1024 * 1024 || v.crls_size > 4 * 1024 * 1024 || v.time_utc[15] != 0
        {
            return Err(Error::argument("Invalid trust options"));
        }
        let stamp = v.time_utc.map(|c| c as u8);
        let time_utc = std::str::from_utf8(&stamp[..15])
            .map_err(|_| Error::argument("Invalid trust verification time"))?
            .to_owned();
        Ok(Some(PdfTrustOptions {
            anchors: bytes(v.anchors, v.anchors_size)?.to_vec(),
            crls: bytes(v.crls, v.crls_size)?.to_vec(),
            time_utc,
        }))
    }
}
fn report(r: PdfSignatureReport) -> exr_pdf_signature_report {
    let x = r.integrity;
    let integrity = exr_pdf_signature_check {
        state: x.state as exr_pdf_signature_state,
        digest_bits: x.digest_bits,
        rsa_bits: x.rsa_bits,
        certificate_sha256: x.certificate_sha256,
        has_certificate: x.has_certificate.into(),
        pss: x.pss.into(),
    };
    exr_pdf_signature_report {
        integrity,
        ec_bits: r.ec_bits,
        imprint_bits: r.imprint_bits,
        chain_length: r.chain_length,
        chain: r.chain as exr_pdf_chain_state,
        revocation: r.revocation as exr_pdf_revocation_state,
        timestamp_utc: buffer(r.timestamp_utc.as_deref().unwrap_or_default()),
    }
}

const _: crate::contracts::exr_pdf_crypto_available = exr_pdf_crypto_available;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_crypto_available() -> c_int {
    value(0, || Ok(i32::from(exreader_pdf::CRYPTO_AVAILABLE)))
}

const _: crate::contracts::exr_pdf_inspect_linearized = exr_pdf_inspect_linearized;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_inspect_linearized(
    prefix: *const c_void,
    size: usize,
    out: *mut exr_pdf_linearized_info,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let x = inspect_linearized(bytes(prefix, size)?)?;
            *p = exr_pdf_linearized_info {
                linearized: x.linearized.into(),
                file_length: x.file_length,
                hint_offset: x.hint_offset,
                hint_length: x.hint_length,
                first_page_end: x.first_page_end,
                main_xref: x.main_xref,
                first_page_object: x.first_page_object,
                page_count: x.page_count,
                first_page_index: x.first_page_index,
            };
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_text_mcids = exr_pdf_text_mcids;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_text_mcids(
    text: *const exr_fixed_text,
    count: *mut usize,
) -> *const exr_pdf_mcid_range {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        value(std::ptr::null(), || {
            set(count, 0);
            let r = get(text)?.mcids();
            set(count, r.len());
            Ok(array_ptr(r).cast())
        })
    }
}

const _: crate::contracts::exr_pdf_set_layer_visibility = exr_pdf_set_layer_visibility;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_set_layer_visibility(
    document: *mut exr_fixed_document,
    object_number: u32,
    visible: c_int,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            operation(
                document,
                std::ptr::null(),
                |d, c| pdf!(d,p=>p.set_layer_visibility(object_number,visible,c)),
            )
        })
    }
}

const _: crate::contracts::exr_pdf_get_layer_visibility = exr_pdf_get_layer_visibility;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_get_layer_visibility(
    document: *mut exr_fixed_document,
    object_number: u32,
    visible: *mut c_int,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let out = output(visible)?;
            *out = operation(
                document,
                std::ptr::null(),
                |d, _| pdf!(d,p=>p.layer_visibility(object_number)),
            )?
            .into();
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_navigation_free = exr_pdf_navigation_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_navigation_free(
    items: *mut exr_pdf_navigation_item,
    count: usize,
) {
    value((), || {
        let _ = count;
        release(items);
        Ok(())
    })
}

const _: crate::contracts::exr_pdf_ocg_free = exr_pdf_ocg_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_ocg_free(items: *mut exr_pdf_ocg_item, count: usize) {
    value((), || {
        let _ = count;
        release(items);
        Ok(())
    })
}

const _: crate::contracts::exr_pdf_signatures_free = exr_pdf_signatures_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_signatures_free(items: *mut exr_pdf_signature_info, count: usize) {
    value((), || {
        let _ = count;
        release(items);
        Ok(())
    })
}

const _: crate::contracts::exr_pdf_navigation_read = exr_pdf_navigation_read;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_navigation_read(
    data: *const c_void,
    size: usize,
    out: *mut *mut exr_pdf_navigation_item,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let nav = pair(out, count);
            let (p, n) = nav?;
            let (items, _) = navigation(bytes(data, size)?)?;
            *n = items.len();
            *p = owned_navigation(items);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_navigation_read_ex = exr_pdf_navigation_read_ex;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_navigation_read_ex(
    data: *const c_void,
    size: usize,
    out: *mut *mut exr_pdf_navigation_item,
    count: *mut usize,
    refs: *mut *mut exr_pdf_mcid_ref,
    ref_count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let nav = pair(out, count);
            let refs = pair(refs, ref_count);
            let (p, n) = nav?;
            let (r, k) = refs?;
            let (items, links) = navigation(bytes(data, size)?)?;
            *n = items.len();
            *p = owned_navigation(items);
            *k = links.len();
            *r = owned_slice(
                links
                    .into_iter()
                    .map(|x| exr_pdf_mcid_ref {
                        item: x.item,
                        page: x.page.unwrap_or(usize::MAX),
                        mcid: x.mcid,
                        stream: x.stream,
                    })
                    .collect(),
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_document_navigation = exr_pdf_document_navigation;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_document_navigation(
    document: *mut exr_fixed_document,
    control: *const exr_control,
    out: *mut *mut exr_pdf_navigation_item,
    count: *mut usize,
    refs: *mut *mut exr_pdf_mcid_ref,
    ref_count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let nav = pair(out, count);
            let refs = pair(refs, ref_count);
            let (p, n) = nav?;
            let (r, k) = refs?;
            let (items, links) = operation(document, control, |d, c| pdf!(d,x=>x.navigation(c)))?;
            *n = items.len();
            *p = owned_navigation(items);
            *k = links.len();
            *r = owned_slice(
                links
                    .into_iter()
                    .map(|x| exr_pdf_mcid_ref {
                        item: x.item,
                        page: x.page.unwrap_or(usize::MAX),
                        mcid: x.mcid,
                        stream: x.stream,
                    })
                    .collect(),
            );
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_ocg_read = exr_pdf_ocg_read;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_ocg_read(
    data: *const c_void,
    size: usize,
    out: *mut *mut exr_pdf_ocg_item,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let items = read_ocgs(bytes(data, size)?, None)?;
            *n = items.len();
            *p = owned_ocgs(items);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_document_ocgs = exr_pdf_document_ocgs;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_document_ocgs(
    document: *mut exr_fixed_document,
    control: *const exr_control,
    out: *mut *mut exr_pdf_ocg_item,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let items = operation(document, control, |d, c| pdf!(d,x=>x.ocgs(c)))?;
            *n = items.len();
            *p = owned_ocgs(items);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_signatures_read = exr_pdf_signatures_read;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_signatures_read(
    data: *const c_void,
    size: usize,
    out: *mut *mut exr_pdf_signature_info,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let items = read_signatures(bytes(data, size)?, None)?;
            *n = items.len();
            *p = owned_signatures(items);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_document_signatures = exr_pdf_document_signatures;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_document_signatures(
    document: *mut exr_fixed_document,
    control: *const exr_control,
    out: *mut *mut exr_pdf_signature_info,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let items = operation(document, control, |d, c| pdf!(d,x=>x.signatures(c)))?;
            *n = items.len();
            *p = owned_signatures(items);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_document_verify_signature = exr_pdf_document_verify_signature;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_document_verify_signature(
    document: *mut exr_fixed_document,
    index: usize,
    control: *const exr_control,
    out: *mut exr_pdf_signature_check,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let result = operation(
                document,
                control,
                |d, c| pdf!(d,x=>x.verify_signature(index,None,c)),
            )?;
            *p = report(result).integrity;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_signature_verify = exr_pdf_signature_verify;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_signature_verify(
    data: *const c_void,
    size: usize,
    index: usize,
    out: *mut exr_pdf_signature_check,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let result = verify_signature_with_policy(bytes(data, size)?, index, None, None)?;
            *p = report(result).integrity;
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_document_verify_signature_ex =
    exr_pdf_document_verify_signature_ex;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_document_verify_signature_ex(
    document: *mut exr_fixed_document,
    index: usize,
    policy: *const exr_pdf_trust_options,
    control: *const exr_control,
    out: *mut exr_pdf_signature_report,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let result = operation(
                document,
                control,
                |d, c| pdf!(d,x=>x.verify_signature(index,trust(policy)?.as_ref(),c)),
            )?;
            *p = report(result);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_signature_verify_ex = exr_pdf_signature_verify_ex;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_signature_verify_ex(
    data: *const c_void,
    size: usize,
    index: usize,
    policy: *const exr_pdf_trust_options,
    out: *mut exr_pdf_signature_report,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let p = output(out)?;
            let result = verify_signature_with_policy(
                bytes(data, size)?,
                index,
                trust(policy)?.as_ref(),
                None,
            )?;
            *p = report(result);
            Ok(())
        })
    }
}
