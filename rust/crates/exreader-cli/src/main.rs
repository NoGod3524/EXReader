// SPDX-License-Identifier: MIT

//! EXReader command-line interface (`info`, `text`, `search`, `render`, `links`, `hit`).
//!
//! Supports PDF fixed-page documents and all native reflow formats (`TXT`, `HTML`/`XHTML`,
//! `FB2`/`FBZ`, `EPUB` 2/3, `DOCX`, `RTF`, `MOBI`/`AZW`/`AZW3`/`PRC`/`KF8`).

mod audio_cmd;
mod catalog_cmd;
mod edit_cmd;
mod pager_cmd;

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand};
use exreader::core::source::read_file_limited;
use exreader::fixed::{FixedDocumentKind, FixedFormat, detect_fixed_format, open_fixed_path};
use exreader::formats::{SevenZArchive, SevenZOptions};
use exreader::reflow::MAX_FONT_BYTES;
use exreader::{
    ABI_VERSION, Document, Error, FixedDocument, FontInput, FontSet, Format, Layout, LayoutConfig,
    LayoutOptions, PageAnnotation, PdfAnnotationWriteOptions, PdfChainState, PdfDocument,
    PdfFieldKind, PdfFormChange, PdfFormFont, PdfFormWriteOptions, PdfMetadataChange,
    PdfOpenOptions, PdfRevocationState, PdfSignatureState, PdfTrustOptions, PdfXfaCalculation,
    PdfXfaKind, READING_BIDI, REGION_INVISIBLE, REGION_VERTICAL, RenderOptions, Result,
    SDK_VERSION, SearchOptions, Status, Theme, TileRect, WritingMode, annotation_remove,
    annotation_write, detect_format, metadata_write, open_document_with_passphrase,
    render_page_background, render_page_with_theme, write_forms, write_forms_calculated,
    write_forms_extended, write_xfa, write_xfa_calculated,
};
use serde::Serialize;

#[derive(Parser)]
#[command(
    name = "exreader",
    version = SDK_VERSION,
    about = "EXReader pure-Rust document engine CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum Command {
    /// Print document summary, geometry/structure, metadata, and navigation/outlines.
    Info(InfoArgs),
    /// Read one reflow page with source, window and cache telemetry.
    StreamPage(pager_cmd::StreamPageArgs),
    /// Extract page or full-document text (PDF optionally supports positioned regions/words/reading order).
    Text(TextArgs),
    /// Search text across the document with optional case-folding and Unicode mapping.
    Search(SearchArgs),
    /// Render a PDF or reflow page (or PDF viewport tile) to PNG or 24-bit BMP.
    Render(RenderArgs),
    /// Paginate a reflow document (or list PDF pages) with geometry and semantic metadata.
    Pages(PagesArgs),
    /// List annotations/links for one page/chapter or the entire document.
    Links(LinksArgs),
    /// Hit-test a native PDF coordinate or reflow page coordinate `(x, y)`.
    Hit(HitArgs),
    /// List or extract a bounded 7z archive.
    Sevenz(SevenzArgs),
    /// Inspect and update AcroForm fields with incremental PDF revisions.
    PdfForms(PdfFormsArgs),
    /// List, write, or remove PDF annotation objects.
    PdfAnnotations(PdfAnnotationsArgs),
    /// Show or update PDF Info/XMP metadata.
    PdfMetadata(PdfMetadataArgs),
    /// List optional-content layers or render with visibility overrides.
    PdfOcg(PdfOcgArgs),
    /// List PDF signature fields or verify one signature with an optional trust policy.
    PdfSignatures(PdfSignaturesArgs),
    /// Read XFA datasets, layout fields, or write calculated dataset updates.
    PdfXfa(PdfXfaArgs),
    /// Manage a native SQLite bookshelf (import, metadata, progress, notes, backup).
    Library(LibraryArgs),
    /// Manage a standalone FTS5 full-text index.
    TextIndex(TextIndexArgs),
    /// Inspect, decode, time-stretch audio media or generate SSML chunks.
    Audio(audio_cmd::AudioArgs),
    /// Export a reflow document to TXT, HTML, FB2, RTF, EPUB, DOCX, or HTML bundle.
    Export(edit_cmd::ExportArgs),
    /// Patch EPUB Dublin Core metadata and/or cover image into a separate file.
    EpubMetadata(edit_cmd::EpubMetadataArgs),
    /// Inspect, round-trip, or edit DOCX documents preserving unmodified parts.
    DocxEdit(edit_cmd::DocxEditArgs),
    /// Parse local OPDS 1.x Atom catalogs, OpenSearch descriptions, and RFC 3986 URLs.
    Opds(catalog_cmd::OpdsArgs),
    /// Inspect or query StarDict and dictd dictionaries with random-access dictzip.
    Dictionary(catalog_cmd::DictionaryArgs),
}

#[derive(Args)]
struct PdfFormsArgs {
    #[command(subcommand)]
    command: PdfFormsCommand,
}

#[derive(Subcommand)]
enum PdfFormsCommand {
    /// List AcroForm fields and widgets (authenticated snapshots supported with --password).
    List(PdfFormsListArgs),
    /// Apply field updates to an explicit output PDF incrementally.
    Set(PdfFormsEditArgs),
    /// Apply field updates and declared calculations to an explicit output PDF.
    Calculate(PdfFormsCalculateArgs),
}

#[derive(Args)]
struct PdfFormsListArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct PdfFormsEditArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Explicit output PDF path (must differ from input; input is never modified).
    output: PathBuf,
    /// Field update NAME=VALUE; repeat for multiple fields or multi-select values.
    #[arg(long = "field", value_name = "NAME=VALUE")]
    fields: Vec<String>,
    /// Enable multiline, comb, editable combination, and outline-appearance features.
    #[arg(long)]
    extended: bool,
    /// Optional outline font (TTF/OTF/TTC) for Unicode form appearances.
    #[arg(long)]
    font: Option<PathBuf>,
}

#[derive(Args)]
struct PdfFormsCalculateArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Explicit output PDF path (must differ from input; input is never modified).
    output: PathBuf,
    /// Field update NAME=VALUE for an input field.
    #[arg(long = "field", value_name = "NAME=VALUE", required = true)]
    fields: Vec<String>,
    /// Optional outline font (TTF/OTF/TTC) for Unicode form appearances.
    #[arg(long)]
    font: Option<PathBuf>,
}

#[derive(Args)]
struct PdfAnnotationsArgs {
    #[command(subcommand)]
    command: PdfAnnotationsCommand,
}

#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum PdfAnnotationsCommand {
    /// List annotations on one page.
    List(PdfAnnotationsListArgs),
    /// Add or replace an annotation object.
    Write(PdfAnnotationsWriteArgs),
    /// Remove an annotation object by page and /NM id.
    Remove(PdfAnnotationsRemoveArgs),
}

#[derive(Args)]
struct PdfAnnotationsListArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Zero-based page index.
    #[arg(long)]
    page: usize,
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct PdfAnnotationsWriteArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Explicit output PDF path (must differ from input; input is never modified).
    output: PathBuf,
    /// Zero-based page index.
    #[arg(long)]
    page: usize,
    /// Annotation name (/NM).
    #[arg(long)]
    id: String,
    /// Annotation kind: text, highlight, underline, strikeout, or squiggly.
    #[arg(long)]
    kind: String,
    /// Bounds `x0,y0,x1,y1` in PDF page coordinates.
    #[arg(long)]
    rect: String,
    /// Quad corners `x1,y1,x2,y2,x3,y3,x4,y4` (repeatable; markup defaults to its rect).
    #[arg(long = "quad", value_name = "8NUMBERS")]
    quads: Vec<String>,
    /// Annotation color as 6 hex digits RRGGBB (default FFFF00).
    #[arg(long)]
    color: Option<String>,
    /// Appearance opacity in [0, 1].
    #[arg(long)]
    opacity: Option<f64>,
    /// Annotation contents text.
    #[arg(long)]
    contents: Option<String>,
    /// Annotation author (/T).
    #[arg(long)]
    author: Option<String>,
    /// Annotation subject (/Subj).
    #[arg(long)]
    subject: Option<String>,
    /// Creation date (/CreationDate).
    #[arg(long)]
    created: Option<String>,
    /// Modification date (/M).
    #[arg(long)]
    modified: Option<String>,
}

#[derive(Args)]
struct PdfAnnotationsRemoveArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Explicit output PDF path (must differ from input; input is never modified).
    output: PathBuf,
    /// Zero-based page index.
    #[arg(long)]
    page: usize,
    /// Annotation name (/NM) to remove.
    #[arg(long)]
    id: String,
}

#[derive(Args)]
struct PdfMetadataArgs {
    #[command(subcommand)]
    command: PdfMetadataCommand,
}

#[derive(Subcommand)]
enum PdfMetadataCommand {
    /// Show metadata entries (authenticated snapshot supported with --password).
    Show(PdfMetadataShowArgs),
    /// Update Info and XMP metadata in an explicit output PDF.
    Set(PdfMetadataSetArgs),
}

#[derive(Args)]
struct PdfMetadataShowArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct PdfMetadataSetArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Explicit output PDF path (must differ from input; input is never modified).
    output: PathBuf,
    /// Set metadata KEY=VALUE (repeatable).
    #[arg(long = "set", value_name = "KEY=VALUE")]
    set: Vec<String>,
    /// Remove metadata KEY (repeatable).
    #[arg(long = "remove", value_name = "KEY")]
    remove: Vec<String>,
}

#[derive(Args)]
struct PdfOcgArgs {
    #[command(subcommand)]
    command: PdfOcgCommand,
}

#[derive(Subcommand)]
enum PdfOcgCommand {
    /// List optional-content groups and initial visibility.
    List(PdfOcgListArgs),
    /// Apply transient layer visibility overrides and optionally render one page.
    Set(PdfOcgSetArgs),
}

#[derive(Args)]
struct PdfOcgListArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct PdfOcgSetArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Show layer by object number (repeatable).
    #[arg(long = "show", value_name = "OBJECT")]
    show: Vec<u32>,
    /// Hide layer by object number (repeatable).
    #[arg(long = "hide", value_name = "OBJECT")]
    hide: Vec<u32>,
    /// Optional output PNG/BMP path rendered with the resulting view state.
    #[arg(long)]
    output: Option<PathBuf>,
    /// Zero-based page index used with --output.
    #[arg(long, default_value_t = 0)]
    page: usize,
    /// Render scale factor (default 96/72).
    #[arg(long)]
    scale: Option<f64>,
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
    /// Emit machine-readable JSON output when no image is rendered.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct PdfSignaturesArgs {
    #[command(subcommand)]
    command: PdfSignaturesCommand,
}

#[derive(Subcommand)]
enum PdfSignaturesCommand {
    /// List signature fields structurally.
    List(PdfSignaturesListArgs),
    /// Verify one signature field cryptographically with optional trust anchors/CRLs.
    Verify(PdfSignaturesVerifyArgs),
}

#[derive(Args)]
struct PdfSignaturesListArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct PdfSignaturesVerifyArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Zero-based signature field index.
    index: usize,
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
    /// Trust anchor DER certificate bundle file (repeatable).
    #[arg(long = "anchors")]
    anchors: Vec<PathBuf>,
    /// CRL DER bundle file (repeatable).
    #[arg(long = "crls")]
    crls: Vec<PathBuf>,
    /// Verification instant YYYYMMDDHHMMSSZ (required with trust policy inputs).
    #[arg(long)]
    time: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct PdfXfaArgs {
    #[command(subcommand)]
    command: PdfXfaCommand,
}

#[derive(Subcommand)]
enum PdfXfaCommand {
    /// Read XFA dataset leaves from an authenticated snapshot.
    Read(PdfXfaReadArgs),
    /// Read or preview XFA template layout fields.
    Layout(PdfXfaLayoutArgs),
    /// Write XFA dataset edits (or calculated edits) to an explicit output PDF.
    Write(PdfXfaWriteArgs),
}

#[derive(Args)]
struct PdfXfaReadArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct PdfXfaLayoutArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
    /// Preview edit by template path NAME=VALUE (repeatable; does not write a PDF).
    #[arg(long = "field", value_name = "PATH=VALUE")]
    fields: Vec<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct PdfXfaWriteArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Explicit output PDF path (must differ from input; input is never modified).
    output: PathBuf,
    /// Dataset path update PATH=VALUE (repeatable).
    #[arg(long = "field", value_name = "PATH=VALUE", required = true)]
    fields: Vec<String>,
    /// Apply declared XFA calculations and write derived values too.
    #[arg(long)]
    calculated: bool,
    /// Optional outline font (TTF/OTF/TTC) for synchronized hybrid widget appearances.
    #[arg(long)]
    font: Option<PathBuf>,
}

#[derive(Args)]
struct SevenzArgs {
    #[command(subcommand)]
    command: SevenzCommand,
}

#[derive(Subcommand)]
enum SevenzCommand {
    /// List archive entries.
    List(SevenzListArgs),
    /// Extract one file entry to an explicit output path.
    Extract(SevenzExtractArgs),
}

