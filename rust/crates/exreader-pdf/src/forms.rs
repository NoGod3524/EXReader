// SPDX-License-Identifier: MIT

//! AcroForm field snapshots and bounded incremental edits.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled, poll_control};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider as _;
use skrifa::{FontRef as SkrifaFontRef, GlyphId, MetadataProvider};
use unicode_bidi::BidiInfo;
use unicode_segmentation::UnicodeSegmentation;

use crate::edit::{
    EditDocument, PdfDict, PdfKind, PdfValue, RevisionWriter, format_pdf_real, write_dict,
};

/// Issue flag: field or widget actions are present (never executed).
pub const PDF_FORM_ACTIONS: u32 = 1;
/// Issue flag: the document contains XFA.
pub const PDF_FORM_XFA: u32 = 2;
/// Issue flag: field type is unsupported for writing.
pub const PDF_FORM_UNSUPPORTED: u32 = 4;
/// Issue flag: field or widget is a direct object rather than indirect.
pub const PDF_FORM_DIRECT: u32 = 8;

const INHERITED_KEYS: [&[u8]; 8] = [b"FT", b"Ff", b"V", b"DV", b"DA", b"Q", b"MaxLen", b"Opt"];

/// AcroForm field kind matching `exr_pdf_field_kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfFieldKind {
    /// Unknown or absent `/FT`.
    Unknown,
    /// Text field (`/Tx`).
    Text,
    /// Checkbox button (`/Btn`).
    Checkbox,
    /// Radio button group (`/Btn` + Radio).
    Radio,
    /// Choice list or combo box (`/Ch`).
    Choice,
    /// Push button (`/Btn` + Pushbutton).
    PushButton,
    /// Signature field (`/Sig`).
    Signature,
}

/// One choice option with separate export value and display label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfFieldOption {
    /// Export value stored in `/V`.
    pub value: String,
    /// Display label painted in list appearances.
    pub label: String,
}

/// One widget annotation belonging to a terminal field.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfFieldWidget {
    /// Zero-based page index, or `None` when absent from page annotation lists.
    pub page: Option<usize>,
    /// Widget `/Rect` in PDF coordinates.
    pub bounds: [f64; 4],
    /// Button export name excluding `Off`, or `None` for text/choice widgets.
    pub on_state: Option<String>,
}

/// Owned snapshot of one terminal AcroForm field.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfFormField {
    /// Fully qualified dot-separated field name.
    pub name: String,
    /// Field kind.
    pub kind: PdfFieldKind,
    /// Effective `/Ff` bits.
    pub flags: u32,
    /// Combination of `PDF_FORM_*` issue flags.
    pub issues: u32,
    /// Unicode scalar MaxLen limit, or `0` when absent.
    pub max_length: usize,
    /// Current values.
    pub values: Vec<String>,
    /// Default values.
    pub default_values: Vec<String>,
    /// Choice options (export value and label).
    pub options: Vec<PdfFieldOption>,
    /// Associated widgets.
    pub widgets: Vec<PdfFieldWidget>,
}

/// Resource caps for parsing AcroForm trees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfFormOptions {
    /// Maximum terminal fields (default/cap 4096).
    pub max_fields: usize,
    /// Maximum widgets (default/cap 16384).
    pub max_widgets: usize,
    /// Maximum field tree depth (default/cap 64).
    pub max_depth: usize,
    /// Maximum owned text bytes (default/cap 8 MiB).
    pub max_text_bytes: usize,
}

impl Default for PdfFormOptions {
    fn default() -> Self {
        Self {
            max_fields: 4_096,
            max_widgets: 16_384,
            max_depth: 64,
            max_text_bytes: 8 * 1024 * 1024,
        }
    }
}

impl PdfFormOptions {
    pub(crate) fn normalized(self) -> Result<Self> {
        let defaults = Self::default();
        let value = Self {
            max_fields: if self.max_fields == 0 {
                defaults.max_fields
            } else {
                self.max_fields
            },
            max_widgets: if self.max_widgets == 0 {
                defaults.max_widgets
            } else {
                self.max_widgets
            },
            max_depth: if self.max_depth == 0 {
                defaults.max_depth
            } else {
                self.max_depth
            },
            max_text_bytes: if self.max_text_bytes == 0 {
                defaults.max_text_bytes
            } else {
                self.max_text_bytes
            },
        };
        if value.max_fields > defaults.max_fields
            || value.max_widgets > defaults.max_widgets
            || value.max_depth > defaults.max_depth
            || value.max_text_bytes > defaults.max_text_bytes
        {
            return Err(Error::argument(
                "PDF form options exceed implementation caps",
            ));
        }
        Ok(value)
    }
}

/// One requested field change: set the complete value list for `name`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfFormChange {
    /// Fully qualified field name.
    pub name: String,
    /// Replacement values (empty clears the field).
    pub values: Vec<String>,
}

impl PdfFormChange {
    /// Create a single-value change.
    pub fn single(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            values: vec![value.into()],
        }
    }
}

/// A shared font payload used to draw Unicode form appearances as outlines.
#[derive(Debug, Clone)]
pub struct PdfFormFont {
    pub(crate) data: exreader_core::source::FontBytes,
    face_index: u32,
}

impl PdfFormFont {
    /// Create a font reference from owned bytes and a collection face index.
    pub fn from_bytes(data: impl Into<Arc<[u8]>>, face_index: u32) -> Self {
        let bytes: Arc<[u8]> = data.into();
        Self::from_shared(
            exreader_core::source::FontBytes::new(Arc::new(bytes)),
            face_index,
        )
    }

    /// Reuse the backing storage of a layout or host font for this document.
    pub fn from_shared(data: exreader_core::source::FontBytes, face_index: u32) -> Self {
        Self { data, face_index }
    }

    /// Load a font file from disk (up to 128 MiB).
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let bytes = exreader_core::source::read_file_limited(path, Limits::MAX_INPUT)?;
        Ok(Self::from_bytes(Arc::<[u8]>::from(bytes), 0))
    }

    /// Collection face index.
    pub fn face_index(&self) -> u32 {
        self.face_index
    }

    pub(crate) fn font_ref(&self) -> Result<SkrifaFontRef<'_>> {
        SkrifaFontRef::from_index(&self.data, self.face_index)
            .map_err(|_| Error::new(exreader_core::error::Status::Font, "Invalid form font"))
    }
}

/// Options for AcroForm writes.
#[derive(Debug, Clone, Default)]
pub struct PdfFormWriteOptions {
    /// Optional font used for non-ASCII appearances; ASCII uses Helvetica.
    pub font: Option<PdfFormFont>,
}

/// Read an owned AcroForm snapshot from raw unencrypted PDF bytes.
pub fn read_forms(
    data: &[u8],
    options: Option<&PdfFormOptions>,
    control: Option<&Control<'_>>,
) -> Result<Vec<PdfFormField>> {
    let options = options.copied().unwrap_or_default().normalized()?;
    check_cancelled(control)?;
    let mut doc = EditDocument::open_unencrypted(data)?;
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    let model = read_form_model(&mut doc, options, control, false)?;
    Ok(model.fields)
}

pub(crate) fn read_forms_document_bytes(
    data: &[u8],
    options: Option<&PdfFormOptions>,
    control: Option<&Control<'_>>,
) -> Result<Vec<PdfFormField>> {
    let options = options.copied().unwrap_or_default().normalized()?;
    check_cancelled(control)?;
    let mut doc = EditDocument::open(data)?;
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    let model = read_form_model(&mut doc, options, control, false)?;
    Ok(model.fields)
}

#[derive(Debug, Clone)]
pub(crate) struct WidgetEntry {
    pub(crate) id: u32,
    pub(crate) generation: u16,
    pub(crate) raw: PdfValue,
}

