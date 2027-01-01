// SPDX-License-Identifier: MIT

//! Pure-Rust PDF reader, renderer, positioned text extractor, metadata, outlines,
//! and link annotation inspection for EXReader.

// Keep the workspace guide executable without requiring it in published crates.
#![cfg_attr(doctest, doc = include_str!("../../../docs/pdf.md"))]

pub mod annotations_edit;
mod appearance;
mod cmaps;
pub(crate) mod edit;
pub mod encoding;
mod font;
pub(crate) mod form_calc;
pub use font::PdfFallbackFont;
pub mod forms;
pub mod inspect;
pub mod labels;
pub mod metadata;
pub mod metadata_write;
pub mod navigation;
pub mod ocg;
mod predictor;
mod recovery;
pub mod render;
pub mod renderer;
pub mod signatures;
pub mod source;
pub use source::{PdfSourceDocument, PdfSourceOptions};
pub mod text;
mod validate;
pub mod xfa;

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{
    Control, Error, Limits, Result, Stage, Status, check_cancelled, poll_control,
};
use exreader_core::fixed::{
    FixedDocument, FixedPage, FixedText, McidRef, NavigationItem, PageAnnotation, RenderOptions,
    TileRect,
};
use exreader_core::source::{ByteSource, read_file_limited};
use exreader_core::text::MetadataEntry;
use exreader_core::viewport::PageGeometry;
use hayro_interpret::InterpreterSettings;
use hayro_syntax::page::Rotation;
use hayro_syntax::{DecryptionError, LoadPdfError, Pdf};

pub use annotations_edit::{PdfAnnotationWriteOptions, annotation_remove, annotation_write};
pub use forms::{
    PDF_FORM_ACTIONS, PDF_FORM_DIRECT, PDF_FORM_UNSUPPORTED, PDF_FORM_XFA, PdfFieldKind,
    PdfFieldOption, PdfFieldWidget, PdfFormChange, PdfFormField, PdfFormFont, PdfFormOptions,
    PdfFormWriteOptions, read_forms, write_forms, write_forms_calculated, write_forms_extended,
};
pub use inspect::inspect_linearized;
pub use metadata::parse_xmp;
pub use metadata_write::{PdfMetadataChange, metadata_write};
pub use ocg::{OcgItem, read_ocgs};
pub use signatures::{
    PdfChainState, PdfRevocationState, PdfSignatureCheck, PdfSignatureInfo, PdfSignatureReport,
    PdfSignatureState, PdfTrustOptions, read_signatures, verify_signature,
    verify_signature_with_policy,
};
pub use xfa::{
    PDF_XFA_APPROXIMATE, PDF_XFA_HIDDEN, PDF_XFA_MULTILINE, PDF_XFA_READ_ONLY, PDF_XFA_REQUIRED,
    PDF_XFA_WIDGET, PdfXfaCalculation, PdfXfaField, PdfXfaKind, read_xfa, write_xfa,
    write_xfa_calculated, xfa_layout_read,
};

/// Standard-security PDF permission bits from ISO 32000 (`/P`, 1-based bits).
pub const PERMIT_PRINT: u32 = 1 << 2;
/// Modify document contents.
pub const PERMIT_MODIFY: u32 = 1 << 3;
/// Copy or extract text/graphics.
pub const PERMIT_COPY: u32 = 1 << 4;
/// Add or modify annotations.
pub const PERMIT_ANNOTATE: u32 = 1 << 5;
/// Fill existing interactive form fields.
pub const PERMIT_FILL_FORMS: u32 = 1 << 8;
/// Accessibility text/graphics extraction.
pub const PERMIT_ACCESSIBILITY: u32 = 1 << 9;
/// Assemble document pages.
pub const PERMIT_ASSEMBLE: u32 = 1 << 10;
/// High-resolution printing.
pub const PERMIT_PRINT_HIGH_QUALITY: u32 = 1 << 11;

/// Security metadata snapshot matching `exr_pdf_security_info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfSecurityInfo {
    /// Whether the document is encrypted.
    pub encrypted: bool,
    /// Standard security handler revision (`/R`).
    pub revision: u32,
    /// Encryption key length in bits.
    pub key_bits: u32,
    /// Whether owner authentication succeeded (false when unknown).
    pub owner_authenticated: bool,
    /// Raw `/P` permission mask (`u32::MAX` for unencrypted documents).
    pub permissions: u32,
    /// Whether metadata streams are encrypted.
    pub metadata_encrypted: bool,
}

impl Default for PdfSecurityInfo {
    fn default() -> Self {
        Self {
            encrypted: false,
            revision: 0,
            key_bits: 0,
            owner_authenticated: false,
            permissions: u32::MAX,
            metadata_encrypted: false,
        }
    }
}

