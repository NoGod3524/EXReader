// SPDX-License-Identifier: MIT

//! PDF signature field discovery, structural ByteRange validation, detached CMS
//! integrity checks and local X.509 trust/revocation policy.

use exreader_core::error::{Control, Error, Result, Stage, check_cancelled, poll_control};

use crate::edit::{EditDocument, PdfValue};

const MAX_ENTRIES: usize = 4_096;
const MAX_DEPTH: usize = 64;
const MAX_TEXT: usize = 8 * 1024 * 1024;
const MAX_SIGNATURE_BYTES: usize = 4 * 1024 * 1024;
const MAX_TRUST_BYTES: usize = 4 * 1024 * 1024;
const MAX_BUNDLE_CERTS: usize = 32;

/// One terminal AcroForm signature field (signed or unsigned).
#[derive(Debug, Clone, PartialEq)]
pub struct PdfSignatureInfo {
    /// Dot-separated qualified field name.
    pub field_name: String,
    /// Signature dictionary `/Filter` name.
    pub filter: Option<String>,
    /// Signature dictionary `/SubFilter` name.
    pub sub_filter: Option<String>,
    /// `/Name` signer name.
    pub signer_name: Option<String>,
    /// `/Reason` signing reason.
    pub reason: Option<String>,
    /// `/Location` signing location.
    pub location: Option<String>,
    /// `/M` signing time in PDF date syntax.
    pub signing_time: Option<String>,
    /// Zero-based widget page, or `None` if invisible or unmatched.
    pub page: Option<usize>,
    /// Widget `/Rect` in PDF coordinates, otherwise zeros.
    pub bounds: [f64; 4],
    /// Two offset/length pairs covering the input except `/Contents`.
    pub byte_range: [u64; 4],
    /// Decoded `/Contents` bytes including padding.
    pub contents_size: usize,
    /// Whether a `/V` dictionary is present.
    pub has_value: bool,
    /// Whether the ByteRange covers this input except the exact `/Contents` string.
    pub covers_document: bool,
}

/// Cryptographic integrity state (`exr_pdf_signature_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PdfSignatureState {
    /// Signature field is unsigned.
    #[default]
    Unsigned,
    /// ByteRange does not cover the current input except `/Contents`.
    BadCoverage,
    /// Signature algorithm or CMS feature is unsupported.
    Unsupported,
    /// CMS or token structure is malformed.
    Malformed,
    /// Digest does not match the covered bytes.
    DigestMismatch,
    /// Signature, certificate binding or key verification failed.
    Invalid,
    /// Signature and coverage are cryptographically valid.
    Valid,
}

/// Integrity check result (`exr_pdf_signature_check`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfSignatureCheck {
    /// Integrity state.
    pub state: PdfSignatureState,
    /// Digest output size in bits, or `0` if unknown.
    pub digest_bits: u32,
    /// RSA modulus size in bits, or `0` for EC/unsupported.
    pub rsa_bits: u32,
    /// SHA-256 fingerprint of the signer certificate DER.
    pub certificate_sha256: [u8; 32],
    /// Whether a signer certificate was selected.
    pub has_certificate: bool,
    /// Whether RSA-PSS was used.
    pub pss: bool,
}

impl Default for PdfSignatureCheck {
    fn default() -> Self {
        Self {
            state: PdfSignatureState::Unsigned,
            digest_bits: 0,
            rsa_bits: 0,
            certificate_sha256: [0; 32],
            has_certificate: false,
            pss: false,
        }
    }
}

/// Local X.509 certificate policy (`exr_pdf_trust_options`).
#[derive(Debug, Clone, Default)]
pub struct PdfTrustOptions {
    /// Concatenated DER trust anchor certificates (host-selected).
    pub anchors: Vec<u8>,
    /// Concatenated DER CRLs.
    pub crls: Vec<u8>,
    /// Verification instant as `YYYYMMDDHHMMSSZ`.
    pub time_utc: String,
}

/// Certificate chain status (`exr_pdf_chain_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PdfChainState {
    /// Chain was not evaluated.
    #[default]
    Unchecked,
    /// Chain terminates in a host trust anchor and satisfies constraints.
    Valid,
    /// Chain does not terminate in a trust anchor.
    Untrusted,
    /// A certificate is expired at the verification instant.
    Expired,
    /// A certificate is not yet valid at the verification instant.
    Future,
    /// Key usage or extended key usage constraints failed.
    Usage,
    /// Chain signatures or constraints are invalid.
    Invalid,
}

/// CRL revocation status (`exr_pdf_revocation_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PdfRevocationState {
    /// Revocation was not evaluated.
    #[default]
    Unchecked,
    /// Chain is valid but complete fresh CRLs were not supplied.
    Unknown,
    /// No path certificate is revoked and complete fresh CRLs cover the path.
    Clear,
    /// A path certificate appears revoked.
    Revoked,
}

/// Combined integrity, chain and revocation report.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PdfSignatureReport {
    /// Detached CMS integrity result.
    pub integrity: PdfSignatureCheck,
    /// Elliptic-curve key size in bits, or `0` for RSA.
    pub ec_bits: u32,
    /// RFC 3161 message imprint digest size in bits, or `0`.
    pub imprint_bits: u32,
    /// Number of certificates in the evaluated path.
    pub chain_length: u32,
    /// Certificate chain state.
    pub chain: PdfChainState,
    /// CRL revocation state.
    pub revocation: PdfRevocationState,
    /// Present only for an integrity-verified RFC 3161 timestamp token.
    pub timestamp_utc: Option<String>,
}

/// Read terminal signature fields from raw unencrypted PDF bytes.
pub fn read_signatures(
    data: &[u8],
    control: Option<&Control<'_>>,
) -> Result<Vec<PdfSignatureInfo>> {
    check_cancelled(control)?;
    let mut doc = EditDocument::open_unencrypted(data)?;
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    read_signatures_impl(&mut doc, data, control)
}

pub(crate) fn read_signatures_bytes(
    data: &[u8],
    control: Option<&Control<'_>>,
) -> Result<Vec<PdfSignatureInfo>> {
    check_cancelled(control)?;
    let mut doc = EditDocument::open(data)?;
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    read_signatures_impl(&mut doc, data, control)
}

struct SigReader<'a, 'b> {
    doc: &'b mut EditDocument<'a>,
    data: &'b [u8],
    control: Option<&'b Control<'b>>,
    nodes: usize,
    bytes: usize,
    items: Vec<PdfSignatureInfo>,
    page_map: std::collections::HashMap<u32, usize>,
    page_indexed: bool,
    path: Vec<u32>,
    contents_span: Option<(usize, usize)>,
    selected_contents: usize,
    contents_bytes: Vec<Option<Vec<u8>>>,
}

type SignatureSnapshot = (Vec<PdfSignatureInfo>, Vec<Option<Vec<u8>>>);

impl SigReader<'_, '_> {
    fn charge(&mut self, amount: usize) -> Result<()> {
        if amount > MAX_TEXT.saturating_sub(self.bytes) {
            return Err(Error::limit("PDF snapshot text budget"));
        }
        self.bytes += amount;
        if self.nodes.is_multiple_of(128) {
            check_cancelled(self.control)?;
        }
        Ok(())
    }

    fn read_string(&mut self, raw: Option<&PdfValue>) -> Result<Option<String>> {
        let Some(raw) = raw.cloned() else {
            return Ok(None);
        };
        let resolved = self.doc.resolve(&raw)?;
        if resolved.is_null() {
            return Ok(None);
        }
        let text = resolved.decode_text_string()?;
        if text.len() > 65_536 {
            return Err(Error::limit("PDF snapshot name exceeds 64 KiB"));
        }
        self.charge(text.len() + 1)?;
        Ok(Some(text))
    }

    fn read_name(&mut self, raw: Option<&PdfValue>) -> Result<Option<String>> {
        let Some(raw) = raw.cloned() else {
            return Ok(None);
        };
        let resolved = self.doc.resolve(&raw)?;
        if resolved.is_null() {
            return Ok(None);
        }
        let Some(name) = resolved.as_name() else {
            return Ok(None);
        };
        if name.len() > 65_536 {
            return Err(Error::limit("PDF snapshot name exceeds 64 KiB"));
        }
        let text = std::str::from_utf8(name)
            .map_err(|_| Error::encoding("PDF snapshot name is not UTF-8"))?;
        if text.contains('\0') {
            return Err(Error::encoding("PDF snapshot name is not UTF-8"));
        }
        self.charge(name.len() + 1)?;
        Ok(Some(text.to_owned()))
    }

    fn index_pages(&mut self) -> Result<()> {
        if self.page_indexed {
            return Ok(());
        }
        self.page_indexed = true;
        let pages = self.doc.pages()?;
        let mut annotation_count = 0usize;
        for (page_index, page) in pages.iter().enumerate() {
            self.page_map.entry(page.id).or_insert(page_index);
            let annots = self.doc.page_annotations_raw(page)?;
            for raw in annots {
                annotation_count += 1;
                if annotation_count > 65_536 {
                    return Err(Error::limit("PDF signature annotation limit"));
                }
                let resolved = self.doc.resolve(&raw)?;
                if let Some((id, _)) = EditDocument::reference_id(&raw)
                    .or_else(|| EditDocument::reference_id(&resolved))
                {
                    self.page_map.entry(id).or_insert(page_index);
                }
            }
        }
        Ok(())
    }

    fn check_widget(
        &mut self,
        item: &mut PdfSignatureInfo,
        raw: &PdfValue,
        first_widget: bool,
    ) -> Result<bool> {
        let resolved = self.doc.resolve(raw)?;
        let Some(dict) = resolved.as_dict() else {
            return Ok(false);
        };
        let dict = dict.clone();
        let bounds = self.read_rectangle(dict.get(b"Rect"))?;
        let hidden = match dict.get(b"F").and_then(PdfValue::as_int) {
            Some(flags) => flags & (1 | 2 | 32) != 0,
            None => false,
        } || bounds.is_some_and(|rect| {
            rect[0].to_bits() == rect[2].to_bits() || rect[1].to_bits() == rect[3].to_bits()
        });
        if first_widget && let Some(rect) = bounds {
            item.bounds = rect;
        }
        if hidden {
            return Ok(false);
        }
        self.index_pages()?;
        let identity = EditDocument::reference_id(raw)
            .or_else(|| EditDocument::reference_id(&resolved))
            .map(|(id, _)| id);
        let mut page = identity.and_then(|id| self.page_map.get(&id).copied());
        if page.is_none()
            && let Some(page_raw) = dict.get(b"P").cloned()
        {
            let resolved_page = self.doc.resolve(&page_raw)?;
            if let Some(page_id) = EditDocument::reference_id(&page_raw)
                .or_else(|| EditDocument::reference_id(&resolved_page))
                .map(|(id, _)| id)
            {
                let is_page = resolved_page
                    .as_dict()
                    .and_then(|dict| dict.get(b"Type"))
                    .and_then(PdfValue::as_name)
                    == Some(b"Page".as_slice());
                if is_page {
                    page = self.page_map.get(&page_id).copied();
                }
            }
        }
        let Some(page) = page else {
            return Ok(false);
        };
        item.page = Some(page);
        if let Some(rect) = bounds {
            item.bounds = rect;
        }
        Ok(true)
    }