#[derive(Debug, Clone)]
pub(crate) struct FormEntry {
    pub(crate) id: u32,
    pub(crate) generation: u16,
    pub(crate) raw: PdfValue,
    pub(crate) inherited: [Option<PdfValue>; 8],
    pub(crate) widgets: Vec<WidgetEntry>,
    pub(crate) parent_actions: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct FormModel {
    pub(crate) fields: Vec<PdfFormField>,
    pub(crate) entries: Vec<FormEntry>,
    pub(crate) acroform_raw: Option<PdfValue>,
    pub(crate) acroform: Option<PdfDict>,
    pub(crate) issues: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ObjectKey {
    Indirect(u32),
    Direct(usize),
}

struct FormReader<'a, 'b> {
    doc: &'b mut EditDocument<'a>,
    options: PdfFormOptions,
    control: Option<&'b Control<'b>>,
    nodes: usize,
    text_bytes: usize,
    widgets: usize,
    issues: u32,
    pages: std::collections::HashMap<ObjectKey, usize>,
    seen: HashSet<ObjectKey>,
    fields: Vec<PdfFormField>,
    entries: Vec<FormEntry>,
}

impl FormReader<'_, '_> {
    fn resolve(&mut self, raw: &PdfValue) -> Result<PdfValue> {
        self.doc.resolve(raw)
    }

    fn key_for(raw: &PdfValue, resolved: &PdfValue) -> ObjectKey {
        if let Some((id, _)) = EditDocument::reference_id(raw) {
            ObjectKey::Indirect(id)
        } else if let Some((id, _)) = EditDocument::reference_id(resolved) {
            ObjectKey::Indirect(id)
        } else {
            ObjectKey::Direct(resolved.span.map_or(0, |span| span.start))
        }
    }

    fn charge(&mut self, amount: usize) -> Result<()> {
        if amount > self.options.max_text_bytes.saturating_sub(self.text_bytes) {
            return Err(Error::limit("PDF form text budget exceeded"));
        }
        self.text_bytes += amount;
        Ok(())
    }

    fn read_text_string(&mut self, raw: Option<&PdfValue>) -> Result<Option<String>> {
        let Some(raw) = raw.cloned() else {
            return Ok(None);
        };
        let resolved = self.resolve(&raw)?;
        if resolved.is_null() {
            return Ok(None);
        }
        let text = resolved.decode_text_string()?;
        if text.len() > 65_536 {
            return Err(Error::limit("PDF annotation text exceeds 64 KiB"));
        }
        self.charge(text.len() + 1)?;
        Ok(Some(text))
    }

    fn read_name_string(&mut self, raw: Option<&PdfValue>) -> Result<Option<String>> {
        let Some(raw) = raw.cloned() else {
            return Ok(None);
        };
        let resolved = self.resolve(&raw)?;
        if resolved.is_null() {
            return Ok(None);
        }
        let name = resolved
            .as_name()
            .ok_or_else(|| Error::format("PDF form value requires a name"))?;
        if name.len() > 65_536 {
            return Err(Error::limit("PDF form name exceeds 64 KiB"));
        }
        let text =
            std::str::from_utf8(name).map_err(|_| Error::encoding("PDF form name is not UTF-8"))?;
        if text.contains('\0') {
            return Err(Error::encoding("PDF form name is not UTF-8"));
        }
        self.charge(name.len() + 1)?;
        Ok(Some(text.to_owned()))
    }

    fn read_uint(&mut self, raw: Option<&PdfValue>) -> Result<u32> {
        let Some(raw) = raw.cloned() else {
            return Ok(0);
        };
        let resolved = self.resolve(&raw)?;
        if resolved.is_null() {
            return Ok(0);
        }
        let value = resolved
            .as_int()
            .ok_or_else(|| Error::format("PDF form integer is out of range"))?;
        u32::try_from(value).map_err(|_| Error::format("PDF form integer is out of range"))
    }

    fn read_values(
        &mut self,
        raw: Option<&PdfValue>,
        name: bool,
        allow_array: bool,
    ) -> Result<Vec<String>> {
        let Some(raw) = raw.cloned() else {
            return Ok(Vec::new());
        };
        let resolved = self.resolve(&raw)?;
        if resolved.is_null() {
            return Ok(Vec::new());
        }
        if let Some(items) = resolved.as_array() {
            if !allow_array {
                return Err(Error::format("PDF form scalar value is an array"));
            }
            if items.len() > 4_096 {
                return Err(Error::limit("PDF form value count exceeds 4096"));
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let value = if name {
                    self.read_name_string(Some(item))?
                } else {
                    self.read_text_string(Some(item))?
                };
                out.push(value.ok_or_else(|| Error::format("PDF form value is null"))?);
            }
            return Ok(out);
        }
        let value = if name {
            self.read_name_string(Some(&resolved))?
        } else {
            self.read_text_string(Some(&resolved))?
        };
        Ok(vec![
            value.ok_or_else(|| Error::format("PDF form value is null"))?,
        ])
    }

    fn read_options(&mut self, raw: Option<&PdfValue>) -> Result<Vec<PdfFieldOption>> {
        let Some(raw) = raw.cloned() else {
            return Ok(Vec::new());
        };
        let resolved = self.resolve(&raw)?;
        if resolved.is_null() {
            return Ok(Vec::new());
        }
        let items = resolved
            .as_array()
            .ok_or_else(|| Error::format("PDF form Opt is not an array"))?;
        if items.len() > 4_096 {
            return Err(Error::limit("PDF form option count exceeds 4096"));
        }
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let entry = self.resolve(item)?;
            let (export_raw, label_raw) = if let Some(pair) = entry.as_array() {
                if pair.len() != 2 {
                    return Err(Error::format("PDF choice option pair is incomplete"));
                }
                (pair[0].clone(), pair[1].clone())
            } else {
                (item.clone(), item.clone())
            };
            let export = self
                .read_text_string(Some(&export_raw))?
                .ok_or_else(|| Error::format("PDF choice option is null"))?;
            let label = self
                .read_text_string(Some(&label_raw))?
                .ok_or_else(|| Error::format("PDF choice option is null"))?;
            out.push(PdfFieldOption {
                value: export,
                label,
            });
        }
        Ok(out)
    }

    fn read_widget(
        &mut self,
        field_index: usize,
        raw: &PdfValue,
        resolved: &PdfValue,
    ) -> Result<()> {
        if self.widgets == self.options.max_widgets {
            return Err(Error::limit("PDF form widget budget exceeded"));
        }
        let dict = resolved
            .as_dict()
            .ok_or_else(|| Error::format("PDF field child is not a dictionary"))?
            .clone();
        let key = Self::key_for(raw, resolved);
        let page = self.pages.get(&key).copied();
        let rect_raw = dict.get(b"Rect").cloned();
        let rect_resolved = match rect_raw {
            Some(raw) => Some(self.resolve(&raw)?),
            None => None,
        };
        let rect_array = rect_resolved
            .as_ref()
            .and_then(PdfValue::as_array)
            .ok_or_else(|| Error::format("PDF form widget Rect is not an array"))?;
        if rect_array.len() != 4 {
            return Err(Error::format("PDF form widget Rect requires four numbers"));
        }
        let mut bounds = [0.0f64; 4];
        for (slot, item) in bounds.iter_mut().zip(rect_array) {
            let value = self.resolve(item)?;
            *slot = value
                .as_number()
                .ok_or_else(|| Error::format("PDF form widget coordinate is not a number"))?;
            if !slot.is_finite() || slot.abs() > Limits::MAX_COORD {
                return Err(Error::limit("PDF form widget bounds exceed limits"));
            }
        }
        if bounds[0] >= bounds[2] || bounds[1] >= bounds[3] {
            return Err(Error::format(
                "PDF form widget bounds require positive area",
            ));
        }
        let mut issues = 0u32;
        for key in [b"A".as_slice(), b"AA"] {
            if let Some(raw) = dict.get(key).cloned()
                && !self.resolve(&raw)?.is_null()
            {
                issues |= PDF_FORM_ACTIONS;
            }
        }
        let ap_raw = dict.get(b"AP").cloned();
        let ap_resolved = match ap_raw {
            Some(raw) => Some(self.resolve(&raw)?),
            None => None,
        };
        if let Some(ap) = &ap_resolved
            && !ap.is_null()
            && ap.as_dict().is_none()
        {
            return Err(Error::format("PDF widget AP is not a dictionary"));
        }
        let field_kind = self.fields[field_index].kind;
        let mut on_state = None;
        if matches!(field_kind, PdfFieldKind::Checkbox | PdfFieldKind::Radio) {
            let ap_dict = match ap_resolved.as_ref().and_then(PdfValue::as_dict) {
                Some(dict) => dict.clone(),
                None => {
                    return Err(Error::format(
                        "PDF button requires named normal appearances",
                    ));
                }
            };
            let normal_raw = ap_dict.get(b"N").cloned();
            let normal = match normal_raw {
                Some(raw) => self.resolve(&raw)?,
                None => PdfValue::null(),
            };
            let normal_dict = normal
                .as_dict()
                .ok_or_else(|| Error::format("PDF button requires named normal appearances"))?
                .clone();
            for (name, _value) in normal_dict.entries() {
                if name.as_slice() == b"Off" {
                    continue;
                }
                if on_state.is_some() {
                    return Err(Error::format("PDF button widget has multiple on states"));
                }
                if name.len() > 65_536 {
                    return Err(Error::limit("PDF form name exceeds 64 KiB"));
                }
                let text = std::str::from_utf8(name)
                    .map_err(|_| Error::encoding("PDF form name is not UTF-8"))?;
                if text.contains('\0') {
                    return Err(Error::encoding("PDF form name is not UTF-8"));
                }
                self.charge(name.len() + 1)?;
                on_state = Some(text.to_owned());
            }
            if on_state.is_none() {
                return Err(Error::format("PDF button widget lacks an on state"));
            }
        }
        self.fields[field_index].issues |= issues;
        if !raw.is_ref() {
            self.fields[field_index].issues |= PDF_FORM_DIRECT;
        }
        self.fields[field_index].widgets.push(PdfFieldWidget {
            page,
            bounds,
            on_state,
        });
        let (id, generation) = match raw.kind {
            PdfKind::Ref(id, generation) => (id, generation),
            _ => (0, 0),
        };
        self.entries[field_index].widgets.push(WidgetEntry {
            id,
            generation,
            raw: raw.clone(),
        });
        self.widgets += 1;
        Ok(())
    }

    fn walk_field(
        &mut self,
        raw: &PdfValue,
        parent: Option<u32>,
        prefix: &str,
        inherited: &[Option<PdfValue>; 8],
        depth: usize,
        issues: u32,
    ) -> Result<()> {
        if depth > self.options.max_depth {
            return Err(Error::limit("PDF field tree depth exceeded"));
        }
        self.nodes += 1;
        if self.nodes > 32_768 {
            return Err(Error::limit("PDF field tree node budget exceeded"));
        }
        if self.nodes.is_multiple_of(256) {
            check_cancelled(self.control)?;
        }
        let resolved = self.resolve(raw)?;
        let dict = resolved
            .as_dict()
            .ok_or_else(|| Error::format("PDF field is not a dictionary"))?
            .clone();
        let key = Self::key_for(raw, &resolved);
        if !self.seen.insert(key) {
            return Err(Error::format(
                "PDF field tree contains a cycle or shared child",
            ));
        }
        let parent_raw = dict.get(b"Parent").cloned();
        let parent_id = match parent_raw {
            Some(raw) => {
                let resolved_parent = self.resolve(&raw)?;
                match Self::key_for(&raw, &resolved_parent) {
                    ObjectKey::Indirect(id) => Some(id),
                    ObjectKey::Direct(_) => {
                        if resolved_parent.is_null() {
                            None
                        } else {
                            return Err(Error::format(
                                "PDF field Parent disagrees with field tree",
                            ));
                        }
                    }
                }
            }
            None => None,
        };
        if parent_id != parent {
            return Err(Error::format("PDF field Parent disagrees with field tree"));
        }
        let mut issues = issues;
        let parent_actions = issues & PDF_FORM_ACTIONS != 0;
        for action_key in [b"A".as_slice(), b"AA"] {
            if let Some(raw) = dict.get(action_key).cloned()
                && !self.resolve(&raw)?.is_null()
            {
                issues |= PDF_FORM_ACTIONS;
            }
        }
        let mut local = inherited.clone();
        for (index, key) in INHERITED_KEYS.iter().enumerate() {
            if let Some(value) = dict.get(key) {
                local[index] = Some(value.clone());
            }
        }
        let partial = self.read_text_string(dict.get(b"T"))?;
        if let Some(partial) = &partial
            && (partial.is_empty() || partial.contains('.'))
        {
            return Err(Error::format(
                "PDF partial field name is empty or contains a dot",
            ));
        }
        let partial_text = partial.as_deref().unwrap_or("");
        let name = if prefix.is_empty() {
            partial_text.to_owned()
        } else if partial_text.is_empty() {
            prefix.to_owned()
        } else {
            format!("{prefix}.{partial_text}")
        };
        if name.len() > 65_536 {
            return Err(Error::limit("PDF qualified field name exceeds 64 KiB"));
        }
        let kids_raw = dict.get(b"Kids").cloned();
        let kids = match kids_raw {
            Some(raw) => {
                let resolved_kids = self.resolve(&raw)?;
                if resolved_kids.is_null() {
                    Vec::new()
                } else {
                    resolved_kids
                        .as_array()
                        .ok_or_else(|| Error::format("PDF field Kids is not an array"))?
                        .to_vec()
                }
            }
            None => Vec::new(),
        };
        let mut child_fields = 0usize;
        let mut child_widgets = 0usize;
        let mut classifications = Vec::with_capacity(kids.len());
        for kid in &kids {
            let resolved_kid = self.resolve(kid)?;
            let kid_dict = resolved_kid
                .as_dict()
                .ok_or_else(|| Error::format("PDF field child is not a dictionary"))?;
            let is_widget_only = kid_dict.get(b"Subtype").and_then(|v| v.as_name())
                == Some(b"Widget".as_slice())
                && !kid_dict.contains(b"T")
                && !kid_dict.contains(b"FT")
                && !kid_dict.contains(b"Kids");
            if is_widget_only {
                child_widgets += 1;
            } else {
                child_fields += 1;
            }
            if child_fields + child_widgets > 32_768 {
                return Err(Error::limit("PDF field child budget exceeded"));
            }
            classifications.push(is_widget_only);
        }
        if child_fields > 0 && child_widgets > 0 {
            return Err(Error::format("PDF field mixes field and widget children"));
        }
        if child_fields > 0 {
            let id = match key {
                ObjectKey::Indirect(id) => Some(id),
                ObjectKey::Direct(_) => None,
            };
            for kid in &kids {
                self.walk_field(kid, id, &name, &local, depth + 1, issues)?;
            }
            return Ok(());
        }
        if child_widgets > 0 && depth + 1 >= self.options.max_depth {
            return Err(Error::limit("PDF widget tree budget exceeded"));
        }
        if name.is_empty() {
            return Err(Error::format("PDF terminal field has no qualified name"));
        }
        if self.fields.len() == self.options.max_fields {
            return Err(Error::limit("PDF form field budget exceeded"));
        }
        if self.fields.iter().any(|field| field.name == name) {
            return Err(Error::format("PDF form qualified names are ambiguous"));
        }
        self.charge(name.len() + 1)?;
        let flags = self.read_uint(local[1].as_ref())?;
        let max_length = self.read_uint(local[6].as_ref())? as usize;
        let ft_resolved = match local[0].as_ref() {
            Some(raw) => Some(self.resolve(raw)?),
            None => None,
        };
        let kind = match ft_resolved.as_ref().and_then(PdfValue::as_name) {
            Some(b"Tx") => PdfFieldKind::Text,
            Some(b"Ch") => PdfFieldKind::Choice,
            Some(b"Sig") => PdfFieldKind::Signature,
            Some(b"Btn") => {
                if flags & (1 << 16) != 0 {
                    PdfFieldKind::PushButton
                } else if flags & (1 << 15) != 0 {
                    PdfFieldKind::Radio
                } else {
                    PdfFieldKind::Checkbox
                }
            }
            Some(_) => PdfFieldKind::Unknown,
            None => {
                if let Some(ft) = ft_resolved.as_ref()
                    && !ft.is_null()
                {
                    return Err(Error::format("PDF field FT is not a name"));
                }
                PdfFieldKind::Unknown
            }
        };
        let mut field_issues = self.issues | issues;
        if !raw.is_ref() {
            field_issues |= PDF_FORM_DIRECT;
        }
        if matches!(
            kind,
            PdfFieldKind::Unknown | PdfFieldKind::Signature | PdfFieldKind::PushButton
        ) {
            field_issues |= PDF_FORM_UNSUPPORTED;
        }
        let mut values = Vec::new();
        let mut default_values = Vec::new();
        let mut options = Vec::new();
        if !matches!(
            kind,
            PdfFieldKind::Unknown | PdfFieldKind::Signature | PdfFieldKind::PushButton
        ) {
            let button = matches!(kind, PdfFieldKind::Checkbox | PdfFieldKind::Radio);
            values = self.read_values(local[2].as_ref(), button, kind == PdfFieldKind::Choice)?;
            default_values =
                self.read_values(local[3].as_ref(), button, kind == PdfFieldKind::Choice)?;
            if kind == PdfFieldKind::Choice {
                options = self.read_options(local[7].as_ref())?;
            }
        }
        for action_key in [b"A".as_slice(), b"AA"] {
            if let Some(raw) = dict.get(action_key).cloned()
                && !self.resolve(&raw)?.is_null()
            {
                field_issues |= PDF_FORM_ACTIONS;
            }
        }
        let field_index = self.fields.len();
        let (field_id, field_generation) = match raw.kind {
            PdfKind::Ref(id, generation) => (id, generation),
            _ => (0, 0),
        };
        self.fields.push(PdfFormField {
            name: name.clone(),
            kind,
            flags,
            issues: field_issues,
            max_length,
            values,
            default_values,
            options,
            widgets: Vec::new(),
        });
        self.entries.push(FormEntry {
            id: field_id,
            generation: field_generation,
            raw: raw.clone(),
            inherited: local,
            widgets: Vec::new(),
            parent_actions,
        });
        if dict.get(b"Subtype").and_then(|v| v.as_name()) == Some(b"Widget".as_slice()) {
            self.read_widget(field_index, raw, &resolved)?;
        }
        for kid in &kids {
            self.nodes += 1;
            if depth == self.options.max_depth || self.nodes > 32_768 {
                return Err(Error::limit("PDF widget tree budget exceeded"));
            }
            let resolved_kid = self.resolve(kid)?;
            let kid_key = Self::key_for(kid, &resolved_kid);
            if !self.seen.insert(kid_key) {
                return Err(Error::format("PDF widget is a cycle or shared child"));
            }
            let kid_dict = resolved_kid
                .as_dict()
                .ok_or_else(|| Error::format("PDF field child is not a dictionary"))?;
            let parent_id = match kid_dict.get(b"Parent").cloned() {
                Some(raw) => {
                    let resolved_parent = self.resolve(&raw)?;
                    match Self::key_for(&raw, &resolved_parent) {
                        ObjectKey::Indirect(id) => Some(id),
                        ObjectKey::Direct(_) => {
                            if resolved_parent.is_null() {
                                None
                            } else {
                                return Err(Error::format(
                                    "PDF widget Parent disagrees with field tree",
                                ));
                            }
                        }
                    }
                }
                None => None,
            };
            let expected = match raw.kind {
                PdfKind::Ref(id, _) => Some(id),
                _ => None,
            };
            if parent_id != expected {
                return Err(Error::format("PDF widget Parent disagrees with field tree"));
            }
            self.read_widget(field_index, kid, &resolved_kid)?;
        }
        Ok(())
    }
}

pub(crate) fn read_form_model(
    doc: &mut EditDocument<'_>,
    options: PdfFormOptions,
    control: Option<&Control<'_>>,
    xfa_only: bool,
) -> Result<FormModel> {
    let catalog = doc.catalog()?;
    let catalog_dict = catalog
        .as_dict()
        .ok_or_else(|| Error::format("PDF catalog is not a dictionary"))?
        .clone();
    let acroform_raw = catalog_dict.get(b"AcroForm").cloned();
    let Some(acroform_raw) = acroform_raw else {
        return Ok(FormModel {
            fields: Vec::new(),
            entries: Vec::new(),
            acroform_raw: None,
            acroform: None,
            issues: 0,
        });
    };
    let acroform_value = doc.resolve(&acroform_raw)?;
    if acroform_value.is_null() {
        return Ok(FormModel {
            fields: Vec::new(),
            entries: Vec::new(),
            acroform_raw: Some(acroform_raw),
            acroform: None,
            issues: 0,
        });
    }
    let acroform = acroform_value
        .as_dict()
        .ok_or_else(|| Error::format("PDF AcroForm is not a dictionary"))?
        .clone();
    if xfa_only {
        let empty_fields = match acroform.get(b"Fields").cloned() {
            None => true,
            Some(raw) => {
                let resolved = doc.resolve(&raw)?;
                match resolved.as_array() {
                    Some(items) => items.is_empty(),
                    None => false,
                }
            }
        };
        if empty_fields {
            return Ok(FormModel {
                fields: Vec::new(),
                entries: Vec::new(),
                acroform_raw: Some(acroform_raw),
                acroform: Some(acroform),
                issues: 0,
            });
        }
    }
    let mut pages = std::collections::HashMap::new();
    let page_refs = doc.pages()?;
    let mut annotation_count = 0usize;
    for (page_index, page) in page_refs.iter().enumerate() {
        let annots = doc.page_annotations_raw(page)?;
        for raw in annots {
            annotation_count += 1;
            if annotation_count > 65_536 {
                return Err(Error::limit("PDF form annotation budget exceeded"));
            }
            let resolved = doc.resolve(&raw)?;
            if resolved.is_null() {
                continue;
            }
            let key = FormReader::key_for(&raw, &resolved);
            if pages.insert(key, page_index).is_some() {
                return Err(Error::format("PDF annotation appears on multiple pages"));
            }
        }
    }
    let mut issues = 0u32;
    if let Some(xfa_raw) = acroform.get(b"XFA").cloned()
        && !doc.resolve(&xfa_raw)?.is_null()
    {
        issues |= PDF_FORM_XFA;
    }
    let fields_raw = acroform
        .get(b"Fields")
        .cloned()
        .ok_or_else(|| Error::format("PDF AcroForm Fields is not an array"))?;
    let fields_value = doc.resolve(&fields_raw)?;
    let fields_array = fields_value
        .as_array()
        .ok_or_else(|| Error::format("PDF AcroForm Fields is not an array"))?
        .to_vec();
    let mut inherited: [Option<PdfValue>; 8] = std::array::from_fn(|_| None);
    inherited[4] = acroform.get(b"DA").cloned();
    inherited[5] = acroform.get(b"Q").cloned();
    let mut reader = FormReader {
        doc,
        options,
        control,
        nodes: 0,
        text_bytes: 0,
        widgets: 0,
        issues,
        pages,
        seen: HashSet::new(),
        fields: Vec::new(),
        entries: Vec::new(),
    };
    for field in &fields_array {
        reader.walk_field(field, None, "", &inherited, 1, 0)?;
    }
    Ok(FormModel {
        fields: reader.fields,
        entries: reader.entries,
        acroform_raw: Some(acroform_raw),
        acroform: Some(acroform),
        issues: reader.issues,
    })
}

/// Write field changes as one incremental revision preserving the input prefix.
pub fn write_forms(
    data: &[u8],
    changes: &[PdfFormChange],
    options: Option<&PdfFormWriteOptions>,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    write_forms_internal(FormWriteMode::Base, data, changes, options, control)
}

/// Write changes including multiline text, comb fields and editable combos.
pub fn write_forms_extended(
    data: &[u8],
    changes: &[PdfFormChange],
    options: Option<&PdfFormWriteOptions>,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    write_forms_internal(FormWriteMode::Extended, data, changes, options, control)
}

/// Write field changes with declarative AcroForm calculation and range actions.
pub fn write_forms_calculated(
    data: &[u8],
    changes: &[PdfFormChange],
    options: Option<&PdfFormWriteOptions>,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    write_forms_internal(FormWriteMode::Calculated, data, changes, options, control)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormWriteMode {
    Base,
    Extended,
    Calculated,
    Xfa,
}

pub(crate) fn write_forms_internal(
    mode: FormWriteMode,
    data: &[u8],
    changes: &[PdfFormChange],
    options: Option<&PdfFormWriteOptions>,
    control: Option<&Control<'_>>,
) -> Result<Vec<u8>> {
    if changes.len() > 4_096 {
        return Err(Error::argument("Invalid PDF form changes"));
    }
    let options = options.cloned().unwrap_or_default();
    if let Some(font) = &options.font {
        let _ = font.font_ref()?;
    }
    check_cancelled(control)?;
    let mut doc = EditDocument::open_unencrypted(data)?;
    poll_control(control, Stage::Read, 0, data.len() as u64)?;
    let model = read_form_model(
        &mut doc,
        PdfFormOptions::default(),
        control,
        mode == FormWriteMode::Xfa,
    )?;
    validate_page_streams(&mut doc, control)?;
    if changes.is_empty() {
        poll_control(control, Stage::Export, data.len() as u64, data.len() as u64)?;
        return Ok(data.to_vec());
    }
    require_no_permission_constraints(&mut doc)?;
    if mode != FormWriteMode::Xfa && model.issues & PDF_FORM_XFA != 0 {
        return Err(Error::unsupported("XFA PDF form editing is unsupported"));
    }
    let mut indices = Vec::with_capacity(changes.len());
    let mut justifications = Vec::with_capacity(changes.len());
    for (index, change) in changes.iter().enumerate() {
        validate_change_text(&change.name, true)?;
        if changes[..index]
            .iter()
            .any(|prior| prior.name == change.name)
        {
            return Err(Error::argument("PDF field changed more than once"));
        }
        if mode == FormWriteMode::Xfa {
            if change.values.len() != 1 {
                return Err(Error::argument("XFA changes require one value"));
            }
            validate_change_text(&change.values[0], false)?;
            if model.fields.is_empty() {
                continue;
            }
        }
        let Some(field_index) = model
            .fields
            .iter()
            .position(|field| field.name == change.name)
        else {
            return Err(Error::argument("PDF form field was not found"));
        };
        let justification = field_justification(&mut doc, &model, field_index)?;
        validate_change(&model, field_index, change, mode, false, justification)?;
        for widget in &model.entries[field_index].widgets {
            check_widget_rotation(&mut doc, &widget.raw)?;
        }
        indices.push(field_index);
        justifications.push(justification);
    }
    if matches!(mode, FormWriteMode::Calculated | FormWriteMode::Xfa) {
        check_signatures(&model)?;
    }
    if mode == FormWriteMode::Xfa {
        // Handled below through prepare_xfa and the shared widget writer.
    }
    let planned;
    let prepared_xfa = if mode == FormWriteMode::Xfa {
        Some(crate::xfa::prepare_xfa(&mut doc, &model, changes, control)?)
    } else {
        None
    };
    let (final_changes, final_indices, final_justifications): (
        &[PdfFormChange],
        &[usize],
        Vec<u32>,
    ) = if mode == FormWriteMode::Calculated {
        planned = crate::form_calc::evaluate_form_calculations(
            &mut doc, &model, changes, &indices, control,
        )?;
        for (change, field_index) in planned
            .changes
            .iter()
            .zip(&planned.indices)
            .skip(changes.len())
        {
            let justification = field_justification(&mut doc, &model, *field_index)?;
            validate_change(&model, *field_index, change, mode, true, justification)?;
            for widget in &model.entries[*field_index].widgets {
                check_widget_rotation(&mut doc, &widget.raw)?;
            }
        }
        let mut justifications = Vec::with_capacity(planned.indices.len());
        for field_index in &planned.indices {
            justifications.push(field_justification(&mut doc, &model, *field_index)?);
        }
        (&planned.changes, &planned.indices, justifications)
    } else {
        (changes, &indices, justifications)
    };
    let mut writer = RevisionWriter::new(&doc);
    let mut work = 0usize;
    for (index, (change, field_index)) in final_changes.iter().zip(final_indices).enumerate() {
        let field = &model.fields[*field_index];
        let entry = &model.entries[*field_index];
        let justification = final_justifications[index];
        if justification > 2 {
            return Err(Error::format("PDF field justification is outside 0 to 2"));
        }
        let button = matches!(field.kind, PdfFieldKind::Checkbox | PdfFieldKind::Radio);
        for widget_index in 0..field.widgets.len() {
            poll_control(
                control,
                Stage::Export,
                widget_index as u64,
                field.widgets.len() as u64,
            )?;
            let off_id = writer.reserve_id()?;
            let on_id = if button {
                Some(writer.reserve_id()?)
            } else {
                None
            };
            append_form_appearance(
                &mut writer,
                off_id,
                field,
                widget_index,
                change,
                false,
                justification,
                &options,
                &mut work,
                control,
            )?;
            if let Some(on_id) = on_id {
                append_form_appearance(
                    &mut writer,
                    on_id,
                    field,
                    widget_index,
                    change,
                    true,
                    justification,
                    &options,
                    &mut work,
                    control,
                )?;
            }
            write_widget_object(
                &mut writer,
                &mut doc,
                &model,
                *field_index,
                widget_index,
                off_id,
                on_id,
                change,
            )?;
        }
        let merged = entry.widgets.iter().any(|widget| widget.id == entry.id);
        if !merged {
            write_field_value_object(&mut writer, &mut doc, &model, *field_index, change)?;
        }
    }
    let xfa_override = match &prepared_xfa {
        Some(prepared) => Some(crate::xfa::write_prepared_xfa_stream(
            &mut writer,
            &mut doc,
            prepared,
            control,
        )?),
        None => None,
    };
    write_acroform_object(&mut writer, &mut doc, &model, xfa_override.as_ref())?;
    writer.finish(&doc, None, None, control)
}

pub(crate) fn resolve_uint(doc: &mut EditDocument<'_>, raw: &PdfValue) -> Result<u32> {
    let resolved = doc.resolve(raw)?;
    if resolved.is_null() {
        return Ok(0);
    }
    let value = resolved
        .as_int()
        .ok_or_else(|| Error::format("PDF form integer is out of range"))?;
    u32::try_from(value).map_err(|_| Error::format("PDF form integer is out of range"))
}

fn field_justification(
    doc: &mut EditDocument<'_>,
    model: &FormModel,
    field_index: usize,
) -> Result<u32> {
    match model.entries[field_index].inherited[5].as_ref() {
        Some(raw) => resolve_uint(doc, raw),
        None => Ok(0),
    }
}

// Incremental revisions retain the original content streams. Refuse to carry
// corrupt page data forward, while read-only form queries stay independent
// of the (potentially large) page contents.
pub(crate) fn validate_page_streams(
    doc: &mut EditDocument<'_>,
    control: Option<&Control<'_>>,
) -> Result<()> {
    if !doc.input().trim_ascii_end().ends_with(b"%%EOF") {
        return Err(Error::format("Trailing data after PDF revision"));
    }
    let mut seen = std::collections::HashSet::new();
    let mut remaining = Limits::MAX_INPUT;
    for page in doc.pages()? {
        check_cancelled(control)?;
        let Some(raw) = page.dict.get(b"Contents") else {
            continue;
        };
        let contents = doc.resolve(raw)?;
        let blocks = contents
            .as_array()
            .unwrap_or_else(|| std::slice::from_ref(raw));
        for block in blocks {
            if let Some(id) = EditDocument::reference_id(block)
                && !seen.insert(id)
            {
                continue;
            }
            let value = doc.resolve(block)?;
            if value.is_null() {
                continue;
            }
            let Some(stream) = value.as_stream() else {
                return Err(Error::format("Invalid PDF page contents"));
            };
            if !stream.dict.contains(b"Filter") {
                continue;
            }
            if matches!(
                stream.dict.get(b"Filter").and_then(PdfValue::as_name),
                Some(b"FlateDecode" | b"Fl")
            ) {
                crate::validate::validate_flate(&stream.data, false, control)?;
            }
            match doc.stream_bytes(&value) {
                Ok(bytes) => {
                    remaining = remaining
                        .checked_sub(bytes.len() as u64)
                        .ok_or_else(|| Error::limit("Page streams exceed the editing budget"))?;
                }
                Err(error) if error.status == exreader_core::error::Status::Unsupported => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

fn require_no_permission_constraints(doc: &mut EditDocument<'_>) -> Result<()> {
    let catalog = doc.catalog()?;
    let Some(dict) = catalog.as_dict() else {
        return Err(Error::format("PDF catalog is not a dictionary"));
    };
    let dict = dict.clone();
    if let Some(raw) = dict.get(b"Perms").cloned() {
        let perms = doc.resolve(&raw)?;
        if !perms.is_null() {
            return Err(Error::format(
                "PDF catalog permission constraints are unsupported for writing",
            ));
        }
    }
    Ok(())
}

fn check_signatures(model: &FormModel) -> Result<()> {
    if let Some(acroform) = &model.acroform
        && let Some(raw) = acroform.get(b"SigFlags")
        && raw.as_int().unwrap_or(0) & 1 != 0
    {
        return Err(Error::unsupported("PDF form contains signatures"));
    }
    for (field, entry) in model.fields.iter().zip(&model.entries) {
        if field.kind == PdfFieldKind::Signature
            && let Some(raw) = entry.inherited[2].as_ref()
        {
            let _ = raw;
            if !matches!(raw.kind, PdfKind::Null) {
                return Err(Error::unsupported("Cannot update a signed PDF form"));
            }
        }
    }
    Ok(())
}

fn validate_change_text(text: &str, nonempty: bool) -> Result<()> {
    if nonempty && text.is_empty() {
        return Err(Error::argument("Missing PDF annotation text"));
    }
    if text.len() > 65_536 {
        return Err(Error::limit("PDF annotation text exceeds 64 KiB"));
    }
    let mut encoded = 2usize;
    for ch in text.chars() {
        encoded += if u32::from(ch) > 0xffff { 4 } else { 2 };
    }
    if encoded > 65_536 {
        return Err(Error::limit("PDF annotation UTF-16 string exceeds 64 KiB"));
    }
    Ok(())
}

fn option_index(field: &PdfFormField, value: &str) -> Option<usize> {
    field
        .options
        .iter()
        .position(|option| option.value == value)
}

pub(crate) fn validate_change(
    model: &FormModel,
    field_index: usize,
    change: &PdfFormChange,
    mode: FormWriteMode,
    derived: bool,
    justification: u32,
) -> Result<()> {
    let field = &model.fields[field_index];
    let allowed = match mode {
        FormWriteMode::Calculated => PDF_FORM_ACTIONS,
        FormWriteMode::Xfa => PDF_FORM_XFA,
        _ => 0,
    };
    if (field.issues & !allowed) != 0 || field.kind == PdfFieldKind::Unknown {
        return Err(Error::unsupported(
            "PDF field has unsupported type, direct objects, XFA or actions",
        ));
    }
    if (field.flags & 1 != 0) && !derived {
        return Err(Error::argument("PDF field is read only"));
    }
    if change.values.len() > 4_096 {
        return Err(Error::argument("Invalid PDF field value list"));
    }
    for (index, value) in change.values.iter().enumerate() {
        validate_change_text(value, false)?;
        if change.values[..index].iter().any(|prior| prior == value) {
            return Err(Error::argument("PDF field values contain a duplicate"));
        }
    }
    if field.flags & 2 != 0
        && (change.values.is_empty()
            || change.values[0].is_empty()
            || (matches!(field.kind, PdfFieldKind::Checkbox | PdfFieldKind::Radio)
                && change.values[0] == "Off"))
    {
        return Err(Error::argument("PDF required field cannot be empty"));
    }
    if !(field.kind == PdfFieldKind::Choice && field.flags & (1 << 21) != 0)
        && change.values.len() > 1
    {
        return Err(Error::argument("PDF field permits one value"));
    }
    if justification > 2 {
        return Err(Error::format("PDF field justification is outside 0 to 2"));
    }
    match field.kind {
        PdfFieldKind::Text => {
            let multiline = field.flags & (1 << 12) != 0;
            let comb = field.flags & (1 << 24) != 0;
            if field.flags & ((1 << 13) | (1 << 20) | (1 << 25)) != 0
                || (mode == FormWriteMode::Base && (multiline || comb))
                || (comb && (multiline || field.max_length == 0 || field.max_length > 4_096))
            {
                return Err(Error::unsupported(
                    "PDF text field mode is not supported for appearance generation",
                ));
            }
            let value = change.values.first().map_or("", String::as_str);
            let scalars = value.chars().count();
            for ch in value.chars() {
                if multiline && matches!(ch, '\n' | '\r') {
                    continue;
                }
                let code = u32::from(ch);
                if code < 32 || code == 127 {
                    return Err(Error::argument("PDF field value contains controls"));
                }
            }
            if field.max_length > 0 && scalars > field.max_length {
                return Err(Error::argument("PDF field value exceeds MaxLen"));
            }
        }
        PdfFieldKind::Choice => {
            let combo = field.flags & (1 << 17) != 0;
            let edit = field.flags & (1 << 18) != 0;
            let multi = field.flags & (1 << 21) != 0;
            if (edit && (mode == FormWriteMode::Base || !combo)) || (combo && multi) {
                return Err(Error::unsupported("Unsupported PDF choice field mode"));
            }
            for (index, option) in field.options.iter().enumerate() {
                if field.options[..index]
                    .iter()
                    .any(|prior| prior.value == option.value)
                {
                    return Err(Error::format("PDF choice export values are ambiguous"));
                }
            }
            for value in &change.values {
                if option_index(field, value).is_none() {
                    if !edit {
                        return Err(Error::argument("PDF choice value is absent from Opt"));
                    }
                    if value.chars().any(|ch| {
                        let code = u32::from(ch);
                        code < 32 || code == 127
                    }) {
                        return Err(Error::argument(
                            "PDF editable combo value contains controls",
                        ));
                    }
                }
            }
        }
        PdfFieldKind::Checkbox | PdfFieldKind::Radio => {
            let value = change.values.first().map(String::as_str);
            let found = change.values.is_empty()
                || value == Some("Off")
                || field
                    .widgets
                    .iter()
                    .any(|widget| widget.on_state.as_deref() == value);
            if !found {
                return Err(Error::argument(
                    "PDF button value is absent from widget on states",
                ));
            }
            if field.kind == PdfFieldKind::Radio
                && field.flags & (1 << 25) == 0
                && !change.values.is_empty()
                && value != Some("Off")
            {
                let matches = field
                    .widgets
                    .iter()
                    .filter(|widget| widget.on_state.as_deref() == value)
                    .count();
                if matches > 1 {
                    return Err(Error::unsupported(
                        "PDF radio value needs an explicit widget selection",
                    ));
                }
            }
            if field.kind == PdfFieldKind::Radio
                && field.flags & (1 << 14) != 0
                && (change.values.is_empty() || value == Some("Off"))
            {
                return Err(Error::argument(
                    "PDF radio group forbids turning all widgets off",
                ));
            }
        }
        _ => {
            return Err(Error::unsupported("Unsupported PDF field type"));
        }
    }
    Ok(())
}

fn check_widget_rotation(doc: &mut EditDocument<'_>, raw_widget: &PdfValue) -> Result<()> {
    let resolved = doc.resolve(raw_widget)?;
    let Some(dict) = resolved.as_dict() else {
        return Ok(());
    };
    let Some(mk_raw) = dict.get(b"MK").cloned() else {
        return Ok(());
    };
    let mk = doc.resolve(&mk_raw)?;
    let Some(mk) = mk.as_dict() else {
        return Ok(());
    };
    if let Some(rotation_raw) = mk.get(b"R").cloned() {
        let rotation = resolve_uint(doc, &rotation_raw)?;
        if rotation != 0 {
            return Err(Error::unsupported(
                "Rotated PDF form widget is unsupported for writing",
            ));
        }
    }
    Ok(())
}

#[derive(Clone)]
struct PathSegment {
    verb: PathVerb,
    points: Vec<[f64; 2]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathVerb {
    Move,
    Line,
    Quad,
    Cubic,
    Close,
}

struct GlyphPen(Vec<PathSegment>);

impl GlyphPen {
    fn push_point(&mut self, verb: PathVerb, point: [f64; 2]) {
        self.0.push(PathSegment {
            verb,
            points: vec![point],
        });
    }
}

impl OutlinePen for GlyphPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.push_point(PathVerb::Move, [f64::from(x), f64::from(y)]);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.push_point(PathVerb::Line, [f64::from(x), f64::from(y)]);
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0.push(PathSegment {
            verb: PathVerb::Quad,
            points: vec![[f64::from(cx), f64::from(cy)], [f64::from(x), f64::from(y)]],
        });
    }

    fn curve_to(&mut self, cx1: f32, cy1: f32, cx2: f32, cy2: f32, x: f32, y: f32) {
        self.0.push(PathSegment {
            verb: PathVerb::Cubic,
            points: vec![
                [f64::from(cx1), f64::from(cy1)],
                [f64::from(cx2), f64::from(cy2)],
                [f64::from(x), f64::from(y)],
            ],
        });
    }

    fn close(&mut self) {
        self.0.push(PathSegment {
            verb: PathVerb::Close,
            points: Vec::new(),
        });
    }
}

fn glyph_outline(font: &PdfFormFont, glyph: GlyphId) -> Result<Vec<PathSegment>> {
    let font_ref = font.font_ref()?;
    let Some(outline) = font_ref.outline_glyphs().get(glyph) else {
        return Ok(Vec::new());
    };
    let mut pen = GlyphPen(Vec::new());
    outline
        .draw(
            DrawSettings::unhinted(Size::new(1_000.0), LocationRef::default()),
            &mut pen,
        )
        .map_err(|_| Error::error_font())?;
    Ok(pen.0)
}

trait ErrorFont {
    fn error_font() -> Self;
}

impl ErrorFont for Error {
    fn error_font() -> Self {
        Error::new(
            exreader_core::error::Status::Font,
            "Font outline extraction failed",
        )
    }
}

const HEX: &[u8; 16] = b"0123456789ABCDEF";

const HELVETICA_WIDTHS: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667,
    611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500,
    222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

fn helvetica_width(byte: u8) -> f64 {
    if (32..=126).contains(&byte) {
        f64::from(HELVETICA_WIDTHS[usize::from(byte - 32)])
    } else {
        600.0
    }
}

fn hidden_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}' | '\u{feff}'
    )
}

fn is_blank_glyph_char(ch: char) -> bool {
    ch.is_whitespace()
}

struct MeasuredChar {
    ch: char,
    advance: f64,
}

fn measure_text(text: &str, options: &PdfFormWriteOptions) -> Result<(f64, Vec<MeasuredChar>)> {
    let bytes = text.as_bytes();
    let mut measured = Vec::new();
    let mut total = 0.0f64;
    if let Some(font) = &options.font {
        let bidi = BidiInfo::new(text, None);
        if bidi.levels.iter().any(|level| level.number() != 0) {
            return Err(Error::unsupported(
                "PDF form directional runs require a bidirectional appearance layout",
            ));
        }
        let font_ref = font.font_ref()?;
        let charmap = font_ref.charmap();
        let upem = f64::from(
            font_ref
                .head()
                .map_err(|_| Error::error_font())?
                .units_per_em(),
        );
        if upem <= 0.0 {
            return Err(Error::new(
                exreader_core::error::Status::Font,
                "Invalid form font unitsPerEm",
            ));
        }
        let metrics = font_ref.glyph_metrics(Size::unscaled(), LocationRef::default());
        for ch in text.chars() {
            if hidden_char(ch) {
                measured.push(MeasuredChar { ch, advance: 0.0 });
                continue;
            }
            let glyph = charmap.map(ch).unwrap_or(GlyphId::new(0));
            if glyph.to_u32() == 0 {
                return Err(Error::unsupported("PDF form appearance font lacks a glyph"));
            }
            let outline = glyph_outline(font, glyph)?;
            if outline.is_empty() && !is_blank_glyph_char(ch) {
                return Err(Error::unsupported(
                    "PDF form appearance requires visible glyph outlines",
                ));
            }
            let advance = f64::from(metrics.advance_width(glyph).unwrap_or(0.0)) * 1000.0 / upem;
            total += advance;
            measured.push(MeasuredChar { ch, advance });
        }
    } else {
        if bytes.iter().any(|byte| !(32..=126).contains(byte)) {
            return Err(Error::unsupported(
                "Unicode PDF form appearance requires a font",
            ));
        }
        for &byte in bytes {
            let advance = helvetica_width(byte);
            total += advance;
            measured.push(MeasuredChar {
                ch: char::from(byte),
                advance,
            });
        }
    }
    Ok((total, measured))
}

fn paint_path(out: &mut Vec<u8>, segments: &[PathSegment], work: &mut usize) -> Result<()> {
    if segments.is_empty() {
        return Ok(());
    }
    if segments.len() > 1_048_576usize.saturating_sub(*work) {
        return Err(Error::limit("PDF form appearance outline budget exceeded"));
    }
    *work += segments.len();
    let mut current = [0.0f64, 0.0];
    for segment in segments {
        match segment.verb {
            PathVerb::Close => out.extend_from_slice(b"h\n"),
            PathVerb::Move => {
                let p = segment.points[0];
                out.extend_from_slice(
                    format!("{} {} m\n", format_pdf_real(p[0]), format_pdf_real(p[1])).as_bytes(),
                );
                current = p;
            }
            PathVerb::Line => {
                let p = segment.points[0];
                out.extend_from_slice(
                    format!("{} {} l\n", format_pdf_real(p[0]), format_pdf_real(p[1])).as_bytes(),
                );
                current = p;
            }
            PathVerb::Quad => {
                let control = segment.points[0];
                let end = segment.points[1];
                let c1 = [
                    current[0] + (control[0] - current[0]) * 2.0 / 3.0,
                    current[1] + (control[1] - current[1]) * 2.0 / 3.0,
                ];
                let c2 = [
                    end[0] + (control[0] - end[0]) * 2.0 / 3.0,
                    end[1] + (control[1] - end[1]) * 2.0 / 3.0,
                ];
                out.extend_from_slice(
                    format!(
                        "{} {} {} {} {} {} c\n",
                        format_pdf_real(c1[0]),
                        format_pdf_real(c1[1]),
                        format_pdf_real(c2[0]),
                        format_pdf_real(c2[1]),
                        format_pdf_real(end[0]),
                        format_pdf_real(end[1])
                    )
                    .as_bytes(),
                );
                current = end;
            }
            PathVerb::Cubic => {
                let c1 = segment.points[0];
                let c2 = segment.points[1];
                let end = segment.points[2];
                out.extend_from_slice(
                    format!(
                        "{} {} {} {} {} {} c\n",
                        format_pdf_real(c1[0]),
                        format_pdf_real(c1[1]),
                        format_pdf_real(c2[0]),
                        format_pdf_real(c2[1]),
                        format_pdf_real(end[0]),
                        format_pdf_real(end[1])
                    )
                    .as_bytes(),
                );
                current = end;
            }
        }
    }
    out.extend_from_slice(b"f\n");
    Ok(())
}

struct AppearancePainter<'a> {
    out: Vec<u8>,
    options: &'a PdfFormWriteOptions,
    work: &'a mut usize,
    control: Option<&'a Control<'a>>,
}

impl AppearancePainter<'_> {
    fn paint_text(
        &mut self,
        text: &str,
        width: f64,
        height: f64,
        justification: u32,
    ) -> Result<()> {
        let (advance, measured) = measure_text(text, self.options)?;
        let mut size = 12.0f64.min(height * 0.65);
        if advance > 0.0 {
            size = size.min(0.01f64.max((width - 4.0) * 1000.0 / advance));
        }
        let mut x = 2.0f64;
        if justification == 1 {
            x = (width - advance * size / 1000.0) * 0.5;
        } else if justification == 2 {
            x = width - 2.0 - advance * size / 1000.0;
        }
        let y = 1.0f64.max((height - size) * 0.5 + size * 0.2);
        check_cancelled(self.control)?;
        if let Some(font) = &self.options.font {
            let font_ref = font.font_ref()?;
            let charmap = font_ref.charmap();
            for item in &measured {
                if hidden_char(item.ch) {
                    continue;
                }
                let glyph = charmap.map(item.ch).unwrap_or(GlyphId::new(0));
                let outline = glyph_outline(font, glyph)?;
                if !outline.is_empty() {
                    self.out.extend_from_slice(
                        format!(
                            "q {} 0 0 {} {} {} cm\n",
                            format_pdf_real(size / 1000.0),
                            format_pdf_real(size / 1000.0),
                            format_pdf_real(x),
                            format_pdf_real(y)
                        )
                        .as_bytes(),
                    );
                    paint_path(&mut self.out, &outline, self.work)?;
                    self.out.extend_from_slice(b"Q\n");
                }
                x += item.advance * size / 1000.0;
            }
        } else {
            self.out.extend_from_slice(
                format!(
                    "BT /Helv {} Tf {} {} Td <",
                    format_pdf_real(size),
                    format_pdf_real(x),
                    format_pdf_real(y)
                )
                .as_bytes(),
            );
            for item in &measured {
                let byte = u8::try_from(u32::from(item.ch)).unwrap_or(0);
                self.out.push(HEX[usize::from(byte >> 4)]);
                self.out.push(HEX[usize::from(byte & 15)]);
            }
            self.out.extend_from_slice(b"> Tj ET\n");
        }
        Ok(())
    }
}

