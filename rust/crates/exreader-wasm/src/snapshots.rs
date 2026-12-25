// SPDX-License-Identifier: MIT
//! Public JavaScript snapshot shapes. The ABI carries UTF-8 JSON strings for
//! structured records and typed byte arrays for bitmaps and PDF revisions.
use super::{Document, changes};
use exreader_core::{
    error::{Error, Result},
    fixed::{FixedText, McidRef, NavigationItem, PageAnnotation, TextRegion},
    text::MetadataEntry,
    viewport::Viewport,
};
use exreader_pdf::{
    PDF_XFA_APPROXIMATE, PDF_XFA_HIDDEN, PDF_XFA_MULTILINE, PDF_XFA_READ_ONLY, PDF_XFA_REQUIRED,
    PDF_XFA_WIDGET, PdfChainState, PdfFormField, PdfRevocationState, PdfSignatureReport,
    PdfSignatureState, PdfXfaField,
};
use serde_json::{Value, json};
use std::fmt::Write as _;

fn map_props(entries: &[MetadataEntry]) -> Value {
    Value::Object(
        entries
            .iter()
            .map(|prop| (prop.key.clone(), Value::String(prop.value.clone())))
            .collect(),
    )
}
fn annotation(item: &PageAnnotation) -> Value {
    let properties = map_props(&item.properties);
    let author = properties["http://purl.org/dc/terms/creator"]
        .as_str()
        .unwrap_or_default();
    let contents = properties["http://purl.org/dc/terms/description"]
        .as_str()
        .unwrap_or_default();
    json!({"id":item.id,"kind":item.kind,"bounds":item.bounds,"quads":item.quads,
        "properties":properties,"page":item.link_page(),"uri":item.link_uri(),"author":author,"contents":contents})
}
fn text_layer(text: &FixedText, flags: u32) -> Result<Value> {
    let raw = text.as_str();
    let span = |s: &TextRegion| json!({"start":s.start,"end":s.end,"text":raw.get(s.start..s.end).unwrap_or_default(),"quad":s.quad,"flags":s.flags});
    let words = text.words();
    let order = text.reading_order(flags)?;
    Ok(json!({
        "text":raw,
        "spans":text.regions().iter().map(span).collect::<Vec<_>>(),
        "words":words.iter().map(span).collect::<Vec<_>>(),
        "readingOrder":order.iter().map(|entry|json!({"word":entry.word,"line":entry.line,"column":entry.column})).collect::<Vec<_>>(),
        "mcids":text.mcids().iter().map(|r|json!({"mcid":r.mcid,"stream":r.stream,"start":r.start,"end":r.end,"text":raw.get(r.start..r.end).unwrap_or_default()})).collect::<Vec<_>>(),
    }))
}
fn navigation(entries: &[NavigationItem], refs: &[McidRef], tagged: bool) -> Value {
    let mut local = vec![None; entries.len()];
    let mut result = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        if entry.tagged != tagged {
            continue;
        }
        let parent = entry.parent.and_then(|p| local.get(p).copied().flatten());
        local[i] = Some(result.len());
        let mut value = json!({"title":entry.title,"role":entry.role,"alt":entry.alt,"page":entry.page,"parent":parent,"tagged":tagged});
        if tagged {
            value["mcids"] = Value::Array(vec![]);
        }
        result.push(value);
    }
    for r in refs {
        if let Some(Some(index)) = local.get(r.item)
            && let Some(values) = result[*index]["mcids"].as_array_mut()
        {
            values.push(json!({"mcid":r.mcid,"page":r.page,"stream":r.stream}));
        }
    }
    Value::Array(result)
}
fn form(field: &PdfFormField, page: usize) -> Option<Value> {
    let widgets: Vec<_> = field
        .widgets
        .iter()
        .filter(|w| w.page == Some(page))
        .map(|w| json!({"bounds":w.bounds,"onState":w.on_state}))
        .collect();
    if widgets.is_empty() {
        return None;
    }
    let options: Vec<_> = field
        .options
        .iter()
        .map(|option| json!({"value":option.value,"label":option.label}))
        .collect();
    Some(
        json!({"name":field.name,"kind":field.kind as u32,"flags":field.flags,
        "issues":field.issues,"maxLength":field.max_length,"values":field.values,
        "readOnly":field.flags&1!=0,"required":field.flags&2!=0,"widgets":widgets,"options":options}),
    )
}
fn xfa(field: &PdfXfaField) -> Value {
    let has = |flag| field.flags & flag != 0;
    json!({
        "name":field.name.as_deref().unwrap_or_default(),
        "templatePath":field.template_path.as_deref().unwrap_or_default(),
        "path":field.path,"fromWidget":has(PDF_XFA_WIDGET),"value":field.value.as_deref().unwrap_or_default(),
        "caption":field.caption,"onValue":field.on_value,"offValue":field.off_value,
        "kind":format!("{:?}",field.kind).to_ascii_lowercase(),
        "calculation":format!("{:?}",field.calculation).to_ascii_lowercase(),
        "page":field.page,"bounds":field.bounds,"maxLength":field.max_length,
        "required":has(PDF_XFA_REQUIRED),"readOnly":has(PDF_XFA_READ_ONLY),
        "hidden":has(PDF_XFA_HIDDEN),"approximate":has(PDF_XFA_APPROXIMATE),
        "multiline":has(PDF_XFA_MULTILINE),
    })
}
pub(super) fn signature(report: &PdfSignatureReport, policy: bool) -> Value {
    let check = &report.integrity;
    let status = match check.state {
        PdfSignatureState::Unsigned => "unsigned",
        PdfSignatureState::BadCoverage => "incomplete-coverage",
        PdfSignatureState::Unsupported => "unsupported",
        PdfSignatureState::Malformed => "malformed",
        PdfSignatureState::DigestMismatch => "digest-mismatch",
        PdfSignatureState::Invalid => "invalid-signature",
        PdfSignatureState::Valid => "valid",
    };
    let fingerprint = check.has_certificate.then(|| {
        let mut out = String::with_capacity(64);
        for byte in check.certificate_sha256 {
            let _ = write!(out, "{byte:02x}");
        }
        out
    });
    let padding = (check.rsa_bits != 0).then_some(if check.pss { "PSS" } else { "PKCS1-v1_5" });
    let mut value = json!({"status":status,"digestBits":check.digest_bits,"rsaBits":check.rsa_bits,
        "certificateSha256":fingerprint,"padding":padding,"integrityValid":check.state==PdfSignatureState::Valid,
        "chainChecked":policy&&report.chain!=PdfChainState::Unchecked});
    if report.ec_bits > 0 {
        value["ecBits"] = report.ec_bits.into();
    }
    if let Some(time) = &report.timestamp_utc {
        value["timestampUtc"] = time.clone().into();
        value["imprintBits"] = report.imprint_bits.into();
    }
    if policy {
        value["chainLength"] = report.chain_length.into();
        value["chainStatus"] = match report.chain {
            PdfChainState::Unchecked => "unchecked",
            PdfChainState::Valid => "valid",
            PdfChainState::Untrusted => "untrusted",
            PdfChainState::Expired => "expired",
            PdfChainState::Future => "not-yet-valid",
            PdfChainState::Usage => "wrong-usage",
            PdfChainState::Invalid => "invalid",
        }
        .into();
        value["revocationStatus"] = match report.revocation {
            PdfRevocationState::Unchecked => "unchecked",
            PdfRevocationState::Unknown => "unknown",
            PdfRevocationState::Clear => "clear",
            PdfRevocationState::Revoked => "revoked",
        }
        .into();
    }
    value
}