    fn read_rectangle(&mut self, raw: Option<&PdfValue>) -> Result<Option<[f64; 4]>> {
        let Some(raw) = raw.cloned() else {
            return Ok(None);
        };
        let resolved = self.doc.resolve(&raw)?;
        let Some(items) = resolved.as_array() else {
            return Ok(None);
        };
        if items.len() != 4 {
            return Ok(None);
        }
        let mut bounds = [0.0f64; 4];
        for (slot, item) in bounds.iter_mut().zip(items) {
            let value = self.doc.resolve(item)?;
            let Some(number) = value.as_number() else {
                return Ok(None);
            };
            *slot = number;
        }
        Ok(Some(bounds))
    }

    fn populate_value(&mut self, item: &mut PdfSignatureInfo, raw_value: &PdfValue) -> Result<()> {
        let resolved = self.doc.resolve(raw_value)?;
        let Some(dict) = resolved.as_dict() else {
            return Ok(());
        };
        let dict = dict.clone();
        item.has_value = true;
        item.filter = self.read_name(dict.get(b"Filter"))?;
        item.sub_filter = self.read_name(dict.get(b"SubFilter"))?;
        item.signer_name = self.read_string(dict.get(b"Name"))?;
        item.reason = self.read_string(dict.get(b"Reason"))?;
        item.location = self.read_string(dict.get(b"Location"))?;
        item.signing_time = self.read_string(dict.get(b"M"))?;
        if let Some(contents_raw) = dict.get(b"Contents").cloned() {
            let contents = self.doc.resolve(&contents_raw)?;
            if let Some(bytes) = contents.as_string_bytes() {
                item.contents_size = bytes.len();
                if self.selected_contents == self.items.len().saturating_sub(1) {
                    self.contents_span = contents.span.map(|span| (span.start, span.end));
                    if self.selected_contents < self.contents_bytes.len() {
                        self.contents_bytes[self.selected_contents] = Some(bytes.to_vec());
                    }
                }
            }
        }
        if let Some(range_raw) = dict.get(b"ByteRange").cloned() {
            let range = self.doc.resolve(&range_raw)?;
            if let Some(values) = range.as_array()
                && values.len() == 4
            {
                let mut range_values = [0u64; 4];
                let mut valid = true;
                for (slot, value) in range_values.iter_mut().zip(values) {
                    let resolved_value = self.doc.resolve(value)?;
                    match resolved_value.as_int() {
                        Some(number) if number >= 0 => *slot = number as u64,
                        _ => {
                            valid = false;
                            break;
                        }
                    }
                }
                if valid {
                    item.byte_range = range_values;
                    let b = range_values;
                    let span = if self.selected_contents == self.items.len().saturating_sub(1) {
                        self.contents_span
                    } else {
                        None
                    };
                    let len = self.data.len() as u64;
                    item.covers_document = item.contents_size > 0
                        && b[0] == 0
                        && b[1] < b[2]
                        && b[2] <= len
                        && b[3] == len.saturating_sub(b[2])
                        && span == Some((b[1] as usize, b[2] as usize))
                        && single_string(self.data, b[1] as usize, b[2] as usize);
                }
            }
        }
        Ok(())
    }
}