fn wrap_line(
    text: &str,
    limit: f64,
    options: &PdfFormWriteOptions,
    control: Option<&Control<'_>>,
) -> Result<Vec<(usize, usize)>> {
    if text.is_empty() {
        return Ok(vec![(0, 0)]);
    }
    // Build boundary positions at grapheme boundaries and break opportunities.
    let mut boundaries: Vec<(usize, bool)> = Vec::new();
    let mut line_breaks = std::collections::HashSet::new();
    for (index, opportunity) in unicode_linebreak::linebreaks(text) {
        if matches!(
            opportunity,
            unicode_linebreak::BreakOpportunity::Allowed
                | unicode_linebreak::BreakOpportunity::Mandatory
        ) {
            line_breaks.insert(index);
        }
    }
    let mut previous_byte = 0usize;
    let graphemes: Vec<&str> = text.graphemes(true).collect();
    let mut boundary_list = Vec::new();
    for grapheme in graphemes {
        previous_byte += grapheme.len();
        boundary_list.push(previous_byte);
    }
    for &pos in &boundary_list {
        if pos == 0 || pos > text.len() {
            continue;
        }
        if !text.is_char_boundary(pos) {
            continue;
        }
        boundaries.push((pos, line_breaks.contains(&pos)));
    }
    if boundaries.last().map(|(pos, _)| *pos) != Some(text.len()) {
        boundaries.push((text.len(), false));
    }
    // Prefix widths in 1000-em units, defined at every byte offset inside a scalar.
    let mut running = 0.0;
    let mut widths_at = vec![0.0f64; text.len() + 1];
    for (byte_index, ch) in text.char_indices() {
        let width = {
            let (_, measured) = measure_text(&ch.to_string(), options)?;
            measured.first().map_or(0.0, |item| item.advance)
        };
        running += width;
        for slot in widths_at
            .iter_mut()
            .take(byte_index + ch.len_utf8() + 1)
            .skip(byte_index + 1)
        {
            *slot = running;
        }
    }
    let (total, _) = measure_text(text, options)?;
    if total <= limit {
        return Ok(vec![(0, text.len())]);
    }
    let mut rows = Vec::new();
    let mut start = 0usize;
    while start < text.len() {
        check_cancelled(control)?;
        let mut fit = start;
        let mut preferred = start;
        let mut end = text.len();
        let mut ink = start;
        let mut found = false;
        for &(boundary, is_line_break) in &boundaries {
            if boundary <= start {
                continue;
            }
            // Track the last non-space scalar before this boundary.
            let prefix = &text[start..boundary];
            if let Some(last_non_space) = prefix
                .char_indices()
                .filter(|(_, ch)| *ch != ' ')
                .map(|(idx, ch)| start + idx + ch.len_utf8())
                .next_back()
            {
                ink = last_non_space;
            }
            if widths_at[ink] - widths_at[start] > limit {
                if fit == start {
                    end = boundary;
                } else {
                    end = if preferred > start { preferred } else { fit };
                }
                found = true;
                break;
            }
            fit = boundary;
            if is_line_break {
                preferred = boundary;
            }
        }
        if !found {
            end = text.len();
        }
        let mut visible = end;
        while visible > start && text[..visible].ends_with(' ') {
            visible -= 1;
        }
        rows.push((start, visible));
        start = end;
        while start < text.len() && text[start..].starts_with(' ') {
            start += 1;
        }
    }
    if rows.is_empty() {
        rows.push((0, 0));
    }
    Ok(rows)
}

