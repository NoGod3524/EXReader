// SPDX-License-Identifier: MIT

//! EXReader command-line interface (`info`, `text`, `search`, `render`, `links`, `hit`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use exreader::{
    ABI_VERSION, Error, FixedDocument, PageAnnotation, PdfDocument, PdfOpenOptions, READING_BIDI,
    REGION_INVISIBLE, REGION_VERTICAL, RenderOptions, Result, SDK_VERSION, SearchOptions, TileRect,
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

#[derive(Subcommand)]
enum Command {
    /// Print document summary, geometry, metadata, and outline information.
    Info(InfoArgs),
    /// Extract page or full-document text (optionally positioned regions, words, or reading order).
    Text(TextArgs),
    /// Search text across the document with optional case-folding and Unicode mapping.
    Search(SearchArgs),
    /// Render a page or viewport tile to PNG (or 24-bit BMP when output ends in .bmp).
    Render(RenderArgs),
    /// List annotations and resolved links for one page or the entire document.
    Links(LinksArgs),
    /// Hit-test a native page coordinate `(x, y)` against visible text regions.
    Hit(HitArgs),
}

#[derive(Args)]
struct InfoArgs {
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
struct TextArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Zero-based page index (omit to extract all pages).
    #[arg(long)]
    page: Option<usize>,
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
    /// Show positioned glyph/ligature quads.
    #[arg(long)]
    positioned: bool,
    /// Show grouped words with quads.
    #[arg(long)]
    words: bool,
    /// Reorder words into geometric reading order (with BiDi).
    #[arg(long)]
    reading_order: bool,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct SearchArgs {
    /// Input PDF file path.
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
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct RenderArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Output image path (.png or .bmp).
    output: PathBuf,
    /// Zero-based page index.
    #[arg(long, default_value_t = 0)]
    page: usize,
    /// Render scale factor (default 96/72 = 1.333333..., or derived from --width).
    #[arg(long)]
    scale: Option<f64>,
    /// Target pixel width (computes scale from rotated page width).
    #[arg(long)]
    width: Option<u32>,
    /// Optional viewport tile crop `x,y,width,height` in scaled pixels.
    #[arg(long)]
    tile: Option<String>,
    /// Render 8-bit grayscale instead of straight RGBA.
    #[arg(long)]
    gray: bool,
    /// Background color as hex `RRGGBBAA` (default `FFFFFFFF`).
    #[arg(long, default_value = "FFFFFFFF")]
    background: String,
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
}

#[derive(Args)]
struct LinksArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Zero-based page index (omit for all pages).
    #[arg(long)]
    page: Option<usize>,
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
    /// Emit machine-readable JSON output.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct HitArgs {
    /// Input PDF file path.
    file: PathBuf,
    /// Zero-based page index.
    page: usize,
    /// Native page X coordinate.
    x: f64,
    /// Native page Y coordinate.
    y: f64,
    /// Maximum hit distance in native page units (0 = containment).
    #[arg(long, default_value_t = 0.0)]
    max_distance: f64,
    /// Optional password for encrypted PDFs.
    #[arg(long)]
    password: Option<String>,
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
        Command::Text(args) => cmd_text(&args),
        Command::Search(args) => cmd_search(&args),
        Command::Render(args) => cmd_render(&args),
        Command::Links(args) => cmd_links(&args),
        Command::Hit(args) => cmd_hit(&args),
    }
}

fn open_pdf(file: &Path, password: Option<&str>) -> Result<PdfDocument> {
    let options = PdfOpenOptions {
        password: password.map(str::to_owned),
        interpreter_settings: None,
    };
    PdfDocument::open(file, &options, None)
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

fn cmd_info(args: &InfoArgs) -> Result<()> {
    let doc = open_pdf(&args.file, args.password.as_deref())?;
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
    let doc = open_pdf(&args.file, args.password.as_deref())?;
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

#[derive(Serialize)]
struct SearchMatchJson {
    start: usize,
    end: usize,
    start_page: usize,
    start_offset: usize,
    end_page: usize,
    end_offset: usize,
}

fn cmd_search(args: &SearchArgs) -> Result<()> {
    let doc = open_pdf(&args.file, args.password.as_deref())?;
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

fn cmd_render(args: &RenderArgs) -> Result<()> {
    let doc = open_pdf(&args.file, args.password.as_deref())?;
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
    let bg = u32::from_str_radix(args.background.trim_start_matches('#'), 16)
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

fn cmd_links(args: &LinksArgs) -> Result<()> {
    let doc = open_pdf(&args.file, args.password.as_deref())?;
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

fn cmd_hit(args: &HitArgs) -> Result<()> {
    let doc = open_pdf(&args.file, args.password.as_deref())?;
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
