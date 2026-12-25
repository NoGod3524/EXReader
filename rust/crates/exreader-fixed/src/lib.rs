// SPDX-License-Identifier: MIT

//! Fixed-page readers shared by `EXReader`'s CBZ, PPT, and PPTX backends.
//!
//! Every document implements [`exreader_core::fixed::FixedDocument`] so the CLI
//! and SDK can render, enumerate, and inspect them uniformly with PDF.

pub mod cbz;
mod paint;
pub mod ppt;
pub mod pptx;
mod text;

pub use cbz::CbzDocument;
pub use paint::PresentationSink;
pub use ppt::PptDocument;
pub use pptx::PptxDocument;

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use exreader_core::fixed::{
    FixedDocument, FixedPage, FixedText, PageAnnotation, RenderOptions, TileRect,
};
use exreader_core::source::read_file_limited;
use exreader_core::text::MetadataEntry;
use std::io::Read;
use std::path::Path;

/// Fixed-page formats handled by this crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FixedFormat {
    /// Comic Book ZIP archive (`.cbz`).
    Cbz,
    /// Legacy binary `PowerPoint` 97-2003 presentation (`.ppt`).
    Ppt,
    /// `PresentationML` Office Open XML presentation (`.pptx`).
    Pptx,
}

/// Opened fixed-page document of any supported format.
pub enum FixedDocumentKind {
    /// CBZ comic archive.
    Cbz(CbzDocument),
    /// Legacy binary `PowerPoint` presentation.
    Ppt(PptDocument),
    /// `PresentationML` presentation.
    Pptx(PptxDocument),
}

impl FixedDocumentKind {
    /// Format of this opened document.
    #[must_use]
    pub fn format(&self) -> FixedFormat {
        match self {
            Self::Cbz(_) => FixedFormat::Cbz,
            Self::Ppt(_) => FixedFormat::Ppt,
            Self::Pptx(_) => FixedFormat::Pptx,
        }
    }

    /// Diagnostics recorded while opening the document, if any.
    #[must_use]
    pub fn warnings(&self) -> Option<&str> {
        match self {
            Self::Cbz(_) => None,
            Self::Ppt(doc) => doc.warnings(),
            Self::Pptx(doc) => doc.warnings(),
        }
    }
}

impl FixedDocument for FixedDocumentKind {
    fn title(&self) -> &str {
        match self {
            Self::Cbz(doc) => doc.title(),
            Self::Ppt(doc) => doc.title(),
            Self::Pptx(doc) => doc.title(),
        }
    }

    fn page_count(&self) -> usize {
        match self {
            Self::Cbz(doc) => doc.page_count(),
            Self::Ppt(doc) => doc.page_count(),
            Self::Pptx(doc) => doc.page_count(),
        }
    }

    fn page_at(&self, page: usize) -> Result<FixedPage> {
        match self {
            Self::Cbz(doc) => doc.page_at(page),
            Self::Ppt(doc) => doc.page_at(page),
            Self::Pptx(doc) => doc.page_at(page),
        }
    }

    fn render(
        &self,
        page: usize,
        scale: f64,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        match self {
            Self::Cbz(doc) => doc.render(page, scale, options, control),
            Self::Ppt(doc) => doc.render(page, scale, options, control),
            Self::Pptx(doc) => doc.render(page, scale, options, control),
        }
    }

    fn render_tile(
        &self,
        page: usize,
        scale: f64,
        tile: TileRect,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        match self {
            Self::Cbz(doc) => doc.render_tile(page, scale, tile, options, control),
            Self::Ppt(doc) => doc.render_tile(page, scale, tile, options, control),
            Self::Pptx(doc) => doc.render_tile(page, scale, tile, options, control),
        }
    }