#[derive(Args)]
struct SevenzListArgs {
    /// Input 7z archive.
    file: PathBuf,
    /// Maximum decoded header/unpacked folder bytes.
    #[arg(long)]
    max_unpack: Option<usize>,
    /// Maximum encoded/decoded header bytes.
    #[arg(long)]
    max_header: Option<usize>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct SevenzExtractArgs {
    /// Input 7z archive.
    file: PathBuf,
    /// Zero-based file entry index.
    index: usize,
    /// Explicit output file path.
    output: PathBuf,
    /// Maximum decoded folder/unpacked bytes.
    #[arg(long)]
    max_unpack: Option<usize>,
    /// Maximum encoded/decoded header bytes.
    #[arg(long)]
    max_header: Option<usize>,
}

#[derive(Args)]
struct InfoArgs {
    /// Input document file path.
    file: PathBuf,
    /// Optional password/passphrase for encrypted PDFs or LCP EPUBs.
    #[arg(long, conflicts_with_all = ["password_stdin", "password_env"])]
    password: Option<String>,
    /// Read one password/passphrase line from stdin (avoids argv/history exposure).
    #[arg(long, conflicts_with_all = ["password", "password_env"])]
    password_stdin: bool,
    /// Read password/passphrase from the named environment variable.
    #[arg(long, value_name = "VAR", conflicts_with_all = ["password", "password_stdin"])]
    password_env: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct TextArgs {
    /// Input document file path.
    file: PathBuf,
    /// Zero-based page (PDF) or chapter index (reflow); omit for all pages/entire document.
    #[arg(long)]
    page: Option<usize>,
    /// Optional password/passphrase for encrypted PDFs or LCP EPUBs.
    #[arg(long, conflicts_with_all = ["password_stdin", "password_env"])]
    password: Option<String>,
    /// Read one password/passphrase line from stdin (avoids argv/history exposure).
    #[arg(long, conflicts_with_all = ["password", "password_env"])]
    password_stdin: bool,
    /// Read password/passphrase from the named environment variable.
    #[arg(long, value_name = "VAR", conflicts_with_all = ["password", "password_stdin"])]
    password_env: Option<String>,
    /// Show positioned glyph/ligature quads (PDF only).
    #[arg(long)]
    positioned: bool,
    /// Show grouped words with quads (PDF only).
    #[arg(long)]
    words: bool,
    /// Reorder words into geometric reading order with BiDi (PDF only).
    #[arg(long)]
    reading_order: bool,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct SearchArgs {
    /// Input document file path.
    file: PathBuf,
    /// UTF-8 query string.
    query: String,
    /// Global UTF-8 byte start offset (default 0).
    #[arg(long, default_value_t = 0)]
    from: usize,
    /// Case-insensitive full Unicode case-folding search.
    #[arg(short = 'i', long)]
    ignore_case: bool,
    /// Enable NFKC normalization while mapping matches back to source bytes.
    #[arg(long)]
    normalize: bool,
    /// Return all non-overlapping matches instead of only the first match.
    #[arg(long)]
    all: bool,
    /// Optional password/passphrase for encrypted PDFs or LCP EPUBs.
    #[arg(long, conflicts_with_all = ["password_stdin", "password_env"])]
    password: Option<String>,
    /// Read one password/passphrase line from stdin (avoids argv/history exposure).
    #[arg(long, conflicts_with_all = ["password", "password_env"])]
    password_stdin: bool,
    /// Read password/passphrase from the named environment variable.
    #[arg(long, value_name = "VAR", conflicts_with_all = ["password", "password_stdin"])]
    password_env: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct RenderArgs {
    /// Input document file path (PDF or reflow format).
    file: PathBuf,
    /// Output image path (.png or .bmp).
    output: PathBuf,
    /// Zero-based page index.
    #[arg(long, default_value_t = 0)]
    page: usize,
    /// Render scale factor (PDF only; default 96/72 = 1.333333..., or derived from --width).
    #[arg(long)]
    scale: Option<f64>,
    /// Target pixel width (PDF: computes scale; reflow: page width, default 720).
    #[arg(long)]
    width: Option<u32>,
    /// Reflow page height in pixels (default 1040).
    #[arg(long)]
    height: Option<u32>,
    /// Font file path(s) for reflow layout (repeatable fallback chain; supports TTF/OTF/TTC/OTC; auto-discovers platform fonts when omitted).
    #[arg(long = "font")]
    fonts: Vec<PathBuf>,
    /// Reflow base font size in pixels (default 24).
    #[arg(long)]
    font_size: Option<f32>,
    /// Reflow line-height multiplier (default 1.6).
    #[arg(long)]
    line_height: Option<f32>,
    /// Reflow page margin in pixels (default 48).
    #[arg(long)]
    margin: Option<f32>,
    /// Optional user CSS override string for reflow layout.
    #[arg(long)]
    css: Option<String>,
    /// Reader theme for reflow rendering: `light`, `sepia`, or `dark`.
    #[arg(long)]
    theme: Option<String>,
    /// Optional viewport tile crop `x,y,width,height` in scaled pixels (PDF only).
    #[arg(long)]
    tile: Option<String>,
    /// Render 8-bit grayscale instead of straight RGBA.
    #[arg(long)]
    gray: bool,
    /// Background color as hex `RRGGBBAA` (default `FFFFFFFF`).
    #[arg(long)]
    background: Option<String>,
    /// Optional password/passphrase for encrypted PDFs or LCP EPUBs.
    #[arg(long, conflicts_with_all = ["password_stdin", "password_env"])]
    password: Option<String>,
    /// Read one password/passphrase line from stdin (avoids argv/history exposure).
    #[arg(long, conflicts_with_all = ["password", "password_env"])]
    password_stdin: bool,
    /// Read password/passphrase from the named environment variable.
    #[arg(long, value_name = "VAR", conflicts_with_all = ["password", "password_stdin"])]
    password_env: Option<String>,
}

#[derive(Args)]
struct PagesArgs {
    /// Input document file path.
    file: PathBuf,
    /// Reflow page width in pixels (default 720).
    #[arg(long)]
    width: Option<u32>,
    /// Reflow page height in pixels (default 1040).
    #[arg(long)]
    height: Option<u32>,
    /// Font file path(s) for reflow pagination (repeatable; supports TTF/OTF/TTC/OTC; auto-discovers platform fonts when omitted).
    #[arg(long = "font")]
    fonts: Vec<PathBuf>,
    /// Reflow base font size in pixels (default 24).
    #[arg(long)]
    font_size: Option<f32>,
    /// Reflow line-height multiplier (default 1.6).
    #[arg(long)]
    line_height: Option<f32>,
    /// Reflow page margin in pixels (default 48).
    #[arg(long)]
    margin: Option<f32>,
    /// Optional user CSS override string.
    #[arg(long)]
    css: Option<String>,
    /// Optional password/passphrase for encrypted PDFs or LCP EPUBs.
    #[arg(long, conflicts_with_all = ["password_stdin", "password_env"])]
    password: Option<String>,
    /// Read one password/passphrase line from stdin (avoids argv/history exposure).
    #[arg(long, conflicts_with_all = ["password", "password_env"])]
    password_stdin: bool,
    /// Read password/passphrase from the named environment variable.
    #[arg(long, value_name = "VAR", conflicts_with_all = ["password", "password_stdin"])]
    password_env: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct LinksArgs {
    /// Input document file path.
    file: PathBuf,
    /// Zero-based page (PDF) or chapter index (reflow); omit for entire document.
    #[arg(long)]
    page: Option<usize>,
    /// Optional password/passphrase for encrypted PDFs or LCP EPUBs.
    #[arg(long, conflicts_with_all = ["password_stdin", "password_env"])]
    password: Option<String>,
    /// Read one password/passphrase line from stdin (avoids argv/history exposure).
    #[arg(long, conflicts_with_all = ["password", "password_env"])]
    password_stdin: bool,
    /// Read password/passphrase from the named environment variable.
    #[arg(long, value_name = "VAR", conflicts_with_all = ["password", "password_stdin"])]
    password_env: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct HitArgs {
    /// Input document file path (PDF or reflow format).
    file: PathBuf,
    /// Zero-based page index.
    page: usize,
    /// Page X coordinate.
    x: f64,
    /// Page Y coordinate.
    y: f64,
    /// Maximum hit distance in native page units (PDF only; 0 = containment).
    #[arg(long, default_value_t = 0.0)]
    max_distance: f64,
    /// Reflow page width in pixels (default 720).
    #[arg(long)]
    width: Option<u32>,
    /// Reflow page height in pixels (default 1040).
    #[arg(long)]
    height: Option<u32>,
    /// Font file path(s) for reflow layout (repeatable; supports TTF/OTF/TTC/OTC; auto-discovers platform fonts when omitted).
    #[arg(long = "font")]
    fonts: Vec<PathBuf>,
    /// Reflow base font size in pixels (default 24).
    #[arg(long)]
    font_size: Option<f32>,
    /// Reflow line-height multiplier (default 1.6).
    #[arg(long)]
    line_height: Option<f32>,
    /// Reflow page margin in pixels (default 48).
    #[arg(long)]
    margin: Option<f32>,
    /// Optional user CSS override string.
    #[arg(long)]
    css: Option<String>,
    /// Require strict line-box containment on reflow pages (`exr_hit_test`).
    #[arg(long)]
    exact: bool,
    /// Optional password/passphrase for encrypted PDFs or LCP EPUBs.
    #[arg(long, conflicts_with_all = ["password_stdin", "password_env"])]
    password: Option<String>,
    /// Read one password/passphrase line from stdin (avoids argv/history exposure).
    #[arg(long, conflicts_with_all = ["password", "password_env"])]
    password_stdin: bool,
    /// Read password/passphrase from the named environment variable.
    #[arg(long, value_name = "VAR", conflicts_with_all = ["password", "password_stdin"])]
    password_env: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error ({}): {}", err.status, err.message);
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Info(args) => cmd_info(&args),
        Command::StreamPage(args) => pager_cmd::stream_page(&args),
        Command::Text(args) => cmd_text(&args),
        Command::Search(args) => cmd_search(&args),
        Command::Render(args) => cmd_render(&args),
        Command::Pages(args) => cmd_pages(&args),
        Command::Links(args) => cmd_links(&args),
        Command::Hit(args) => cmd_hit(&args),
        Command::Sevenz(args) => cmd_sevenz(&args),
        Command::PdfForms(args) => cmd_pdf_forms(&args),
        Command::PdfAnnotations(args) => cmd_pdf_annotations(&args),
        Command::PdfMetadata(args) => cmd_pdf_metadata(&args),
        Command::PdfOcg(args) => cmd_pdf_ocg(&args),
        Command::PdfSignatures(args) => cmd_pdf_signatures(&args),
        Command::PdfXfa(args) => cmd_pdf_xfa(&args),
        Command::Library(args) => cmd_library(&args),
        Command::TextIndex(args) => cmd_text_index(&args),
        Command::Audio(args) => audio_cmd::cmd_audio(&args),
        Command::Export(args) => edit_cmd::cmd_export(&args),
        Command::EpubMetadata(args) => edit_cmd::cmd_epub_metadata(&args),
        Command::DocxEdit(args) => edit_cmd::cmd_docx_edit(&args),
        Command::Opds(args) => catalog_cmd::run_opds(&args),
        Command::Dictionary(args) => catalog_cmd::run_dictionary(&args),
    }
}

fn is_pdf_file(path: &Path) -> bool {
    detect_format(path) == Some(Format::Pdf)
}

fn is_fixed_file(path: &Path) -> bool {
    if detect_fixed_format(path).is_some() {
        return true;
    }
    if detect_format(path).is_some() || is_pdf_file(path) {
        return false;
    }
    let mut prefix = [0u8; 8];
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(count) = file.read(&mut prefix) else {
        return false;
    };
    if count >= 8 && prefix == [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1] {
        return true;
    }
    count >= 2 && &prefix[..2] == b"PK"
}

fn fixed_label(format: FixedFormat) -> &'static str {
    match format {
        FixedFormat::Cbz => "CBZ",
        FixedFormat::Ppt => "PPT",
        FixedFormat::Pptx => "PPTX",
    }
}

fn open_fixed(file: &Path) -> Result<FixedDocumentKind> {
    open_fixed_path(file, None)
}

fn fixed_page_rows(doc: &FixedDocumentKind) -> Result<Vec<PageInfoJson>> {
    let mut rows = Vec::with_capacity(doc.page_count());
    for index in 0..doc.page_count() {
        let page = doc.page_at(index)?;
        rows.push(PageInfoJson {
            index,
            id: page.id,
            label: page.label,
            bounds: page.geometry.bounds,
            unit_scale: page.geometry.unit_scale,
            rotation: page.geometry.rotation,
            width_pt: page.geometry.rotated_width(),
            height_pt: page.geometry.rotated_height(),
        });
    }
    Ok(rows)
}

#[derive(Serialize)]
struct FixedInfoOutput {
    version: &'static str,
    abi_version: u32,
    format: &'static str,
    title: String,
    page_count: usize,
    pages: Vec<PageInfoJson>,
    metadata: Vec<MetadataJson>,
    warnings: Option<String>,
}

fn cmd_info_fixed(args: &InfoArgs) -> Result<()> {
    let doc = open_fixed(&args.file)?;
    let pages = fixed_page_rows(&doc)?;
    let metadata = doc
        .load_metadata(None)?
        .into_iter()
        .map(|entry| MetadataJson {
            key: entry.key,
            value: entry.value,
        })
        .collect();
    let output = FixedInfoOutput {
        version: SDK_VERSION,
        abi_version: ABI_VERSION,
        format: fixed_label(doc.format()),
        title: doc.title().to_owned(),
        page_count: doc.page_count(),
        pages,
        metadata,
        warnings: doc.warnings().map(str::to_owned),
    };
    if args.json {
        let s = serde_json::to_string_pretty(&output)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else {
        println!("Format: {}", output.format);
        println!("Title: {}", output.title);
        println!("Pages: {}", output.page_count);
        if let Some(warning) = &output.warnings {
            println!("Warning: {warning}");
        }
        for (key, value) in output.metadata.iter().map(|m| (&m.key, &m.value)) {
            println!("{key}: {value}");
        }
        for page in &output.pages {
            println!(
                "  page {} id={} label={} ({:.1} x {:.1} pt)",
                page.index, page.id, page.label, page.width_pt, page.height_pt
            );
        }
    }
    Ok(())
}

fn cmd_text_fixed(args: &TextArgs) -> Result<()> {
    if args.positioned || args.words || args.reading_order {
        return Err(Error::unsupported(
            "Positioned glyph/word/reading-order extraction applies only to PDF documents",
        ));
    }
    let doc = open_fixed(&args.file)?;
    let indices: Vec<usize> = match args.page {
        Some(page) => vec![page],
        None => (0..doc.page_count()).collect(),
    };
    let mut json_pages = Vec::new();
    for index in indices {
        let snapshot = doc.load_text(index, None)?;
        if args.json {
            json_pages.push(PageTextJson {
                page: index,
                text: snapshot.as_str().to_owned(),
                regions: Vec::new(),
            });
        } else {
            println!("{}", snapshot.as_str());
        }
    }
    if args.json {
        let s = serde_json::to_string_pretty(&json_pages)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    }
    Ok(())
}

fn cmd_search_fixed(args: &SearchArgs) -> Result<()> {
    let doc = open_fixed(&args.file)?;
    // Fixed image/slide formats expose no text layer in this SDK; validate the
    // page range and report an empty result set.
    for index in 0..doc.page_count() {
        let _ = doc.load_text(index, None)?;
    }
    if args.json {
        println!("[]");
    } else {
        println!("No matches found.");
    }
    Ok(())
}

fn cmd_render_fixed(args: &RenderArgs) -> Result<()> {
    let doc = open_fixed(&args.file)?;
    let page_info = doc.page_at(args.page)?;
    let resolved_scale = match (args.scale, args.width) {
        (Some(scale), None) => scale,
        (None, Some(width)) => {
            if width == 0 {
                return Err(Error::argument("Target width must be positive"));
            }
            let natural = page_info.geometry.rotated_width();
            if natural <= 0.0 || !natural.is_finite() {
                return Err(Error::argument("Invalid page width"));
            }
            f64::from(width) / natural
        }
        (None, None) => 1.0,
        (Some(_), Some(_)) => {
            return Err(Error::argument(
                "Specify either --scale or --width, not both",
            ));
        }
    };
    let bg_str = args.background.as_deref().unwrap_or("FFFFFFFF");
    let bg = u32::from_str_radix(bg_str.trim_start_matches('#'), 16)
        .map_err(|_| Error::argument("Background color must be 8 hex digits RRGGBBAA"))?;
    let options = RenderOptions {
        channels: if args.gray { 1 } else { 4 },
        background: bg,
        ..RenderOptions::default()
    };
    let bitmap = match args.tile.as_deref() {
        Some(spec) => {
            let rect = parse_tile(spec)?;
            doc.render_tile(args.page, resolved_scale, rect, &options, None)?
        }
        None => doc.render(args.page, resolved_scale, &options, None)?,
    };
    let is_bmp = args
        .output
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bmp"));
    if is_bmp {
        bitmap.write_bmp(&args.output)?;
    } else {
        bitmap.write_png(&args.output)?;
    }
    println!(
        "Rendered fixed page {} ({}x{}, {}ch) -> {}",
        args.page,
        bitmap.width,
        bitmap.height,
        bitmap.channels,
        args.output.display()
    );
    Ok(())
}

fn cmd_pages_fixed(args: &PagesArgs) -> Result<()> {
    let doc = open_fixed(&args.file)?;
    let rows = fixed_page_rows(&doc)?;
    if args.json {
        let s = serde_json::to_string_pretty(&rows)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else {
        println!("Pages: {}", doc.page_count());
        for row in &rows {
            println!(
                "  page {} id={} label={} ({:.1} x {:.1} pt)",
                row.index, row.id, row.label, row.width_pt, row.height_pt
            );
        }
    }
    Ok(())
}

fn cmd_links_fixed(args: &LinksArgs) -> Result<()> {
    let doc = open_fixed(&args.file)?;
    if let Some(page) = args.page {
        let _ = doc.page_at(page)?;
    }
    let indices: Vec<usize> = match args.page {
        Some(page) => vec![page],
        None => (0..doc.page_count()).collect(),
    };
    let mut rows = Vec::new();
    for index in indices {
        for annotation in doc.load_annotations(index, None)? {
            rows.push(annot_to_json(index, annotation));
        }
    }
    if args.json {
        let s = serde_json::to_string_pretty(&rows)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else if rows.is_empty() {
        println!("No links found.");
    } else {
        for row in rows {
            println!("page {} [{}] bounds={:?}", row.page, row.kind, row.bounds);
        }
    }
    Ok(())
}

fn cmd_hit_fixed(args: &HitArgs) -> Result<()> {
    let doc = open_fixed(&args.file)?;
    let _ = doc.page_at(args.page)?;
    if !args.x.is_finite() || !args.y.is_finite() {
        return Err(Error::argument("Invalid hit coordinates"));
    }
    let _ = doc.load_text(args.page, None)?;
    if args.json {
        let out = HitJson {
            page: args.page,
            x: args.x,
            y: args.y,
            found: false,
            region: None,
            first_char: None,
        };
        let s = serde_json::to_string_pretty(&out)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else {
        println!("No visible text at ({}, {}).", args.x, args.y);
    }
    Ok(())
}

fn cmd_sevenz(args: &SevenzArgs) -> Result<()> {
    match &args.command {
        SevenzCommand::List(list) => {
            let options = SevenZOptions {
                max_unpack_size: list
                    .max_unpack
                    .unwrap_or(SevenZOptions::default().max_unpack_size),
                max_header_size: list
                    .max_header
                    .unwrap_or(SevenZOptions::default().max_header_size),
            };
            let archive = SevenZArchive::open_with_options(&list.file, options)?;
            if list.json {
                #[derive(Serialize)]
                struct EntryJson<'a> {
                    path: &'a str,
                    size: u64,
                    is_directory: bool,
                }
                let rows: Vec<EntryJson<'_>> = archive
                    .entries()
                    .iter()
                    .map(|entry| EntryJson {
                        path: &entry.path,
                        size: entry.size,
                        is_directory: entry.is_directory,
                    })
                    .collect();
                let s = serde_json::to_string_pretty(&rows)
                    .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
                println!("{s}");
            } else {
                println!("Entries: {}", archive.len());
                for (index, entry) in archive.entries().iter().enumerate() {
                    let kind = if entry.is_directory { "dir" } else { "file" };
                    println!("  [{index}] {kind} {} ({} bytes)", entry.path, entry.size);
                }
            }
        }
        SevenzCommand::Extract(extract) => {
            let options = SevenZOptions {
                max_unpack_size: extract
                    .max_unpack
                    .unwrap_or(SevenZOptions::default().max_unpack_size),
                max_header_size: extract
                    .max_header
                    .unwrap_or(SevenZOptions::default().max_header_size),
            };
            if options.max_unpack_size == 0 || options.max_header_size == 0 {
                return Err(Error::argument("7Z size limits must be positive"));
            }
            let archive = SevenZArchive::open_with_options(&extract.file, options)?;
            let bytes = archive.extract_to_path(extract.index, &extract.output, None)?;
            println!(
                "Extracted entry {} ({} bytes) -> {}",
                extract.index,
                bytes,
                extract.output.display()
            );
        }
    }
    Ok(())
}

fn format_label(format: Format) -> &'static str {
    match format {
        Format::Txt => "TXT",
        Format::Html => "HTML",
        Format::Epub => "EPUB",
        Format::EpubText => "EPUB_TEXT",
        Format::Fb2 => "FB2",
        Format::Docx => "DOCX",
        Format::Rtf => "RTF",
        Format::Mobi => "MOBI",
        Format::Pdf => "PDF",
        Format::Cbz => "CBZ",
        Format::Ppt => "PPT",
        Format::Pptx => "PPTX",
        Format::Custom => "CUSTOM",
    }
}

fn open_pdf(file: &Path, password: Option<&str>) -> Result<PdfDocument> {
    let options = PdfOpenOptions {
        password: password.map(str::to_owned),
        interpreter_settings: None,
    };
    PdfDocument::open(file, &options, None)
}

fn open_reflow(file: &Path, password: Option<&str>) -> Result<Document> {
    open_document_with_passphrase(file, password)
}

#[derive(Serialize)]
struct PageInfoJson {
    index: usize,
    id: String,
    label: String,
    bounds: [f64; 4],
    unit_scale: f64,
    rotation: u32,
    width_pt: f64,
    height_pt: f64,
}

#[derive(Serialize)]
struct MetadataJson {
    key: String,
    value: String,
}

#[derive(Serialize)]
struct OutlineJson {
    parent: Option<usize>,
    page: Option<usize>,
    title: Option<String>,
}

#[derive(Serialize)]
struct SecurityJson {
    encrypted: bool,
    revision: u32,
    key_bits: u32,
    permissions: u32,
    metadata_encrypted: bool,
}

#[derive(Serialize)]
struct InfoOutput {
    version: &'static str,
    abi_version: u32,
    format: &'static str,
    pdf_version: &'static str,
    title: String,
    page_count: usize,
    has_ocgs: bool,
    security: SecurityJson,
    pages: Vec<PageInfoJson>,
    metadata: Vec<MetadataJson>,
    outlines: Vec<OutlineJson>,
}

#[derive(Serialize)]
struct ChapterJson {
    index: usize,
    id: String,
    path: String,
    in_spine: bool,
    linear: bool,
}

#[derive(Serialize)]
struct ResourceJson {
    index: usize,
    id: String,
    path: String,
    media_type: String,
    properties: String,
}

#[derive(Serialize)]
struct HeadingJson {
    level: u8,
    title: String,
    chapter: usize,
    start: usize,
    end: usize,
}

#[derive(Serialize)]
struct TocEntryJson {
    title: String,
    level: usize,
    source: &'static str,
    part: Option<usize>,
    fragment: String,
    offset: Option<usize>,
}

#[derive(Serialize)]
struct MediaJson {
    kind: &'static str,
    state: &'static str,
    tag: String,
    src: String,
    path: Option<String>,
    media_type: String,
    duration_ms: i64,
    label: String,
}

#[derive(Serialize)]
struct ReflowInfoOutput {
    version: &'static str,
    abi_version: u32,
    format: &'static str,
    title: String,
    language: Option<String>,
    page_progression: &'static str,
    text_bytes: usize,
    block_count: usize,
    chapter_count: usize,
    resource_count: usize,
    media_count: usize,
    media_overlay_count: usize,
    chapters: Vec<ChapterJson>,
    resources: Vec<ResourceJson>,
    headings: Vec<HeadingJson>,
    metadata: Vec<MetadataJson>,
    toc: Vec<TocEntryJson>,
    media: Vec<MediaJson>,
}

fn cmd_info(args: &InfoArgs) -> Result<()> {
    if is_fixed_file(&args.file) {
        return cmd_info_fixed(args);
    }
    if !is_pdf_file(&args.file) {
        return cmd_info_reflow(args);
    }
    let pw = catalog_cmd::resolve_password(
        args.password.as_deref(),
        args.password_stdin,
        args.password_env.as_deref(),
    )?;
    let doc = open_pdf(&args.file, pw.as_deref())?;
    let pages = doc.pages()?;
    let metadata = doc.load_metadata(None)?;
    let outlines = doc.outlines(None)?;
    let sec = doc.security_info();

    let output = InfoOutput {
        version: SDK_VERSION,
        abi_version: ABI_VERSION,
        format: "PDF",
        pdf_version: doc.pdf_version(),
        title: doc.title().to_owned(),
        page_count: pages.len(),
        has_ocgs: doc.has_optional_content_groups(),
        security: SecurityJson {
            encrypted: sec.encrypted,
            revision: sec.revision,
            key_bits: sec.key_bits,
            permissions: sec.permissions,
            metadata_encrypted: sec.metadata_encrypted,
        },
        pages: pages
            .into_iter()
            .enumerate()
            .map(|(index, p)| PageInfoJson {
                index,
                id: p.id,
                label: p.label,
                bounds: p.geometry.bounds,
                unit_scale: p.geometry.unit_scale,
                rotation: p.geometry.rotation,
                width_pt: p.geometry.rotated_width(),
                height_pt: p.geometry.rotated_height(),
            })
            .collect(),
        metadata: metadata
            .into_iter()
            .map(|e| MetadataJson {
                key: e.key,
                value: e.value,
            })
            .collect(),
        outlines: outlines
            .into_iter()
            .map(|o| OutlineJson {
                parent: o.parent,
                page: o.page,
                title: o.title,
            })
            .collect(),
    };

    if args.json {
        let s = serde_json::to_string_pretty(&output)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else {
        println!("Version: {}", output.version);
        println!("Format: {} (PDF {})", output.format, output.pdf_version);
        println!("Title: {}", output.title);
        println!("Pages: {}", output.page_count);
        println!("Encrypted: {}", output.security.encrypted);
        println!("Outlines: {}", output.outlines.len());
        if !output.metadata.is_empty() {
            println!("Metadata:");
            for entry in &output.metadata {
                println!("  {}: {}", entry.key, entry.value);
            }
        }
        if !output.outlines.is_empty() {
            println!("Outline entries:");
            for (i, o) in output.outlines.iter().enumerate() {
                let page = o.page.map_or_else(|| "-".to_owned(), |p| p.to_string());
                println!(
                    "  [{i}] parent={:?} page={page} title={}",
                    o.parent,
                    o.title.as_deref().unwrap_or("")
                );
            }
        }
    }
    Ok(())
}

fn cmd_info_reflow(args: &InfoArgs) -> Result<()> {
    let pw = catalog_cmd::resolve_password(
        args.password.as_deref(),
        args.password_stdin,
        args.password_env.as_deref(),
    )?;
    let doc = open_reflow(&args.file, pw.as_deref())?;
    let toc = doc.toc();
    let headings = doc.headings();
    let progression = match doc.page_progression() {
        exreader::Direction::Rtl => "rtl",
        exreader::Direction::Ltr | exreader::Direction::Auto => "ltr",
    };
    let output = ReflowInfoOutput {
        version: SDK_VERSION,
        abi_version: ABI_VERSION,
        format: format_label(doc.format()),
        title: doc.title().to_owned(),
        language: doc.language().map(str::to_owned),
        page_progression: progression,
        text_bytes: doc.text().len(),
        block_count: doc.blocks().len(),
        chapter_count: doc.chapters().len(),
        resource_count: doc.resources().len(),
        media_count: doc.media().len(),
        media_overlay_count: doc.media_overlays().len(),
        chapters: doc
            .chapters()
            .iter()
            .enumerate()
            .map(|(index, c)| ChapterJson {
                index,
                id: c.id.clone(),
                path: c.path.clone(),
                in_spine: c.in_spine,
                linear: c.linear,
            })
            .collect(),
        resources: doc
            .resources()
            .iter()
            .enumerate()
            .map(|(index, r)| ResourceJson {
                index,
                id: r.id.clone(),
                path: r.path.clone(),
                media_type: r.media_type.clone(),
                properties: r.properties.clone(),
            })
            .collect(),
        headings: headings
            .into_iter()
            .map(|h| HeadingJson {
                level: h.level,
                title: h.title,
                chapter: h.chapter,
                start: h.start,
                end: h.end,
            })
            .collect(),
        metadata: doc
            .metadata()
            .iter()
            .map(|m| MetadataJson {
                key: m.key.clone(),
                value: m.value.clone(),
            })
            .collect(),
        toc: toc
            .into_iter()
            .map(|t| TocEntryJson {
                title: t.title,
                level: t.level,
                source: match t.source {
                    exreader::TocSource::Host => "host",
                    exreader::TocSource::Nav => "nav",
                    exreader::TocSource::Ncx => "ncx",
                    exreader::TocSource::Recovered => "recovered",
                },
                part: t.target.part,
                fragment: t.target.fragment,
                offset: t.target.offset,
            })
            .collect(),
        media: doc
            .media()
            .iter()
            .map(|m| MediaJson {
                kind: match m.kind {
                    exreader::MediaKind::Audio => "audio",
                    exreader::MediaKind::Video => "video",
                    exreader::MediaKind::Embedded => "embedded",
                },
                state: match m.state {
                    exreader::MediaState::Available => "available",
                    exreader::MediaState::Missing => "missing",
                    exreader::MediaState::Unsupported => "unsupported",
                    exreader::MediaState::Remote => "remote",
                    exreader::MediaState::NoSource => "no-source",
                },
                tag: m.tag.clone(),
                src: m.src.clone(),
                path: m.path.clone(),
                media_type: m.media_type.clone(),
                duration_ms: m.duration_ms,
                label: m.label.clone(),
            })
            .collect(),
    };
    if args.json {
        let s = serde_json::to_string_pretty(&output)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else {
        println!("Version: {}", output.version);
        println!("Format: {}", output.format);
        println!("Title: {}", output.title);
        if let Some(lang) = &output.language {
            println!("Language: {lang}");
        }
        println!("Progression: {}", output.page_progression);
        println!(
            "Chapters: {} | Resources: {} | Blocks: {} | Text bytes: {}",
            output.chapter_count, output.resource_count, output.block_count, output.text_bytes
        );
        println!(
            "Headings: {} | TOC entries: {} | Media: {} | Overlays: {}",
            output.headings.len(),
            output.toc.len(),
            output.media_count,
            output.media_overlay_count
        );
        if !output.metadata.is_empty() {
            println!("Metadata:");
            for m in &output.metadata {
                println!("  {}: {}", m.key, m.value);
            }
        }
        if !output.toc.is_empty() {
            println!("TOC:");
            for item in &output.toc {
                let indent = "  ".repeat(item.level.saturating_sub(1));
                println!("  {indent}- {} ({})", item.title, item.source);
            }
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct RegionJson {
    start: usize,
    end: usize,
    text: String,
    quad: [f64; 8],
    vertical: bool,
    invisible: bool,
}

#[derive(Serialize)]
struct PageTextJson {
    page: usize,
    text: String,
    regions: Vec<RegionJson>,
}

fn cmd_text(args: &TextArgs) -> Result<()> {
    if is_fixed_file(&args.file) {
        return cmd_text_fixed(args);
    }
    if !is_pdf_file(&args.file) {
        return cmd_text_reflow(args);
    }
    let pw = catalog_cmd::resolve_password(
        args.password.as_deref(),
        args.password_stdin,
        args.password_env.as_deref(),
    )?;
    let doc = open_pdf(&args.file, pw.as_deref())?;
    let page_indices: Vec<usize> = match args.page {
        Some(p) => vec![p],
        None => (0..doc.page_count()).collect(),
    };

    let mut json_pages = Vec::new();
    for idx in page_indices {
        let snapshot = doc.load_text(idx, None)?;
        let selected_regions = if args.reading_order {
            let word_regions = snapshot.words();
            let order = snapshot.reading_order(READING_BIDI)?;
            order
                .into_iter()
                .map(|item| word_regions[item.word])
                .collect()
        } else if args.words {
            snapshot.words()
        } else if args.positioned {
            snapshot.regions().to_vec()
        } else {
            Vec::new()
        };

        if args.json {
            let regions = selected_regions
                .into_iter()
                .map(|r| RegionJson {
                    start: r.start,
                    end: r.end,
                    text: snapshot.as_str()[r.start..r.end].to_owned(),
                    quad: r.quad,
                    vertical: (r.flags & REGION_VERTICAL) != 0,
                    invisible: (r.flags & REGION_INVISIBLE) != 0,
                })
                .collect();
            json_pages.push(PageTextJson {
                page: idx,
                text: snapshot.as_str().to_owned(),
                regions,
            });
        } else if args.positioned || args.words || args.reading_order {
            println!("--- page {idx} ---");
            for r in selected_regions {
                let s = &snapshot.as_str()[r.start..r.end];
                println!(
                    "[{}, {}) ({:.2}, {:.2}, {:.2}, {:.2}) {s}",
                    r.start, r.end, r.quad[0], r.quad[1], r.quad[4], r.quad[5]
                );
            }
        } else {
            println!("{}", snapshot.as_str());
        }
    }

    if args.json {
        let s = serde_json::to_string_pretty(&json_pages)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    }
    Ok(())
}

fn cmd_text_reflow(args: &TextArgs) -> Result<()> {
    if args.positioned || args.words || args.reading_order {
        return Err(Error::unsupported(
            "Positioned glyph/word/reading-order extraction applies only to PDF documents",
        ));
    }
    let pw = catalog_cmd::resolve_password(
        args.password.as_deref(),
        args.password_stdin,
        args.password_env.as_deref(),
    )?;
    let doc = open_reflow(&args.file, pw.as_deref())?;
    let selected_text = if let Some(ch_idx) = args.page {
        if ch_idx >= doc.chapters().len() {
            return Err(Error::argument("Chapter index out of range"));
        }
        let root = doc.chapters()[ch_idx].root;
        match (doc.nodes()[root].start, doc.nodes()[root].end) {
            (Some(s), Some(e)) => &doc.text()[s..e],
            _ => "",
        }
    } else {
        doc.text()
    };
    if args.json {
        #[derive(Serialize)]
        struct ReflowTextJson<'a> {
            format: &'static str,
            chapter: Option<usize>,
            text: &'a str,
        }
        let out = ReflowTextJson {
            format: format_label(doc.format()),
            chapter: args.page,
            text: selected_text,
        };
        let s = serde_json::to_string_pretty(&out)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else {
        println!("{selected_text}");
    }
    Ok(())
}

#[derive(Serialize)]
struct SearchMatchJson {
    start: usize,
    end: usize,
    start_page: usize,
    start_offset: usize,
    end_page: usize,
    end_offset: usize,
}

#[derive(Serialize)]
struct ReflowSearchMatchJson {
    start: usize,
    end: usize,
    snippet: String,
}

fn cmd_search(args: &SearchArgs) -> Result<()> {
    if is_fixed_file(&args.file) {
        return cmd_search_fixed(args);
    }
    if !is_pdf_file(&args.file) {
        return cmd_search_reflow(args);
    }
    let pw = catalog_cmd::resolve_password(
        args.password.as_deref(),
        args.password_stdin,
        args.password_env.as_deref(),
    )?;
    let doc = open_pdf(&args.file, pw.as_deref())?;
    let options = SearchOptions {
        case_sensitive: !args.ignore_case,
        normalize_unicode: args.normalize,
    };
    let matches = if args.all {
        doc.search_all(args.from, &args.query, options, None)?
    } else {
        doc.search_with_options(args.from, &args.query, options, None)?
            .into_iter()
            .collect()
    };

    if args.json {
        let out: Vec<SearchMatchJson> = matches
            .into_iter()
            .map(|m| SearchMatchJson {
                start: m.start,
                end: m.end,
                start_page: m.start_page,
                start_offset: m.start_offset,
                end_page: m.end_page,
                end_offset: m.end_offset,
            })
            .collect();
        let s = serde_json::to_string_pretty(&out)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else if matches.is_empty() {
        println!("No matches found.");
    } else {
        for m in matches {
            println!(
                "match [{}, {}) page {}:{} -> {}:{}",
                m.start, m.end, m.start_page, m.start_offset, m.end_page, m.end_offset
            );
        }
    }
    Ok(())
}

fn cmd_search_reflow(args: &SearchArgs) -> Result<()> {
    let pw = catalog_cmd::resolve_password(
        args.password.as_deref(),
        args.password_stdin,
        args.password_env.as_deref(),
    )?;
    let doc = open_reflow(&args.file, pw.as_deref())?;
    let options = SearchOptions {
        case_sensitive: !args.ignore_case,
        normalize_unicode: args.normalize,
    };
    let matches = if args.all {
        doc.find_all(&args.query, args.from, options, None)?
    } else {
        doc.find_with_options(&args.query, args.from, options, None)?
            .into_iter()
            .collect()
    };
    if args.json {
        let out: Vec<ReflowSearchMatchJson> = matches
            .into_iter()
            .map(|(start, end)| ReflowSearchMatchJson {
                start,
                end,
                snippet: doc.text()[start..end].to_owned(),
            })
            .collect();
        let s = serde_json::to_string_pretty(&out)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else if matches.is_empty() {
        println!("No matches found.");
    } else {
        for (start, end) in matches {
            println!("match [{start}, {end}) {:?}", &doc.text()[start..end]);
        }
    }
    Ok(())
}

const MAX_AUTO_FONT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_AUTO_TOTAL_FONT_BYTES: usize = 96 * 1024 * 1024;
const MAX_AUTO_PROBE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_AUTO_SCAN_DEPTH: usize = 4;
const MAX_AUTO_SCAN_ENTRIES: usize = 512;
const MAX_AUTO_PROBE_FILES: usize = 64;
const NO_FONT_MESSAGE: &str = "No usable font available to render reflow text; pass --font <path> (supports TTF, OTF, TTC, OTC).";

struct AutoFontChoice {
    key: String,
    data: Arc<Vec<u8>>,
}

#[derive(Default)]
struct FontProbeState {
    seen: HashSet<String>,
    probed_files: usize,
    probed_bytes: u64,
    latin: Option<AutoFontChoice>,
    cjk: Option<AutoFontChoice>,
    fallback: Option<AutoFontChoice>,
}

impl FontProbeState {
    fn is_complete(&self) -> bool {
        self.latin.is_some() && self.cjk.is_some()
    }

    fn budget_exhausted(&self) -> bool {
        self.probed_files >= MAX_AUTO_PROBE_FILES || self.probed_bytes >= MAX_AUTO_PROBE_BYTES
    }

    fn can_add_with(existing: Option<&AutoFontChoice>, bytes: usize) -> bool {
        let base = existing.map_or(0, |c| c.data.len());
        base.saturating_add(bytes) <= MAX_AUTO_TOTAL_FONT_BYTES
    }

    fn probe_file(&mut self, path: &Path) {
        if self.is_complete() || self.budget_exhausted() || !is_font_extension(path) {
            return;
        }
        let key = font_path_key(path);
        if !self.seen.insert(key.clone()) {
            return;
        }
        let Ok(meta) = std::fs::metadata(path) else {
            return;
        };
        let remaining_probe = MAX_AUTO_PROBE_BYTES.saturating_sub(self.probed_bytes);
        if !meta.is_file()
            || meta.len() == 0
            || meta.len() > MAX_AUTO_FONT_BYTES
            || meta.len() > remaining_probe
        {
            return;
        }
        let Ok(bytes) = read_file_limited(path, MAX_AUTO_FONT_BYTES) else {
            return;
        };
        self.probed_files += 1;
        self.probed_bytes = self.probed_bytes.saturating_add(bytes.len() as u64);
        let data = Arc::new(bytes);
        let probe_input = FontInput {
            data: Arc::clone(&data),
            face_index: 0,
        };
        let Ok(font_set) = FontSet::create(&[probe_input]) else {
            return;
        };
        let has_latin = font_covers_latin(&font_set);
        let has_cjk = font_covers_cjk(&font_set);
        if self.latin.is_none() && has_latin && Self::can_add_with(self.cjk.as_ref(), data.len()) {
            self.latin = Some(AutoFontChoice {
                key: key.clone(),
                data: Arc::clone(&data),
            });
        }
        if self.cjk.is_none() && has_cjk {
            let same_as_latin = self.latin.as_ref().is_some_and(|l| l.key == key);
            if same_as_latin || Self::can_add_with(self.latin.as_ref(), data.len()) {
                self.cjk = Some(AutoFontChoice {
                    key: key.clone(),
                    data: Arc::clone(&data),
                });
            }
        }
        if self.latin.is_none() && self.cjk.is_none() && self.fallback.is_none() {
            self.fallback = Some(AutoFontChoice { key, data });
        }
    }

    fn finish(self) -> Result<Option<Arc<FontSet>>> {
        let mut inputs = Vec::new();
        let mut chosen_keys = HashSet::new();
        for choice in [self.latin, self.cjk].into_iter().flatten() {
            if chosen_keys.insert(choice.key) {
                inputs.push(FontInput {
                    data: choice.data,
                    face_index: 0,
                });
            }
        }
        if inputs.is_empty()
            && let Some(fb) = self.fallback
        {
            inputs.push(FontInput {
                data: fb.data,
                face_index: 0,
            });
        }
        if inputs.is_empty() {
            return Ok(None);
        }
        Ok(Some(Arc::new(FontSet::create(&inputs)?)))
    }
}

fn font_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if cfg!(windows) {
        raw.to_ascii_lowercase()
    } else {
        raw.into_owned()
    }
}

fn is_font_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "ttf" | "otf" | "ttc" | "otc"
            )
        })
}

fn font_covers_latin(font: &FontSet) -> bool {
    ['A', 'a', 'z', '0']
        .into_iter()
        .all(|ch| font.has_glyph(0, ch as u32))
}

fn font_covers_cjk(font: &FontSet) -> bool {
    ['中', '文', '的']
        .into_iter()
        .all(|ch| font.has_glyph(0, ch as u32))
}

fn candidate_priority(path: &Path) -> u8 {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if ["symbol", "icon", "emoji", "wingd", "webd", "marlett"]
        .iter()
        .any(|kw| name.contains(kw))
    {
        2
    } else {
        u8::from(
            [
                "bold", "italic", "oblique", "light", "thin", "black", "narrow", "cond", "mono",
            ]
            .iter()
            .any(|kw| name.contains(kw)),
        )
    }
}

fn platform_font_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA")
            && !local.is_empty()
        {
            out.push(
                PathBuf::from(local)
                    .join("Microsoft")
                    .join("Windows")
                    .join("Fonts"),
            );
        }
        // Respect an explicit empty WINDIR without falling back to SystemRoot.
        let win_dir = match std::env::var_os("WINDIR") {
            Some(v) => (!v.is_empty()).then_some(v),
            None => std::env::var_os("SystemRoot").filter(|v| !v.is_empty()),
        };
        if let Some(dir) = win_dir {
            out.push(PathBuf::from(dir).join("Fonts"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            out.push(PathBuf::from(home).join("Library").join("Fonts"));
        }
        out.push(PathBuf::from("/Library/Fonts"));
        out.push(PathBuf::from("/System/Library/Fonts"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
            && !xdg.is_empty()
        {
            out.push(PathBuf::from(xdg).join("fonts"));
        } else if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            out.push(PathBuf::from(home).join(".local/share/fonts"));
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            out.push(PathBuf::from(home).join(".fonts"));
        }
        out.push(PathBuf::from("/usr/local/share/fonts"));
        out.push(PathBuf::from("/usr/share/fonts"));
    }
    out
}

fn platform_latin_candidates() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &[
            "segoeui.ttf",
            "arial.ttf",
            "calibri.ttf",
            "times.ttf",
            "georgia.ttf",
        ]
    }
    #[cfg(target_os = "macos")]
    {
        &[
            "HelveticaNeue.ttc",
            "Helvetica.ttc",
            "SFNS.ttf",
            "Arial.ttf",
            "Supplemental/Arial.ttf",
            "Times New Roman.ttf",
            "Supplemental/Times New Roman.ttf",
            "Georgia.ttf",
            "Supplemental/Georgia.ttf",
        ]
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        &[
            "truetype/dejavu/DejaVuSans.ttf",
            "dejavu/DejaVuSans.ttf",
            "TTF/DejaVuSans.ttf",
            "DejaVuSans.ttf",
            "truetype/noto/NotoSans-Regular.ttf",
            "noto/NotoSans-Regular.ttf",
            "NotoSans-Regular.ttf",
            "truetype/liberation/LiberationSans-Regular.ttf",
            "truetype/liberation2/LiberationSans-Regular.ttf",
            "liberation/LiberationSans-Regular.ttf",
            "truetype/freefont/FreeSans.ttf",
            "gnu-free/FreeSans.ttf",
            "truetype/ubuntu/Ubuntu-R.ttf",
        ]
    }
}

fn platform_cjk_candidates() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &[
            "msyh.ttc",
            "Deng.ttf",
            "simsun.ttc",
            "simhei.ttf",
            "msyhl.ttc",
            "NotoSansSC-VF.ttf",
            "NotoSerifSC-VF.ttf",
            "mingliub.ttc",
            "YuGothR.ttc",
            "YuGothM.ttc",
        ]
    }
    #[cfg(target_os = "macos")]
    {
        &[
            "PingFang.ttc",
            "Hiragino Sans GB.ttc",
            "STHeiti Light.ttc",
            "STHeiti Medium.ttc",
            "Supplemental/Songti.ttc",
            "Songti.ttc",
            "Supplemental/Arial Unicode.ttf",
            "Arial Unicode.ttf",
            "NotoSansSC-Regular.otf",
            "NotoSansCJKsc-Regular.otf",
            "NotoSerifSC-Regular.otf",
        ]
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        &[
            "opentype/noto/NotoSansCJK-Regular.ttc",
            "noto-cjk/NotoSansCJK-Regular.ttc",
            "google-noto-cjk/NotoSansCJK-Regular.ttc",
            "NotoSansCJK-Regular.ttc",
            "opentype/noto/NotoSansSC-Regular.otf",
            "truetype/noto/NotoSansSC-Regular.ttf",
            "truetype/wqy/wqy-zenhei.ttc",
            "wqy/wqy-zenhei.ttc",
            "wenquanyi/wqy-zenhei/wqy-zenhei.ttc",
            "truetype/wqy/wqy-microhei.ttc",
            "wenquanyi/wqy-microhei/wqy-microhei.ttc",
            "truetype/droid/DroidSansFallbackFull.ttf",
            "droid/DroidSansFallbackFull.ttf",
            "truetype/arphic/uming.ttc",
            "truetype/arphic/ukai.ttc",
        ]
    }
}

fn scan_font_dirs_bounded(dirs: &[PathBuf], probe: &mut FontProbeState) {
    let mut visited_entries = 0usize;
    let mut files = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = dirs.iter().rev().map(|d| (d.clone(), 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        if depth > MAX_AUTO_SCAN_DEPTH || visited_entries >= MAX_AUTO_SCAN_ENTRIES {
            break;
        }
        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children = Vec::new();
        for entry in read_dir {
            if visited_entries >= MAX_AUTO_SCAN_ENTRIES {
                break;
            }
            visited_entries += 1;
            let Ok(entry) = entry else {
                continue;
            };
            let path = entry.path();
            if path.is_dir() {
                if depth < MAX_AUTO_SCAN_DEPTH {
                    children.push((true, path));
                }
            } else if is_font_extension(&path) {
                children.push((false, path));
            }
        }
        children.sort_by(|a, b| a.1.cmp(&b.1));
        for (is_dir, path) in children.into_iter().rev() {
            if is_dir {
                stack.push((path, depth + 1));
            } else {
                files.push(path);
            }
        }
    }
    files.sort_by(|a, b| {
        candidate_priority(a)
            .cmp(&candidate_priority(b))
            .then_with(|| a.cmp(b))
    });
    for path in files {
        if probe.is_complete() || probe.budget_exhausted() {
            break;
        }
        probe.probe_file(&path);
    }
}

fn discover_platform_font_set(dirs: &[PathBuf]) -> Result<Option<Arc<FontSet>>> {
    let mut probe = FontProbeState::default();
    for rel in platform_latin_candidates() {
        if probe.latin.is_some() || probe.budget_exhausted() {
            break;
        }
        for dir in dirs {
            probe.probe_file(&dir.join(rel));
            if probe.latin.is_some() || probe.budget_exhausted() {
                break;
            }
        }
    }
    for rel in platform_cjk_candidates() {
        if probe.cjk.is_some() || probe.budget_exhausted() {
            break;
        }
        for dir in dirs {
            probe.probe_file(&dir.join(rel));
            if probe.cjk.is_some() || probe.budget_exhausted() {
                break;
            }
        }
    }
    if !probe.is_complete() && !probe.budget_exhausted() {
        scan_font_dirs_bounded(dirs, &mut probe);
    }
    probe.finish()
}

fn load_font_set(paths: &[PathBuf], fallback_dirs: &[PathBuf]) -> Result<Option<Arc<FontSet>>> {
    if paths.is_empty() {
        return discover_platform_font_set(fallback_dirs);
    }
    let mut inputs = Vec::with_capacity(paths.len());
    let mut total_bytes = 0usize;
    for p in paths {
        let remaining = MAX_FONT_BYTES.saturating_sub(total_bytes);
        if remaining == 0 {
            return Err(Error::limit("Font set exceeds byte budget"));
        }
        let bytes = read_file_limited(p, remaining as u64).map_err(|e| {
            Error::new(
                e.status,
                format!("Cannot read font {}: {}", p.display(), e.message),
            )
        })?;
        total_bytes = total_bytes.saturating_add(bytes.len());
        inputs.push(FontInput::from_vec(bytes, 0));
    }
    Ok(Some(Arc::new(FontSet::create(&inputs)?)))
}

fn has_visible_text(doc: &Document) -> bool {
    !doc.text().chars().all(char::is_whitespace)
}

#[allow(clippy::too_many_arguments)]
fn build_reflow_layout(
    file: &Path,
    width: Option<u32>,
    height: Option<u32>,
    font_paths: &[PathBuf],
    font_size: Option<f32>,
    line_height: Option<f32>,
    margin: Option<f32>,
    css: Option<&str>,
    password: Option<&str>,
) -> Result<(Document, Layout)> {
    let dirs = platform_font_dirs();
    build_reflow_layout_with_dirs(
        file,
        width,
        height,
        font_paths,
        &dirs,
        font_size,
        line_height,
        margin,
        css,
        password,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_reflow_layout_with_dirs(
    file: &Path,
    width: Option<u32>,
    height: Option<u32>,
    font_paths: &[PathBuf],
    fallback_dirs: &[PathBuf],
    font_size: Option<f32>,
    line_height: Option<f32>,
    margin: Option<f32>,
    css: Option<&str>,
    password: Option<&str>,
) -> Result<(Document, Layout)> {
    let doc = open_reflow(file, password)?;
    let font = load_font_set(font_paths, fallback_dirs)?;
    let defaults = LayoutOptions::default();
    let cfg = LayoutConfig {
        page: LayoutOptions {
            width: width.map_or(defaults.width, |w| w as f32),
            height: height.map_or(defaults.height, |h| h as f32),
            margin: margin.unwrap_or(defaults.margin),
            font_size: font_size.unwrap_or(defaults.font_size),
            line_height: line_height.unwrap_or(defaults.line_height),
            paragraph_spacing: defaults.paragraph_spacing,
        },
        user_css: css.map(str::to_owned),
        ..LayoutConfig::default()
    };
    let layout = Layout::create_ex(&doc, font, &cfg, None)?;
    if layout.font().is_none() && has_visible_text(&doc) {
        return Err(Error::new(Status::Font, NO_FONT_MESSAGE));
    }
    Ok((doc, layout))
}

fn writing_mode_label(wm: WritingMode) -> &'static str {
    match wm {
        WritingMode::HorizontalTb => "horizontal-tb",
        WritingMode::VerticalRl => "vertical-rl",
        WritingMode::VerticalLr => "vertical-lr",
    }
}

fn cmd_render(args: &RenderArgs) -> Result<()> {
    if is_fixed_file(&args.file) {
        return cmd_render_fixed(args);
    }
    if !is_pdf_file(&args.file) {
        return cmd_render_reflow(args);
    }
    let pw = catalog_cmd::resolve_password(
        args.password.as_deref(),
        args.password_stdin,
        args.password_env.as_deref(),
    )?;
    let doc = open_pdf(&args.file, pw.as_deref())?;
    let page_info = doc.page_at(args.page)?;
    let resolved_scale = match (args.scale, args.width) {
        (Some(s), None) => s,
        (None, Some(w)) => {
            if w == 0 {
                return Err(Error::argument("Target width must be positive"));
            }
            let nat_w = page_info.geometry.rotated_width();
            if nat_w <= 0.0 || !nat_w.is_finite() {
                return Err(Error::argument("Invalid page width"));
            }
            f64::from(w) / nat_w
        }
        (None, None) => 96.0 / 72.0,
        (Some(_), Some(_)) => {
            return Err(Error::argument(
                "Specify either --scale or --width, not both",
            ));
        }
    };
    let bg_str = args.background.as_deref().unwrap_or("FFFFFFFF");
    let bg = u32::from_str_radix(bg_str.trim_start_matches('#'), 16)
        .map_err(|_| Error::argument("Background color must be 8 hex digits RRGGBBAA"))?;
    let options = RenderOptions {
        channels: if args.gray { 1 } else { 4 },
        background: bg,
        ..RenderOptions::default()
    };
    let bitmap = match args.tile.as_deref() {
        Some(spec) => {
            let rect = parse_tile(spec)?;
            doc.render_tile(args.page, resolved_scale, rect, &options, None)?
        }
        None => doc.render(args.page, resolved_scale, &options, None)?,
    };

    let is_bmp = args
        .output
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bmp"));
    if is_bmp {
        bitmap.write_bmp(&args.output)?;
    } else {
        bitmap.write_png(&args.output)?;
    }
    println!(
        "Rendered page {} ({}x{}, {}ch) -> {}",
        args.page,
        bitmap.width,
        bitmap.height,
        bitmap.channels,
        args.output.display()
    );
    Ok(())
}

fn cmd_render_reflow(args: &RenderArgs) -> Result<()> {
    if args.tile.is_some() || args.scale.is_some() {
        return Err(Error::argument(
            "--tile and --scale apply only to PDF documents; use --width and --height for reflow",
        ));
    }
    let pw = catalog_cmd::resolve_password(
        args.password.as_deref(),
        args.password_stdin,
        args.password_env.as_deref(),
    )?;
    let (_doc, layout) = build_reflow_layout(
        &args.file,
        args.width,
        args.height,
        &args.fonts,
        args.font_size,
        args.line_height,
        args.margin,
        args.css.as_deref(),
        pw.as_deref(),
    )?;
    let channels = if args.gray { 1 } else { 4 };
    let bitmap = if let Some(theme_name) = args.theme.as_deref() {
        let theme = Theme::by_name(theme_name)
            .ok_or_else(|| Error::argument("Unknown theme; expected light, sepia, or dark"))?;
        render_page_with_theme(&layout, None, args.page, channels, &theme, None)?
    } else if let Some(bg_str) = args.background.as_deref() {
        let bg = u32::from_str_radix(bg_str.trim_start_matches('#'), 16)
            .map_err(|_| Error::argument("Background color must be 8 hex digits RRGGBBAA"))?;
        render_page_background(&layout, None, args.page, channels, bg, None)?
    } else {
        render_page_background(&layout, None, args.page, channels, 0xffff_ffff, None)?
    };
    let is_bmp = args
        .output
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bmp"));
    if is_bmp {
        bitmap.write_bmp(&args.output)?;
    } else {
        bitmap.write_png(&args.output)?;
    }
    println!(
        "Rendered reflow page {}/{} ({}x{}, {}ch) -> {}",
        args.page,
        layout.pages().len(),
        bitmap.width,
        bitmap.height,
        bitmap.channels,
        args.output.display()
    );
    Ok(())
}

#[derive(Serialize)]
struct ReflowPageJson {
    page: usize,
    start: usize,
    end: usize,
    line_count: usize,
    box_count: usize,
    chapter_index: usize,
    starts_chapter: bool,
    contains_title: bool,
}

#[derive(Serialize)]
struct ReflowPagesOutput {
    format: &'static str,
    width: f32,
    height: f32,
    writing_mode: &'static str,
    fixed: bool,
    page_count: usize,
    pages: Vec<ReflowPageJson>,
}

fn cmd_pages(args: &PagesArgs) -> Result<()> {
    if is_fixed_file(&args.file) {
        return cmd_pages_fixed(args);
    }
    if is_pdf_file(&args.file) {
        let pw = catalog_cmd::resolve_password(
            args.password.as_deref(),
            args.password_stdin,
            args.password_env.as_deref(),
        )?;
        let doc = open_pdf(&args.file, pw.as_deref())?;
        let pages = doc.pages()?;
        if args.json {
            let rows: Vec<PageInfoJson> = pages
                .into_iter()
                .enumerate()
                .map(|(index, p)| PageInfoJson {
                    index,
                    id: p.id,
                    label: p.label,
                    bounds: p.geometry.bounds,
                    unit_scale: p.geometry.unit_scale,
                    rotation: p.geometry.rotation,
                    width_pt: p.geometry.rotated_width(),
                    height_pt: p.geometry.rotated_height(),
                })
                .collect();
            let s = serde_json::to_string_pretty(&rows)
                .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
            println!("{s}");
        } else {
            println!("Pages: {}", pages.len());
            for (i, p) in pages.iter().enumerate() {
                println!(
                    "  page {i} label={} ({:.1} x {:.1} pt)",
                    p.label,
                    p.geometry.rotated_width(),
                    p.geometry.rotated_height()
                );
            }
        }
        return Ok(());
    }
    let pw = catalog_cmd::resolve_password(
        args.password.as_deref(),
        args.password_stdin,
        args.password_env.as_deref(),
    )?;
    let (doc, layout) = build_reflow_layout(
        &args.file,
        args.width,
        args.height,
        &args.fonts,
        args.font_size,
        args.line_height,
        args.margin,
        args.css.as_deref(),
        pw.as_deref(),
    )?;
    let out = ReflowPagesOutput {
        format: format_label(doc.format()),
        width: layout.width(),
        height: layout.height(),
        writing_mode: writing_mode_label(layout.writing_mode()),
        fixed: layout.fixed_viewport().fixed,
        page_count: layout.pages().len(),
        pages: layout
            .pages()
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let st = layout.page_structure(i);
                ReflowPageJson {
                    page: i,
                    start: p.start,
                    end: p.end,
                    line_count: p.line_count,
                    box_count: p.box_count,
                    chapter_index: st.chapter_index,
                    starts_chapter: st.starts_chapter,
                    contains_title: st.contains_title,
                }
            })
            .collect(),
    };
    if args.json {
        let s = serde_json::to_string_pretty(&out)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else {
        println!(
            "Format: {} | {}x{} | {} | Pages: {}",
            out.format, out.width, out.height, out.writing_mode, out.page_count
        );
        for p in &out.pages {
            println!(
                "  page {} [{}..{}) lines={} boxes={} ch={} title={}",
                p.page,
                p.start,
                p.end,
                p.line_count,
                p.box_count,
                p.chapter_index,
                p.contains_title
            );
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct AnnotationJson {
    page: usize,
    id: String,
    kind: String,
    bounds: [f64; 4],
    link_page: Option<usize>,
    link_uri: Option<String>,
    properties: Vec<MetadataJson>,
}

#[derive(Serialize)]
struct ReflowLinkJson {
    chapter: usize,
    node: usize,
    href: String,
    text: String,
    role: Option<String>,
    resource: Option<usize>,
    target_node: Option<usize>,
    external: bool,
    invalid: bool,
}

fn cmd_links(args: &LinksArgs) -> Result<()> {
    if is_fixed_file(&args.file) {
        return cmd_links_fixed(args);
    }
    if !is_pdf_file(&args.file) {
        return cmd_links_reflow(args);
    }
    let pw = catalog_cmd::resolve_password(
        args.password.as_deref(),
        args.password_stdin,
        args.password_env.as_deref(),
    )?;
    let doc = open_pdf(&args.file, pw.as_deref())?;
    let page_indices: Vec<usize> = match args.page {
        Some(p) => vec![p],
        None => (0..doc.page_count()).collect(),
    };
    let mut rows = Vec::new();
    for idx in page_indices {
        let annots = doc.load_annotations(idx, None)?;
        for a in annots {
            rows.push(annot_to_json(idx, a));
        }
    }
    if args.json {
        let s = serde_json::to_string_pretty(&rows)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else {
        for r in rows {
            let target = match (r.link_page, r.link_uri.as_deref()) {
                (Some(p), _) => format!(" -> page {p}"),
                (_, Some(u)) => format!(" -> {u}"),
                _ => String::new(),
            };
            println!("page {} [{}] bounds={:?}{target}", r.page, r.kind, r.bounds);
        }
    }
    Ok(())
}

fn cmd_links_reflow(args: &LinksArgs) -> Result<()> {
    let pw = catalog_cmd::resolve_password(
        args.password.as_deref(),
        args.password_stdin,
        args.password_env.as_deref(),
    )?;
    let doc = open_reflow(&args.file, pw.as_deref())?;
    if let Some(ch) = args.page
        && ch >= doc.chapters().len()
    {
        return Err(Error::argument("Chapter index out of range"));
    }
    let links: Vec<ReflowLinkJson> = doc
        .links()
        .into_iter()
        .filter(|l| args.page.is_none_or(|p| l.chapter == p))
        .map(|l| ReflowLinkJson {
            chapter: l.chapter,
            node: l.node,
            href: l.href,
            text: l.text,
            role: l.role,
            resource: l.resource,
            target_node: l.target_node,
            external: l.external,
            invalid: l.invalid,
        })
        .collect();
    if args.json {
        let s = serde_json::to_string_pretty(&links)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else if links.is_empty() {
        println!("No links found.");
    } else {
        for l in links {
            let state = if l.invalid {
                "invalid"
            } else if l.external {
                "external"
            } else if l.target_node.is_some() {
                "resolved-node"
            } else if l.resource.is_some() {
                "resolved-resource"
            } else {
                "unresolved"
            };
            println!("chapter {} [{state}] {:?} -> {}", l.chapter, l.text, l.href);
        }
    }
    Ok(())
}

fn annot_to_json(page: usize, a: PageAnnotation) -> AnnotationJson {
    let link_page = a.link_page();
    let link_uri = a.link_uri().map(str::to_owned);
    let properties = a
        .properties
        .into_iter()
        .map(|p| MetadataJson {
            key: p.key,
            value: p.value,
        })
        .collect();
    AnnotationJson {
        page,
        id: a.id,
        kind: a.kind,
        bounds: a.bounds,
        link_page,
        link_uri,
        properties,
    }
}

#[derive(Serialize)]
struct HitJson {
    page: usize,
    x: f64,
    y: f64,
    found: bool,
    region: Option<RegionJson>,
    first_char: Option<String>,
}

#[derive(Serialize)]
struct ReflowHitJson {
    page: usize,
    x: f64,
    y: f64,
    found: bool,
    offset: Option<usize>,
    snippet: Option<String>,
}

fn cmd_hit(args: &HitArgs) -> Result<()> {
    if is_fixed_file(&args.file) {
        return cmd_hit_fixed(args);
    }
    if !is_pdf_file(&args.file) {
        return cmd_hit_reflow(args);
    }
    let pw = catalog_cmd::resolve_password(
        args.password.as_deref(),
        args.password_stdin,
        args.password_env.as_deref(),
    )?;
    let doc = open_pdf(&args.file, pw.as_deref())?;
    let text = doc.page_text(args.page, None)?;
    let hit_idx = text.hit(args.x, args.y, args.max_distance, REGION_INVISIBLE, None)?;
    let (region, first_char) = match hit_idx {
        Some(idx) => {
            let reg = text.regions()[idx];
            let slice = text.as_str()[reg.start..reg.end].to_owned();
            let first = slice.chars().next().map(|ch| ch.to_string());
            (
                Some(RegionJson {
                    start: reg.start,
                    end: reg.end,
                    text: slice,
                    quad: reg.quad,
                    vertical: (reg.flags & REGION_VERTICAL) != 0,
                    invisible: (reg.flags & REGION_INVISIBLE) != 0,
                }),
                first,
            )
        }
        None => (None, None),
    };
    if args.json {
        let out = HitJson {
            page: args.page,
            x: args.x,
            y: args.y,
            found: region.is_some(),
            region,
            first_char,
        };
        let s = serde_json::to_string_pretty(&out)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else if let Some(reg) = region {
        println!(
            "hit [{}, {}) {:?} quad={:?}",
            reg.start, reg.end, reg.text, reg.quad
        );
    } else {
        println!("No visible text at ({}, {}).", args.x, args.y);
    }
    Ok(())
}

fn cmd_hit_reflow(args: &HitArgs) -> Result<()> {
    let pw = catalog_cmd::resolve_password(
        args.password.as_deref(),
        args.password_stdin,
        args.password_env.as_deref(),
    )?;
    let (doc, layout) = build_reflow_layout(
        &args.file,
        args.width,
        args.height,
        &args.fonts,
        args.font_size,
        args.line_height,
        args.margin,
        args.css.as_deref(),
        pw.as_deref(),
    )?;
    let hit_off = if args.exact {
        layout
            .hit_test_exact(0, args.page, args.x as f32, args.y as f32)
            .map(|p| p.offset)
    } else {
        layout.hit_test(args.page, args.x as f32, args.y as f32)
    };
    let snippet = hit_off.map(|off| {
        let text = doc.text();
        let mut s = off.min(text.len());
        let mut e = (off + 24).min(text.len());
        while s > 0 && !text.is_char_boundary(s) {
            s -= 1;
        }
        while e < text.len() && !text.is_char_boundary(e) {
            e += 1;
        }
        text[s..e].to_owned()
    });
    if args.json {
        let out = ReflowHitJson {
            page: args.page,
            x: args.x,
            y: args.y,
            found: hit_off.is_some(),
            offset: hit_off,
            snippet,
        };
        let s = serde_json::to_string_pretty(&out)
            .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
        println!("{s}");
    } else if let Some(off) = hit_off {
        println!(
            "hit offset={off} snippet={:?}",
            snippet.as_deref().unwrap_or("")
        );
    } else {
        println!("No text at ({}, {}).", args.x, args.y);
    }
    Ok(())
}

fn parse_tile(spec: &str) -> Result<TileRect> {
    let parts: Vec<&str> = spec.split(',').collect();
    if parts.len() != 4 {
        return Err(Error::argument("Tile must have format x,y,width,height"));
    }
    let parse_u32 = |s: &str| {
        s.trim()
            .parse::<u32>()
            .map_err(|_| Error::argument("Tile components must be non-negative integers"))
    };
    Ok(TileRect {
        x: parse_u32(parts[0])?,
        y: parse_u32(parts[1])?,
        width: parse_u32(parts[2])?,
        height: parse_u32(parts[3])?,
    })
}

fn normalize_path_for_compare(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|err| Error::new(Status::Io, format!("Current directory failed: {err}")))?
            .join(path)
    };
    if absolute.exists() {
        return absolute.canonicalize().map_err(|err| {
            Error::new(
                Status::Io,
                format!("Cannot resolve {}: {err}", absolute.display()),
            )
        });
    }
    let parent = absolute.parent().unwrap_or_else(|| Path::new("."));
    let name = absolute
        .file_name()
        .ok_or_else(|| Error::argument("Output path must name a file"))?;
    let parent = parent.canonicalize().map_err(|err| {
        Error::new(
            Status::Io,
            format!("Output directory is unavailable: {err}"),
        )
    })?;
    Ok(parent.join(name))
}

fn ensure_distinct_output(input: &Path, output: &Path) -> Result<()> {
    let first = normalize_path_for_compare(input)?;
    let second = normalize_path_for_compare(output)?;
    if first == second
        || first
            .to_string_lossy()
            .eq_ignore_ascii_case(&second.to_string_lossy())
    {
        return Err(Error::argument("Output path must differ from input path"));
    }
    Ok(())
}

fn write_revision(input: &Path, output: &Path, bytes: &[u8]) -> Result<()> {
    ensure_distinct_output(input, output)?;
    std::fs::write(output, bytes).map_err(|err| {
        Error::new(
            Status::Io,
            format!("Cannot write {}: {err}", output.display()),
        )
    })?;
    println!("Wrote {} ({} bytes)", output.display(), bytes.len());
    Ok(())
}

fn read_limited_input(path: &Path) -> Result<Vec<u8>> {
    read_file_limited(path, exreader::Limits::MAX_INPUT)
}

fn print_json_value(value: &serde_json::Value) -> Result<()> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
    println!("{text}");
    Ok(())
}

fn parse_key_values(specs: &[String], label: &str) -> Result<Vec<(String, String)>> {
    let mut out = Vec::with_capacity(specs.len());
    for spec in specs {
        let Some((key, value)) = spec.split_once('=') else {
            return Err(Error::argument(format!(
                "Expected {label}=VALUE, got {spec:?}"
            )));
        };
        if key.is_empty() {
            return Err(Error::argument(format!("{label} name must not be empty")));
        }
        out.push((key.to_owned(), value.to_owned()));
    }
    Ok(out)
}

fn parse_form_changes(specs: &[String]) -> Result<Vec<PdfFormChange>> {
    let mut changes: Vec<PdfFormChange> = Vec::new();
    for (name, value) in parse_key_values(specs, "NAME")? {
        if let Some(existing) = changes.iter_mut().find(|change| change.name == name) {
            existing.values.push(value);
        } else {
            changes.push(PdfFormChange {
                name,
                values: vec![value],
            });
        }
    }
    Ok(changes)
}

fn parse_xfa_changes(specs: &[String]) -> Result<Vec<PdfFormChange>> {
    Ok(parse_key_values(specs, "PATH")?
        .into_iter()
        .map(|(name, value)| PdfFormChange {
            name,
            values: vec![value],
        })
        .collect())
}

fn form_kind_label(kind: PdfFieldKind) -> &'static str {
    match kind {
        PdfFieldKind::Unknown => "unknown",
        PdfFieldKind::Text => "text",
        PdfFieldKind::Checkbox => "checkbox",
        PdfFieldKind::Radio => "radio",
        PdfFieldKind::Choice => "choice",
        PdfFieldKind::PushButton => "pushbutton",
        PdfFieldKind::Signature => "signature",
    }
}

fn form_font_options(font: Option<&Path>) -> Result<Option<PdfFormWriteOptions>> {
    match font {
        Some(path) => Ok(Some(PdfFormWriteOptions {
            font: Some(PdfFormFont::open(path)?),
        })),
        None => Ok(None),
    }
}

fn cmd_pdf_forms(args: &PdfFormsArgs) -> Result<()> {
    match &args.command {
        PdfFormsCommand::List(args) => {
            let options = PdfOpenOptions {
                password: args.password.clone(),
                ..PdfOpenOptions::default()
            };
            let doc = PdfDocument::open(&args.file, &options, None)?;
            let fields = doc.forms(None, None)?;
            if args.json {
                let rows: Vec<serde_json::Value> = fields
                    .iter()
                    .map(|field| {
                        serde_json::json!({
                            "name": field.name,
                            "kind": form_kind_label(field.kind),
                            "flags": field.flags,
                            "issues": field.issues,
                            "max_length": field.max_length,
                            "values": field.values,
                            "default_values": field.default_values,
                            "options": field.options.iter().map(|option| serde_json::json!({
                                "value": option.value,
                                "label": option.label,
                            })).collect::<Vec<_>>(),
                            "widgets": field.widgets.iter().map(|widget| serde_json::json!({
                                "page": widget.page,
                                "bounds": widget.bounds,
                                "on_state": widget.on_state,
                            })).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                print_json_value(&serde_json::Value::Array(rows))?;
            } else {
                println!("{} form field(s)", fields.len());
                for field in &fields {
                    println!(
                        "{}\t{}\tvalues={:?}\tflags=0x{:x}\tissues=0x{:x}\tmax_length={}\twidgets={}",
                        field.name,
                        form_kind_label(field.kind),
                        field.values,
                        field.flags,
                        field.issues,
                        field.max_length,
                        field.widgets.len()
                    );
                }
            }
            Ok(())
        }
        PdfFormsCommand::Set(args) => {
            let input = read_limited_input(&args.file)?;
            let changes = parse_form_changes(&args.fields)?;
            let options = form_font_options(args.font.as_deref())?;
            let output = if args.extended {
                write_forms_extended(&input, &changes, options.as_ref(), None)?
            } else {
                write_forms(&input, &changes, options.as_ref(), None)?
            };
            write_revision(&args.file, &args.output, &output)
        }
        PdfFormsCommand::Calculate(args) => {
            let input = read_limited_input(&args.file)?;
            let changes = parse_form_changes(&args.fields)?;
            let options = form_font_options(args.font.as_deref())?;
            let output = write_forms_calculated(&input, &changes, options.as_ref(), None)?;
            write_revision(&args.file, &args.output, &output)
        }
    }
}

fn parse_number_list<const N: usize>(text: &str, label: &str) -> Result<[f64; N]> {
    let parts: Vec<&str> = text.split(',').collect();
    if parts.len() != N {
        return Err(Error::argument(format!(
            "{label} must contain {N} comma-separated numbers"
        )));
    }
    let mut values = [0.0; N];
    for (slot, part) in values.iter_mut().zip(parts) {
        *slot = part
            .trim()
            .parse::<f64>()
            .map_err(|_| Error::argument(format!("Invalid {label} number")))?;
    }
    Ok(values)
}

fn cmd_pdf_annotations(args: &PdfAnnotationsArgs) -> Result<()> {
    match &args.command {
        PdfAnnotationsCommand::List(args) => {
            let options = PdfOpenOptions {
                password: args.password.clone(),
                ..PdfOpenOptions::default()
            };
            let doc = PdfDocument::open(&args.file, &options, None)?;
            let annotations = doc.load_annotations(args.page, None)?;
            if args.json {
                let rows: Vec<serde_json::Value> = annotations
                    .iter()
                    .map(|annotation| {
                        serde_json::json!({
                            "id": annotation.id,
                            "kind": annotation.kind,
                            "bounds": annotation.bounds,
                            "quads": annotation.quads,
                            "properties": annotation.properties.iter().map(|entry| serde_json::json!({
                                "key": entry.key,
                                "value": entry.value,
                            })).collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                print_json_value(&serde_json::Value::Array(rows))?;
            } else {
                println!("{} annotation(s) on page {}", annotations.len(), args.page);
                for annotation in &annotations {
                    println!(
                        "{}\t{}\tbounds={:?}",
                        annotation.id, annotation.kind, annotation.bounds
                    );
                }
            }
            Ok(())
        }
        PdfAnnotationsCommand::Write(args) => {
            let input = read_limited_input(&args.file)?;
            let kind = match args.kind.to_ascii_lowercase().as_str() {
                "text" => "Text",
                "highlight" => "Highlight",
                "underline" => "Underline",
                "strikeout" | "strike_out" => "StrikeOut",
                "squiggly" => "Squiggly",
                _ => {
                    return Err(Error::argument(
                        "Unknown annotation kind; expected text, highlight, underline, strikeout, or squiggly",
                    ));
                }
            };
            let bounds = parse_number_list::<4>(&args.rect, "rect")?;
            let mut quads = Vec::with_capacity(args.quads.len());
            for quad in &args.quads {
                quads.push(parse_number_list::<8>(quad, "quad")?);
            }
            if kind != "Text" && quads.is_empty() {
                quads.push([
                    bounds[0], bounds[3], bounds[2], bounds[3], bounds[0], bounds[1], bounds[2],
                    bounds[1],
                ]);
            }
            let mut properties = Vec::new();
            if let Some(value) = &args.contents {
                properties.push(exreader::MetadataEntry {
                    key: "http://purl.org/dc/terms/description".to_owned(),
                    value: value.clone(),
                });
            }
            if let Some(value) = &args.author {
                properties.push(exreader::MetadataEntry {
                    key: "http://purl.org/dc/terms/creator".to_owned(),
                    value: value.clone(),
                });
            }
            if let Some(value) = &args.subject {
                properties.push(exreader::MetadataEntry {
                    key: "http://purl.org/dc/terms/subject".to_owned(),
                    value: value.clone(),
                });
            }
            if let Some(value) = &args.created {
                properties.push(exreader::MetadataEntry {
                    key: "http://ns.adobe.com/xap/1.0/CreateDate".to_owned(),
                    value: value.clone(),
                });
            }
            if let Some(value) = &args.modified {
                properties.push(exreader::MetadataEntry {
                    key: "http://ns.adobe.com/xap/1.0/ModifyDate".to_owned(),
                    value: value.clone(),
                });
            }
            let mut options = PdfAnnotationWriteOptions::default();
            if let Some(color) = &args.color {
                if color.len() != 6 {
                    return Err(Error::argument("Annotation color must be RRGGBB"));
                }
                options.color = u32::from_str_radix(color, 16)
                    .map_err(|_| Error::argument("Annotation color must be RRGGBB"))?;
            }
            if let Some(opacity) = args.opacity {
                options.opacity = opacity;
            }
            let annotation = PageAnnotation {
                id: args.id.clone(),
                kind: kind.to_owned(),
                bounds,
                quads,
                properties,
            };
            let output = annotation_write(&input, args.page, &annotation, Some(&options), None)?;
            write_revision(&args.file, &args.output, &output)
        }
        PdfAnnotationsCommand::Remove(args) => {
            let input = read_limited_input(&args.file)?;
            let output = annotation_remove(&input, args.page, &args.id, None)?;
            write_revision(&args.file, &args.output, &output)
        }
    }
}

fn cmd_pdf_metadata(args: &PdfMetadataArgs) -> Result<()> {
    match &args.command {
        PdfMetadataCommand::Show(args) => {
            let options = PdfOpenOptions {
                password: args.password.clone(),
                ..PdfOpenOptions::default()
            };
            let doc = PdfDocument::open(&args.file, &options, None)?;
            let entries = doc.load_metadata(None)?;
            if args.json {
                let rows: Vec<serde_json::Value> = entries
                    .iter()
                    .map(|entry| serde_json::json!({"key": entry.key, "value": entry.value}))
                    .collect();
                print_json_value(&serde_json::Value::Array(rows))?;
            } else {
                for entry in &entries {
                    println!("{}\t{}", entry.key, entry.value);
                }
            }
            Ok(())
        }
        PdfMetadataCommand::Set(args) => {
            let input = read_limited_input(&args.file)?;
            let mut changes = Vec::new();
            for (key, value) in parse_key_values(&args.set, "KEY")? {
                changes.push(PdfMetadataChange::set(key, value));
            }
            for key in &args.remove {
                if key.is_empty() {
                    return Err(Error::argument("Metadata key must not be empty"));
                }
                changes.push(PdfMetadataChange::remove(key.clone()));
            }
            let output = metadata_write(&input, &changes, None)?;
            write_revision(&args.file, &args.output, &output)
        }
    }
}

fn ocg_rows(items: &[exreader::OcgItem]) -> Vec<serde_json::Value> {
    items
        .iter()
        .map(|item| {
            serde_json::json!({
                "object_number": item.object_number,
                "parent": item.parent,
                "name": item.name,
                "visible": item.visible,
                "locked": item.locked,
                "intent": item.intent,
            })
        })
        .collect()
}

fn print_ocg_items(items: &[exreader::OcgItem], json: bool) -> Result<()> {
    if json {
        return print_json_value(&serde_json::Value::Array(ocg_rows(items)));
    }
    println!("{} optional-content group(s)", items.len());
    for item in items {
        println!(
            "object={} parent={:?} name={:?} visible={} locked={} intent={:?}",
            item.object_number, item.parent, item.name, item.visible, item.locked, item.intent
        );
    }
    Ok(())
}

fn cmd_pdf_ocg(args: &PdfOcgArgs) -> Result<()> {
    match &args.command {
        PdfOcgCommand::List(args) => {
            let options = PdfOpenOptions {
                password: args.password.clone(),
                ..PdfOpenOptions::default()
            };
            let doc = PdfDocument::open(&args.file, &options, None)?;
            let items = doc.ocgs(None)?;
            print_ocg_items(&items, args.json)
        }
        PdfOcgCommand::Set(args) => {
            if args.show.iter().any(|id| args.hide.contains(id)) {
                return Err(Error::argument(
                    "A layer object cannot be both shown and hidden",
                ));
            }
            let options = PdfOpenOptions {
                password: args.password.clone(),
                ..PdfOpenOptions::default()
            };
            let doc = PdfDocument::open(&args.file, &options, None)?;
            let _ = doc.ocgs(None)?;
            for id in &args.hide {
                doc.set_layer_visibility(*id, 0, None)?;
            }
            for id in &args.show {
                doc.set_layer_visibility(*id, 1, None)?;
            }
            if let Some(output) = &args.output {
                ensure_distinct_output(&args.file, output)?;
                let scale = args.scale.unwrap_or(96.0 / 72.0);
                let bitmap = doc.render(args.page, scale, &RenderOptions::default(), None)?;
                let is_bmp = output
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("bmp"));
                if is_bmp {
                    bitmap.write_bmp(output)?;
                } else {
                    bitmap.write_png(output)?;
                }
                println!(
                    "Rendered page {} with layer overrides ({}x{}) -> {}",
                    args.page,
                    bitmap.width,
                    bitmap.height,
                    output.display()
                );
                Ok(())
            } else {
                let mut items = doc.ocgs(None)?;
                for item in &mut items {
                    if item.object_number != 0
                        && let Ok(visible) = doc.layer_visibility(item.object_number)
                    {
                        item.visible = visible;
                    }
                }
                print_ocg_items(&items, args.json)
            }
        }
    }
}

fn signature_state_label(state: PdfSignatureState) -> &'static str {
    match state {
        PdfSignatureState::Unsigned => "unsigned",
        PdfSignatureState::BadCoverage => "bad_coverage",
        PdfSignatureState::Unsupported => "unsupported",
        PdfSignatureState::Malformed => "malformed",
        PdfSignatureState::DigestMismatch => "digest_mismatch",
        PdfSignatureState::Invalid => "invalid",
        PdfSignatureState::Valid => "valid",
    }
}

fn chain_state_label(state: PdfChainState) -> &'static str {
    match state {
        PdfChainState::Unchecked => "unchecked",
        PdfChainState::Valid => "valid",
        PdfChainState::Untrusted => "untrusted",
        PdfChainState::Expired => "expired",
        PdfChainState::Future => "future",
        PdfChainState::Usage => "usage",
        PdfChainState::Invalid => "invalid",
    }
}

fn revocation_state_label(state: PdfRevocationState) -> &'static str {
    match state {
        PdfRevocationState::Unchecked => "unchecked",
        PdfRevocationState::Unknown => "unknown",
        PdfRevocationState::Clear => "clear",
        PdfRevocationState::Revoked => "revoked",
    }
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn cmd_pdf_signatures(args: &PdfSignaturesArgs) -> Result<()> {
    match &args.command {
        PdfSignaturesCommand::List(args) => {
            let options = PdfOpenOptions {
                password: args.password.clone(),
                ..PdfOpenOptions::default()
            };
            let doc = PdfDocument::open(&args.file, &options, None)?;
            let signatures = doc.signatures(None)?;
            if args.json {
                let rows: Vec<serde_json::Value> = signatures
                    .iter()
                    .map(|signature| {
                        serde_json::json!({
                            "field_name": signature.field_name,
                            "filter": signature.filter,
                            "sub_filter": signature.sub_filter,
                            "signer_name": signature.signer_name,
                            "reason": signature.reason,
                            "location": signature.location,
                            "signing_time": signature.signing_time,
                            "page": signature.page,
                            "bounds": signature.bounds,
                            "byte_range": signature.byte_range,
                            "contents_size": signature.contents_size,
                            "has_value": signature.has_value,
                            "covers_document": signature.covers_document,
                        })
                    })
                    .collect();
                print_json_value(&serde_json::Value::Array(rows))?;
            } else {
                println!("{} signature field(s)", signatures.len());
                for signature in &signatures {
                    println!(
                        "{}\thas_value={}\tcovers_document={}\tpage={:?}\tsub_filter={:?}\tsigner={:?}",
                        signature.field_name,
                        signature.has_value,
                        signature.covers_document,
                        signature.page,
                        signature.sub_filter,
                        signature.signer_name
                    );
                }
            }
            Ok(())
        }
        PdfSignaturesCommand::Verify(args) => {
            let options = PdfOpenOptions {
                password: args.password.clone(),
                ..PdfOpenOptions::default()
            };
            let doc = PdfDocument::open(&args.file, &options, None)?;
            let has_policy =
                !args.anchors.is_empty() || !args.crls.is_empty() || args.time.is_some();
            let report = if has_policy {
                let time = args.time.clone().ok_or_else(|| {
                    Error::argument("--time YYYYMMDDHHMMSSZ is required with trust policy inputs")
                })?;
                let mut anchors = Vec::new();
                for path in &args.anchors {
                    anchors.extend_from_slice(&read_limited_input(path)?);
                }
                let mut crls = Vec::new();
                for path in &args.crls {
                    crls.extend_from_slice(&read_limited_input(path)?);
                }
                let policy = PdfTrustOptions {
                    anchors,
                    crls,
                    time_utc: time,
                };
                doc.verify_signature(args.index, Some(&policy), None)?
            } else {
                doc.verify_signature(args.index, None, None)?
            };
            let fingerprint = hex_bytes(&report.integrity.certificate_sha256);
            if args.json {
                let value = serde_json::json!({
                    "state": signature_state_label(report.integrity.state),
                    "digest_bits": report.integrity.digest_bits,
                    "rsa_bits": report.integrity.rsa_bits,
                    "ec_bits": report.ec_bits,
                    "imprint_bits": report.imprint_bits,
                    "has_certificate": report.integrity.has_certificate,
                    "pss": report.integrity.pss,
                    "certificate_sha256": fingerprint,
                    "chain": chain_state_label(report.chain),
                    "chain_length": report.chain_length,
                    "revocation": revocation_state_label(report.revocation),
                    "timestamp_utc": report.timestamp_utc,
                });
                print_json_value(&value)?;
            } else {
                println!(
                    "state={} digest_bits={} rsa_bits={} ec_bits={} pss={} certificate_sha256={}",
                    signature_state_label(report.integrity.state),
                    report.integrity.digest_bits,
                    report.integrity.rsa_bits,
                    report.ec_bits,
                    report.integrity.pss,
                    fingerprint
                );
                println!(
                    "chain={} chain_length={} revocation={} timestamp={}",
                    chain_state_label(report.chain),
                    report.chain_length,
                    revocation_state_label(report.revocation),
                    report.timestamp_utc.as_deref().unwrap_or("-")
                );
            }
            Ok(())
        }
    }
}

fn xfa_kind_label(kind: PdfXfaKind) -> &'static str {
    match kind {
        PdfXfaKind::Text => "text",
        PdfXfaKind::Numeric => "numeric",
        PdfXfaKind::Date => "date",
        PdfXfaKind::Check => "check",
        PdfXfaKind::Choice => "choice",
        PdfXfaKind::Button => "button",
        PdfXfaKind::Signature => "signature",
        PdfXfaKind::Other => "other",
    }
}

fn xfa_calculation_label(calculation: PdfXfaCalculation) -> &'static str {
    match calculation {
        PdfXfaCalculation::Plain => "plain",
        PdfXfaCalculation::Computed => "computed",
        PdfXfaCalculation::Unsupported => "unsupported",
        PdfXfaCalculation::Unresolved => "unresolved",
        PdfXfaCalculation::Invalid => "invalid",
    }
}

fn print_xfa_fields(fields: &[exreader::PdfXfaField], json: bool) -> Result<()> {
    if json {
        let rows: Vec<serde_json::Value> = fields
            .iter()
            .map(|field| {
                serde_json::json!({
                    "name": field.name,
                    "path": field.path,
                    "value": field.value,
                    "caption": field.caption,
                    "on_value": field.on_value,
                    "off_value": field.off_value,
                    "page": field.page,
                    "max_length": field.max_length,
                    "bounds": field.bounds,
                    "kind": xfa_kind_label(field.kind),
                    "calculation": xfa_calculation_label(field.calculation),
                    "flags": field.flags,
                    "template_path": field.template_path,
                })
            })
            .collect();
        return print_json_value(&serde_json::Value::Array(rows));
    }
    println!("{} XFA layout field(s)", fields.len());
    for field in fields {
        println!(
            "{}\t{}\tpath={:?}\tvalue={:?}\tpage={}\tbounds={:?}\tcalc={}\tflags=0x{:x}",
            field.template_path.as_deref().unwrap_or(""),
            xfa_kind_label(field.kind),
            field.path,
            field.value,
            field.page,
            field.bounds,
            xfa_calculation_label(field.calculation),
            field.flags
        );
    }
    Ok(())
}

fn cmd_pdf_xfa(args: &PdfXfaArgs) -> Result<()> {
    match &args.command {
        PdfXfaCommand::Read(args) => {
            let options = PdfOpenOptions {
                password: args.password.clone(),
                ..PdfOpenOptions::default()
            };
            let doc = PdfDocument::open(&args.file, &options, None)?;
            let entries = doc.xfa(None)?;
            if args.json {
                let rows: Vec<serde_json::Value> = entries
                    .iter()
                    .map(|entry| serde_json::json!({"key": entry.key, "value": entry.value}))
                    .collect();
                print_json_value(&serde_json::Value::Array(rows))?;
            } else {
                for entry in &entries {
                    println!("{}\t{}", entry.key, entry.value);
                }
            }
            Ok(())
        }
        PdfXfaCommand::Layout(args) => {
            let options = PdfOpenOptions {
                password: args.password.clone(),
                ..PdfOpenOptions::default()
            };
            let doc = PdfDocument::open(&args.file, &options, None)?;
            let fields = if args.fields.is_empty() {
                doc.xfa_layout(None)?
            } else {
                let changes = parse_xfa_changes(&args.fields)?;
                doc.xfa_preview(&changes, None)?
            };
            print_xfa_fields(&fields, args.json)
        }
        PdfXfaCommand::Write(args) => {
            let input = read_limited_input(&args.file)?;
            let changes = parse_xfa_changes(&args.fields)?;
            let options = form_font_options(args.font.as_deref())?;
            let output = if args.calculated {
                write_xfa_calculated(&input, &changes, options.as_ref(), None)?
            } else {
                write_xfa(&input, &changes, options.as_ref(), None)?
            };
            write_revision(&args.file, &args.output, &output)
        }
    }
}

#[derive(Args)]
struct LibraryArgs {
    #[command(subcommand)]
    command: LibraryCommand,
}

#[derive(Subcommand)]
enum LibraryCommand {
    /// Import a book file into a library database.
    Import {
        /// SQLite library database path.
        db: PathBuf,
        /// Book file to import.
        file: PathBuf,
        /// Override format detection (`txt`, `html`, `fb2`, `epub`, `docx`, `rtf`, `mobi`, `pdf`, `cbz`, `ppt`, `pptx`).
        #[arg(long)]
        format: Option<String>,
        /// Explicit title override.
        #[arg(long)]
        title: Option<String>,
        /// Reuse the oldest exact duplicate instead of inserting a new row.
        #[arg(long)]
        unique: bool,
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// List library books, optionally filtered by title/author/tags.
    Books {
        /// SQLite library database path.
        db: PathBuf,
        /// Substring filter (SQL wildcard characters are escaped).
        #[arg(long)]
        query: Option<String>,
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Update book metadata or reading position.
    Update {
        /// SQLite library database path.
        db: PathBuf,
        /// Book row ID.
        id: i64,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        author: Option<String>,
        #[arg(long)]
        tags: Option<String>,
        #[arg(long)]
        favorite: Option<i32>,
        #[arg(long)]
        status: Option<i32>,
        #[arg(long)]
        position: Option<usize>,
    },
    /// Delete a book from the library.
    Delete {
        /// SQLite library database path.
        db: PathBuf,
        /// Book row ID.
        id: i64,
    },
    /// Extract stored original bytes or quick-access cover.
    Blob {
        /// SQLite library database path.
        db: PathBuf,
        /// Book row ID.
        id: i64,
        /// Read the cover column instead of the original source.
        #[arg(long)]
        cover: bool,
        /// Write bytes to this file instead of reporting the byte length.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Replace the quick-access cover from a file (at most 8 MiB).
    Cover {
        /// SQLite library database path.
        db: PathBuf,
        /// Book row ID.
        id: i64,
        /// Cover image file.
        file: PathBuf,
    },
    /// Show or update reflow reading progress.
    Progress {
        /// SQLite library database path.
        db: PathBuf,
        /// Book row ID.
        book_id: i64,
        /// Save a point selector at this UTF-8 byte offset.
        #[arg(long)]
        set: Option<usize>,
        #[arg(long)]
        prefix: Option<String>,
        #[arg(long)]
        suffix: Option<String>,
        #[arg(long)]
        chapter: Option<String>,
        /// Remove the stored selector while retaining numeric position.
        #[arg(long)]
        clear: bool,
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// List, add, update, or remove reflow notes.
    Notes {
        /// SQLite library database path.
        db: PathBuf,
        /// Book row ID.
        book_id: i64,
        /// Add/re-range a note with START:END byte range.
        #[arg(long)]
        add: Option<String>,
        /// Update an existing note ID (with --add for re-range or alone for comment edit).
        #[arg(long)]
        update_id: Option<i64>,
        /// Note comment text.
        #[arg(long)]
        text: Option<String>,
        /// Remove a note by ID.
        #[arg(long)]
        remove: Option<i64>,
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Save fixed-page reading progress.
    FixedProgress {
        /// SQLite library database path.
        db: PathBuf,
        /// Book row ID.
        book_id: i64,
        /// Zero-based page index.
        page: usize,
    },
    /// Show EPUB storage mode information.
    EpubInfo {
        /// SQLite library database path.
        db: PathBuf,
        /// Book row ID.
        id: i64,
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Create a SQLite backup using VACUUM INTO.
    Backup {
        /// SQLite library database path.
        db: PathBuf,
        /// Destination backup path (must not already exist).
        path: PathBuf,
    },
    /// Save an audio resume checkpoint.
    AudioResume {
        /// SQLite library database path.
        db: PathBuf,
        /// Host-chosen audio key.
        key: String,
        #[arg(long)]
        track: String,
        #[arg(long)]
        offset_ms: u64,
        #[arg(long, default_value_t = 1.0)]
        rate: f64,
    },
    /// Read an audio resume checkpoint.
    AudioResumeGet {
        /// SQLite library database path.
        db: PathBuf,
        /// Host-chosen audio key.
        key: String,
        #[arg(long)]
        json: bool,
    },
    /// Add or update an audio bookmark.
    AudioBookmark {
        /// SQLite library database path.
        db: PathBuf,
        /// Host-chosen audio key.
        key: String,
        #[arg(long)]
        id: Option<i64>,
        #[arg(long, default_value = "")]
        label: String,
        #[arg(long)]
        track: String,
        #[arg(long)]
        offset_ms: u64,
        #[arg(long, default_value_t = 1.0)]
        rate: f64,
        #[arg(long)]
        json: bool,
    },
    /// List audio bookmarks for one audio key.
    AudioBookmarks {
        /// SQLite library database path.
        db: PathBuf,
        /// Host-chosen audio key.
        key: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args)]
struct TextIndexArgs {
    #[command(subcommand)]
    command: TextIndexCommand,
}

#[derive(Subcommand)]
enum TextIndexCommand {
    /// Report FTS5 availability.
    Info {
        #[arg(long)]
        json: bool,
    },
    /// Atomically replace one indexed part from a file.
    Put {
        /// SQLite text index database path.
        db: PathBuf,
        /// Host source identifier.
        source: String,
        /// Host part identifier (empty string allowed).
        part: String,
        /// UTF-8 text file to index.
        file: PathBuf,
    },
    /// Remove one part, or all parts when --part is omitted.
    Remove {
        /// SQLite text index database path.
        db: PathBuf,
        /// Host source identifier.
        source: String,
        #[arg(long)]
        part: Option<String>,
    },
    /// Atomically replace all parts of a source from PART=FILE arguments.
    Replace {
        /// SQLite text index database path.
        db: PathBuf,
        /// Host source identifier.
        source: String,
        /// One or more PART=FILE items (pass an empty list to clear the source).
        parts: Vec<String>,
    },
    /// Run a literal substring query.
    Query {
        /// SQLite text index database path.
        db: PathBuf,
        /// Literal UTF-8 query string.
        query: String,
        /// Restrict results to one source identifier.
        #[arg(long)]
        source: Option<String>,
        /// Emit JSON output.
        #[arg(long)]
        json: bool,
    },
}

fn library_path(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::argument("Library path is not valid UTF-8"))
}

fn library_format_from_str(value: &str) -> Result<Format> {
    match value.to_ascii_lowercase().as_str() {
        "txt" | "text" => Ok(Format::Txt),
        "html" | "htm" | "xhtml" => Ok(Format::Html),
        "fb2" | "fbz" => Ok(Format::Fb2),
        "epub" => Ok(Format::Epub),
        "docx" => Ok(Format::Docx),
        "rtf" => Ok(Format::Rtf),
        "mobi" | "azw" | "azw3" | "prc" | "kf8" => Ok(Format::Mobi),
        "pdf" => Ok(Format::Pdf),
        "cbz" => Ok(Format::Cbz),
        "ppt" => Ok(Format::Ppt),
        "pptx" => Ok(Format::Pptx),
        _ => Err(Error::argument(format!(
            "Unsupported library format: {value}"
        ))),
    }
}

fn library_format_from_path(path: &Path) -> Result<Format> {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .ok_or_else(|| Error::argument("Cannot detect library format; pass --format"))?;
    library_format_from_str(ext)
}

fn print_cli_json(value: &serde_json::Value) -> Result<()> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|error| Error::argument(format!("JSON encoding failed: {error}")))?;
    println!("{text}");
    Ok(())
}

fn book_to_json(book: &exreader::Book) -> serde_json::Value {
    serde_json::json!({
        "id": book.id,
        "format": book.format.as_str(),
        "title": book.title,
        "author": book.author,
        "tags": book.tags,
        "favorite": book.favorite,
        "status": book.status,
        "position": book.position,
    })
}

fn audio_checkpoint_to_json(checkpoint: &exreader::AudioCheckpoint) -> serde_json::Value {
    serde_json::json!({
        "track_id": checkpoint.track_id,
        "offset_ms": checkpoint.offset_ms,
        "rate": checkpoint.rate,
    })
}

fn cmd_library(args: &LibraryArgs) -> Result<()> {
    match &args.command {
        LibraryCommand::Import {
            db,
            file,
            format,
            title,
            unique,
            json,
        } => {
            let format = match format {
                Some(value) => library_format_from_str(value)?,
                None => library_format_from_path(file)?,
            };
            let library = exreader::Library::open(library_path(db)?)?;
            let (id, created) = if matches!(format, Format::Pdf | Format::Epub | Format::Cbz) {
                if *unique {
                    library.import_file_unique(format, file, title.as_deref(), None)?
                } else {
                    (
                        library.import_file(format, file, title.as_deref(), None)?,
                        true,
                    )
                }
            } else {
                let bytes = read_limited_input(file)?;
                if *unique {
                    library.import_unique(format, &bytes, title.as_deref())?
                } else {
                    (library.import(format, &bytes, title.as_deref())?, true)
                }
            };
            if *json {
                print_cli_json(&serde_json::json!({
                    "id": id,
                    "created": created,
                    "format": format.as_str(),
                }))?;
            } else {
                println!(
                    "id={id} created={} format={}",
                    i32::from(created),
                    format.as_str()
                );
            }
            Ok(())
        }
        LibraryCommand::Books { db, query, json } => {
            let library = exreader::Library::open(library_path(db)?)?;
            let books = library.books(query.as_deref())?;
            if *json {
                let rows: Vec<_> = books.iter().map(book_to_json).collect();
                print_cli_json(&serde_json::Value::Array(rows))
            } else {
                for book in &books {
                    println!(
                        "{}\t{}\t{}\t{}\t{}",
                        book.id,
                        book.format.as_str(),
                        book.position,
                        book.title,
                        book.author
                    );
                }
                Ok(())
            }
        }
        LibraryCommand::Update {
            db,
            id,
            title,
            author,
            tags,
            favorite,
            status,
            position,
        } => {
            let library = exreader::Library::open(library_path(db)?)?;
            let mut book = library
                .books(None)?
                .into_iter()
                .find(|book| book.id == *id)
                .ok_or_else(|| Error::argument("Book missing"))?;
            if let Some(title) = title {
                book.title.clone_from(title);
            }
            if let Some(author) = author {
                book.author.clone_from(author);
            }
            if let Some(tags) = tags {
                book.tags.clone_from(tags);
            }
            if let Some(favorite) = favorite {
                book.favorite = *favorite;
            }
            if let Some(status) = status {
                book.status = *status;
            }
            if let Some(position) = position {
                book.position = *position;
            }
            library.update(&book)?;
            println!("updated id={id}");
            Ok(())
        }
        LibraryCommand::Delete { db, id } => {
            let library = exreader::Library::open(library_path(db)?)?;
            library.delete(*id)?;
            println!("deleted id={id}");
            Ok(())
        }
        LibraryCommand::Blob {
            db,
            id,
            cover,
            output,
        } => {
            let library = exreader::Library::open(library_path(db)?)?;
            let bytes = library.blob(*id, *cover)?;
            if let Some(output) = output {
                std::fs::write(output, &bytes)
                    .map_err(|error| Error::io(format!("Cannot write output: {error}")))?;
                println!("wrote {} bytes", bytes.len());
            } else {
                println!("{}", bytes.len());
            }
            Ok(())
        }
        LibraryCommand::Cover { db, id, file } => {
            let library = exreader::Library::open(library_path(db)?)?;
            let bytes = read_limited_input(file)?;
            library.cover(*id, Some(&bytes))?;
            println!("cover updated id={id} bytes={}", bytes.len());
            Ok(())
        }
        LibraryCommand::Progress {
            db,
            book_id,
            set,
            prefix,
            suffix,
            chapter,
            clear,
            json,
        } => {
            let library = exreader::Library::open(library_path(db)?)?;
            if *clear {
                library.clear_progress(*book_id)?;
                println!("cleared book_id={book_id}");
                return Ok(());
            }
            if let Some(offset) = set {
                let anchor = exreader::core::anchor::Anchor {
                    start: Some(*offset),
                    end: Some(*offset),
                    exact: Some(String::new()),
                    prefix: prefix.clone(),
                    suffix: suffix.clone(),
                    chapter: chapter.clone(),
                };
                library.progress(*book_id, &anchor)?;
                println!("saved book_id={book_id} position={offset}");
                return Ok(());
            }
            let (anchor, state) = library.progress_get(*book_id)?;
            let state_name = format!("{state:?}");
            if *json {
                print_cli_json(&serde_json::json!({
                    "position": anchor.start,
                    "state": state_name,
                    "prefix": anchor.prefix,
                    "suffix": anchor.suffix,
                    "chapter": anchor.chapter,
                }))
            } else {
                println!(
                    "position={} state={}",
                    anchor.start.unwrap_or(usize::MAX),
                    state_name
                );
                Ok(())
            }
        }
        LibraryCommand::Notes {
            db,
            book_id,
            add,
            update_id,
            text,
            remove,
            json,
        } => {
            let library = exreader::Library::open(library_path(db)?)?;
            if let Some(remove) = remove {
                library.remove_note(*remove)?;
                println!("removed id={remove}");
                return Ok(());
            }
            if let Some(update_id) = update_id
                && add.is_none()
            {
                let text = text
                    .as_deref()
                    .ok_or_else(|| Error::argument("--text is required with --update-id"))?;
                library.note_text(*update_id, text)?;
                println!("updated id={update_id}");
                return Ok(());
            }
            if let Some(range) = add {
                let (start, end) = parse_byte_range(range)?;
                let text = text.clone().unwrap_or_default();
                let note = exreader::Note {
                    id: update_id.unwrap_or(0),
                    book_id: *book_id,
                    start,
                    end,
                    text,
                    anchor: exreader::Anchor::default(),
                };
                let id = library.note(&note)?;
                if *json {
                    print_cli_json(&serde_json::json!({"id": id}))
                } else {
                    println!("note id={id}");
                    Ok(())
                }
            } else {
                let notes = library.notes(*book_id)?;
                let rows: Vec<_> = notes
                    .iter()
                    .map(|note| {
                        serde_json::json!({
                            "id": note.id,
                            "book_id": note.book_id,
                            "start": note.start,
                            "end": note.end,
                            "text": note.text,
                            "exact": note.anchor.exact,
                            "prefix": note.anchor.prefix,
                            "suffix": note.anchor.suffix,
                            "chapter": note.anchor.chapter,
                        })
                    })
                    .collect();
                if *json {
                    print_cli_json(&serde_json::Value::Array(rows))
                } else {
                    for note in &notes {
                        println!("{}\t{}:{}\t{}", note.id, note.start, note.end, note.text);
                    }
                    Ok(())
                }
            }
        }
        LibraryCommand::FixedProgress { db, book_id, page } => {
            let library = exreader::Library::open(library_path(db)?)?;
            library.fixed_progress(*book_id, *page)?;
            println!("saved book_id={book_id} page={page}");
            Ok(())
        }
        LibraryCommand::EpubInfo { db, id, json } => {
            let library = exreader::Library::open(library_path(db)?)?;
            let info = library.epub_info_get(*id)?;
            if *json {
                print_cli_json(&serde_json::json!({
                    "bounded_storage": info.bounded_storage,
                    "global_extent_known": info.global_extent_known,
                }))
            } else {
                println!(
                    "bounded_storage={} global_extent_known={}",
                    i32::from(info.bounded_storage),
                    i32::from(info.global_extent_known)
                );
                Ok(())
            }
        }
        LibraryCommand::Backup { db, path } => {
            let library = exreader::Library::open(library_path(db)?)?;
            library.backup(library_path(path)?)?;
            println!("backup written");
            Ok(())
        }
        LibraryCommand::AudioResume {
            db,
            key,
            track,
            offset_ms,
            rate,
        } => {
            let library = exreader::Library::open(library_path(db)?)?;
            library.audio_resume(
                key,
                &exreader::AudioCheckpoint {
                    track_id: track.clone(),
                    offset_ms: *offset_ms,
                    rate: *rate,
                },
            )?;
            println!("saved audio key={key}");
            Ok(())
        }
        LibraryCommand::AudioResumeGet { db, key, json } => {
            let library = exreader::Library::open(library_path(db)?)?;
            let checkpoint = library.audio_resume_get(key)?;
            if *json {
                print_cli_json(&serde_json::json!({
                    "found": checkpoint.is_some(),
                    "position": checkpoint.as_ref().map(audio_checkpoint_to_json),
                }))
            } else {
                if let Some(position) = checkpoint {
                    println!(
                        "{}\t{}\t{}",
                        position.track_id, position.offset_ms, position.rate
                    );
                } else {
                    println!("missing");
                }
                Ok(())
            }
        }
        LibraryCommand::AudioBookmark {
            db,
            key,
            id,
            label,
            track,
            offset_ms,
            rate,
            json,
        } => {
            let library = exreader::Library::open(library_path(db)?)?;
            let saved = library.audio_bookmark(
                key,
                &exreader::AudioBookmark {
                    id: id.unwrap_or(0),
                    label: label.clone(),
                    position: exreader::AudioCheckpoint {
                        track_id: track.clone(),
                        offset_ms: *offset_ms,
                        rate: *rate,
                    },
                },
            )?;
            if *json {
                print_cli_json(&serde_json::json!({"id": saved}))
            } else {
                println!("bookmark id={saved}");
                Ok(())
            }
        }
        LibraryCommand::AudioBookmarks { db, key, json } => {
            let library = exreader::Library::open(library_path(db)?)?;
            let marks = library.audio_bookmarks(key)?;
            if *json {
                let rows: Vec<_> = marks
                    .iter()
                    .map(|mark| {
                        serde_json::json!({
                            "id": mark.id,
                            "label": mark.label,
                            "position": audio_checkpoint_to_json(&mark.position),
                        })
                    })
                    .collect();
                print_cli_json(&serde_json::Value::Array(rows))
            } else {
                for mark in &marks {
                    println!(
                        "{}\t{}\t{}\t{}",
                        mark.id, mark.label, mark.position.track_id, mark.position.offset_ms
                    );
                }
                Ok(())
            }
        }
    }
}

fn parse_byte_range(value: &str) -> Result<(usize, usize)> {
    let (start, end) = value
        .split_once(':')
        .ok_or_else(|| Error::argument("Expected START:END byte range"))?;
    let start = start
        .parse::<usize>()
        .map_err(|_| Error::argument("Invalid byte range start"))?;
    let end = end
        .parse::<usize>()
        .map_err(|_| Error::argument("Invalid byte range end"))?;
    Ok((start, end))
}

fn cmd_text_index(args: &TextIndexArgs) -> Result<()> {
    use exreader::TextIndex as FtsIndex;
    match &args.command {
        TextIndexCommand::Info { json } => {
            let available = FtsIndex::available();
            if *json {
                print_cli_json(&serde_json::json!({"available": available}))
            } else {
                println!("available={available}");
                Ok(())
            }
        }
        TextIndexCommand::Put {
            db,
            source,
            part,
            file,
        } => {
            let index = FtsIndex::open(library_path(db)?)?;
            let bytes = std::fs::read(file)
                .map_err(|error| Error::io(format!("Cannot read indexed file: {error}")))?;
            index.put(source, part, &bytes, None)?;
            println!("indexed source={source} part={part} bytes={}", bytes.len());
            Ok(())
        }
        TextIndexCommand::Remove { db, source, part } => {
            let index = FtsIndex::open(library_path(db)?)?;
            index.remove(source, part.as_deref(), None)?;
            println!("removed source={source}");
            Ok(())
        }
        TextIndexCommand::Replace { db, source, parts } => {
            let index = FtsIndex::open(library_path(db)?)?;
            let mut items = Vec::new();
            for item in parts {
                let (part, file) = item
                    .split_once('=')
                    .ok_or_else(|| Error::argument("Expected PART=FILE"))?;
                let bytes = std::fs::read(file)
                    .map_err(|error| Error::io(format!("Cannot read indexed file: {error}")))?;
                items.push((part.to_owned(), bytes));
            }
            index.replace(source, items.into_iter().map(Ok), None)?;
            println!("replaced source={source} parts={}", parts.len());
            Ok(())
        }
        TextIndexCommand::Query {
            db,
            query,
            source,
            json,
        } => {
            let index = FtsIndex::open(library_path(db)?)?;
            let mut query = index.query(source.as_deref(), query.as_bytes(), None)?;
            let mut hits = Vec::new();
            while let Some(hit) = query.next_hit(None)? {
                hits.push(hit);
            }
            drop(query);
            if *json {
                let rows: Vec<_> = hits
                    .iter()
                    .map(|hit| {
                        serde_json::json!({
                            "source": hit.source,
                            "part": hit.part,
                            "text": hit.text,
                            "start": hit.start,
                            "end": hit.end,
                        })
                    })
                    .collect();
                print_cli_json(&serde_json::Value::Array(rows))
            } else {
                for hit in &hits {
                    println!(
                        "{}\t{}\t{}:{}\t{}",
                        hit.source, hit.part, hit.start, hit.end, hit.text
                    );
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("tests")
            .join("fixtures")
    }

    #[test]
    fn discover_empty_dirs_and_fontless_layout_returns_exr_font() {
        let found = discover_platform_font_set(&[]).expect("discover empty");
        assert!(found.is_none());

        let sample = repo_fixtures().join("sample.txt");
        let err = build_reflow_layout_with_dirs(
            &sample,
            Some(530),
            Some(250),
            &[],
            &[],
            None,
            None,
            None,
            None,
            None,
        )
        .expect_err("fontless visible text must fail");
        assert_eq!(err.status, Status::Font);
        assert!(
            err.message.contains("--font"),
            "unexpected: {}",
            err.message
        );
    }

    #[test]
    fn discover_skips_invalid_and_non_font_files() {
        let tmp = std::env::temp_dir().join("exreader_cli_font_probe_unit");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("mkdir");
        std::fs::write(tmp.join("notes.txt"), b"not a font").expect("write txt");
        std::fs::write(tmp.join("broken.ttf"), b"not valid sfnt").expect("write bad ttf");
        let valid_src = repo_fixtures().join("font_manager").join("latin-serif.ttf");
        std::fs::copy(&valid_src, tmp.join("valid.ttf")).expect("copy valid font");

        let found = discover_platform_font_set(std::slice::from_ref(&tmp))
            .expect("discover")
            .expect("should find valid font");
        assert!(font_covers_latin(&found));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
