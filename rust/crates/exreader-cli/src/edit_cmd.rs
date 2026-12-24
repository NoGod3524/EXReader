// SPDX-License-Identifier: MIT

//! CLI subcommands for document export (`export`), EPUB metadata/cover patching
//! (`epub-metadata`), and editable DOCX inspection, round-trip, and editing
//! (`docx-edit`).

use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use exreader::core::source::read_file_limited;
use exreader::docx_edit::{EditBorders, EditDocument, EditRun, EditRunKind, write_durable_file};
use exreader::formats::{
    EpubCover, epub_metadata_write, export_document, export_epub, export_html_bundle,
    open as open_reflow,
};
use exreader::{Error, Format, Limits, Result};

#[derive(Args)]
pub(crate) struct ExportArgs {
    /// Input reflow document path (TXT, HTML/XHTML, FB2/FBZ, EPUB, DOCX, RTF, MOBI/KF8).
    file: PathBuf,
    /// Explicit output path (must differ from input; input is never modified).
    output: PathBuf,
    /// Export format: txt, html, fb2, rtf, epub, docx, epub-structured, or html-bundle.
    #[arg(long)]
    format: String,
    /// Emit machine-readable JSON summary output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
pub(crate) struct EpubMetadataArgs {
    #[command(subcommand)]
    command: EpubMetadataCommand,
}

#[derive(Subcommand)]
enum EpubMetadataCommand {
    /// Patch Dublin Core metadata and/or cover image into a separate EPUB output.
    Write(EpubMetadataWriteArgs),
}

#[derive(Args)]
struct EpubMetadataWriteArgs {
    /// Input EPUB path.
    file: PathBuf,
    /// Explicit output EPUB path (must differ from input; input is never modified).
    output: PathBuf,
    /// Replace a dcterms URI key with VALUE (repeatable `KEY=VALUE`).
    #[arg(long = "set", value_name = "KEY=VALUE")]
    sets: Vec<String>,
    /// Remove an optional dcterms URI key (repeatable).
    #[arg(long = "remove", value_name = "KEY")]
    removes: Vec<String>,
    /// Replace or add a PNG/JPEG cover image from file.
    #[arg(long, conflicts_with = "clear_cover")]
    cover: Option<PathBuf>,
    /// Clear the cover designation while retaining existing resource bytes.
    #[arg(long)]
    clear_cover: bool,
    /// Emit machine-readable JSON summary output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
pub(crate) struct DocxEditArgs {
    #[command(subcommand)]
    command: DocxEditCommand,
}

#[derive(Subcommand)]
enum DocxEditCommand {
    /// Inspect sections, blocks, tables, footnotes, images, and header/footer state.
    Inspect {
        /// Input DOCX file path.
        file: PathBuf,
        /// Emit machine-readable JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Read and losslessly rewrite a DOCX file to a separate path, verifying reopen.
    Roundtrip {
        /// Input DOCX file path.
        file: PathBuf,
        /// Explicit output DOCX path (must differ from input; input is never modified).
        output: PathBuf,
        /// Emit machine-readable JSON summary output.
        #[arg(long)]
        json: bool,
    },
    /// Apply real editable DOCX mutations and durably save to a separate output path.
    Apply(Box<DocxEditApplyArgs>),
}

#[derive(Args)]
struct DocxEditApplyArgs {
    /// Input DOCX file path.
    file: PathBuf,
    /// Explicit output DOCX path (must differ from input; input is never modified).
    output: PathBuf,
    /// Append a new paragraph with the given UTF-8 text (repeatable).
    #[arg(long = "insert-paragraph")]
    insert_paragraphs: Vec<String>,
    /// Replace a top-level paragraph's first text run (`BLOCK_ID=TEXT`, repeatable).
    #[arg(long = "set-text", value_name = "BLOCK_ID=TEXT")]
    set_texts: Vec<String>,
    /// Set default header plain text for section 0.
    #[arg(long)]
    header: Option<String>,
    /// Set default footer plain text for section 0.
    #[arg(long)]
    footer: Option<String>,
    /// Insert a footnote at the end of a paragraph (`BLOCK_ID=TEXT`, repeatable).
    #[arg(long = "footnote-insert", value_name = "BLOCK_ID=TEXT")]
    footnotes: Vec<String>,
    /// Insert a standalone image after the last block (`PATH:WIDTH_PT:HEIGHT_PT`).
    #[arg(long = "insert-image", value_name = "SPEC")]
    insert_images: Vec<String>,
    /// Set a table cell's plain text (`TABLE_ID:ROW:COL=TEXT`, repeatable).
    #[arg(long = "table-set-cell", value_name = "SPEC")]
    table_cells: Vec<String>,
    /// Set a table's width in twips (`TABLE_ID=TWIPS`).
    #[arg(long = "table-width", value_name = "TABLE_ID=TWIPS")]
    table_widths: Vec<String>,
    /// Set a table's borders (`TABLE_ID=none|single|double`).
    #[arg(long = "table-borders", value_name = "TABLE_ID=STYLE")]
    table_borders: Vec<String>,
    /// Exercise undo followed by redo inside the workflow to verify history fidelity.
    #[arg(long)]
    verify_undo: bool,
    /// Emit machine-readable JSON summary output.
    #[arg(long)]
    json: bool,
}

fn print_json(value: &serde_json::Value) -> Result<()> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| Error::format(format!("JSON encode failed: {err}")))?;
    println!("{text}");
    Ok(())
}

fn parse_id_eq_text(spec: &str) -> Result<(u64, &str)> {
    let (id_s, text) = spec
        .split_once('=')
        .ok_or_else(|| Error::argument(format!("Expected ID=VALUE, got: {spec}")))?;
    let id = id_s
        .parse::<u64>()
        .map_err(|_| Error::argument(format!("Invalid edit ID: {id_s}")))?;
    Ok((id, text))
}

fn detect_cover_mime(bytes: &[u8], path: &Path) -> Result<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Ok("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Ok("image/jpeg")
    } else {
        Err(Error::format(format!(
            "Cover {} must be PNG or JPEG",
            path.display()
        )))
    }
}

