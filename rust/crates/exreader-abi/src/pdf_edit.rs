// SPDX-License-Identifier: MIT
//! PDF incremental revisions, AcroForm fields and XFA snapshots.
use crate::{
    fixed::{copy_annotations, operation},
    formats::{owned_metadata, write_blob},
    pdf::pdf,
    raw::*,
    support::*,
};
use exreader_core::error::{Error, Result, Status};
use exreader_pdf::*;
use std::ffi::{c_char, c_void};
unsafe fn write_options(o: &exr_pdf_form_write_options) -> Result<PdfFormWriteOptions> {
    let font = if o.font.is_null() {
        if o.font_index != 0 {
            return Err(Error::argument("Missing form font"));
        }
        None
    } else {
        // SAFETY: the borrowed host font remains valid during this call.
        let (bytes, index) = unsafe { get(o.font) }?.shared_source(o.font_index)?;
        Some(PdfFormFont::from_shared(bytes, index))
    };
    Ok(PdfFormWriteOptions { font })
}
unsafe fn read_changes(p: *const exr_pdf_form_change, n: usize) -> Result<Vec<PdfFormChange>> {
    let mut budget = 8 * 1024 * 1024usize;
    let mut read = |p| -> Result<String> {
        // SAFETY: field and value strings are NUL-terminated host data.
        let s = unsafe { string(p) }?;
        budget = budget
            .checked_sub(s.len() + 1)
            .ok_or_else(|| Error::limit("Form change budget exceeded"))?;
        Ok(s.to_owned())
    };
    // SAFETY: bounded outer and nested arrays live through the write call.
    unsafe {
        slice(p, n, 4096)?
            .iter()
            .map(|v| {
                let name = read(v.name)?;
                let values = slice(v.values, v.value_count, 16384)?
                    .iter()
                    .map(|&s| read(s))
                    .collect::<Result<_>>()?;
                Ok(PdfFormChange { name, values })
            })
            .collect()
    }
}
fn strings(a: &mut Arena, items: &[String]) -> *const *const c_char {
    let list = items.iter().map(|v| a.string(v).cast_const()).collect();
    a.slice(list)
}
fn fields(items: Vec<PdfFormField>) -> *mut exr_pdf_form_field {
    let mut a = Arena::default();
    let list = items
        .into_iter()
        .map(|x| {
            let options = x
                .options
                .iter()
                .map(|o| exr_pdf_field_option {
                    value: a.string(&o.value),
                    label: a.string(&o.label),
                })
                .collect();
            let widgets = x
                .widgets
                .iter()
                .map(|w| exr_pdf_field_widget {
                    page: w.page.unwrap_or(usize::MAX),
                    bounds: w.bounds,
                    on_state: a.optional(w.on_state.as_deref()),
                })
                .collect();
            exr_pdf_form_field {
                struct_size: size_of::<exr_pdf_form_field>(),
                name: a.string(&x.name),
                kind: x.kind as exr_pdf_field_kind,
                flags: x.flags,
                issues: x.issues,
                max_length: x.max_length,
                values: strings(&mut a, &x.values),
                value_count: x.values.len(),
                default_values: strings(&mut a, &x.default_values),
                default_value_count: x.default_values.len(),
                options: a.slice(options),
                option_count: x.options.len(),
                widgets: a.slice(widgets),
                widget_count: x.widgets.len(),
            }
        })
        .collect();
    let p = a.slice(list);
    a.publish(p)
}
fn xfa_fields(items: Vec<PdfXfaField>) -> *mut exr_pdf_xfa_field {
    let mut a = Arena::default();
    let list = items
        .into_iter()
        .map(|x| exr_pdf_xfa_field {
            name: a.optional(x.name.as_deref()),
            path: a.optional(x.path.as_deref()),
            value: a.optional(x.value.as_deref()),
            caption: a.optional(x.caption.as_deref()),
            on_value: a.optional(x.on_value.as_deref()),
            off_value: a.optional(x.off_value.as_deref()),
            template_path: a.optional(x.template_path.as_deref()),
            page: x.page,
            max_length: x.max_length,
            bounds: x.bounds,
            flags: x.flags,
            kind: x.kind as exr_pdf_xfa_kind,
            calculation: x.calculation as exr_pdf_xfa_calculation,
        })
        .collect();
    let p = a.slice(list);
    a.publish(p)
}

