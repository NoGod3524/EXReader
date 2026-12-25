// SPDX-License-Identifier: MIT

//! Native pure-Rust reflow document ingestion, validation, and export decoders.
//!
//! Supported formats:
//! - Plain text (`TXT`, UTF-8 and BOM UTF-16LE/BE, bounded streaming cursor & anchors)
//! - HTML5 & XHTML (`HTML`, `HTM`, `XHTML`)
//! - FictionBook 2 (`FB2`, ZIP-wrapped `.fbz`/`.zip`, gzip `.fbz`)
//! - EPUB 2 & EPUB 3 (OPF/manifest/spine, `nav`/NCX, images, cover, rendition,
//!   media elements & duration probes, SMIL media overlays, strict OCF validation,
//!   lossless Dublin Core metadata and cover patching)
//! - OOXML Word (`DOCX` read & lossless OPC-backed editable model bridging all 46
//!   `include/exr/edit.h` APIs: undo/redo, tables, footnotes, headers/footers, images)
//! - Rich Text Format (`RTF`)
//! - PalmDOC / Mobipocket / KF8 (`MOBI`, `AZW`, `AZW3`, `PRC`, `KF8`)
//! - Bounded XMP packet metadata (`read_xmp`) and read-only 7z archives (`SevenZArchive`)

pub mod archive;
pub mod book;
pub mod chapter;
pub mod docx;
pub mod docx_edit;
pub mod epub;
pub mod epub_write;
pub mod export;
pub mod fb2;
pub mod html;
pub mod huff;
pub mod kf8;
pub mod lcp;
pub mod media;
pub mod media_overlay;
pub mod mobi;
pub mod navigation;
pub mod rtf;
pub mod sevenz;
pub mod txt;
pub mod xml;
pub mod xmp;

use std::path::Path;

use exreader_core::document::Document;
use exreader_core::error::{Error, Format, Limits, Result};
use exreader_core::source::read_file_limited;

pub use docx::parse_docx;
pub use docx_edit::{
    CELL_PATCHED, CELL_REPLACED, CELL_VMERGE_CONTINUE, CELL_VMERGE_START, EDIT_ALIGN, EDIT_BOLD,
    EDIT_CELL_MERGED, EDIT_CELL_NESTED, EDIT_CELL_OPAQUE, EDIT_CELL_SHADING, EDIT_COLOR, EDIT_FONT,
    EDIT_INDENT, EDIT_ITALIC, EDIT_KEEP_LINES, EDIT_KEEP_NEXT, EDIT_NUMBERING, EDIT_PAGE_BEFORE,
    EDIT_SIZE, EDIT_SPACING, EditAlignment, EditBlock as DocxEditBlock, EditBlockKind, EditBorders,
    EditCell, EditDocument, EditFootnote, EditId as DocxEditId, EditImage, EditImageFormat,
    EditLineRule, EditOptions, EditParaProps, EditPart, EditRow, EditRun, EditRunKind,
    EditRunProps, EditSection, EditTable, EditTx, write_durable_file,
};
pub use epub::{
    EpubIndex, parse_epub, parse_epub_source, parse_epub_source_with_passphrase,
    parse_epub_text_preview, parse_epub_with_passphrase, validate_epub, validate_epub_memory,
};
pub use epub_write::{EpubCover, epub_metadata_write};
pub use export::{export_document, export_epub, export_html_bundle};
pub use fb2::parse_fb2;
pub use html::parse_html;
pub use huff::{HuffDecoder, decode_palmdoc};
pub use lcp::{LcpContext, open_lcp};
pub use media::scan_media;
pub use media_overlay::{parse_media_overlays, parse_smil_clock_ms};
pub use mobi::parse_mobi;
pub use navigation::{
    document_navigation, parse_epub_navigation, parse_epub_navigation_with_control, parse_ncx_bytes,
};
pub use rtf::parse_rtf;
pub use sevenz::{SevenZArchive, SevenZEntry, SevenZOptions};
pub use txt::{
    TxtCheckpoint, TxtCursor, TxtEncoding, find_txt_source, parse_txt, scan_txt_source,
    txt_anchor_create_source, txt_anchor_resolve_source,
};
pub use xmp::read_xmp;

/// Infer the EXReader reflow [`Format`] from a file extension (`exr_document_open`).
pub fn detect_format(path: impl AsRef<Path>) -> Option<Format> {
    let ext = path.as_ref().extension()?.to_str()?;
    match ext.to_ascii_lowercase().as_str() {
        "txt" => Some(Format::Txt),
        "html" | "htm" | "xhtml" => Some(Format::Html),
        "epub" => Some(Format::Epub),
        "fb2" | "fbz" | "zip" => Some(Format::Fb2),
        "docx" => Some(Format::Docx),
        "rtf" => Some(Format::Rtf),
        "mobi" | "azw3" | "azw" | "prc" | "kf8" => Some(Format::Mobi),
        "pdf" => Some(Format::Pdf),
        _ => None,
    }
}

/// Open and decode a reflow document from memory bytes (`exr_document_open_memory`).
pub fn open_memory(format: Format, data: &[u8]) -> Result<Document> {
    open_memory_with_passphrase(format, data, None)
}

/// Open and decode a reflow document from memory bytes with an optional LCP passphrase.
pub fn open_memory_with_passphrase(
    format: Format,
    data: &[u8],
    passphrase: Option<&str>,
) -> Result<Document> {
    if data.is_empty() || data.len() as u64 > Limits::MAX_INPUT {
        return Err(if data.len() as u64 > Limits::MAX_INPUT {
            Error::limit("Input exceeds 128 MiB limit")
        } else {
            Error::argument("Invalid document bytes")
        });
    }
    match format {
        Format::Txt => parse_txt(data),
        Format::Html => parse_html(data),
        Format::Fb2 => parse_fb2(data),
        Format::Epub => parse_epub_with_passphrase(data, passphrase),
        Format::EpubText => parse_epub_text_preview(data),
        Format::Docx => parse_docx(data),
        Format::Rtf => parse_rtf(data),
        Format::Mobi => parse_mobi(data),
        Format::Pdf => Err(Error::format(
            "PDF documents must be opened via exreader-pdf",
        )),
        Format::Custom | Format::Cbz | Format::Ppt | Format::Pptx => Err(Error::unsupported(
            "This format is not supported by exreader-formats",
        )),
    }
}

/// Open and decode a reflow document from a file path (`exr_document_open`).
pub fn open(path: impl AsRef<Path>) -> Result<Document> {
    open_with_passphrase(path, None)
}

/// Open and decode a reflow document from a file path with an optional LCP passphrase.
pub fn open_with_passphrase(path: impl AsRef<Path>, passphrase: Option<&str>) -> Result<Document> {
    let p = path.as_ref();
    let format = detect_format(p).ok_or_else(|| Error::format("Unsupported format"))?;
    if format == Format::Pdf {
        return Err(Error::format(
            "PDF documents must be opened via exreader-pdf",
        ));
    }
    let bytes = read_file_limited(p, Limits::MAX_INPUT)?;
    open_memory_with_passphrase(format, &bytes, passphrase)
}