pub(crate) fn cmd_export(args: &ExportArgs) -> Result<()> {
    let doc = open_reflow(&args.file)?;
    let (bytes, entry_path, reopened_format) = match args.format.to_ascii_lowercase().as_str() {
        "txt" => (
            export_document(&doc, Format::Txt, None)?,
            None,
            Some(Format::Txt),
        ),
        "html" => (
            export_document(&doc, Format::Html, None)?,
            None,
            Some(Format::Html),
        ),
        "fb2" => (
            export_document(&doc, Format::Fb2, None)?,
            None,
            Some(Format::Fb2),
        ),
        "rtf" => (
            export_document(&doc, Format::Rtf, None)?,
            None,
            Some(Format::Rtf),
        ),
        "epub" => (
            export_document(&doc, Format::Epub, None)?,
            None,
            Some(Format::Epub),
        ),
        "docx" => (
            export_document(&doc, Format::Docx, None)?,
            None,
            Some(Format::Docx),
        ),
        "epub-structured" => (export_epub(&doc, None)?, None, Some(Format::Epub)),
        "html-bundle" => {
            let (zip_bytes, entry) = export_html_bundle(&doc, None)?;
            (zip_bytes, Some(entry), None)
        }
        other => {
            return Err(Error::argument(format!(
                "Unsupported export format: {other}"
            )));
        }
    };
    write_durable_file(&args.output, Some(&args.file), &bytes)?;
    if let Some(fmt) = reopened_format {
        let written = read_file_limited(&args.output, Limits::MAX_INPUT)?;
        let _ = exreader::formats::open_memory(fmt, &written)?;
    }
    if args.json {
        print_json(&serde_json::json!({
            "input": args.file,
            "output": args.output,
            "format": args.format,
            "bytes": bytes.len(),
            "entry_path": entry_path,
            "reopened": reopened_format.is_some(),
        }))
    } else {
        println!(
            "exported {} ({} bytes) -> {}",
            args.format,
            bytes.len(),
            args.output.display()
        );
        if let Some(ep) = entry_path {
            println!("entry_path={ep}");
        }
        Ok(())
    }
}

pub(crate) fn cmd_epub_metadata(args: &EpubMetadataArgs) -> Result<()> {
    match &args.command {
        EpubMetadataCommand::Write(w) => {
            let input = read_file_limited(&w.file, Limits::MAX_INPUT)?;
            let mut owned: Vec<(String, Option<String>)> = Vec::new();
            for spec in &w.sets {
                let (k, v) = spec
                    .split_once('=')
                    .ok_or_else(|| Error::argument(format!("Expected KEY=VALUE, got: {spec}")))?;
                owned.push((k.to_owned(), Some(v.to_owned())));
            }
            for key in &w.removes {
                owned.push((key.to_owned(), None));
            }
            let changes: Vec<(&str, Option<&str>)> = owned
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_deref()))
                .collect();
            let cover_bytes = match w.cover.as_ref() {
                Some(p) => Some((read_file_limited(p, 16 * 1024 * 1024)?, p)),
                None => None,
            };
            let cover_mime = match cover_bytes.as_ref() {
                Some((b, p)) => Some(detect_cover_mime(b, p)?),
                None => None,
            };
            let cover_opt = if w.clear_cover {
                Some(EpubCover {
                    data: None,
                    media_type: None,
                })
            } else if let Some((b, _)) = cover_bytes.as_ref() {
                Some(EpubCover {
                    data: Some(b.as_slice()),
                    media_type: cover_mime,
                })
            } else {
                None
            };
            let out_bytes = epub_metadata_write(&input, &changes, cover_opt.as_ref(), None)?;
            write_durable_file(&w.output, Some(&w.file), &out_bytes)?;
            let reopened_bytes = read_file_limited(&w.output, Limits::MAX_INPUT)?;
            let reopened = exreader::formats::parse_epub(&reopened_bytes)?;
            if w.json {
                print_json(&serde_json::json!({
                    "input": w.file,
                    "output": w.output,
                    "bytes": out_bytes.len(),
                    "title": reopened.title,
                    "reopened": true,
                }))
            } else {
                println!(
                    "wrote epub ({} bytes, title={}) -> {}",
                    out_bytes.len(),
                    reopened.title,
                    w.output.display()
                );
                Ok(())
            }
        }
    }
}