fn paint_cells(
    painter: &mut AppearancePainter<'_>,
    field: &PdfFormField,
    text: &str,
    width: f64,
    height: f64,
    justification: u32,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let comb = field.flags & (1 << 24) != 0;
    let mut rows: Vec<(usize, usize)> = Vec::new();
    let mut offset = 0usize;
    if comb {
        let chars: Vec<(usize, usize)> = text
            .char_indices()
            .map(|(start, ch)| (start, start + ch.len_utf8()))
            .collect();
        if chars.len() > 4_096 {
            return Err(Error::limit("PDF field layout exceeds 4096 rows"));
        }
        rows.extend(chars);
        if justification != 0 {
            offset = field.max_length.saturating_sub(rows.len())
                / if justification == 1 { 2 } else { 1 };
        }
    } else {
        let mut hard = 1usize;
        let bytes = text.as_bytes();
        for index in 0..bytes.len() {
            if bytes[index] == b'\r'
                || (bytes[index] == b'\n' && (index == 0 || bytes[index - 1] != b'\r'))
            {
                hard += 1;
            }
        }
        let size = (18.0f64.min(height / hard as f64)) * 0.65;
        let limit = (width - 4.0).max(0.0) * 1000.0 / size.max(0.01);
        let mut at = 0usize;
        while at <= text.len() {
            let start = at;
            while at < text.len() && !text[at..].starts_with('\n') && !text[at..].starts_with('\r')
            {
                let ch = text[at..].chars().next().unwrap_or('\0');
                at += ch.len_utf8();
            }
            let line_rows = wrap_line(&text[start..at], limit, painter.options, control)?;
            if rows.len() + line_rows.len() > 4_096 {
                return Err(Error::limit("PDF field layout exceeds 4096 rows"));
            }
            rows.extend(line_rows.into_iter().map(|(a, b)| (start + a, start + b)));
            if at >= text.len() {
                break;
            }
            if text[at..].starts_with('\r') {
                at += 1;
                if text[at..].starts_with('\n') {
                    at += 1;
                }
            } else {
                at += 1;
            }
            if at == text.len() {
                rows.push((at, at));
                break;
            }
        }
    }
    if rows.is_empty() {
        rows.push((0, 0));
    }
    for (index, (start, end)) in rows.iter().enumerate() {
        let cell = if comb {
            width / field.max_length.max(1) as f64
        } else {
            width
        };
        let row = if comb {
            height
        } else {
            18.0f64.min(height / rows.len() as f64)
        };
        let x = if comb {
            cell * (offset + index) as f64
        } else {
            0.0
        };
        let y = if comb {
            0.0
        } else {
            height - row * (index + 1) as f64
        };
        painter.out.extend_from_slice(
            format!(
                "q 1 0 0 1 {} {} cm\n",
                format_pdf_real(x),
                format_pdf_real(y)
            )
            .as_bytes(),
        );
        let cell_text = &text[*start..*end];
        painter.paint_text(cell_text, cell, row, if comb { 1 } else { justification })?;
        painter.out.extend_from_slice(b"Q\n");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn append_form_appearance(
    writer: &mut RevisionWriter<'_>,
    object: u32,
    field: &PdfFormField,
    widget_index: usize,
    change: &PdfFormChange,
    selected: bool,
    justification: u32,
    options: &PdfFormWriteOptions,
    work: &mut usize,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let widget = &field.widgets[widget_index];
    let width = widget.bounds[2] - widget.bounds[0];
    let height = widget.bounds[3] - widget.bounds[1];
    let mut out = Vec::new();
    out.extend_from_slice(
        format!(
            "q 1 1 1 rg 0 0 {} {} re f 0 0 0 rg 0 0 0 RG 1 w 0 0 {} {} re S 1 1 {} {} re W n\n",
            format_pdf_real(width),
            format_pdf_real(height),
            format_pdf_real(width),
            format_pdf_real(height),
            format_pdf_real((width - 2.0).max(0.0)),
            format_pdf_real((height - 2.0).max(0.0))
        )
        .as_bytes(),
    );
    {
        let mut painter = AppearancePainter {
            out: Vec::new(),
            options,
            work,
            control,
        };
        let button = matches!(field.kind, PdfFieldKind::Checkbox | PdfFieldKind::Radio);
        let value = change.values.first().map_or("", String::as_str);
        if button {
            if selected {
                painter.out.extend_from_slice(
                    format!(
                        "{} {} m {} {} l {} {} l 2 w S\n",
                        format_pdf_real(width * 0.2),
                        format_pdf_real(height * 0.5),
                        format_pdf_real(width * 0.42),
                        format_pdf_real(height * 0.2),
                        format_pdf_real(width * 0.8),
                        format_pdf_real(height * 0.8)
                    )
                    .as_bytes(),
                );
            }
        } else if field.kind == PdfFieldKind::Text && field.flags & ((1 << 12) | (1 << 24)) != 0 {
            paint_cells(
                &mut painter,
                field,
                value,
                width,
                height,
                justification,
                control,
            )?;
        } else if field.kind == PdfFieldKind::Choice && field.flags & (1 << 17) == 0 {
            let rows = change.values.len().max(1) as f64;
            let row = 16.0f64.min(height / rows);
            for (index, value) in change.values.iter().enumerate() {
                if option_index(field, value).is_none() {
                    continue;
                }
                let label = &field.options[option_index(field, value).unwrap()].label;
                painter.out.extend_from_slice(
                    format!(
                        "q 1 0 0 1 0 {} cm\n",
                        format_pdf_real(height - (index + 1) as f64 * row)
                    )
                    .as_bytes(),
                );
                painter.paint_text(label, width, row, justification)?;
                painter.out.extend_from_slice(b"Q\n");
            }
        } else {
            let mut text = value.to_owned();
            if field.kind == PdfFieldKind::Choice
                && !change.values.is_empty()
                && let Some(index) = option_index(field, value)
            {
                text.clone_from(&field.options[index].label);
            }
            painter.paint_text(&text, width, height, justification)?;
        }
        out.extend_from_slice(&painter.out);
    }
    out.extend_from_slice(b"Q\n");
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "<< /Type /XObject /Subtype /Form /FormType 1 /BBox [0 0 {} {}] /Resources << /Font << /Helv << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> /Length {} >>\nstream\n",
            format_pdf_real(width),
            format_pdf_real(height),
            out.len()
        )
        .as_bytes(),
    );
    body.extend_from_slice(&out);
    body.extend_from_slice(b"endstream");
    writer.append_object(object, 0, &body)
}