const _: crate::contracts::exr_pdf_annotation_write_defaults = exr_pdf_annotation_write_defaults;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_annotation_write_defaults() -> exr_pdf_annotation_write_options {
    value(Default::default(), || {
        let x = PdfAnnotationWriteOptions::default();
        Ok(exr_pdf_annotation_write_options {
            struct_size: size_of::<exr_pdf_annotation_write_options>(),
            color: x.color,
            opacity: x.opacity,
            ..Default::default()
        })
    })
}

const _: crate::contracts::exr_pdf_form_defaults = exr_pdf_form_defaults;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_form_defaults() -> exr_pdf_form_options {
    value(Default::default(), || {
        let x = PdfFormOptions::default();
        Ok(exr_pdf_form_options {
            struct_size: size_of::<exr_pdf_form_options>(),
            max_fields: x.max_fields,
            max_widgets: x.max_widgets,
            max_depth: x.max_depth,
            max_text_bytes: x.max_text_bytes,
            ..Default::default()
        })
    })
}

const _: crate::contracts::exr_pdf_form_write_defaults = exr_pdf_form_write_defaults;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_form_write_defaults() -> exr_pdf_form_write_options {
    value(Default::default(), || {
        Ok(exr_pdf_form_write_options {
            struct_size: size_of::<exr_pdf_form_write_options>(),
            ..Default::default()
        })
    })
}

const _: crate::contracts::exr_pdf_form_free = exr_pdf_form_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_form_free(fields: *mut exr_pdf_form_field, count: usize) {
    value((), || {
        let _ = count;
        release(fields);
        Ok(())
    })
}

const _: crate::contracts::exr_pdf_xfa_layout_free = exr_pdf_xfa_layout_free;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_xfa_layout_free(fields: *mut exr_pdf_xfa_field, count: usize) {
    value((), || {
        let _ = count;
        release(fields);
        Ok(())
    })
}