fn summarize_doc(doc: &EditDocument) -> Result<serde_json::Value> {
    let mut blocks = Vec::new();
    let mut paragraphs = 0usize;
    let mut tables = 0usize;
    let mut images = 0usize;
    for i in 0..doc.block_count() {
        let b = doc.block_at(i).unwrap();
        let kind = match b.kind {
            exreader::docx_edit::EditBlockKind::Paragraph => {
                paragraphs += 1;
                "paragraph"
            }
            exreader::docx_edit::EditBlockKind::Table => {
                tables += 1;
                "table"
            }
            exreader::docx_edit::EditBlockKind::PageBreak => "page_break",
            exreader::docx_edit::EditBlockKind::OpaqueBlock => "opaque_block",
            exreader::docx_edit::EditBlockKind::Image => {
                images += 1;
                "image"
            }
        };
        let text: String = b
            .runs
            .iter()
            .filter(|r| r.kind == EditRunKind::Text)
            .map(|r| r.text.as_str())
            .collect();
        blocks.push(serde_json::json!({
            "id": b.id,
            "section_id": b.section_id,
            "kind": kind,
            "run_count": b.runs.len(),
            "text": text,
        }));
    }
    let mut sections = Vec::new();
    for s in doc.sections() {
        let (first, even) = doc.header_footer_flags(s.id)?;
        let header_default = doc.header_footer_text(s.id, false, 0)?;
        let footer_default = doc.header_footer_text(s.id, true, 0)?;
        sections.push(serde_json::json!({
            "id": s.id,
            "page_width": s.page_width,
            "page_height": s.page_height,
            "landscape": s.landscape,
            "title_pg": first,
            "even_and_odd_headers": even,
            "header_default": header_default,
            "footer_default": footer_default,
        }));
    }
    Ok(serde_json::json!({
        "sections": sections,
        "part_count": doc.parts().len(),
        "block_count": doc.block_count(),
        "paragraphs": paragraphs,
        "tables": tables,
        "images": images,
        "footnotes": doc.footnote_count(),
        "memory_bytes": doc.memory_bytes(),
        "blocks": blocks,
    }))
}