pub(crate) fn write_value_entries(
    dict: &mut PdfDict,
    field: &PdfFormField,
    change: &PdfFormChange,
) {
    let button = matches!(field.kind, PdfFieldKind::Checkbox | PdfFieldKind::Radio);
    let value = change.values.first().map_or("", String::as_str);
    let v = if button {
        PdfValue::name(if change.values.is_empty() {
            b"Off".to_vec()
        } else {
            value.as_bytes().to_vec()
        })
    } else if field.kind == PdfFieldKind::Choice && field.flags & (1 << 21) != 0 {
        let mut values = Vec::new();
        for option in &field.options {
            if change.values.iter().any(|item| item == &option.value) {
                values.push(PdfValue::string(crate::edit::encode_pdf_text_string(
                    &option.value,
                )));
            }
        }
        PdfValue::array(values)
    } else {
        PdfValue::string(crate::edit::encode_pdf_text_string(value))
    };
    dict.insert(b"V".to_vec(), v);
    if field.kind == PdfFieldKind::Choice {
        let edit_combo = field.flags & (1 << 18) != 0 && field.flags & (1 << 17) != 0;
        if edit_combo && (change.values.is_empty() || option_index(field, value).is_none()) {
            dict.remove(b"I");
            return;
        }
        let mut indices = Vec::new();
        for (index, option) in field.options.iter().enumerate() {
            if change.values.iter().any(|item| item == &option.value) {
                indices.push(PdfValue::int(i64::try_from(index).unwrap_or(i64::MAX)));
            }
        }
        dict.insert(b"I".to_vec(), PdfValue::array(indices));
    } else {
        dict.remove(b"I");
    }
}