impl SigReader<'_, '_> {
    #[allow(clippy::if_not_else)]
    fn collect_field_with_names(
        &mut self,
        raw: &PdfValue,
        depth: usize,
        names: &mut Vec<String>,
        inherited_ft: Option<PdfValue>,
        inherited_v: Option<PdfValue>,
        owner: usize,
    ) -> Result<()> {
        if depth >= MAX_DEPTH {
            return Err(Error::limit("PDF signature field limit"));
        }
        self.nodes += 1;
        if self.nodes > MAX_ENTRIES {
            return Err(Error::limit("PDF signature field limit"));
        }
        let resolved = self.doc.resolve(raw)?;
        let Some(dict) = resolved.as_dict().cloned() else {
            return Ok(());
        };
        let identity = EditDocument::reference_id(raw)
            .or_else(|| EditDocument::reference_id(&resolved))
            .map(|(id, _)| id);
        if let Some(id) = identity {
            if self.path.contains(&id) {
                return Err(Error::limit("PDF signature field limit"));
            }
            self.path.push(id);
        } else {
            self.path.push(0);
        }
        let local_name = self.read_string(dict.get(b"T"))?;
        names.push(local_name.unwrap_or_default());
        let ft = dict.get(b"FT").cloned().or(inherited_ft);
        let v = dict.get(b"V").cloned().or(inherited_v);
        let source = if dict.contains(b"V") { depth } else { owner };
        let kids_raw = dict.get(b"Kids").cloned();
        let kids = match kids_raw {
            Some(raw) => {
                let resolved = self.doc.resolve(&raw)?;
                if let Some(items) = resolved.as_array() {
                    if self.nodes + items.len() >= MAX_ENTRIES {
                        return Err(Error::limit("PDF signature child limit"));
                    }
                    items.to_vec()
                } else {
                    Vec::new()
                }
            }
            None => Vec::new(),
        };
        let mut child_fields = Vec::new();
        let mut widget_ids = Vec::new();
        for kid in &kids {
            let resolved_kid = self.doc.resolve(kid)?;
            let Some(kid_dict) = resolved_kid.as_dict() else {
                return Err(Error::limit("PDF signature child limit"));
            };
            let widget_only = kid_dict.get(b"Subtype").and_then(PdfValue::as_name)
                == Some(b"Widget".as_slice())
                && !kid_dict.contains(b"T")
                && !kid_dict.contains(b"FT")
                && !kid_dict.contains(b"Kids");
            if widget_only {
                widget_ids.push(kid.clone());
            } else {
                child_fields.push(kid.clone());
            }
        }
        if !child_fields.is_empty() {
            for child in &child_fields {
                self.collect_field_with_names(
                    child,
                    depth + 1,
                    names,
                    ft.clone(),
                    v.clone(),
                    source,
                )?;
            }
        } else {
            let resolved_ft = match &ft {
                Some(raw) => Some(self.doc.resolve(raw)?),
                None => None,
            };
            let is_sig =
                resolved_ft.as_ref().and_then(PdfValue::as_name) == Some(b"Sig".as_slice());
            if is_sig {
                let field_name = names
                    .iter()
                    .filter(|part| !part.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(".");
                self.items.push(PdfSignatureInfo {
                    field_name,
                    filter: None,
                    sub_filter: None,
                    signer_name: None,
                    reason: None,
                    location: None,
                    signing_time: None,
                    page: None,
                    bounds: [0.0; 4],
                    byte_range: [0; 4],
                    contents_size: 0,
                    has_value: false,
                    covers_document: false,
                });
                self.contents_bytes.push(None);
                let index = self.items.len() - 1;
                self.selected_contents = index;
                self.contents_span = None;
                if let Some(v) = &v {
                    let mut item = self.items[index].clone();
                    self.populate_value(&mut item, v)?;
                    self.items[index] = item;
                }
                let has_widget_kids = !widget_ids.is_empty();
                if has_widget_kids {
                    let mut item = self.items[index].clone();
                    for (widget_index, widget) in widget_ids.iter().enumerate() {
                        if self.check_widget(&mut item, widget, widget_index == 0)? {
                            break;
                        }
                    }
                    self.items[index] = item;
                } else if dict.get(b"Subtype").and_then(PdfValue::as_name)
                    == Some(b"Widget".as_slice())
                    || dict.contains(b"Rect")
                    || dict.contains(b"P")
                {
                    let mut item = self.items[index].clone();
                    let _ = self.check_widget(&mut item, raw, true)?;
                    self.items[index] = item;
                }
            }
        }
        names.pop();
        self.path.pop();
        Ok(())
    }
}

fn single_string(data: &[u8], start: usize, end: usize) -> bool {
    if end > data.len() || end <= start + 1 {
        return false;
    }
    let bytes = &data[start..end];
    if bytes[0] == b'<' {
        if bytes[bytes.len() - 1] != b'>' {
            return false;
        }
        for &byte in &bytes[1..bytes.len() - 1] {
            if byte == 0 || matches!(byte, 9 | 10 | 12 | 13 | 32) || byte.is_ascii_hexdigit() {
                continue;
            }
            return false;
        }
        true
    } else if bytes[0] == b'(' {
        let mut depth = 1i32;
        let mut index = 1usize;
        while index < bytes.len() {
            let byte = bytes[index];
            if byte == b'\\' {
                index += 2;
                continue;
            }
            if byte == b'(' {
                depth += 1;
                if depth > 128 {
                    return false;
                }
            } else if byte == b')' {
                depth -= 1;
                if depth == 0 {
                    return index == bytes.len() - 1;
                }
            }
            index += 1;
        }
        false
    } else {
        false
    }
}

fn read_signatures_impl(
    doc: &mut EditDocument<'_>,
    data: &[u8],
    control: Option<&Control<'_>>,
) -> Result<Vec<PdfSignatureInfo>> {
    Ok(read_signatures_full(doc, data, control)?.0)
}

fn read_signatures_full(
    doc: &mut EditDocument<'_>,
    data: &[u8],
    control: Option<&Control<'_>>,
) -> Result<SignatureSnapshot> {
    let catalog = doc.catalog()?;
    let catalog_dict = catalog
        .as_dict()
        .ok_or_else(|| Error::format("PDF catalog is not a dictionary"))?
        .clone();
    let Some(form_raw) = catalog_dict.get(b"AcroForm").cloned() else {
        return Ok((Vec::new(), Vec::new()));
    };
    let form_value = doc.resolve(&form_raw)?;
    if form_value.is_null() {
        return Ok((Vec::new(), Vec::new()));
    }
    let form = form_value
        .as_dict()
        .ok_or_else(|| Error::format("PDF AcroForm is not a dictionary"))?
        .clone();
    let Some(fields_raw) = form.get(b"Fields").cloned() else {
        return Ok((Vec::new(), Vec::new()));
    };
    let fields_value = doc.resolve(&fields_raw)?;
    let fields = match fields_value.as_array() {
        Some(items) => items.to_vec(),
        None => return Err(Error::format("PDF AcroForm Fields is not an array")),
    };
    let mut reader = SigReader {
        doc,
        data,
        control,
        nodes: 0,
        bytes: 0,
        items: Vec::new(),
        page_map: std::collections::HashMap::new(),
        page_indexed: false,
        path: Vec::new(),
        contents_span: None,
        selected_contents: 0,
        contents_bytes: Vec::new(),
    };
    for field in &fields {
        let mut names = Vec::new();
        reader.collect_field_with_names(field, 0, &mut names, None, None, 0)?;
    }
    let items = reader.items;
    let contents = reader.contents_bytes;
    Ok((items, contents))
}

/// Verify the detached CMS signature of signature field `index` (integrity only).
pub fn verify_signature(
    data: &[u8],
    index: usize,
    control: Option<&Control<'_>>,
) -> Result<PdfSignatureCheck> {
    Ok(verify_signature_with_policy(data, index, None, control)?.integrity)
}

/// Verify signature `index` and optionally evaluate a local X.509 policy.
pub fn verify_signature_with_policy(
    data: &[u8],
    index: usize,
    policy: Option<&PdfTrustOptions>,
    control: Option<&Control<'_>>,
) -> Result<PdfSignatureReport> {
    verify_signature_bytes(data, index, policy, control, true)
}

pub(crate) fn verify_signature_document_bytes(
    data: &[u8],
    index: usize,
    policy: Option<&PdfTrustOptions>,
    control: Option<&Control<'_>>,
) -> Result<PdfSignatureReport> {
    verify_signature_bytes(data, index, policy, control, false)
}

fn verify_signature_bytes(
    data: &[u8],
    index: usize,
    policy: Option<&PdfTrustOptions>,
    control: Option<&Control<'_>>,
    raw_unencrypted: bool,
) -> Result<PdfSignatureReport> {
    check_cancelled(control)?;
    validate_trust_options(policy)?;
    #[cfg(feature = "crypto")]
    let policy = policy
        .map(|policy| crypto_impl::prepare_policy(policy, control))
        .transpose()?;
    let mut doc = if raw_unencrypted {
        EditDocument::open_unencrypted(data)?
    } else {
        EditDocument::open(data)?
    };
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    let (items, contents) = read_signatures_full(&mut doc, data, control)?;
    if index >= items.len() {
        return Err(Error::argument("Unknown PDF signature index"));
    }
    let item = &items[index];
    let mut report = PdfSignatureReport::default();
    if !item.has_value {
        report.integrity.state = PdfSignatureState::Unsigned;
        return Ok(report);
    }
    if !item.covers_document {
        report.integrity.state = PdfSignatureState::BadCoverage;
        return Ok(report);
    }
    if item.contents_size > MAX_SIGNATURE_BYTES {
        return Err(Error::limit("PDF signature exceeds 4 MiB"));
    }
    let Some(contents_bytes) = contents.get(index).and_then(Option::as_ref) else {
        report.integrity.state = PdfSignatureState::BadCoverage;
        return Ok(report);
    };
    let b = item.byte_range;
    let len = data.len() as u64;
    if b[0] != 0 || b[1] >= b[2] || b[2] > len || b[3] != len - b[2] {
        report.integrity.state = PdfSignatureState::BadCoverage;
        return Ok(report);
    }
    let left = &data[..b[1] as usize];
    let right = &data[b[2] as usize..];
    let sub_filter = item.sub_filter.as_deref().unwrap_or("");
    let cades = sub_filter == "ETSI.CAdES.detached";
    let tsa = sub_filter == "ETSI.RFC3161";
    if !matches!(
        sub_filter,
        "adbe.pkcs7.detached" | "ETSI.CAdES.detached" | "ETSI.RFC3161"
    ) {
        report.integrity.state = PdfSignatureState::Unsupported;
        return Ok(report);
    }
    #[cfg(feature = "crypto")]
    {
        check_cancelled(control)?;
        verify_crypto(
            contents_bytes,
            [left, right],
            cades,
            tsa,
            policy,
            &mut report,
            control,
        )?;
        check_cancelled(control)?;
    }
    #[cfg(not(feature = "crypto"))]
    {
        let _ = (contents_bytes, left, right, cades, tsa, policy);
        report.integrity.state = PdfSignatureState::Unsupported;
    }
    Ok(report)
}

fn validate_trust_options(policy: Option<&PdfTrustOptions>) -> Result<()> {
    let Some(policy) = policy else {
        return Ok(());
    };
    if policy.anchors.is_empty()
        || policy.anchors.len() > MAX_TRUST_BYTES
        || policy.crls.len() > MAX_TRUST_BYTES
        || policy.time_utc.len() != 15
        || !valid_utc_time(policy.time_utc.as_bytes(), true)
    {
        return Err(Error::argument(
            "Expected DER trust anchors and verification time YYYYMMDDHHMMSSZ",
        ));
    }
    Ok(())
}

fn valid_utc_time(bytes: &[u8], exact15: bool) -> bool {
    let size = bytes.len();
    if exact15 {
        if size != 15 || bytes[14] != b'Z' {
            return false;
        }
    } else if !(15..=31).contains(&size)
        || bytes[size - 1] != b'Z'
        || (size > 15 && (bytes[14] != b'.' || size == 16 || bytes[size - 2] == b'0'))
    {
        return false;
    }
    for &byte in &bytes[..14] {
        if !byte.is_ascii_digit() {
            return false;
        }
    }
    if size > 15 && bytes[15..size - 1].iter().any(|b| !b.is_ascii_digit()) {
        return false;
    }
    let number = |slice: &[u8]| -> u32 {
        slice
            .iter()
            .fold(0u32, |acc, b| acc * 10 + u32::from(b - b'0'))
    };
    let year = number(&bytes[..4]);
    let month = number(&bytes[4..6]);
    let day = number(&bytes[6..8]);
    let hour = number(&bytes[8..10]);
    let minute = number(&bytes[10..12]);
    let second = number(&bytes[12..14]);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [0u32, 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    year > 0
        && (1..=12).contains(&month)
        && day >= 1
        && day <= days[month as usize] + u32::from(month == 2 && leap)
        && hour < 24
        && minute < 60
        && second < 60
}

fn utc_seconds(bytes: &[u8]) -> Option<u64> {
    if bytes.len() < 14 || !bytes[..14].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let number = |slice: &[u8]| -> i64 {
        slice
            .iter()
            .fold(0i64, |acc, b| acc * 10 + i64::from(b - b'0'))
    };
    let year = number(&bytes[..4]);
    let month = number(&bytes[4..6]);
    let day = number(&bytes[6..8]);
    let hour = number(&bytes[8..10]);
    let minute = number(&bytes[10..12]);
    let second = number(&bytes[12..14]);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Howard Hinnant's civil-from-days inverse.
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    u64::try_from(seconds).ok()
}

#[cfg(feature = "crypto")]
mod crypto_impl {
    use super::*;
    use der::Decode;
    use rsa::BigUint;
    use rsa::RsaPublicKey;
    use rsa::pkcs1v15::Pkcs1v15Sign;
    use rsa::pss::Pss;
    use sha1::Sha1;
    use sha2::{Digest, Sha256, Sha384, Sha512};
    use x509_cert::Certificate;
    use x509_cert::crl::CertificateList;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum HashAlg {
        Sha1,
        Sha256,
        Sha384,
        Sha512,
    }

    impl HashAlg {
        fn bits(self) -> u32 {
            match self {
                Self::Sha1 => 160,
                Self::Sha256 => 256,
                Self::Sha384 => 384,
                Self::Sha512 => 512,
            }
        }

        fn digest(self, parts: &[&[u8]]) -> Vec<u8> {
            match self {
                Self::Sha1 => {
                    let mut hasher = Sha1::new();
                    for part in parts {
                        hasher.update(part);
                    }
                    hasher.finalize().to_vec()
                }
                Self::Sha256 => {
                    let mut hasher = Sha256::new();
                    for part in parts {
                        hasher.update(part);
                    }
                    hasher.finalize().to_vec()
                }
                Self::Sha384 => {
                    let mut hasher = Sha384::new();
                    for part in parts {
                        hasher.update(part);
                    }
                    hasher.finalize().to_vec()
                }
                Self::Sha512 => {
                    let mut hasher = Sha512::new();
                    for part in parts {
                        hasher.update(part);
                    }
                    hasher.finalize().to_vec()
                }
            }
        }
    }

    fn digest_from_oid(oid: &str) -> Option<HashAlg> {
        match oid {
            "2.16.840.1.101.3.4.2.1" => Some(HashAlg::Sha256),
            "2.16.840.1.101.3.4.2.2" => Some(HashAlg::Sha384),
            "2.16.840.1.101.3.4.2.3" => Some(HashAlg::Sha512),
            "1.3.14.3.2.26" => Some(HashAlg::Sha1),
            _ => None,
        }
    }

    #[derive(Debug, Clone)]
    enum SigAlg {
        RsaPkcs1(HashAlg),
        RsaPss(HashAlg, usize),
        Ecdsa(HashAlg),
    }

    struct Der<'a> {
        data: &'a [u8],
        pos: usize,
    }

    impl<'a> Der<'a> {
        fn new(data: &'a [u8]) -> Self {
            Self { data, pos: 0 }
        }

        fn remaining(&self) -> &'a [u8] {
            &self.data[self.pos..]
        }

        fn is_empty(&self) -> bool {
            self.pos == self.data.len()
        }

        fn peek(&self) -> Option<u8> {
            self.data.get(self.pos).copied()
        }

        fn take(&mut self, tag: u8) -> Option<(&'a [u8], &'a [u8])> {
            let start = self.pos;
            if self.data.len() < self.pos + 2 || self.data[self.pos] != tag {
                return None;
            }
            if (tag & 0x1f) == 0x1f {
                return None;
            }
            let mut at = self.pos + 1;
            let first = self.data[at];
            at += 1;
            let length = if first & 0x80 == 0 {
                usize::from(first)
            } else {
                let octets = usize::from(first & 0x7f);
                if octets == 0 || octets > size_of::<usize>() || at + octets > self.data.len() {
                    return None;
                }
                if self.data[at] == 0 {
                    return None;
                }
                let mut value = 0usize;
                for _ in 0..octets {
                    value = (value << 8) | usize::from(self.data[at]);
                    at += 1;
                }
                if value < 128 {
                    return None;
                }
                value
            };
            if at + length > self.data.len() {
                return None;
            }
            let body = &self.data[at..at + length];
            let encoded = &self.data[start..at + length];
            self.pos = at + length;
            Some((body, encoded))
        }
    }