impl PdfSecurityInfo {
    /// Whether the current credentials permit printing (`PERMIT_PRINT`).
    pub fn can_print(&self) -> bool {
        self.permits(PERMIT_PRINT)
    }

    /// Whether the current credentials permit modifying document contents.
    pub fn can_modify(&self) -> bool {
        self.permits(PERMIT_MODIFY)
    }

    /// Whether the current credentials permit copying/extracting content.
    pub fn can_copy(&self) -> bool {
        self.permits(PERMIT_COPY)
    }

    /// Whether the current credentials permit adding annotations.
    pub fn can_annotate(&self) -> bool {
        self.permits(PERMIT_ANNOTATE)
    }

    /// Whether the current credentials permit filling form fields.
    pub fn can_fill_forms(&self) -> bool {
        self.permits(PERMIT_FILL_FORMS)
    }

    /// Whether the current credentials permit accessibility extraction.
    pub fn can_extract_accessibility(&self) -> bool {
        self.permits(PERMIT_ACCESSIBILITY)
    }

    /// Whether the current credentials permit document assembly.
    pub fn can_assemble(&self) -> bool {
        self.permits(PERMIT_ASSEMBLE)
    }

    /// Whether the current credentials permit high-quality printing.
    pub fn can_print_high_quality(&self) -> bool {
        self.permits(PERMIT_PRINT_HIGH_QUALITY)
    }

    /// Check a standard permission bit. Unencrypted documents and owner
    /// authentication grant all operations.
    pub fn permits(&self, permission: u32) -> bool {
        !self.encrypted || self.owner_authenticated || (self.permissions & permission) != 0
    }
}

/// Options for opening a PDF document (`exr_fixed_open_options`).
#[derive(Clone, Default)]
pub struct PdfOpenOptions {
    /// Optional password for encrypted PDFs, supplied as a Rust string.
    pub password: Option<String>,
    /// Optional interpreter settings override (font/CMap resolvers).
    pub interpreter_settings: Option<InterpreterSettings>,
}

/// Opened PDF document using `hayro-syntax`, `hayro-interpret` and `lopdf`.
pub struct PdfDocument {
    title: String,
    pdf: Pdf,
    pages: Vec<Result<FixedPage>>,
    security: PdfSecurityInfo,
    raw_info: Vec<(Vec<u8>, Vec<u8>)>,
    interpreter_settings: InterpreterSettings,
    annotation_font: bool,
    raw_bytes: Arc<Vec<u8>>,
    decrypted_bytes: Option<Vec<u8>>,
    ocg: Mutex<OcgCache>,
    page_cache: Option<render::PageCache>,
    fonts: render::SharedFonts,
    /// Pages whose content passed strict validation for text extraction.
    checked: Vec<OnceLock<()>>,
    native_reader: bool,
    semantic: OnceLock<Pdf>,
}

#[derive(Default)]
struct OcgCache {
    loaded: bool,
    error: Option<Error>,
    snapshot: Option<ocg::OcgSnapshot>,
    view: ocg::OcgViewState,
    overlay: Option<(usize, u64, Arc<Pdf>)>,
    revision: u64,
}

impl std::fmt::Debug for PdfDocument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PdfDocument")
            .field("title", &self.title)
            .field("pdf_version", &self.pdf_version())
            .field("page_count", &self.pages.len())
            .field("security", &self.security)
            .finish_non_exhaustive()
    }
}

impl PdfDocument {
    /// Open a PDF file from disk using `Limits::MAX_INPUT`.
    pub fn open(
        path: impl AsRef<Path>,
        options: &PdfOpenOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        let path_ref = path.as_ref();
        let title = path_ref
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let bytes = read_file_limited(path_ref, Limits::MAX_INPUT)?;
        Self::open_bytes_with_title(bytes, title, options, control)
    }