#[allow(clippy::too_many_arguments)]
fn write_widget_object(
    writer: &mut RevisionWriter<'_>,
    doc: &mut EditDocument<'_>,
    model: &FormModel,
    field_index: usize,
    widget_index: usize,
    off_id: u32,
    on_id: Option<u32>,
    change: &PdfFormChange,
) -> Result<()> {
    let field = &model.fields[field_index];
    let entry = &model.entries[field_index];
    let widget_entry = &entry.widgets[widget_index];
    let merged = widget_entry.id == entry.id;
    let resolved_widget = doc.resolve(&widget_entry.raw)?;
    let mut dict = resolved_widget
        .as_dict()
        .ok_or_else(|| Error::format("PDF widget is not a dictionary"))?
        .clone();
    let ap_raw = dict.get(b"AP").cloned();
    let mut ap = match ap_raw {
        Some(raw) => {
            let resolved = doc.resolve(&raw)?;
            resolved.as_dict().cloned().unwrap_or_default()
        }
        None => PdfDict::new(),
    };
    dict.remove(b"AP");
    dict.remove(b"AS");
    if merged {
        dict.remove(b"V");
        dict.remove(b"I");
    }
    let button = matches!(field.kind, PdfFieldKind::Checkbox | PdfFieldKind::Radio);
    if merged {
        write_value_entries(&mut dict, field, change);
    }
    ap.remove(b"N");
    if button {
        let on_id = on_id.ok_or_else(|| Error::format("Missing button appearance"))?;
        let widget = &field.widgets[widget_index];
        let on_state = widget.on_state.as_deref().unwrap_or("Yes");
        let mut normal = PdfDict::new();
        normal.insert(b"Off".to_vec(), PdfValue::reference(off_id, 0));
        normal.insert(on_state.as_bytes().to_vec(), PdfValue::reference(on_id, 0));
        ap.insert(b"N".to_vec(), PdfValue::dict(normal));
        let selected = change.values.first().map(String::as_str) == Some(on_state);
        dict.insert(
            b"AS".to_vec(),
            PdfValue::name(if selected {
                on_state.as_bytes().to_vec()
            } else {
                b"Off".to_vec()
            }),
        );
    } else {
        ap.insert(b"N".to_vec(), PdfValue::reference(off_id, 0));
    }
    dict.insert(b"AP".to_vec(), PdfValue::dict(ap));
    let mut body = Vec::new();
    write_dict(&mut body, &dict, doc.input(), &[]);
    writer.append_object(widget_entry.id, widget_entry.generation, &body)
}