    fn oid_string(body: &[u8]) -> Option<String> {
        if body.is_empty() {
            return None;
        }
        let first = body[0];
        let mut value = u64::from(first);
        let mut arcs = vec![value / 40, value % 40];
        value = 0;
        let mut in_progress = false;
        for &byte in &body[1..] {
            value = value
                .checked_mul(128)?
                .checked_add(u64::from(byte & 0x7f))?;
            in_progress = true;
            if byte & 0x80 == 0 {
                arcs.push(value);
                value = 0;
                in_progress = false;
            }
        }
        if in_progress {
            return None;
        }
        Some(
            arcs.iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join("."),
        )
    }

    fn parse_oid(input: &mut Der<'_>) -> Option<String> {
        let (body, _) = input.take(0x06)?;
        let oid = oid_string(body)?;
        if oid.len() > 128 {
            return None;
        }
        Some(oid)
    }

    fn parse_simple_algorithm(body: &[u8]) -> Option<String> {
        let mut cur = Der::new(body);
        let oid = parse_oid(&mut cur)?;
        if !cur.is_empty() {
            let (param, _) = cur.take(0x05)?;
            if !param.is_empty() || !cur.is_empty() {
                return None;
            }
        }
        Some(oid)
    }

    fn parse_positive_integer<'a>(input: &mut Der<'a>) -> Option<&'a [u8]> {
        let (body, _) = input.take(0x02)?;
        if body.is_empty() || body[0] & 0x80 != 0 {
            return None;
        }
        if body.len() > 1 && body[0] == 0 {
            if body[1] & 0x80 == 0 {
                return None;
            }
            Some(&body[1..])
        } else {
            Some(body)
        }
    }

    fn parse_small_integer(input: &mut Der<'_>) -> Option<u32> {
        let bytes = parse_positive_integer(input)?;
        if bytes.len() > 4 {
            return None;
        }
        let mut value = 0u32;
        for &byte in bytes {
            value = (value << 8) | u32::from(byte);
        }
        Some(value)
    }

    fn parse_algorithm_identifier(seq_body: &[u8]) -> Option<(String, &[u8])> {
        let mut cur = Der::new(seq_body);
        let oid = parse_oid(&mut cur)?;
        let params = cur.remaining();
        Some((oid, params))
    }

    fn parse_signature_algorithm(seq_body: &[u8], digest: HashAlg) -> Option<SigAlg> {
        let (oid, params) = parse_algorithm_identifier(seq_body)?;
        let absent_or_null =
            |params: &[u8]| -> bool { params.is_empty() || params == [0x05, 0x00] };
        match oid.as_str() {
            "1.2.840.113549.1.1.1" if absent_or_null(params) => Some(SigAlg::RsaPkcs1(digest)),
            "1.2.840.113549.1.1.11" if digest == HashAlg::Sha256 && absent_or_null(params) => {
                Some(SigAlg::RsaPkcs1(HashAlg::Sha256))
            }
            "1.2.840.113549.1.1.12" if digest == HashAlg::Sha384 && absent_or_null(params) => {
                Some(SigAlg::RsaPkcs1(HashAlg::Sha384))
            }
            "1.2.840.113549.1.1.13" if digest == HashAlg::Sha512 && absent_or_null(params) => {
                Some(SigAlg::RsaPkcs1(HashAlg::Sha512))
            }
            "1.2.840.10045.4.3.2" if digest == HashAlg::Sha256 && params.is_empty() => {
                Some(SigAlg::Ecdsa(HashAlg::Sha256))
            }
            "1.2.840.10045.4.3.3" if digest == HashAlg::Sha384 && params.is_empty() => {
                Some(SigAlg::Ecdsa(HashAlg::Sha384))
            }
            "1.2.840.10045.4.3.4" if digest == HashAlg::Sha512 && params.is_empty() => {
                Some(SigAlg::Ecdsa(HashAlg::Sha512))
            }
            "1.2.840.113549.1.1.10" => parse_pss_params(params, digest),
            _ => None,
        }
    }

    fn parse_pss_params(params: &[u8], digest: HashAlg) -> Option<SigAlg> {
        let mut outer = Der::new(params);
        let (seq_body, _) = outer.take(0x30)?;
        if !outer.is_empty() {
            return None;
        }
        let mut seq = Der::new(seq_body);
        // [0] hashAlgorithm
        let (hash_wrapper, _) = seq.take(0xa0)?;
        let mut hash_cur = Der::new(hash_wrapper);
        let (hash_seq, _) = hash_cur.take(0x30)?;
        if !hash_cur.is_empty() {
            return None;
        }
        let hash_oid = parse_simple_algorithm(hash_seq)?;
        if digest_from_oid(&hash_oid) != Some(digest) {
            return None;
        }
        // [1] maskGenAlgorithm
        let (mgf_wrapper, _) = seq.take(0xa1)?;
        let mut mgf_cur = Der::new(mgf_wrapper);
        let (mgf_seq, _) = mgf_cur.take(0x30)?;
        if !mgf_cur.is_empty() {
            return None;
        }
        let mut mgf_inner = Der::new(mgf_seq);
        let mgf_oid = parse_oid(&mut mgf_inner)?;
        if mgf_oid != "1.2.840.113549.1.1.8" {
            return None;
        }
        let (mgf_hash_seq, _) = mgf_inner.take(0x30)?;
        if !mgf_inner.is_empty() {
            return None;
        }
        let mgf_hash = parse_simple_algorithm(mgf_hash_seq)?;
        if digest_from_oid(&mgf_hash) != Some(digest) {
            return None;
        }
        let mut salt = 20usize;
        if seq.peek() == Some(0xa2) {
            let (salt_wrapper, _) = seq.take(0xa2)?;
            let mut salt_cur = Der::new(salt_wrapper);
            let value = parse_small_integer(&mut salt_cur)?;
            if !salt_cur.is_empty() || value > 1024 {
                return None;
            }
            salt = value as usize;
        }
        if seq.peek() == Some(0xa3) {
            let (trailer_wrapper, _) = seq.take(0xa3)?;
            let mut trailer_cur = Der::new(trailer_wrapper);
            if parse_small_integer(&mut trailer_cur)? != 1 || !trailer_cur.is_empty() {
                return None;
            }
        }
        if !seq.is_empty() {
            return None;
        }
        Some(SigAlg::RsaPss(digest, salt))
    }

    #[derive(Debug, Clone, Copy)]
    enum Curve {
        P256,
        P384,
        P521,
    }

    fn parse_ec_spki(spki_encoded: &[u8]) -> Option<(Curve, &[u8])> {
        let mut outer = Der::new(spki_encoded);
        let (body, _) = outer.take(0x30)?;
        if !outer.is_empty() {
            return None;
        }
        let mut seq = Der::new(body);
        let (alg_body, _) = seq.take(0x30)?;
        let mut alg = Der::new(alg_body);
        let key_oid = parse_oid(&mut alg)?;
        if key_oid != "1.2.840.10045.2.1" {
            return None;
        }
        let curve_oid = parse_oid(&mut alg)?;
        if !alg.is_empty() {
            return None;
        }
        let curve = match curve_oid.as_str() {
            "1.2.840.10045.3.1.7" => Curve::P256,
            "1.3.132.0.34" => Curve::P384,
            "1.3.132.0.35" => Curve::P521,
            _ => return None,
        };
        let (bits, _) = seq.take(0x03)?;
        if !seq.is_empty() || bits.is_empty() || bits[0] != 0 {
            return None;
        }
        Some((curve, &bits[1..]))
    }

    fn parse_rsa_spki(spki_encoded: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
        let mut outer = Der::new(spki_encoded);
        let (body, _) = outer.take(0x30)?;
        if !outer.is_empty() {
            return None;
        }
        let mut seq = Der::new(body);
        let (alg_body, _) = seq.take(0x30)?;
        let oid = parse_simple_algorithm(alg_body)?;
        if oid != "1.2.840.113549.1.1.1" {
            return None;
        }
        let (bits, _) = seq.take(0x03)?;
        if !seq.is_empty() || bits.is_empty() || bits[0] != 0 {
            return None;
        }
        let mut key_cur = Der::new(&bits[1..]);
        let (rsa_body, _) = key_cur.take(0x30)?;
        if !key_cur.is_empty() {
            return None;
        }
        let mut rsa_cur = Der::new(rsa_body);
        let n = parse_positive_integer(&mut rsa_cur)?;
        let e = parse_positive_integer(&mut rsa_cur)?;
        if !rsa_cur.is_empty() {
            return None;
        }
        Some((n.to_vec(), e.to_vec()))
    }

    fn verify_digest_signature(
        spki: &[u8],
        sig_alg_oid: &str,
        sig_alg_params: &[u8],
        digest: &[u8],
        hash: HashAlg,
        signature: &[u8],
    ) -> std::result::Result<(u32, u32), PdfSignatureState> {
        // Try RSA first if key parses as RSA, otherwise EC key.
        if let Some((n, e)) = parse_rsa_spki(spki) {
            if !(256..=1024).contains(&n.len()) || e.len() > 4 {
                return Err(PdfSignatureState::Unsupported);
            }
            if n.len() == 256 && n[0] & 0x80 == 0 {
                return Err(PdfSignatureState::Unsupported);
            }
            let bits = ((n.len() - 1) * 8 + (8 - n[0].leading_zeros() as usize)) as u32;
            if signature.len() != n.len() {
                return Err(PdfSignatureState::Malformed);
            }
            let key = RsaPublicKey::new(BigUint::from_bytes_be(&n), BigUint::from_bytes_be(&e))
                .map_err(|_| PdfSignatureState::Invalid)?;
            let _ = sig_alg_oid;
            let _ = sig_alg_params;
            let alg = match sig_alg_params.first().copied() {
                _ if sig_alg_oid == "1.2.840.113549.1.1.10" => {
                    // PSS parameters are validated by the CMS parser; recover salt.
                    let salt = pss_salt_from_params(sig_alg_params, hash)
                        .ok_or(PdfSignatureState::Unsupported)?;
                    match hash {
                        HashAlg::Sha256 => {
                            key.verify(Pss::new_with_salt::<Sha256>(salt), digest, signature)
                        }
                        HashAlg::Sha384 => {
                            key.verify(Pss::new_with_salt::<Sha384>(salt), digest, signature)
                        }
                        HashAlg::Sha512 => {
                            key.verify(Pss::new_with_salt::<Sha512>(salt), digest, signature)
                        }
                        HashAlg::Sha1 => return Err(PdfSignatureState::Unsupported),
                    }
                }
                _ => match hash {
                    HashAlg::Sha256 => key.verify(Pkcs1v15Sign::new::<Sha256>(), digest, signature),
                    HashAlg::Sha384 => key.verify(Pkcs1v15Sign::new::<Sha384>(), digest, signature),
                    HashAlg::Sha512 => key.verify(Pkcs1v15Sign::new::<Sha512>(), digest, signature),
                    HashAlg::Sha1 => return Err(PdfSignatureState::Unsupported),
                },
            };
            alg.map_err(|_| PdfSignatureState::Invalid)?;
            return Ok((bits, 0));
        }
        if let Some((curve, point)) = parse_ec_spki(spki) {
            let bits = match curve {
                Curve::P256 => 256,
                Curve::P384 => 384,
                Curve::P521 => 521,
            };
            match curve {
                Curve::P256 => {
                    use p256::ecdsa::signature::hazmat::PrehashVerifier;
                    let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(point)
                        .map_err(|_| PdfSignatureState::Invalid)?;
                    let sig = p256::ecdsa::Signature::from_der(signature)
                        .map_err(|_| PdfSignatureState::Invalid)?;
                    key.verify_prehash(digest, &sig)
                        .map_err(|_| PdfSignatureState::Invalid)?;
                }
                Curve::P384 => {
                    use p384::ecdsa::signature::hazmat::PrehashVerifier;
                    let key = p384::ecdsa::VerifyingKey::from_sec1_bytes(point)
                        .map_err(|_| PdfSignatureState::Invalid)?;
                    let sig = p384::ecdsa::Signature::from_der(signature)
                        .map_err(|_| PdfSignatureState::Invalid)?;
                    key.verify_prehash(digest, &sig)
                        .map_err(|_| PdfSignatureState::Invalid)?;
                }
                Curve::P521 => {
                    use p521::ecdsa::signature::hazmat::PrehashVerifier;
                    let key = p521::ecdsa::VerifyingKey::from_sec1_bytes(point)
                        .map_err(|_| PdfSignatureState::Invalid)?;
                    let sig = p521::ecdsa::Signature::from_der(signature)
                        .map_err(|_| PdfSignatureState::Invalid)?;
                    key.verify_prehash(digest, &sig)
                        .map_err(|_| PdfSignatureState::Invalid)?;
                }
            }
            return Ok((0, bits));
        }
        Err(PdfSignatureState::Unsupported)
    }

    fn pss_salt_from_params(params: &[u8], digest: HashAlg) -> Option<usize> {
        match parse_pss_params(params, digest)? {
            SigAlg::RsaPss(_, salt) => Some(salt),
            _ => None,
        }
    }

    #[derive(Debug, Clone)]
    struct RawCert {
        der: Vec<u8>,
        tbs: Vec<u8>,
        issuer: Vec<u8>,
        serial: Vec<u8>,
        subject: Vec<u8>,
        spki: Vec<u8>,
        sig_oid: String,
        sig_params: Vec<u8>,
        sig: Vec<u8>,
        not_before: u64,
        not_after: u64,
        is_ca: bool,
        path_len: Option<u8>,
        key_usage: Option<u16>,
        eku: Option<Vec<String>>,
        eku_critical: bool,
    }

    impl RawCert {
        fn parse(der: &[u8]) -> Option<Self> {
            let mut outer = Der::new(der);
            let (cert_body, full) = outer.take(0x30)?;
            if !outer.is_empty() || full != der {
                return None;
            }
            let mut cert = Der::new(cert_body);
            let (tbs_body, tbs_full) = cert.take(0x30)?;
            let (sig_alg_body, _) = cert.take(0x30)?;
            let (sig_bits, _) = cert.take(0x03)?;
            if !cert.is_empty() || sig_bits.is_empty() || sig_bits[0] != 0 {
                return None;
            }
            let (sig_oid, sig_params) = parse_algorithm_identifier(sig_alg_body)?;
            let mut tbs = Der::new(tbs_body);
            if tbs.peek() == Some(0xa0) {
                tbs.take(0xa0)?;
            }
            let serial = parse_positive_integer(&mut tbs)?.to_vec();
            let (inner_sig_alg, _) = tbs.take(0x30)?;
            let inner_oid = parse_algorithm_identifier(inner_sig_alg).map(|(oid, _)| oid)?;
            if inner_oid != sig_oid {
                return None;
            }
            let (_, issuer_encoded) = tbs.take(0x30)?;
            let (validity, _) = tbs.take(0x30)?;
            let (_, subject_encoded) = tbs.take(0x30)?;
            let (_, spki_encoded) = tbs.take(0x30)?;
            // Validity: sequence of two Time values.
            let mut validity_cur = Der::new(validity);
            let not_before = parse_x509_time(&mut validity_cur)?;
            let not_after = parse_x509_time(&mut validity_cur)?;
            if !validity_cur.is_empty() {
                return None;
            }
            let mut result = Self {
                der: der.to_vec(),
                tbs: tbs_full.to_vec(),
                issuer: issuer_encoded.to_vec(),
                serial,
                subject: subject_encoded.to_vec(),
                spki: spki_encoded.to_vec(),
                sig_oid,
                sig_params: sig_params.to_vec(),
                sig: sig_bits[1..].to_vec(),
                not_before,
                not_after,
                is_ca: false,
                path_len: None,
                key_usage: None,
                eku: None,
                eku_critical: false,
            };
            result.parse_extensions(der)?;
            Some(result)
        }

        fn parse_extensions(&mut self, der: &[u8]) -> Option<()> {
            let cert = Certificate::from_der(der).ok()?;
            let Some(extensions) = cert.tbs_certificate.extensions else {
                return Some(());
            };
            for ext in extensions {
                let oid = ext.extn_id.to_string();
                let value = ext.extn_value.as_bytes();
                match oid.as_str() {
                    "2.5.29.19" => {
                        let mut cur = Der::new(value);
                        let (body, _) = cur.take(0x30)?;
                        if !cur.is_empty() {
                            return Some(());
                        }
                        let mut seq = Der::new(body);
                        if seq.peek() == Some(0x01) {
                            let (boolean, _) = seq.take(0x01)?;
                            if boolean.len() != 1 {
                                return Some(());
                            }
                            self.is_ca = boolean[0] != 0;
                        }
                        if seq.peek() == Some(0x02) {
                            let len = parse_small_integer(&mut seq)?;
                            if len > 255 {
                                return Some(());
                            }
                            self.path_len = Some(len as u8);
                        }
                    }
                    "2.5.29.15" => {
                        let mut cur = Der::new(value);
                        let (bits, _) = cur.take(0x03)?;
                        if !cur.is_empty() || bits.is_empty() {
                            return Some(());
                        }
                        let unused = bits[0];
                        let mut flags = 0u16;
                        for bit in 0..16usize {
                            let byte_index = 1 + bit / 8;
                            let bit_index = 7 - (bit % 8);
                            if byte_index < bits.len() {
                                let max_bits = (bits.len() - 1) * 8 - usize::from(unused);
                                if bit < max_bits && (bits[byte_index] & (1 << bit_index)) != 0 {
                                    flags |= 1 << bit;
                                }
                            }
                        }
                        self.key_usage = Some(flags);
                    }
                    "2.5.29.37" => {
                        let mut cur = Der::new(value);
                        let (seq_body, _) = cur.take(0x30)?;
                        if !cur.is_empty() {
                            return Some(());
                        }
                        let mut seq = Der::new(seq_body);
                        let mut list = Vec::new();
                        while !seq.is_empty() {
                            list.push(parse_oid(&mut seq)?);
                        }
                        self.eku = Some(list);
                        self.eku_critical = ext.critical;
                    }
                    _ => {}
                }
            }
            Some(())
        }

        fn verify_signed_by(
            &self,
            issuer: &RawCert,
        ) -> std::result::Result<bool, PdfSignatureState> {
            let alg = parse_cert_sig_alg(&self.sig_oid, &self.sig_params)
                .ok_or(PdfSignatureState::Unsupported)?;
            let hash = match alg {
                SigAlg::RsaPkcs1(h) | SigAlg::RsaPss(h, _) | SigAlg::Ecdsa(h) => h,
            };
            let digest = hash.digest(&[&self.tbs]);
            match verify_digest_signature(
                &issuer.spki,
                &self.sig_oid,
                &self.sig_params,
                &digest,
                hash,
                &self.sig,
            ) {
                Ok(_) => Ok(true),
                Err(PdfSignatureState::Invalid | PdfSignatureState::Malformed) => Ok(false),
                Err(state) => Err(state),
            }
        }
    }

    fn parse_cert_sig_alg(oid: &str, params: &[u8]) -> Option<SigAlg> {
        let absent_or_null = params.is_empty() || params == [0x05, 0x00];
        match oid {
            "1.2.840.113549.1.1.11" if absent_or_null => Some(SigAlg::RsaPkcs1(HashAlg::Sha256)),
            "1.2.840.113549.1.1.12" if absent_or_null => Some(SigAlg::RsaPkcs1(HashAlg::Sha384)),
            "1.2.840.113549.1.1.13" if absent_or_null => Some(SigAlg::RsaPkcs1(HashAlg::Sha512)),
            "1.2.840.113549.1.1.10" => {
                // Try all supported hashes for PSS certificate signatures.
                for hash in [HashAlg::Sha256, HashAlg::Sha384, HashAlg::Sha512] {
                    if let Some(alg) = parse_pss_params(params, hash) {
                        return Some(alg);
                    }
                }
                None
            }
            "1.2.840.10045.4.3.2" if params.is_empty() => Some(SigAlg::Ecdsa(HashAlg::Sha256)),
            "1.2.840.10045.4.3.3" if params.is_empty() => Some(SigAlg::Ecdsa(HashAlg::Sha384)),
            "1.2.840.10045.4.3.4" if params.is_empty() => Some(SigAlg::Ecdsa(HashAlg::Sha512)),
            _ => None,
        }
    }

    fn parse_x509_time(input: &mut Der<'_>) -> Option<u64> {
        let tag = input.peek()?;
        let (body, _) = input.take(tag)?;
        if tag == 0x17 {
            if body.len() != 13 || body[12] != b'Z' {
                return None;
            }
            let yy: u64 = std::str::from_utf8(&body[..2]).ok()?.parse().ok()?;
            let year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
            let rest = &body[2..];
            let mut combined = format!("{year:04}").into_bytes();
            combined.extend_from_slice(rest);
            utc_seconds(&combined)
        } else if tag == 0x18 {
            if body.len() < 15 || body[14] != b'Z' {
                return None;
            }
            utc_seconds(body)
        } else {
            None
        }
    }

    struct ParsedCms {
        report: PdfSignatureReport,
        leaf: RawCert,
        certs: Vec<RawCert>,
    }

    type CmsResult<T> = std::result::Result<T, PdfSignatureState>;

    fn parse_cms<'a>(
        input: &'a [u8],
        left: &[u8],
        right: &[u8],
        cades: bool,
        tsa: bool,
    ) -> CmsResult<ParsedCms> {
        let mut outer = Der::new(input);
        let (ci_body, _) = outer.take(0x30).ok_or(PdfSignatureState::Malformed)?;
        if outer.remaining().iter().any(|&b| b != 0) {
            return Err(PdfSignatureState::Malformed);
        }
        let mut ci = Der::new(ci_body);
        let content_type = parse_oid(&mut ci).ok_or(PdfSignatureState::Malformed)?;
        if content_type != "1.2.840.113549.1.7.2" {
            return Err(PdfSignatureState::Malformed);
        }
        let (wrapper, _) = ci.take(0xa0).ok_or(PdfSignatureState::Malformed)?;
        if !ci.is_empty() {
            return Err(PdfSignatureState::Malformed);
        }
        let mut wrapper_cur = Der::new(wrapper);
        let (signed_body, _) = wrapper_cur.take(0x30).ok_or(PdfSignatureState::Malformed)?;
        if !wrapper_cur.is_empty() {
            return Err(PdfSignatureState::Malformed);
        }
        let mut signed = Der::new(signed_body);
        let version = parse_small_integer(&mut signed).ok_or(PdfSignatureState::Malformed)?;
        if version == 0 || version > 5 {
            return Err(PdfSignatureState::Malformed);
        }
        if version != if tsa { 3 } else { 1 } {
            return Err(PdfSignatureState::Unsupported);
        }
        let (digest_set, _) = signed.take(0x31).ok_or(PdfSignatureState::Malformed)?;
        let mut digest_cur = Der::new(digest_set);
        let (digest_alg_body, _) = digest_cur.take(0x30).ok_or(PdfSignatureState::Malformed)?;
        if !digest_cur.is_empty() {
            return Err(PdfSignatureState::Malformed);
        }
        let digest_oid =
            parse_simple_algorithm(digest_alg_body).ok_or(PdfSignatureState::Malformed)?;
        let hash_alg = digest_from_oid(&digest_oid).ok_or(PdfSignatureState::Unsupported)?;
        let expected_content = if tsa {
            "1.2.840.113549.1.9.16.1.4"
        } else {
            "1.2.840.113549.1.7.1"
        };
        let (encap_body, _) = signed.take(0x30).ok_or(PdfSignatureState::Malformed)?;
        let mut encap = Der::new(encap_body);
        let encap_type = parse_oid(&mut encap).ok_or(PdfSignatureState::Malformed)?;
        if encap_type != expected_content {
            return Err(PdfSignatureState::Malformed);
        }
        let mut token: Option<&'a [u8]> = None;
        if tsa {
            let (content_wrapper, _) = encap.take(0xa0).ok_or(PdfSignatureState::Malformed)?;
            if !encap.is_empty() {
                return Err(PdfSignatureState::Malformed);
            }
            let mut content_cur = Der::new(content_wrapper);
            let (token_body, _) = content_cur.take(0x04).ok_or(PdfSignatureState::Malformed)?;
            if !content_cur.is_empty() {
                return Err(PdfSignatureState::Malformed);
            }
            token = Some(token_body);
        } else if !encap.is_empty() {
            return Err(PdfSignatureState::Malformed);
        }
        let (certs_body, _) = signed.take(0xa0).ok_or(PdfSignatureState::Malformed)?;
        let cert_slices = split_certificates(certs_body).ok_or(PdfSignatureState::Malformed)?;
        let mut certs = Vec::with_capacity(cert_slices.len());
        for slice in cert_slices {
            certs.push(RawCert::parse(slice).ok_or(PdfSignatureState::Malformed)?);
        }
        if signed.peek() == Some(0xa1) {
            signed.take(0xa1).ok_or(PdfSignatureState::Malformed)?;
        }
        let (signers, _) = signed.take(0x31).ok_or(PdfSignatureState::Malformed)?;
        if !signed.is_empty() {
            return Err(PdfSignatureState::Malformed);
        }
        let mut signer_set = Der::new(signers);
        let (signer_body, _) = signer_set.take(0x30).ok_or(PdfSignatureState::Malformed)?;
        if !signer_set.is_empty() {
            return Err(PdfSignatureState::Unsupported);
        }
        let mut signer = Der::new(signer_body);
        let signer_version =
            parse_small_integer(&mut signer).ok_or(PdfSignatureState::Malformed)?;
        if signer_version != 1 && signer_version != 3 {
            return Err(PdfSignatureState::Malformed);
        }
        if signer_version != 1 {
            return Err(PdfSignatureState::Unsupported);
        }
        let (sid_body, _) = signer.take(0x30).ok_or(PdfSignatureState::Malformed)?;
        let mut sid = Der::new(sid_body);
        let (_, sid_issuer) = sid.take(0x30).ok_or(PdfSignatureState::Malformed)?;
        let sid_serial = parse_positive_integer(&mut sid).ok_or(PdfSignatureState::Malformed)?;
        if !sid.is_empty() {
            return Err(PdfSignatureState::Malformed);
        }
        let (signer_digest_body, _) = signer.take(0x30).ok_or(PdfSignatureState::Malformed)?;
        let signer_digest_oid =
            parse_simple_algorithm(signer_digest_body).ok_or(PdfSignatureState::Malformed)?;
        if signer_digest_oid != digest_oid {
            return Err(PdfSignatureState::Malformed);
        }
        // Locate the single signer certificate by issuer name and serial.
        let mut selected: Option<RawCert> = None;
        for cert in &certs {
            if cert.issuer == sid_issuer && cert.serial == sid_serial {
                if selected.is_some() {
                    return Err(PdfSignatureState::Malformed);
                }
                selected = Some(cert.clone());
            }
        }
        let leaf = selected.ok_or(PdfSignatureState::Malformed)?;
        let mut report = PdfSignatureReport::default();
        report.integrity.digest_bits = hash_alg.bits();
        report.integrity.has_certificate = true;
        report.integrity.certificate_sha256 = sha256_array(&leaf.der);
        let attrs_encoded = if signer.peek() == Some(0xa0) {
            let (attrs_body, attrs_full) = signer.take(0xa0).ok_or(PdfSignatureState::Malformed)?;
            Some((attrs_body, attrs_full))
        } else {
            None
        };
        let (sig_alg_body, _) = signer.take(0x30).ok_or(PdfSignatureState::Malformed)?;
        let (sig_oid_raw, sig_params_raw) =
            parse_algorithm_identifier(sig_alg_body).ok_or(PdfSignatureState::Malformed)?;
        let sig_alg = parse_signature_algorithm(sig_alg_body, hash_alg)
            .ok_or(PdfSignatureState::Unsupported)?;
        if matches!(sig_alg, SigAlg::RsaPss(_, _)) {
            report.integrity.pss = true;
        }
        let (signature, _) = signer.take(0x04).ok_or(PdfSignatureState::Malformed)?;
        if signer.peek() == Some(0xa1) {
            signer.take(0xa1).ok_or(PdfSignatureState::Malformed)?;
        }
        if !signer.is_empty() {
            return Err(PdfSignatureState::Malformed);
        }
        let mut binding: Option<Vec<u8>> = None;
        let mut signed_digest_input: Vec<u8>;
        let signature_digest: Vec<u8>;
        if let Some((attrs_body, attrs_full)) = attrs_encoded {
            let (message_digest, parsed_binding) = parse_attributes(
                attrs_body,
                sid_issuer,
                sid_serial,
                encap_type.as_str(),
                cades || tsa,
            )?;
            binding = parsed_binding;
            if (cades || tsa) && binding.is_none() {
                return Err(PdfSignatureState::Unsupported);
            }
            if message_digest.len() != hash_alg.digest(&[]).len() {
                return Err(PdfSignatureState::Malformed);
            }
            let content_digest = if tsa {
                hash_alg.digest(&[token.ok_or(PdfSignatureState::Malformed)?])
            } else {
                hash_alg.digest(&[left, right])
            };
            if content_digest != message_digest {
                return Err(PdfSignatureState::DigestMismatch);
            }
            // Replace implicit [0] tag with SET OF tag 0x31 preserving length bytes.
            let mut set_encoded = Vec::with_capacity(attrs_full.len());
            set_encoded.push(0x31);
            set_encoded.extend_from_slice(&attrs_full[1..]);
            signature_digest = hash_alg.digest(&[&set_encoded]);
            signed_digest_input = content_digest;
            signed_digest_input.clear();
        } else {
            if cades || tsa {
                return Err(PdfSignatureState::Unsupported);
            }
            let digest_value = if tsa {
                return Err(PdfSignatureState::Unsupported);
            } else {
                hash_alg.digest(&[left, right])
            };
            signed_digest_input = digest_value.clone();
            signature_digest = digest_value;
        }
        let _ = signed_digest_input;
        if let Some(binding) = &binding {
            if binding.len() == 20 {
                let expected = {
                    let mut hasher = Sha1::new();
                    hasher.update(&leaf.der);
                    hasher.finalize().to_vec()
                };
                if &expected != binding {
                    return Err(PdfSignatureState::Invalid);
                }
            } else if binding.len() == 32 {
                if report.integrity.certificate_sha256.as_slice() != binding.as_slice() {
                    return Err(PdfSignatureState::Invalid);
                }
            } else {
                return Err(PdfSignatureState::Malformed);
            }
        }
        let (rsa_bits, ec_bits) = verify_digest_signature(
            &leaf.spki,
            &sig_oid_raw,
            sig_params_raw,
            &signature_digest,
            hash_alg,
            signature,
        )?;
        report.integrity.rsa_bits = rsa_bits;
        report.ec_bits = ec_bits;
        if tsa {
            let token = token.ok_or(PdfSignatureState::Malformed)?;
            let (imprint_bits, timestamp) = validate_tst_info(token, left, right, &leaf)?;
            report.imprint_bits = imprint_bits;
            report.timestamp_utc = Some(timestamp);
        }
        report.integrity.state = PdfSignatureState::Valid;
        Ok(ParsedCms {
            report,
            leaf,
            certs,
        })
    }

    fn sha256_array(data: &[u8]) -> [u8; 32] {
        let digest = Sha256::digest(data);
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        out
    }

    fn split_certificates(body: &[u8]) -> Option<Vec<&[u8]>> {
        let mut cur = Der::new(body);
        let mut out = Vec::new();
        while !cur.is_empty() {
            if out.len() == MAX_BUNDLE_CERTS {
                return None;
            }
            let (_, encoded) = cur.take(0x30)?;
            out.push(encoded);
        }
        Some(out)
    }

    fn parse_attributes(
        body: &[u8],
        sid_issuer: &[u8],
        sid_serial: &[u8],
        content_type: &str,
        require_binding: bool,
    ) -> CmsResult<(Vec<u8>, Option<Vec<u8>>)> {
        let mut cur = Der::new(body);
        let mut previous: Option<&[u8]> = None;
        let mut seen_oids: Vec<String> = Vec::new();
        let mut typed = false;
        let mut message_digest: Option<Vec<u8>> = None;
        let mut binding: Option<Vec<u8>> = None;
        while !cur.is_empty() {
            if seen_oids.len() >= 64 {
                return Err(PdfSignatureState::Malformed);
            }
            let (attr_body, encoded) = cur.take(0x30).ok_or(PdfSignatureState::Malformed)?;
            if let Some(prev) = previous {
                let min = prev.len().min(encoded.len());
                let order = prev[..min].cmp(&encoded[..min]);
                if order == std::cmp::Ordering::Greater
                    || (order == std::cmp::Ordering::Equal && prev.len() >= encoded.len())
                {
                    return Err(PdfSignatureState::Malformed);
                }
            }
            previous = Some(encoded);
            let mut attr = Der::new(attr_body);
            let oid = parse_oid(&mut attr).ok_or(PdfSignatureState::Malformed)?;
            if seen_oids.iter().any(|prior| prior == &oid) {
                return Err(PdfSignatureState::Malformed);
            }
            seen_oids.push(oid.clone());
            let (set_body, _) = attr.take(0x31).ok_or(PdfSignatureState::Malformed)?;
            if !attr.is_empty() || set_body.is_empty() {
                return Err(PdfSignatureState::Malformed);
            }
            let mut set = Der::new(set_body);
            match oid.as_str() {
                "1.2.840.113549.1.9.3" => {
                    let value = parse_oid(&mut set).ok_or(PdfSignatureState::Malformed)?;
                    if !set.is_empty() || value != content_type {
                        return Err(PdfSignatureState::Malformed);
                    }
                    typed = true;
                }
                "1.2.840.113549.1.9.4" => {
                    let (digest, _) = set.take(0x04).ok_or(PdfSignatureState::Malformed)?;
                    if !set.is_empty() || message_digest.is_some() {
                        return Err(PdfSignatureState::Malformed);
                    }
                    message_digest = Some(digest.to_vec());
                }
                "1.2.840.113549.1.9.16.2.47" | "1.2.840.113549.1.9.16.2.12"
                    if oid.ends_with(".47") || content_type == "1.2.840.113549.1.9.16.1.4" =>
                {
                    let v1 = oid.ends_with(".12");
                    let (seq_body, _) = set.take(0x30).ok_or(PdfSignatureState::Malformed)?;
                    if !set.is_empty() {
                        return Err(PdfSignatureState::Malformed);
                    }
                    let mut seq = Der::new(seq_body);
                    let (certs_body, _) = seq.take(0x30).ok_or(PdfSignatureState::Malformed)?;
                    let mut certs = Der::new(certs_body);
                    let (entry_body, _) = certs.take(0x30).ok_or(PdfSignatureState::Malformed)?;
                    let mut entry = Der::new(entry_body);
                    if v1 {
                        let (hash, _) = entry.take(0x04).ok_or(PdfSignatureState::Malformed)?;
                        if hash.len() != 20 || binding.is_some() {
                            return Err(PdfSignatureState::Malformed);
                        }
                        binding = Some(hash.to_vec());
                    } else {
                        if entry.peek() == Some(0x30) {
                            let (alg_body, _) =
                                entry.take(0x30).ok_or(PdfSignatureState::Malformed)?;
                            let alg = parse_simple_algorithm(alg_body)
                                .ok_or(PdfSignatureState::Malformed)?;
                            if alg != "2.16.840.1.101.3.4.2.1" {
                                return Err(PdfSignatureState::Malformed);
                            }
                        }
                        let (hash, _) = entry.take(0x04).ok_or(PdfSignatureState::Malformed)?;
                        if hash.len() != 32 || binding.is_some() {
                            return Err(PdfSignatureState::Malformed);
                        }
                        binding = Some(hash.to_vec());
                    }
                    if !entry.is_empty() {
                        let (ref_body, _) = entry.take(0x30).ok_or(PdfSignatureState::Malformed)?;
                        let mut r = Der::new(ref_body);
                        let (names_body, _) = r.take(0x30).ok_or(PdfSignatureState::Malformed)?;
                        let mut names = Der::new(names_body);
                        let (name, _) = names.take(0xa4).ok_or(PdfSignatureState::Malformed)?;
                        let ref_serial =
                            parse_positive_integer(&mut r).ok_or(PdfSignatureState::Malformed)?;
                        if name != sid_issuer || ref_serial != sid_serial {
                            return Err(PdfSignatureState::Invalid);
                        }
                    }
                    let _ = require_binding;
                }
                _ => {}
            }
        }
        if !typed {
            return Err(PdfSignatureState::Malformed);
        }
        Ok((message_digest.ok_or(PdfSignatureState::Malformed)?, binding))
    }

    fn validate_tst_info(
        token: &[u8],
        left: &[u8],
        right: &[u8],
        leaf: &RawCert,
    ) -> CmsResult<(u32, String)> {
        let mut outer = Der::new(token);
        let (body, _) = outer.take(0x30).ok_or(PdfSignatureState::Malformed)?;
        if !outer.is_empty() {
            return Err(PdfSignatureState::Malformed);
        }
        let mut t = Der::new(body);
        let version = parse_small_integer(&mut t).ok_or(PdfSignatureState::Malformed)?;
        if version != 1 {
            return Err(PdfSignatureState::Malformed);
        }
        let _policy = parse_oid(&mut t).ok_or(PdfSignatureState::Malformed)?;
        let (imprint_body, _) = t.take(0x30).ok_or(PdfSignatureState::Malformed)?;
        let mut imprint = Der::new(imprint_body);
        let (alg_body, _) = imprint.take(0x30).ok_or(PdfSignatureState::Malformed)?;
        let alg_oid = parse_simple_algorithm(alg_body).ok_or(PdfSignatureState::Malformed)?;
        let hash = digest_from_oid(&alg_oid).ok_or(PdfSignatureState::Unsupported)?;
        let (expected, _) = imprint.take(0x04).ok_or(PdfSignatureState::Malformed)?;
        if !imprint.is_empty() {
            return Err(PdfSignatureState::Malformed);
        }
        let _serial = parse_positive_integer(&mut t).ok_or(PdfSignatureState::Malformed)?;
        let (time_body, _) = t.take(0x18).ok_or(PdfSignatureState::Malformed)?;
        if !valid_utc_time(time_body, false) {
            return Err(PdfSignatureState::Malformed);
        }
        if t.peek() == Some(0x30) {
            let (extra, _) = t.take(0x30).ok_or(PdfSignatureState::Malformed)?;
            let mut acc = Der::new(extra);
            if acc.peek() == Some(0x02) {
                parse_positive_integer(&mut acc).ok_or(PdfSignatureState::Malformed)?;
            }
            for tag in [0x80u8, 0x81] {
                if acc.peek() == Some(tag) {
                    let (part, _) = acc.take(tag).ok_or(PdfSignatureState::Malformed)?;
                    if part.is_empty()
                        || part.len() > 2
                        || part[0] & 0x80 != 0
                        || (part.len() == 2 && part[0] == 0 && part[1] < 128)
                    {
                        return Err(PdfSignatureState::Malformed);
                    }
                    let value = if part.len() == 1 {
                        u32::from(part[0])
                    } else {
                        u32::from(part[0]) * 256 + u32::from(part[1])
                    };
                    if !(1..=999).contains(&value) {
                        return Err(PdfSignatureState::Malformed);
                    }
                }
            }
            if !acc.is_empty() {
                return Err(PdfSignatureState::Malformed);
            }
        }
        if t.peek() == Some(0x01) {
            let (ordering, _) = t.take(0x01).ok_or(PdfSignatureState::Malformed)?;
            if ordering != [0xff] {
                return Err(PdfSignatureState::Malformed);
            }
        }
        if t.peek() == Some(0x02) {
            parse_positive_integer(&mut t).ok_or(PdfSignatureState::Malformed)?;
        }
        if t.peek() == Some(0xa0) {
            let (general, _) = t.take(0xa0).ok_or(PdfSignatureState::Malformed)?;
            let mut g = Der::new(general);
            if g.peek() != Some(0xa4) {
                return Err(PdfSignatureState::Unsupported);
            }
            let (name, _) = g.take(0xa4).ok_or(PdfSignatureState::Malformed)?;
            if !g.is_empty() || name != leaf.subject {
                return Err(PdfSignatureState::Invalid);
            }
        }
        if t.peek() == Some(0xa1) {
            return Err(PdfSignatureState::Unsupported);
        }
        if !t.is_empty() {
            return Err(PdfSignatureState::Malformed);
        }
        let digest = hash.digest(&[left, right]);
        if digest != expected {
            return Err(PdfSignatureState::DigestMismatch);
        }
        let timestamp = std::str::from_utf8(time_body)
            .map_err(|_| PdfSignatureState::Malformed)?
            .to_owned();
        Ok((hash.bits(), timestamp))
    }

    pub(super) fn verify_crypto(
        contents: &[u8],
        parts: [&[u8]; 2],
        cades: bool,
        tsa: bool,
        policy: Option<PreparedPolicy>,
        report: &mut PdfSignatureReport,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        match parse_cms(contents, parts[0], parts[1], cades, tsa) {
            Ok(parsed) => {
                check_cancelled(control)?;
                *report = parsed.report.clone();
                if report.timestamp_utc.is_some()
                    && let Err(state) = check_timestamp_leaf(&parsed.leaf, report)
                {
                    report.timestamp_utc = None;
                    report.imprint_bits = 0;
                    report.ec_bits = 0;
                    report.integrity.rsa_bits = 0;
                    report.integrity.state = state;
                    return Ok(());
                }
                if let Some(policy) = policy {
                    check_certificates(&parsed, policy, report, control)?;
                }
            }
            Err(state) => {
                report.integrity.state = state;
            }
        }
        Ok(())
    }

    fn check_timestamp_leaf(
        leaf: &RawCert,
        report: &PdfSignatureReport,
    ) -> std::result::Result<(), PdfSignatureState> {
        // Signing usage: not a CA, and if KeyUsage is present must permit
        // digitalSignature or nonRepudiation.
        if leaf.is_ca {
            return Err(PdfSignatureState::Invalid);
        }
        if let Some(flags) = leaf.key_usage
            && flags & ((1 << 0) | (1 << 1)) == 0
        {
            return Err(PdfSignatureState::Invalid);
        }
        // RFC 3161 requires a critical EKU containing only timeStamping.
        let Some(eku) = &leaf.eku else {
            return Err(PdfSignatureState::Invalid);
        };
        if !leaf.eku_critical || eku.len() != 1 || eku[0] != "1.3.6.1.5.5.7.3.8" {
            return Err(PdfSignatureState::Invalid);
        }
        let timestamp = report
            .timestamp_utc
            .as_deref()
            .ok_or(PdfSignatureState::Invalid)?;
        let issued = utc_seconds(timestamp.as_bytes()).ok_or(PdfSignatureState::Invalid)?;
        if issued < leaf.not_before || issued > leaf.not_after {
            return Err(PdfSignatureState::Invalid);
        }
        Ok(())
    }

    struct CrlInfo {
        tbs: Vec<u8>,
        issuer: Vec<u8>,
        sig_oid: String,
        sig_params: Vec<u8>,
        sig: Vec<u8>,
        this_update: u64,
        next_update: Option<u64>,
        revoked: Vec<Vec<u8>>,
    }

    impl CrlInfo {
        fn parse(der: &[u8]) -> Option<Self> {
            let mut outer = Der::new(der);
            let (body, full) = outer.take(0x30)?;
            if full != der || !outer.is_empty() {
                return None;
            }
            let mut cert = Der::new(body);
            let (_tbs_body, tbs_full) = cert.take(0x30)?;
            let (alg_body, _) = cert.take(0x30)?;
            let (sig_bits, _) = cert.take(0x03)?;
            if !cert.is_empty() || sig_bits.is_empty() || sig_bits[0] != 0 {
                return None;
            }
            let (sig_oid, sig_params) = parse_algorithm_identifier(alg_body)?;
            let parsed = CertificateList::from_der(der).ok()?;
            let issuer = der::Encode::to_der(&parsed.tbs_cert_list.issuer).ok()?;
            let this_update = parsed
                .tbs_cert_list
                .this_update
                .to_unix_duration()
                .as_secs();
            let next_update = parsed
                .tbs_cert_list
                .next_update
                .map(|time| time.to_unix_duration().as_secs());
            let revoked = parsed
                .tbs_cert_list
                .revoked_certificates
                .unwrap_or_default()
                .into_iter()
                .map(|entry| entry.serial_number.as_bytes().to_vec())
                .collect();
            Some(Self {
                tbs: tbs_full.to_vec(),
                issuer,
                sig_oid,
                sig_params: sig_params.to_vec(),
                sig: sig_bits[1..].to_vec(),
                this_update,
                next_update,
                revoked,
            })
        }

        fn verify(&self, issuer: &RawCert) -> bool {
            let Some(alg) = parse_cert_sig_alg(&self.sig_oid, &self.sig_params) else {
                return false;
            };
            let hash = match alg {
                SigAlg::RsaPkcs1(h) | SigAlg::RsaPss(h, _) | SigAlg::Ecdsa(h) => h,
            };
            let digest = hash.digest(&[&self.tbs]);
            verify_digest_signature(
                &issuer.spki,
                &self.sig_oid,
                &self.sig_params,
                &digest,
                hash,
                &self.sig,
            )
            .is_ok()
        }
    }

    fn parse_trust_bundle(data: &[u8]) -> Option<Vec<&[u8]>> {
        if data.is_empty() {
            return Some(Vec::new());
        }
        split_certificates(data)
    }

    pub(super) struct PreparedPolicy {
        anchors: Vec<RawCert>,
        crls: Vec<CrlInfo>,
        instant: u64,
    }
    // Validate the caller's trust inputs independently of the field's integrity
    // status. A malformed policy must not be accepted for an unsigned field.
    pub(super) fn prepare_policy(
        policy: &PdfTrustOptions,
        control: Option<&Control<'_>>,
    ) -> Result<PreparedPolicy> {
        let anchor_slices = parse_trust_bundle(&policy.anchors)
            .ok_or_else(|| Error::argument("Invalid DER root or CRL bundle"))?;
        let crl_slices = parse_trust_bundle(&policy.crls)
            .ok_or_else(|| Error::argument("Invalid DER root or CRL bundle"))?;
        let mut anchors = Vec::new();
        for slice in anchor_slices {
            check_cancelled(control)?;
            anchors.push(parse_anchor(slice)?);
        }
        let mut crls = Vec::new();
        for slice in crl_slices {
            check_cancelled(control)?;
            crls.push(
                CrlInfo::parse(slice)
                    .ok_or_else(|| Error::argument("Invalid DER root or CRL bundle"))?,
            );
        }
        let instant = utc_seconds(policy.time_utc.as_bytes())
            .ok_or_else(|| Error::argument("Invalid verification time"))?;
        Ok(PreparedPolicy {
            anchors,
            crls,
            instant,
        })
    }
    fn check_certificates(
        parsed: &ParsedCms,
        policy: PreparedPolicy,
        report: &mut PdfSignatureReport,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let PreparedPolicy {
            anchors,
            crls,
            instant,
        } = policy;
        let mut path: Vec<RawCert> = vec![parsed.leaf.clone()];
        let mut trusted = false;
        let mut invalid_signature = false;
        let mut visited = Vec::new();
        visited.push(parsed.leaf.der.clone());
        while path.len() < 32 {
            check_cancelled(control)?;
            let current = path.last().expect("nonempty path").clone();
            // Direct trust anchor?
            let mut anchor_hit = None;
            for anchor in &anchors {
                if anchor.subject == current.issuer {
                    match current.verify_signed_by(anchor) {
                        Ok(true) => {
                            anchor_hit = Some(anchor.clone());
                            break;
                        }
                        Ok(false) | Err(_) => invalid_signature = true,
                    }
                }
            }
            if let Some(anchor) = anchor_hit {
                path.push(anchor);
                trusted = true;
                break;
            }
            // Embedded intermediate certificate?
            let mut next = None;
            for cert in &parsed.certs {
                if cert.der == current.der
                    || cert.subject != current.issuer
                    || visited.iter().any(|seen| seen == &cert.der)
                {
                    continue;
                }
                match current.verify_signed_by(cert) {
                    Ok(true) => {
                        next = Some(cert.clone());
                        break;
                    }
                    Ok(false) | Err(_) => invalid_signature = true,
                }
            }
            if let Some(next) = next {
                visited.push(next.der.clone());
                path.push(next);
                continue;
            }
            break;
        }
        report.chain_length = path.len() as u32;
        if !trusted {
            report.chain = if invalid_signature {
                PdfChainState::Invalid
            } else {
                PdfChainState::Untrusted
            };
            report.revocation = PdfRevocationState::Unknown;
            return Ok(());
        }
        // Evaluate validity, usage and CA constraints along the path.
        let tsa = report.timestamp_utc.is_some();
        let mut expired = false;
        let mut future = false;
        let mut usage = false;
        let mut invalid = invalid_signature;
        for (index, cert) in path.iter().enumerate() {
            if cert.not_after < instant {
                expired = true;
            }
            if cert.not_before > instant {
                future = true;
            }
            let is_leaf = index == 0;
            if is_leaf {
                if cert.is_ca {
                    usage = true;
                }
                if let Some(flags) = cert.key_usage
                    && flags & ((1 << 0) | (1 << 1)) == 0
                {
                    usage = true;
                }
            } else {
                if !cert.is_ca {
                    invalid = true;
                }
                if let Some(flags) = cert.key_usage
                    && flags & (1 << 5) == 0
                {
                    invalid = true;
                }
                let sub_ca_count = path[1..index].iter().filter(|item| item.is_ca).count();
                if let Some(limit) = cert.path_len
                    && sub_ca_count > usize::from(limit)
                {
                    invalid = true;
                }
            }
            if let Some(eku) = &cert.eku {
                let purpose = if tsa {
                    "1.3.6.1.5.5.7.3.8"
                } else {
                    "1.3.6.1.5.5.7.3.36"
                };
                if !eku.iter().any(|oid| oid == "2.5.29.37.0" || oid == purpose) {
                    usage = true;
                }
            }
        }
        let chain = if expired {
            PdfChainState::Expired
        } else if future {
            PdfChainState::Future
        } else if usage {
            PdfChainState::Usage
        } else if invalid {
            PdfChainState::Invalid
        } else {
            PdfChainState::Valid
        };
        report.chain = chain;
        if chain == PdfChainState::Valid
            && tsa
            && let Some(timestamp) = report.timestamp_utc.as_deref()
        {
            let issued = utc_seconds(timestamp.as_bytes()).unwrap_or(0);
            let fractional = timestamp.len() > 15;
            if issued > instant || (issued == instant && fractional) {
                report.chain = PdfChainState::Future;
            }
        }
        report.revocation = PdfRevocationState::Unknown;
        if report.chain != PdfChainState::Valid || crls.is_empty() {
            return Ok(());
        }
        // Revocation checking.
        let mut revoked = false;
        for crl in &crls {
            check_cancelled(control)?;
            let Some(issuer) = path
                .iter()
                .find(|cert| cert.subject == crl.issuer && crl.verify(cert))
            else {
                continue;
            };
            for cert in &path {
                if cert.issuer == issuer.subject
                    && crl.revoked.iter().any(|serial| serial == &cert.serial)
                {
                    revoked = true;
                }
            }
        }
        if revoked {
            report.revocation = PdfRevocationState::Revoked;
            return Ok(());
        }
        // Clear requires one fresh, valid CRL for every issuer in the path.
        let mut complete = path.len() >= 2;
        for issuer in &path[1..] {
            check_cancelled(control)?;
            let mut matches = 0usize;
            for crl in &crls {
                if crl.issuer != issuer.subject {
                    continue;
                }
                matches += 1;
                let fresh = crl.this_update <= instant
                    && crl.next_update.is_some_and(|next| next > instant);
                if matches > 1 || !fresh || !crl.verify(issuer) {
                    complete = false;
                }
            }
            if matches == 0 {
                complete = false;
            }
        }
        if complete {
            report.revocation = PdfRevocationState::Clear;
        }
        Ok(())
    }

    fn parse_anchor(slice: &[u8]) -> Result<RawCert> {
        let cert = RawCert::parse(slice)
            .ok_or_else(|| Error::argument("Invalid DER root or CRL bundle"))?;
        if !cert.is_ca {
            return Err(Error::argument("Expected CA trust anchors"));
        }
        if let Some(usage) = cert.key_usage
            && usage & (1 << 5) == 0
        {
            return Err(Error::argument("Expected CA trust anchors"));
        }
        Ok(cert)
    }
}

#[cfg(feature = "crypto")]
use crypto_impl::verify_crypto;