pub(crate) fn cmd_docx_edit(args: &DocxEditArgs) -> Result<()> {
    match &args.command {
        DocxEditCommand::Inspect { file, json } => {
            let doc = EditDocument::open_docx(file, None)?;
            let summary = summarize_doc(&doc)?;
            if *json {
                print_json(&summary)
            } else {
                println!(
                    "sections={} parts={} blocks={} footnotes={} memory_bytes={}",
                    doc.sections().len(),
                    doc.parts().len(),
                    doc.block_count(),
                    doc.footnote_count(),
                    doc.memory_bytes()
                );
                Ok(())
            }
        }
        DocxEditCommand::Roundtrip { file, output, json } => {
            let doc = EditDocument::open_docx(file, None)?;
            let bytes = doc.write_docx_file(output, Some(file))?;
            let reopened = EditDocument::open_docx(output, None)?;
            if *json {
                print_json(&serde_json::json!({
                    "input": file,
                    "output": output,
                    "bytes": bytes,
                    "reopened_blocks": reopened.block_count(),
                    "reopened_sections": reopened.sections().len(),
                    "reopened_footnotes": reopened.footnote_count(),
                }))
            } else {
                println!(
                    "roundtrip {} bytes -> {} (blocks={})",
                    bytes,
                    output.display(),
                    reopened.block_count()
                );
                Ok(())
            }
        }
        DocxEditCommand::Apply(a) => {
            let mut doc = EditDocument::open_docx(&a.file, None)?;
            let tx = doc.begin()?;
            let sec0 = doc.sections()[0].id;
            for spec in &a.set_texts {
                let (id, text) = parse_id_eq_text(spec)?;
                doc.set_run_text(id, 0, text)?;
            }
            for text in &a.insert_paragraphs {
                let after = doc
                    .block_count()
                    .checked_sub(1)
                    .and_then(|i| doc.block_at(i))
                    .map_or(0, |b| b.id);
                let _ = doc.insert_paragraph(after, &[EditRun::text(text.as_str())], None)?;
            }
            if let Some(h) = a.header.as_deref() {
                doc.set_header_footer_text(sec0, false, 0, h)?;
            }
            if let Some(f) = a.footer.as_deref() {
                doc.set_header_footer_text(sec0, true, 0, f)?;
            }
            for spec in &a.footnotes {
                let (pid, text) = parse_id_eq_text(spec)?;
                let run_count = doc
                    .find_block(pid)
                    .ok_or_else(|| Error::argument("Footnote target paragraph not found"))?
                    .runs
                    .len();
                let _ = doc.footnote_insert(pid, run_count, 0, text)?;
            }
            for spec in &a.insert_images {
                let mut parts = spec.rsplitn(3, ':');
                let h_s = parts
                    .next()
                    .ok_or_else(|| Error::argument("Image spec must be PATH:WIDTH_PT:HEIGHT_PT"))?;
                let w_s = parts
                    .next()
                    .ok_or_else(|| Error::argument("Image spec must be PATH:WIDTH_PT:HEIGHT_PT"))?;
                let path_s = parts
                    .next()
                    .ok_or_else(|| Error::argument("Image spec must be PATH:WIDTH_PT:HEIGHT_PT"))?;
                let w: f64 = w_s
                    .parse()
                    .map_err(|_| Error::argument("Invalid image width"))?;
                let h: f64 = h_s
                    .parse()
                    .map_err(|_| Error::argument("Invalid image height"))?;
                let img_bytes = read_file_limited(path_s, 32 * 1024 * 1024)?;
                let after = doc
                    .block_count()
                    .checked_sub(1)
                    .and_then(|i| doc.block_at(i))
                    .map_or(0, |b| b.id);
                let _ = doc.insert_image(after, &img_bytes, w, h)?;
            }
            for spec in &a.table_cells {
                let (lhs, text) = spec
                    .split_once('=')
                    .ok_or_else(|| Error::argument("Expected TABLE_ID:ROW:COL=TEXT"))?;
                let coords: Vec<&str> = lhs.split(':').collect();
                if coords.len() != 3 {
                    return Err(Error::argument("Expected TABLE_ID:ROW:COL=TEXT"));
                }
                let tid: u64 = coords[0]
                    .parse()
                    .map_err(|_| Error::argument("Invalid table ID"))?;
                let row: usize = coords[1]
                    .parse()
                    .map_err(|_| Error::argument("Invalid row index"))?;
                let col: usize = coords[2]
                    .parse()
                    .map_err(|_| Error::argument("Invalid column index"))?;
                doc.table_set_cell_text(tid, row, col, &[EditRun::text(text)])?;
            }
            for spec in &a.table_widths {
                let (tid, w_s) = parse_id_eq_text(spec)?;
                let w: i32 = w_s
                    .parse()
                    .map_err(|_| Error::argument("Invalid table width"))?;
                doc.table_set_width(tid, w)?;
            }
            for spec in &a.table_borders {
                let (tid, b_s) = parse_id_eq_text(spec)?;
                let border = match b_s {
                    "none" => EditBorders::None,
                    "single" => EditBorders::Single,
                    "double" => EditBorders::Double,
                    _ => {
                        return Err(Error::argument(
                            "Border style must be none, single, or double",
                        ));
                    }
                };
                doc.table_set_borders(tid, border)?;
            }
            doc.commit(tx)?;
            if a.verify_undo {
                let edited = doc.write_docx()?;
                doc.undo()?;
                let _ = doc.write_docx()?;
                doc.redo()?;
                let redone = doc.write_docx()?;
                if edited != redone {
                    return Err(Error::format("Undo/redo roundtrip bytes diverged"));
                }
            }
            let bytes = doc.write_docx_file(&a.output, Some(&a.file))?;
            let reopened = EditDocument::open_docx(&a.output, None)?;
            if a.json {
                print_json(&serde_json::json!({
                    "input": a.file,
                    "output": a.output,
                    "bytes": bytes,
                    "summary": summarize_doc(&reopened)?,
                }))
            } else {
                println!(
                    "saved {} bytes -> {} (blocks={}, footnotes={})",
                    bytes,
                    a.output.display(),
                    reopened.block_count(),
                    reopened.footnote_count()
                );
                Ok(())
            }
        }
    }
}