fn write_field_value_object(
    writer: &mut RevisionWriter<'_>,
    doc: &mut EditDocument<'_>,
    model: &FormModel,
    field_index: usize,
    change: &PdfFormChange,
) -> Result<()> {
    let field = &model.fields[field_index];
    let entry = &model.entries[field_index];
    let resolved = doc.resolve(&entry.raw)?;
    let mut dict = resolved
        .as_dict()
        .ok_or_else(|| Error::format("PDF field is not a dictionary"))?
        .clone();
    dict.remove(b"V");
    dict.remove(b"I");
    write_value_entries(&mut dict, field, change);
    let mut body = Vec::new();
    write_dict(&mut body, &dict, doc.input(), &[]);
    writer.append_object(entry.id, entry.generation, &body)
}

fn write_acroform_object(
    writer: &mut RevisionWriter<'_>,
    doc: &mut EditDocument<'_>,
    model: &FormModel,
    xfa_override: Option<&PdfValue>,
) -> Result<()> {
    let Some(acroform) = &model.acroform else {
        return Err(Error::format("PDF AcroForm missing"));
    };
    let Some(raw) = &model.acroform_raw else {
        return Err(Error::format("PDF AcroForm missing"));
    };
    if let Some((id, generation)) = EditDocument::reference_id(raw) {
        let mut dict = acroform.clone();
        dict.remove(b"XFA");
        if let Some(xfa) = xfa_override {
            dict.insert(b"XFA".to_vec(), xfa.clone());
        }
        let mut body = Vec::new();
        write_dict(&mut body, &dict, doc.input(), &[]);
        return writer.append_object(id, generation, &body);
    }
    // Direct AcroForm: allocate a new indirect AcroForm object and rewrite the catalog.
    let mut form_dict = acroform.clone();
    form_dict.remove(b"XFA");
    if let Some(xfa) = xfa_override {
        form_dict.insert(b"XFA".to_vec(), xfa.clone());
    }
    let mut form_body = Vec::new();
    write_dict(&mut form_body, &form_dict, doc.input(), &[]);
    let form_id = writer.reserve_id()?;
    writer.append_object(form_id, 0, &form_body)?;
    let root = doc
        .trailer()
        .get(b"Root")
        .and_then(EditDocument::reference_id)
        .ok_or_else(|| Error::format("Direct PDF catalog is unsupported"))?;
    let catalog = doc.catalog()?;
    let mut catalog_dict = catalog
        .as_dict()
        .ok_or_else(|| Error::format("PDF catalog is not a dictionary"))?
        .clone();
    catalog_dict.remove(b"AcroForm");
    let mut catalog_body = Vec::new();
    write_dict(&mut catalog_body, &catalog_dict, doc.input(), &[]);
    catalog_body.truncate(catalog_body.len().saturating_sub(2));
    catalog_body.extend_from_slice(format!(" /AcroForm {form_id} 0 R >>").as_bytes());
    writer.append_object(root.0, root.1, &catalog_body)
}