    fn load_text(&self, page: usize, control: Option<&Control<'_>>) -> Result<FixedText> {
        match self {
            Self::Cbz(doc) => doc.load_text(page, control),
            Self::Ppt(doc) => doc.load_text(page, control),
            Self::Pptx(doc) => doc.load_text(page, control),
        }
    }

    fn load_metadata(&self, control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
        match self {
            Self::Cbz(doc) => doc.load_metadata(control),
            Self::Ppt(doc) => doc.load_metadata(control),
            Self::Pptx(doc) => doc.load_metadata(control),
        }
    }

    fn load_annotations(
        &self,
        page: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PageAnnotation>> {
        match self {
            Self::Cbz(doc) => doc.load_annotations(page, control),
            Self::Ppt(doc) => doc.load_annotations(page, control),
            Self::Pptx(doc) => doc.load_annotations(page, control),
        }
    }
}

/// Detect a fixed-page format from a file extension (case-insensitive).
pub fn detect_fixed_format(path: impl AsRef<Path>) -> Option<FixedFormat> {
    let extension = path.as_ref().extension()?.to_str()?;
    match extension.to_ascii_lowercase().as_str() {
        "cbz" => Some(FixedFormat::Cbz),
        "ppt" => Some(FixedFormat::Ppt),
        "pptx" => Some(FixedFormat::Pptx),
        _ => None,
    }
}

fn file_title(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_owned()
}

/// Open a fixed-page document, matching `EXReader`'s extension/content dispatch.
pub fn open_fixed_path(
    path: impl AsRef<Path>,
    control: Option<&Control<'_>>,
) -> Result<FixedDocumentKind> {
    check_cancelled(control)?;
    let path = path.as_ref();
    if let Some(format) = detect_fixed_format(path) {
        return match format {
            FixedFormat::Cbz => {
                CbzDocument::open_path_with_control(path, control).map(FixedDocumentKind::Cbz)
            }
            FixedFormat::Ppt => {
                PptDocument::open_path_with_control(path, control).map(FixedDocumentKind::Ppt)
            }
            FixedFormat::Pptx => {
                PptxDocument::open_path_with_control(path, control).map(FixedDocumentKind::Pptx)
            }
        };
    }
    let mut prefix = [0u8; 8];
    let mut file = std::fs::File::open(path)
        .map_err(|err| Error::io(format!("Cannot open {}: {err}", path.display())))?;
    let count = file
        .read(&mut prefix)
        .map_err(|err| Error::io(format!("Cannot read {}: {err}", path.display())))?;
    if count >= 8 && prefix == [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1] {
        return PptDocument::open_path_with_control(path, control).map(FixedDocumentKind::Ppt);
    }
    if count >= 2 && &prefix[..2] == b"PK" {
        let bytes = read_file_limited(path, Limits::MAX_INPUT)?;
        let is_pptx = pptx::content_types_is_pptx(&bytes)?;
        let title = file_title(path);
        if is_pptx {
            return PptxDocument::open_memory_with_title(&bytes, &title, control)
                .map(FixedDocumentKind::Pptx);
        }
        return CbzDocument::open_memory_with_title(&bytes, &title, control)
            .map(FixedDocumentKind::Cbz);
    }
    Err(Error::format(
        "No built-in fixed reader for this document format",
    ))
}

/// Open a fixed-page document from memory for a known format.
pub fn open_fixed_memory(
    format: FixedFormat,
    data: &[u8],
    title: &str,
    control: Option<&Control<'_>>,
) -> Result<FixedDocumentKind> {
    check_cancelled(control)?;
    match format {
        FixedFormat::Cbz => {
            CbzDocument::open_memory_with_title(data, title, control).map(FixedDocumentKind::Cbz)
        }
        FixedFormat::Ppt => {
            PptDocument::open_memory_with_control(data, control).map(FixedDocumentKind::Ppt)
        }
        FixedFormat::Pptx => {
            PptxDocument::open_memory_with_title(data, title, control).map(FixedDocumentKind::Pptx)
        }
    }
}