pub(super) fn inspect(
    document: &Document,
    operation: &str,
    index: usize,
    flags: u32,
    payload: &str,
) -> Result<Value> {
    let pdf = document.fixed();
    macro_rules! call {
        ($op:ident($($arg:expr),*))=>{
            match document{
                Document::Memory(doc)=>doc.$op($($arg),*),
                Document::Stream(doc)=>doc.$op($($arg),*),
            }
        };
    }
    if index >= pdf.page_count() {
        return Err(Error::argument("Invalid PDF page index"));
    }
    match operation {
        "pageInfo" => {
            let page = pdf.page_at(index)?;
            let viewport = Viewport::new(&page.geometry, 1.)?;
            Ok(json!({
                "width": viewport.width,
                "height": viewport.height,
                "rotation": page.geometry.rotation,
                "label": page.label,
                "matrix": viewport.matrix,
                "bounds": page.geometry.bounds,
            }))
        }
        "textLayer" => text_layer(&pdf.load_text(index, None)?, flags),
        "annotations" => {
            let entries = pdf.load_annotations(index, None)?;
            Ok(Value::Array(entries.iter().map(annotation).collect()))
        }
        "metadata" => Ok(map_props(&pdf.load_metadata(None)?)),
        "outline" => Ok(navigation(&call!(outlines(None))?, &[], false)),
        "structure" => {
            let (items, refs) = call!(navigation(None))?;
            Ok(navigation(&items, &refs, true))
        }
        "formFields" => {
            let fields = call!(forms(None, None))?;
            Ok(Value::Array(
                fields.iter().filter_map(|f| form(f, index)).collect(),
            ))
        }
        "xfaFields" => {
            let items = call!(xfa(None))?;
            Ok(Value::Array(
                items
                    .iter()
                    .map(|s| json!({"path":s.key, "value":s.value}))
                    .collect(),
            ))
        }
        "xfaLayout" => Ok(Value::Array(
            call!(xfa_layout(None))?.iter().map(xfa).collect(),
        )),
        "previewXfaFields" => {
            let edits = changes(payload)?;
            let fields = call!(xfa_preview(&edits, None))?;
            Ok(Value::Array(fields.iter().map(xfa).collect()))
        }
        "ocgs" => {
            let mut layers = Vec::new();
            for item in call!(ocgs(None))? {
                let visible = if item.object_number == 0 {
                    item.visible
                } else {
                    call!(layer_visibility(item.object_number))?
                };
                layers.push(json!({
                    "objectNumber": item.object_number, "parent": item.parent,
                    "intent": item.intent, "name": item.name,
                    "defaultVisible": item.visible, "visible": visible, "locked": item.locked,
                }));
            }
            Ok(Value::Array(layers))
        }
        "signatures" => {
            let entries = call!(signatures(None))?;
            let mut signatures = Vec::with_capacity(entries.len());
            for s in &entries {
                signatures.push(json!({
                    "fieldName": s.field_name, "filter": s.filter, "subFilter": s.sub_filter,
                    "signerName": s.signer_name, "reason": s.reason, "location": s.location,
                    "signingTime": s.signing_time, "page": s.page, "bounds": s.bounds,
                    "byteRange": s.byte_range, "contentsSize": s.contents_size,
                    "hasValue": s.has_value, "coversDocument": s.covers_document,
                }));
            }
            Ok(Value::Array(signatures))
        }
        _ => Err(Error::argument("Unknown PDF snapshot operation")),
    }
}