const _: crate::contracts::exr_pdf_annotation_write = exr_pdf_annotation_write;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_annotation_write(
    data: *const c_void,
    size: usize,
    page: usize,
    annotation: *const exr_page_annotation,
    options: *const exr_pdf_annotation_write_options,
    out: *mut *mut c_void,
    out_size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, out_size)?;
            let x = if options.is_null() {
                exr_pdf_annotation_write_defaults()
            } else {
                versioned(options, &[size_of::<exr_pdf_annotation_write_options>()])?
            };
            let opts = PdfAnnotationWriteOptions {
                color: x.color,
                opacity: x.opacity,
            };
            let data = bytes(data, size)?;
            let result = controlled(&x.control, |c| {
                let v = input(annotation)?;
                if v.quad_count > 32768 {
                    return Err(Error::limit("Too many annotation quads"));
                }
                let entries = copy_annotations(annotation, 1).map_err(|e| {
                    if e.status == Status::Format {
                        Error::argument(e.message)
                    } else {
                        e
                    }
                })?;
                annotation_write(data, page, &entries[0], Some(&opts), c)
            })?;
            write_blob(p, n, result);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_annotation_remove = exr_pdf_annotation_remove;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_annotation_remove(
    data: *const c_void,
    size: usize,
    page: usize,
    id: *const c_char,
    control: *const exr_control,
    out: *mut *mut c_void,
    out_size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, out_size)?;
            let data = bytes(data, size)?;
            let result = controlled(control, |c| annotation_remove(data, page, string(id)?, c))?;
            write_blob(p, n, result);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_metadata_write = exr_pdf_metadata_write;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_metadata_write(
    data: *const c_void,
    size: usize,
    changes: *const exr_metadata_entry,
    count: usize,
    control: *const exr_control,
    out: *mut *mut c_void,
    out_size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, out_size)?;
            if count > 8 {
                return Err(Error::argument("Too many PDF metadata changes"));
            }
            let data = bytes(data, size)?;
            let result = controlled(control, |c| {
                let changes = slice(changes, count, 8)?
                    .iter()
                    .map(|m| {
                        Ok(PdfMetadataChange {
                            key: string(m.key)?.into(),
                            value: optional(m.value)?.map(str::to_owned),
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                metadata_write(data, &changes, c)
            })?;
            write_blob(p, n, result);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_document_forms = exr_pdf_document_forms;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_document_forms(
    document: *mut exr_fixed_document,
    options: *const exr_pdf_form_options,
    out: *mut *mut exr_pdf_form_field,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let x = if options.is_null() {
                exr_pdf_form_defaults()
            } else {
                versioned(options, &[size_of::<exr_pdf_form_options>()])?
            };
            let opts = PdfFormOptions {
                max_fields: x.max_fields,
                max_widgets: x.max_widgets,
                max_depth: x.max_depth,
                max_text_bytes: x.max_text_bytes,
            };
            let items = operation(
                document,
                &x.control,
                |d, c| pdf!(d,doc=>doc.forms(Some(&opts),c)),
            )?;
            *n = items.len();
            *p = fields(items);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_form_read = exr_pdf_form_read;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_form_read(
    data: *const c_void,
    size: usize,
    options: *const exr_pdf_form_options,
    out: *mut *mut exr_pdf_form_field,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let x = if options.is_null() {
                exr_pdf_form_defaults()
            } else {
                versioned(options, &[size_of::<exr_pdf_form_options>()])?
            };
            let opts = PdfFormOptions {
                max_fields: x.max_fields,
                max_widgets: x.max_widgets,
                max_depth: x.max_depth,
                max_text_bytes: x.max_text_bytes,
            };
            let items = controlled(&x.control, |c| {
                read_forms(bytes(data, size)?, Some(&opts), c)
            })?;
            *n = items.len();
            *p = fields(items);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_document_xfa = exr_pdf_document_xfa;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_document_xfa(
    document: *mut exr_fixed_document,
    control: *const exr_control,
    out: *mut *mut exr_metadata_entry,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let items = operation(document, control, |d, c| pdf!(d,x=>x.xfa(c)))?;
            *n = items.len();
            *p = owned_metadata(&items);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_xfa_read = exr_pdf_xfa_read;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_xfa_read(
    data: *const c_void,
    size: usize,
    control: *const exr_control,
    out: *mut *mut exr_metadata_entry,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let items = controlled(control, |c| read_xfa(bytes(data, size)?, c))?;
            *n = items.len();
            *p = owned_metadata(&items);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_document_xfa_layout = exr_pdf_document_xfa_layout;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_document_xfa_layout(
    document: *mut exr_fixed_document,
    control: *const exr_control,
    out: *mut *mut exr_pdf_xfa_field,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let items = operation(document, control, |d, c| pdf!(d,x=>x.xfa_layout(c)))?;
            *n = items.len();
            *p = xfa_fields(items);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_document_xfa_preview = exr_pdf_document_xfa_preview;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_document_xfa_preview(
    document: *mut exr_fixed_document,
    changes: *const exr_pdf_form_change,
    change_count: usize,
    control: *const exr_control,
    out: *mut *mut exr_pdf_xfa_field,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let items = operation(
                document,
                control,
                |d, c| pdf!(d,x=>x.xfa_preview(&read_changes(changes,change_count)?,c)),
            )?;
            *n = items.len();
            *p = xfa_fields(items);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_xfa_layout_read = exr_pdf_xfa_layout_read;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_xfa_layout_read(
    data: *const c_void,
    size: usize,
    control: *const exr_control,
    out: *mut *mut exr_pdf_xfa_field,
    count: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, count)?;
            let items = controlled(control, |c| xfa_layout_read(bytes(data, size)?, c))?;
            *n = items.len();
            *p = xfa_fields(items);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_form_write = exr_pdf_form_write;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_form_write(
    data: *const c_void,
    size: usize,
    changes: *const exr_pdf_form_change,
    count: usize,
    options: *const exr_pdf_form_write_options,
    out: *mut *mut c_void,
    out_size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, out_size)?;
            let o = if options.is_null() {
                exr_pdf_form_write_defaults()
            } else {
                versioned(options, &[size_of::<exr_pdf_form_write_options>()])?
            };
            let result = controlled(&o.control, |c| {
                write_forms(
                    bytes(data, size)?,
                    &read_changes(changes, count)?,
                    Some(&write_options(&o)?),
                    c,
                )
            })?;
            write_blob(p, n, result);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_form_write_ex = exr_pdf_form_write_ex;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_form_write_ex(
    data: *const c_void,
    size: usize,
    changes: *const exr_pdf_form_change,
    count: usize,
    options: *const exr_pdf_form_write_options,
    out: *mut *mut c_void,
    out_size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, out_size)?;
            let o = if options.is_null() {
                exr_pdf_form_write_defaults()
            } else {
                versioned(options, &[size_of::<exr_pdf_form_write_options>()])?
            };
            let result = controlled(&o.control, |c| {
                write_forms_extended(
                    bytes(data, size)?,
                    &read_changes(changes, count)?,
                    Some(&write_options(&o)?),
                    c,
                )
            })?;
            write_blob(p, n, result);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_form_write_calculated = exr_pdf_form_write_calculated;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_form_write_calculated(
    data: *const c_void,
    size: usize,
    changes: *const exr_pdf_form_change,
    count: usize,
    options: *const exr_pdf_form_write_options,
    out: *mut *mut c_void,
    out_size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, out_size)?;
            let o = if options.is_null() {
                exr_pdf_form_write_defaults()
            } else {
                versioned(options, &[size_of::<exr_pdf_form_write_options>()])?
            };
            let result = controlled(&o.control, |c| {
                write_forms_calculated(
                    bytes(data, size)?,
                    &read_changes(changes, count)?,
                    Some(&write_options(&o)?),
                    c,
                )
            })?;
            write_blob(p, n, result);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_xfa_write = exr_pdf_xfa_write;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_xfa_write(
    data: *const c_void,
    size: usize,
    changes: *const exr_pdf_form_change,
    count: usize,
    options: *const exr_pdf_form_write_options,
    out: *mut *mut c_void,
    out_size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, out_size)?;
            let o = if options.is_null() {
                exr_pdf_form_write_defaults()
            } else {
                versioned(options, &[size_of::<exr_pdf_form_write_options>()])?
            };
            let result = controlled(&o.control, |c| {
                write_xfa(
                    bytes(data, size)?,
                    &read_changes(changes, count)?,
                    Some(&write_options(&o)?),
                    c,
                )
            })?;
            write_blob(p, n, result);
            Ok(())
        })
    }
}

const _: crate::contracts::exr_pdf_xfa_write_calculated = exr_pdf_xfa_write_calculated;
/// # Safety
/// Follow the pointer, ownership and callback requirements in the SDK header.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exr_pdf_xfa_write_calculated(
    data: *const c_void,
    size: usize,
    changes: *const exr_pdf_form_change,
    count: usize,
    options: *const exr_pdf_form_write_options,
    out: *mut *mut c_void,
    out_size: *mut usize,
    error: *mut exr_error,
) -> exr_status {
    // SAFETY: the host supplies live inputs and disjoint writable result slots.
    unsafe {
        status(error, || {
            let (p, n) = pair(out, out_size)?;
            let o = if options.is_null() {
                exr_pdf_form_write_defaults()
            } else {
                versioned(options, &[size_of::<exr_pdf_form_write_options>()])?
            };
            let result = controlled(&o.control, |c| {
                write_xfa_calculated(
                    bytes(data, size)?,
                    &read_changes(changes, count)?,
                    Some(&write_options(&o)?),
                    c,
                )
            })?;
            write_blob(p, n, result);
            Ok(())
        })
    }
}