    /// Open a PDF from an immutable random-access [`ByteSource`].
    ///
    /// The returned reader borrows the source for the entire session. To retain
    /// an owned source and configure chunk sizes use [`PdfSourceDocument::open`].
    pub fn open_source<'a>(
        source: &'a dyn ByteSource,
        title: impl Into<String>,
        options: &PdfOpenOptions,
        control: Option<&Control<'_>>,
    ) -> Result<PdfSourceDocument<'a>> {
        PdfSourceDocument::borrowed(source, title, options, PdfSourceOptions::default(), control)
    }

    /// Open a PDF from an in-memory byte slice (copied into shared ownership).
    pub fn open_memory(
        data: &[u8],
        options: &PdfOpenOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        if data.len() as u64 > Limits::MAX_INPUT {
            return Err(Error::limit("Input exceeds 128 MiB"));
        }
        Self::open_bytes_with_title(data.to_vec(), String::new(), options, control)
    }

    fn check_open_input(
        data: &[u8],
        options: &PdfOpenOptions,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        check_cancelled(control)?;
        if data.is_empty() {
            return Err(Error::argument("Invalid fixed document bytes"));
        }
        if data.len() as u64 > Limits::MAX_INPUT {
            return Err(Error::limit("Input exceeds 128 MiB"));
        }
        if let Some(ref pw) = options.password
            && pw.len() > Limits::MAX_PASSWORD_BYTES
        {
            return Err(Error::limit("PDF password exceeds 1024 bytes"));
        }
        if !has_pdf_header(data) {
            return Err(Error::format("Invalid PDF header"));
        }
        Ok(())
    }

    /// Open a PDF from owned bytes with an explicit title.
    pub fn open_bytes_with_title(
        data: Vec<u8>,
        title: String,
        options: &PdfOpenOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Self::check_open_input(&data, options, control)?;

        // Framed transports sometimes end inside the final marker. Only
        // the read-side structural parser uses a completed suffix. Retain
        // the unmodified input for interpretation and signature checks.
        let base = data[..data.len().min(1024)]
            .windows(5)
            .position(|w| w == b"%PDF-")
            .unwrap_or_default();
        let framed;
        let validation_input = if let Some(suffix) = framing_suffix(&data, base) {
            framed = [&data[base..], suffix].concat();
            framed.as_slice()
        } else {
            data.as_slice()
        };
        let summary = validate::structure(validation_input, control)?;
        Self::from_validated(data, title, options, control, summary)
    }

    fn from_validated(
        data: Vec<u8>,
        title: String,
        options: &PdfOpenOptions,
        control: Option<&Control<'_>>,
        summary: validate::Summary,
    ) -> Result<Self> {
        let validate::Summary {
            security,
            mut raw_info,
        } = summary;
        check_cancelled(control)?;
        let password = options.password.as_deref().unwrap_or("");
        let normalized;
        let password = if security.revision == 6 {
            normalized = stringprep::saslprep(password)
                .map_err(|_| Error::encoding("Invalid PDF password encoding"))?;
            normalized.as_ref()
        } else {
            password
        };
        let raw_bytes = Arc::new(data);
        let pdf = Pdf::new_with_password(raw_bytes.clone(), password).map_err(|err| match err {
            LoadPdfError::Decryption(DecryptionError::PasswordProtected) => {
                Error::password("Missing or incorrect PDF password")
            }
            LoadPdfError::Decryption(DecryptionError::UnsupportedAlgorithm) => {
                Error::unsupported("Unsupported PDF encryption algorithm")
            }
            LoadPdfError::Decryption(DecryptionError::InvalidEncryption) => {
                Error::format("Invalid PDF encryption dictionary")
            }
            LoadPdfError::Invalid => Error::format("Invalid PDF structure"),
        })?;

        let raw_pages = pdf.pages();
        if raw_pages.is_empty() {
            return Err(Error::format("PDF has no pages"));
        }
        if raw_pages.len() > Limits::MAX_PAGES {
            return Err(Error::limit("Fixed document exceeds 10000 pages"));
        }

        let mut labels = vec![String::new(); raw_pages.len()];
        labels::apply_strings(pdf.xref(), &mut labels, title.len(), control)?;
        let mut pages = Vec::with_capacity(raw_pages.len());
        let mut last_parent = None;
        for (i, page) in raw_pages.iter().enumerate() {
            poll_control(control, Stage::Read, i as u64, raw_pages.len() as u64)?;
            // A valid page tree can contain a disjoint CropBox. Preserve
            // its index and error without discarding unrelated pages.
            pages.push(
                extract_page_geometry(page, &mut last_parent).map(|geometry| FixedPage {
                    id: format!("page-{}", i + 1),
                    label: std::mem::take(&mut labels[i]),
                    geometry,
                }),
            );
        }

        poll_control(control, Stage::Read, pages.len() as u64, pages.len() as u64)?;

        let mut interpreter_settings = options.interpreter_settings.clone().unwrap_or_default();
        cmaps::configure(&mut interpreter_settings);

        let mut security = security;
        let mut decrypted_bytes = None;
        if security.encrypted {
            if let Ok(probe) = lopdf::Document::load_mem(&raw_bytes) {
                security.owner_authenticated = probe.authenticate_owner_password(password).is_ok();
                if security.revision >= 5 && probe.is_encrypted() {
                    lopdf::EncryptionState::decode(&probe, password.as_bytes())
                        .map_err(|_| Error::format("Invalid PDF security data"))?;
                }
            }
            check_cancelled(control)?;
            let mut load_options = lopdf::LoadOptions::with_password(password);
            load_options.strict = false;
            if let Ok(mut loaded) = lopdf::Document::load_mem_with_options(&raw_bytes, load_options)
            {
                let mut decrypted = Vec::new();
                if loaded.save_to(&mut decrypted).is_ok()
                    && let Ok(mut snapshot) = edit::EditDocument::open_unencrypted(&decrypted)
                {
                    raw_info = validate::info(&mut snapshot);
                    decrypted_bytes = Some(decrypted);
                }
            }
        }

        check_cancelled(control)?;
        Ok(Self {
            title,
            pdf,
            native_reader: false,
            checked: (0..pages.len()).map(|_| OnceLock::new()).collect(),
            semantic: OnceLock::new(),
            pages,
            security,
            raw_info,
            interpreter_settings,
            annotation_font: !cfg!(target_arch = "wasm32")
                || options.interpreter_settings.is_some(),
            raw_bytes,
            decrypted_bytes,
            ocg: Mutex::new(OcgCache::default()),
            page_cache: None,
            fonts: render::SharedFonts::default(),
        })
    }

    /// Return security info observed when opening the PDF.
    pub fn security_info(&self) -> PdfSecurityInfo {
        self.security
    }

    /// Return the PDF specification version string (e.g. `"1.7"`).
    pub fn pdf_version(&self) -> &'static str {
        use hayro_syntax::PdfVersion;
        match self.pdf.version() {
            PdfVersion::Pdf10 => "1.0",
            PdfVersion::Pdf11 => "1.1",
            PdfVersion::Pdf12 => "1.2",
            PdfVersion::Pdf13 => "1.3",
            PdfVersion::Pdf14 => "1.4",
            PdfVersion::Pdf15 => "1.5",
            PdfVersion::Pdf16 => "1.6",
            PdfVersion::Pdf17 => "1.7",
            PdfVersion::Pdf20 => "2.0",
        }
    }

    /// Read document outline bookmarks (`parent`, `page`, `title`).
    pub fn outlines(&self, control: Option<&Control<'_>>) -> Result<Vec<NavigationItem>> {
        let index = navigation::build_page_index(self.pdf.pages());
        navigation::read_outlines(self.pdf.xref(), &index, control)
    }

    /// Read flattened outlines and tagged structure tree items plus MCID refs.
    pub fn navigation(
        &self,
        control: Option<&Control<'_>>,
    ) -> Result<(Vec<NavigationItem>, Vec<McidRef>)> {
        let index = navigation::build_page_index(self.pdf.pages());
        navigation::read_navigation(self.pdf.xref(), &index, control)
    }

    /// Read optional-content group presence indicator.
    pub fn has_optional_content_groups(&self) -> bool {
        self.pdf.xref().has_optional_content_groups()
    }

    fn document_bytes(&self) -> Result<&[u8]> {
        if self.security.encrypted {
            self.decrypted_bytes
                .as_deref()
                .ok_or_else(|| Error::format("Authenticated PDF snapshot is unavailable"))
        } else {
            Ok(&self.raw_bytes)
        }
    }

    /// Read AcroForm fields from this opened (including authenticated) document.
    pub fn forms(
        &self,
        options: Option<&PdfFormOptions>,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PdfFormField>> {
        forms::read_forms_document_bytes(self.document_bytes()?, options, control)
    }

    /// Read XFA dataset leaves from this opened (including authenticated) document.
    pub fn xfa(&self, control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
        xfa::read_xfa_document_bytes(self.document_bytes()?, control)
    }

    /// Read an XFA template layout view from this opened document.
    pub fn xfa_layout(&self, control: Option<&Control<'_>>) -> Result<Vec<PdfXfaField>> {
        xfa::xfa_layout_document_bytes(self.document_bytes()?, control)
    }

    /// Preview transient XFA template edits and calculations without creating a revision.
    pub fn xfa_preview(
        &self,
        changes: &[PdfFormChange],
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PdfXfaField>> {
        xfa::xfa_preview_document_bytes(self.document_bytes()?, changes, control)
    }

    /// Read structural signature field information from this opened document.
    pub fn signatures(&self, control: Option<&Control<'_>>) -> Result<Vec<PdfSignatureInfo>> {
        signatures::read_signatures_bytes(self.document_bytes()?, control)
    }

    /// Verify one signature field from this opened document against an optional policy.
    pub fn verify_signature(
        &self,
        index: usize,
        policy: Option<&PdfTrustOptions>,
        control: Option<&Control<'_>>,
    ) -> Result<PdfSignatureReport> {
        signatures::verify_signature_document_bytes(self.document_bytes()?, index, policy, control)
    }

    /// Read optional-content groups in default `/Order`, then unlisted `/OCGs`.
    pub fn ocgs(&self, control: Option<&Control<'_>>) -> Result<Vec<OcgItem>> {
        check_cancelled(control)?;
        self.ensure_ocg(true, control)?;
        let cache = self
            .ocg
            .lock()
            .map_err(|_| Error::format("PDF OCG state lock poisoned"))?;
        Ok(cache
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.items.clone())
            .unwrap_or_default())
    }

    /// Change one indirect optional-content group's view visibility.
    ///
    /// `1` shows the group, `0` hides it and `-1` restores its initial state.
    pub fn set_layer_visibility(
        &self,
        object_number: u32,
        visible: i32,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        check_cancelled(control)?;
        if !(-1..=1).contains(&visible) {
            return Err(Error::argument("Invalid PDF layer visibility"));
        }
        self.ensure_ocg(true, control)?;
        let mut cache = self
            .ocg
            .lock()
            .map_err(|_| Error::format("PDF OCG state lock poisoned"))?;
        cache.view.set_visibility(object_number, visible)?;
        cache.overlay = None;
        cache.revision = cache.revision.wrapping_add(1);
        Ok(())
    }

    /// Return the current view visibility for one indirect optional-content group.
    pub fn layer_visibility(&self, object_number: u32) -> Result<bool> {
        self.ensure_ocg(true, None)?;
        let cache = self
            .ocg
            .lock()
            .map_err(|_| Error::format("PDF OCG state lock poisoned"))?;
        cache.view.visibility(object_number)
    }

    fn ocg_source_bytes(&self) -> Option<&[u8]> {
        if self.security.encrypted {
            self.decrypted_bytes.as_deref()
        } else {
            Some(&self.raw_bytes)
        }
    }

    fn ensure_ocg(&self, strict: bool, control: Option<&Control<'_>>) -> Result<()> {
        check_cancelled(control)?;
        {
            let cache = self
                .ocg
                .lock()
                .map_err(|_| Error::format("PDF OCG state lock poisoned"))?;
            if cache.loaded {
                if strict && let Some(error) = &cache.error {
                    return Err(error.clone());
                }
                return Ok(());
            }
        }
        let result = match self.ocg_source_bytes() {
            Some(bytes) => ocg::read_ocg_snapshot(bytes, control),
            None => Err(Error::format(
                "Authenticated PDF OCG snapshot is unavailable",
            )),
        };
        if let Err(error) = &result
            && error.status == Status::Cancelled
        {
            return Err(error.clone());
        }
        let mut cache = self
            .ocg
            .lock()
            .map_err(|_| Error::format("PDF OCG state lock poisoned"))?;
        if cache.loaded {
            return if strict {
                cache.error.clone().map_or(Ok(()), Err)
            } else {
                Ok(())
            };
        }
        cache.loaded = true;
        match result {
            Ok(snapshot) => {
                cache.view = ocg::OcgViewState::from_snapshot(&snapshot);
                cache.snapshot = Some(snapshot);
                cache.error = None;
                Ok(())
            }
            Err(error) => {
                cache.error = Some(error.clone());
                if strict { Err(error) } else { Ok(()) }
            }
        }
    }

    fn loaded_ocg_view(&self) -> Option<ocg::OcgViewState> {
        let cache = self.ocg.lock().ok()?;
        if cache.loaded && cache.error.is_none() && cache.snapshot.is_some() {
            Some(cache.view.clone())
        } else {
            None
        }
    }

    /// Retain up to eight recent pages or tiles and 24 sampled image
    /// XObjects within 8 MiB of pixels. Images may use at most half this
    /// budget. Use only with stable font resolvers. Optional content,
    /// host callbacks and custom render budgets always take the full path.
    #[must_use]
    pub fn with_page_cache(mut self) -> Self {
        if !self.has_optional_content_groups() {
            self.page_cache = Some(render::PageCache::default());
        }
        self
    }

    /// Retained file bytes, page records and cached bitmaps, excluding decoder internals.
    pub fn memory_size(&self) -> usize {
        size_of::<Self>()
            + self
                .page_cache
                .as_ref()
                .map_or(0, render::PageCache::memory_size)
            + self.fonts.memory_size()
            + self.raw_bytes.capacity()
            + self.decrypted_bytes.as_ref().map_or(0, Vec::capacity)
            + self.title.capacity()
            + self.pages.capacity() * size_of::<Result<FixedPage>>()
            + self
                .pages
                .iter()
                .flatten()
                .map(|p| p.id.capacity() + p.label.capacity())
                .sum::<usize>()
    }

    /// Draw page primitives in PDF space under the supplied affine transform.
    /// This runs the same interpreter as [`FixedDocument::render`], including
    /// optional-content overrides and annotation appearances, without an
    /// implicit page clip.
    pub fn draw(
        &self,
        page: usize,
        matrix: [f64; 6],
        device: &mut dyn renderer::PdfDevice,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        check_cancelled(control)?;
        let annotations = self.check_annotation_objects(page, control)?;
        self.page_at(page)?;
        let overlay = self.overlay(page, matrix[0].hypot(matrix[1]), annotations, control)?;
        let doc = overlay.as_deref().unwrap_or(&self.pdf);
        let raw = doc
            .pages()
            .get(page)
            .ok_or_else(|| Error::argument("Invalid PDF page"))?;
        renderer::interpreter::interpret_page(
            raw,
            matrix,
            renderer::interpreter::PageTarget::Device(device),
            &renderer::interpreter::InterpretOptions {
                native_reader: self.native_reader,
                tile: None,
                settings: &self.interpreter_settings,
                font_checks: overlay.is_none().then_some(&self.fonts.checks),
                control,
            },
        )
    }
    fn overlay(
        &self,
        page: usize,
        zoom: f64,
        annotations: bool,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Arc<Pdf>>> {
        if !annotations && !self.has_optional_content_groups() {
            return Ok(None);
        }
        self.ensure_ocg(false, control)?;
        let lock = || {
            self.ocg
                .lock()
                .map_err(|_| Error::format("PDF view lock poisoned"))
        };
        let (view, revision) = {
            let cache = lock()?;
            if let Some((index, scale, pdf)) = &cache.overlay
                && *index == page
                && *scale == zoom.to_bits()
            {
                return Ok(Some(pdf.clone()));
            }
            (cache.view.clone(), cache.revision)
        };
        let params = appearance::View {
            page,
            zoom,
            rotation: self.page_at(page)?.geometry.rotation,
            font: self.annotation_font,
            settings: &self.interpreter_settings,
        };
        let copy = ocg::build_view_pdf(self.document_bytes()?, &view, params, control)?;
        let pdf = Arc::new(
            Pdf::new(copy).map_err(|_| Error::format("Failed to reopen PDF render view"))?,
        );
        let mut cache = lock()?;
        if cache.revision == revision {
            cache.overlay = Some((page, zoom.to_bits(), pdf.clone()));
        }
        Ok(Some(pdf))
    }
    fn render_view(
        &self,
        page: usize,
        scale: f64,
        tile: Option<TileRect>,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        let draw = |cache: Option<&render::PageCache>| {
            let annotations = self.check_annotation_objects(page, control)?;
            let geometry = self.page_at(page)?.geometry;
            let overlay = self.overlay(page, scale * geometry.unit_scale, annotations, control)?;
            let pdf = overlay.as_deref().unwrap_or(&self.pdf);
            let raw_page = pdf
                .pages()
                .get(page)
                .ok_or_else(|| Error::argument("PDF page is out of range"))?;
            render::render_with_policy(
                self.native_reader,
                raw_page,
                &geometry,
                scale,
                tile,
                options,
                &self.interpreter_settings,
                control,
                // Overlay PDFs own separate xrefs and may reuse object IDs.
                cache.filter(|_| overlay.is_none()),
                &self.fonts,
                overlay.is_none().then_some(&self.fonts.checks),
            )
        };
        if let Some(cache) = &self.page_cache {
            cache.render(page, scale, tile, options, control, draw)
        } else {
            draw(None)
        }
    }
}

impl FixedDocument for PdfDocument {
    fn title(&self) -> &str {
        &self.title
    }

    fn page_count(&self) -> usize {
        self.pages.len()
    }

    fn page_at(&self, page: usize) -> Result<FixedPage> {
        self.pages
            .get(page)
            .cloned()
            .ok_or_else(|| Error::argument("PDF page is out of range"))?
    }

    fn pages(&self) -> Result<Vec<FixedPage>> {
        self.pages.iter().cloned().collect()
    }

    fn render(
        &self,
        page: usize,
        scale: f64,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        self.render_view(page, scale, None, options, control)
    }

    fn render_tile(
        &self,
        page: usize,
        scale: f64,
        tile: TileRect,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        self.render_view(page, scale, Some(tile), options, control)
    }

    fn load_text(&self, page: usize, control: Option<&Control<'_>>) -> Result<FixedText> {
        let raw_page = self
            .pdf
            .pages()
            .get(page)
            .ok_or_else(|| Error::argument("PDF page is out of range"))?;
        validate::page_content(
            raw_page,
            self.checked.get(page),
            self.native_reader,
            control,
        )?;
        let raw_page = if self.has_optional_content_groups() {
            if self.semantic.get().is_none() {
                let data = ocg::semantic_pdf(self.document_bytes()?, control)?;
                let pdf = Pdf::new(data).map_err(|_| Error::format("Invalid PDF semantic view"))?;
                self.semantic.get_or_init(|| pdf);
            }
            self.semantic
                .get()
                .and_then(|pdf| pdf.pages().get(page))
                .ok_or_else(|| Error::format("Missing PDF semantic page"))?
        } else {
            raw_page
        };
        text::extract_with_policy(
            raw_page,
            &self.interpreter_settings,
            control,
            self.native_reader,
        )
    }

    fn load_metadata(&self, control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
        metadata::read_metadata(&self.pdf, &self.raw_info, control)
    }

    fn load_annotations(
        &self,
        page: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PageAnnotation>> {
        let index = navigation::build_page_index(self.pdf.pages());
        self.annotations_with_index(page, &index, control)
    }
}

impl PdfDocument {
    // A parser may skip an unreadable object just as it skips a dangling
    // reference. Consult the strict reader only for such ambiguous entries.
    // Report whether drawing needs an annotated view. Links without an
    // appearance remain available for navigation but produce no ink, so
    // they need neither a PDF revision nor a second parser for each page.
    fn check_annotation_objects(&self, page: usize, control: Option<&Control<'_>>) -> Result<bool> {
        use hayro_syntax::object::{Array, Name, Object};
        check_cancelled(control)?;
        if let Some(items) = self
            .pdf
            .pages()
            .get(page)
            .and_then(|p| p.raw().get::<Array<'_>>(b"Annots"))
        {
            let limit = Limits::MAX_ANNOTATIONS + 1;
            let raw = items.raw_iter().take(limit).count();
            if raw >= limit {
                return Err(Error::limit("PDF page exceeds 4096 annotations"));
            }
            // Retain annotation progress callbacks and strict validation
            // for ambiguous resources, active appearances and layer state.
            let mut needs_view = control.is_some();
            let mut count = 0;
            for entry in items.filter_iter::<Object<'_>>().take(limit) {
                count += 1;
                needs_view |= !matches!(entry, Object::Dict(d)
                    if !d.contains_key(b"AP") && !d.contains_key(b"OC")
                    && d.get::<Name<'_>>(b"Subtype").as_deref() == Some(b"Link"));
            }
            if raw != count {
                edit::EditDocument::open(self.document_bytes()?)?
                    .check_annotation_objects(page, control)?;
                return Ok(true);
            }
            return Ok(needs_view);
        }
        Ok(false)
    }

    fn annotations_with_index(
        &self,
        page: usize,
        index: &std::collections::HashMap<hayro_syntax::object::ObjectIdentifier, usize>,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PageAnnotation>> {
        let raw_page = self
            .pdf
            .pages()
            .get(page)
            .ok_or_else(|| Error::argument("PDF page is out of range"))?;
        self.ensure_ocg(false, control)?;
        let view = self.loaded_ocg_view().filter(|view| !view.is_empty());
        let xref = self.pdf.xref();
        let filter = |dict: &hayro_syntax::object::Dict<'_>| -> Result<bool> {
            match &view {
                Some(view) => ocg::hayro_annotation_visible(xref, view, dict),
                None => Ok(true),
            }
        };
        self.check_annotation_objects(page, control)?;
        navigation::read_page_annotations_filtered(raw_page, xref, index, control, Some(&filter))
    }
}

fn framing_suffix(data: &[u8], base: usize) -> Option<&'static [u8]> {
    if base == 0 {
        return None;
    }
    if data.ends_with(b"%%E") {
        Some(b"OF")
    } else if data.ends_with(b"%%EO") {
        Some(b"F")
    } else {
        None
    }
}

fn has_pdf_header(data: &[u8]) -> bool {
    let window = &data[..data.len().min(1024)];
    window.windows(5).any(|w| w == b"%PDF-")
}

// Accumulate PDF decimals left to right as in the native reader.
// A single division by 10^n can differ by one ulp at a pixel or word boundary.
fn decimal(raw: &[u8]) -> Option<f64> {
    let (negative, digits) = match raw {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, raw),
    };
    let mut value = 0.;
    let mut fraction = None;
    let mut count = 0;
    for &byte in digits {
        if byte == b'.' && fraction.is_none() {
            fraction = Some(0.1);
            continue;
        }
        if !byte.is_ascii_digit() || count >= 32 {
            return None;
        }
        count += 1;
        let digit = f64::from(byte - b'0');
        if let Some(place) = fraction {
            value += digit * place;
            fraction = Some(place * 0.1);
        } else {
            value = value * 10. + digit;
        }
    }
    (count > 0).then_some(if negative { -value } else { value })
}

#[derive(Clone, Copy, Default)]
struct InheritedBoxes {
    media: Option<[f64; 4]>,
    crop: Option<[f64; 4]>,
}

fn extract_page_geometry(
    page: &hayro_syntax::page::Page<'_>,
    last_parent: &mut Option<(hayro_syntax::object::ObjRef, InheritedBoxes)>,
) -> Result<PageGeometry> {
    use hayro_syntax::object::{Array, Dict};

    fn read_box(dict: &Dict<'_>, key: &[u8]) -> Option<[f64; 4]> {
        // Resolve the actual PDF objects first, including indirect arrays.
        // Keep those values when an element is itself an indirect reference.
        let resolved = dict.get::<[f64; 4]>(key)?;
        let array = dict.get::<Array<'_>>(key)?;
        let raw = array.data();
        if raw.len() > 4096 {
            return Some(resolved);
        }
        let mut tokens = raw
            .split(|&v| matches!(v, b'\n' | b'\r'))
            .flat_map(|line| {
                line.split(|&byte| byte == b'%')
                    .next()
                    .unwrap_or_default()
                    .split(|&byte| matches!(byte, 0 | 9 | 12 | 32))
            })
            .filter(|token| !token.is_empty());
        let mut result = [0.; 4];
        for value in &mut result {
            let Some(number) = tokens.next().and_then(decimal) else {
                return Some(resolved);
            };
            *value = number;
        }
        if tokens.next().is_none() {
            Some(result)
        } else {
            Some(resolved)
        }
    }

    let mut media = read_box(page.raw(), b"MediaBox");
    let mut crop = read_box(page.raw(), b"CropBox");
    if media.is_none() || crop.is_none() {
        // Resolving a parent can rescan its entire Kids array. Remember
        // inherited values, including absent boxes, for adjacent siblings.
        // A box supplied by the child must never enter this cache.
        let key = page.raw().get_ref(b"Parent");
        let inherited = if let Some((id, boxes)) = *last_parent
            && key == Some(id)
        {
            boxes
        } else {
            let mut node = page.raw().clone();
            let mut boxes = InheritedBoxes::default();
            for _ in 1..128 {
                let Some(parent) = node.get::<Dict<'_>>(b"Parent") else {
                    break;
                };
                boxes.media = boxes.media.or_else(|| read_box(&parent, b"MediaBox"));
                boxes.crop = boxes.crop.or_else(|| read_box(&parent, b"CropBox"));
                if boxes.media.is_some() && boxes.crop.is_some() {
                    break;
                }
                node = parent;
            }
            *last_parent = key.map(|id| (id, boxes));
            boxes
        };
        media = media.or(inherited.media);
        crop = crop.or(inherited.crop);
    }
    let normalize = |[x, y, x2, y2]: [f64; 4]| [x.min(x2), y.min(y2), x.max(x2), y.max(y2)];
    let media = normalize(media.unwrap_or_else(|| {
        let fallback = page.media_box();
        [fallback.x0, fallback.y0, fallback.x1, fallback.y1]
    }));
    let crop = normalize(crop.unwrap_or(media));
    let x0 = crop[0].max(media[0]);
    let y0 = crop[1].max(media[1]);
    let x1 = crop[2].min(media[2]);
    let y1 = crop[3].min(media[3]);
    if !x0.is_finite()
        || !y0.is_finite()
        || !x1.is_finite()
        || !y1.is_finite()
        || x0 >= x1
        || y0 >= y1
    {
        return Err(Error::new(
            Status::Format,
            "PDF page crop has no MediaBox intersection",
        ));
    }
    let user_unit = page.raw().get::<f64>(b"UserUnit").unwrap_or(1.0);
    if !user_unit.is_finite() || user_unit <= 0.0 || user_unit > Limits::MAX_COORD {
        return Err(Error::format("Invalid PDF UserUnit"));
    }
    let rotation = match page.rotation() {
        Rotation::None => 0,
        Rotation::Horizontal => 90,
        Rotation::Flipped => 180,
        Rotation::FlippedHorizontal => 270,
    };
    let geometry = PageGeometry::y_up([x0, y0, x1, y1], user_unit, rotation);
    geometry.validate()?;
    Ok(geometry)
}

/// Whether this build includes the local certificate verification backend.
pub const CRYPTO_AVAILABLE: bool = cfg!(feature = "crypto");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_only_pages_keep_links_without_an_overlay() {
        let pdf = include_bytes!("../../../../tests/fixtures/pdf-reader-links.pdf");
        let doc = PdfDocument::open_reader_memory(pdf, &PdfOpenOptions::default(), None).unwrap();
        assert!(!doc.check_annotation_objects(0, None).unwrap());
        let options = RenderOptions::default();
        let page = doc.render(0, 1., &options, None).unwrap();
        assert!(doc.ocg.lock().unwrap().overlay.is_none());
        let links = doc.load_annotations(0, None).unwrap();
        assert_ne!(links.len(), 0);
        // The path with an observation callback still builds the full view.
        let control = Control::with_cancel(&|| false);
        assert!(doc.check_annotation_objects(0, Some(&control)).unwrap());
        let observed = doc.render(0, 1., &options, Some(&control)).unwrap();
        assert!(doc.ocg.lock().unwrap().overlay.is_some());
        assert_eq!(page.pixels, observed.pixels);
    }
}
