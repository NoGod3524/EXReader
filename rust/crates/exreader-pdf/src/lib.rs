// SPDX-License-Identifier: MIT

//! Pure-Rust PDF reader, renderer, positioned text extractor, metadata, outlines,
//! and link annotation inspection for EXReader.

pub mod encoding;
pub mod inspect;
pub mod labels;
pub mod metadata;
pub mod navigation;
pub mod render;
pub mod text;

use std::path::Path;

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{
    Control, Error, Limits, Result, Stage, Status, check_cancelled, poll_control,
};
use exreader_core::fixed::{
    FixedDocument, FixedPage, FixedText, McidRef, NavigationItem, PageAnnotation, RenderOptions,
    TileRect,
};
use exreader_core::source::{ByteSource, read_all_limited, read_file_limited};
use exreader_core::text::MetadataEntry;
use exreader_core::viewport::PageGeometry;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::page::Rotation;
use hayro::hayro_syntax::{DecryptionError, LoadPdfError, Pdf};

pub use inspect::inspect_linearized;
pub use metadata::parse_xmp;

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

/// Options for opening a PDF document (`exr_fixed_open_options`).
#[derive(Clone, Default)]
pub struct PdfOpenOptions {
    /// Optional UTF-8/byte password for encrypted PDFs.
    pub password: Option<String>,
    /// Optional interpreter settings override (font/CMap resolvers).
    pub interpreter_settings: Option<InterpreterSettings>,
}

/// Opened PDF document backed by pure-Rust `hayro` 0.10 and `lopdf` 0.48.
pub struct PdfDocument {
    title: String,
    pdf: Pdf,
    pages: Vec<FixedPage>,
    security: PdfSecurityInfo,
    raw_info: Vec<(Vec<u8>, Vec<u8>)>,
    interpreter_settings: InterpreterSettings,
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
    pub fn open_source(
        source: &dyn ByteSource,
        title: impl Into<String>,
        options: &PdfOpenOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let bytes = read_all_limited(source, Limits::MAX_INPUT, control)?;
        Self::open_bytes_with_title(bytes, title.into(), options, control)
    }

    /// Open a PDF from an in-memory byte slice (copied into shared ownership).
    pub fn open_memory(
        data: &[u8],
        options: &PdfOpenOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Self::open_bytes_with_title(data.to_vec(), String::new(), options, control)
    }

    /// Open a PDF from owned bytes with an explicit title.
    pub fn open_bytes_with_title(
        data: Vec<u8>,
        title: String,
        options: &PdfOpenOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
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
        if !has_pdf_header(&data) {
            return Err(Error::format("Invalid PDF header"));
        }

        let trailer = inspect::inspect_trailer(&data);
        let security =
            trailer
                .as_ref()
                .map_or_else(PdfSecurityInfo::default, |t| PdfSecurityInfo {
                    encrypted: t.encrypted,
                    revision: t.revision,
                    key_bits: t.key_bits,
                    owner_authenticated: false,
                    permissions: t.permissions,
                    metadata_encrypted: t.metadata_encrypted,
                });
        let raw_info = trailer.map(|t| t.raw_info).unwrap_or_default();

        let password = options.password.as_deref().unwrap_or("");
        let pdf = Pdf::new_with_password(data, password).map_err(|err| match err {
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

        let mut pages = Vec::with_capacity(raw_pages.len());
        for (i, page) in raw_pages.iter().enumerate() {
            poll_control(control, Stage::Read, i as u64, raw_pages.len() as u64)?;
            let geometry = extract_page_geometry(page)?;
            pages.push(FixedPage {
                id: format!("page-{}", i + 1),
                label: String::new(),
                geometry,
            });
        }

        labels::apply_page_labels(pdf.xref(), &mut pages, title.len(), control)?;
        poll_control(control, Stage::Read, pages.len() as u64, pages.len() as u64)?;

        let interpreter_settings = options.interpreter_settings.clone().unwrap_or_default();

        Ok(Self {
            title,
            pdf,
            pages,
            security,
            raw_info,
            interpreter_settings,
        })
    }

    /// Return security info observed when opening the PDF.
    pub fn security_info(&self) -> PdfSecurityInfo {
        self.security
    }

    /// Return the PDF specification version string (e.g. `"1.7"`).
    pub fn pdf_version(&self) -> &'static str {
        use hayro::hayro_syntax::PdfVersion;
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
            .ok_or_else(|| Error::argument("PDF page is out of range"))
    }

    fn pages(&self) -> Result<Vec<FixedPage>> {
        Ok(self.pages.clone())
    }

    fn render(
        &self,
        page: usize,
        scale: f64,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        let raw_page = self
            .pdf
            .pages()
            .get(page)
            .ok_or_else(|| Error::argument("PDF page is out of range"))?;
        render::render_page_or_tile(
            raw_page,
            &self.pages[page].geometry,
            scale,
            None,
            options,
            &self.interpreter_settings,
            control,
        )
    }

    fn render_tile(
        &self,
        page: usize,
        scale: f64,
        tile: TileRect,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        let raw_page = self
            .pdf
            .pages()
            .get(page)
            .ok_or_else(|| Error::argument("PDF page is out of range"))?;
        render::render_page_or_tile(
            raw_page,
            &self.pages[page].geometry,
            scale,
            Some(tile),
            options,
            &self.interpreter_settings,
            control,
        )
    }

    fn load_text(&self, page: usize, control: Option<&Control<'_>>) -> Result<FixedText> {
        let raw_page = self
            .pdf
            .pages()
            .get(page)
            .ok_or_else(|| Error::argument("PDF page is out of range"))?;
        text::extract_page_text(raw_page, &self.interpreter_settings, control)
    }

    fn load_metadata(&self, control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
        metadata::read_metadata(&self.pdf, &self.raw_info, control)
    }

    fn load_annotations(
        &self,
        page: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PageAnnotation>> {
        let raw_page = self
            .pdf
            .pages()
            .get(page)
            .ok_or_else(|| Error::argument("PDF page is out of range"))?;
        let index = navigation::build_page_index(self.pdf.pages());
        navigation::read_page_annotations(raw_page, self.pdf.xref(), &index, control)
    }
}

fn has_pdf_header(data: &[u8]) -> bool {
    let window = &data[..data.len().min(1024)];
    window.windows(5).any(|w| w == b"%PDF-")
}

fn extract_page_geometry(page: &hayro::hayro_syntax::page::Page<'_>) -> Result<PageGeometry> {
    let media = page.media_box();
    let crop = page.crop_box();
    let x0 = crop.x0.max(media.x0);
    let y0 = crop.y0.max(media.y0);
    let x1 = crop.x1.min(media.x1);
    let y1 = crop.y1.min(media.y1);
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
