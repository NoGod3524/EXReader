// SPDX-License-Identifier: MIT

//! Single-page access without eagerly opening all publication parts.

use clap::Args;
use exreader::{ChapterOptions, LayoutConfig, Pager, Publication, Result};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Args)]
pub(super) struct StreamPageArgs {
    /// EPUB, TXT, KF8 or other reflow input.
    file: PathBuf,
    /// Zero-based part in the publication directory.
    #[arg(long, default_value_t = 0)]
    part: usize,
    /// Zero-based page inside the selected part.
    #[arg(long, default_value_t = 0)]
    page: usize,
    /// Preferred EPUB replay window in bytes.
    #[arg(long,default_value_t=ChapterOptions::default().window_bytes)]
    window_bytes: usize,
    /// EPUB index, CSS and replay workspace in bytes.
    #[arg(long,default_value_t=ChapterOptions::default().workspace_budget)]
    workspace_bytes: usize,
    /// Optional font paths in priority order. Without fonts, use estimated advances.
    #[arg(long)]
    font: Vec<PathBuf>,
    /// Also resolve the authored navigation directory.
    #[arg(long)]
    navigation: bool,
    /// Also validate the selected EPUB part's SMIL overlay.
    #[arg(long)]
    overlay: bool,
    /// Include source and layout telemetry as JSON.
    #[arg(long)]
    json: bool,
}

pub(super) fn stream_page(args: &StreamPageArgs) -> Result<()> {
    let publication = Publication::open(&args.file)?;
    let font = if args.font.is_empty() {
        None
    } else {
        super::load_font_set(&args.font, &[])?
    };
    let options = ChapterOptions {
        window_bytes: args.window_bytes,
        workspace_budget: args.workspace_bytes,
    };
    let mut pager = Pager::create_publication_chapter(
        &publication,
        args.part,
        font,
        &LayoutConfig::default(),
        Some(options),
    )?;
    let page = pager.get(args.page, None)?;
    let span = page.pages()[0];
    let glyphs = page.glyphs().len();
    let lines = page.lines().len();
    let mut text = String::new();
    pager.read_text(
        span.start,
        span.end,
        |s| {
            text.push_str(s);
            Ok(())
        },
        None,
    )?;
    let mut navigation = Value::Null;
    if args.navigation {
        navigation=Value::Array(publication.navigation(None)?.iter().map(|e|json!({
            "label":e.label,"href":e.href,"base":e.base,"role":e.role,"parent":e.parent,"part":e.part,"play_order":e.play_order
        })).collect());
    }
    let mut overlay = Value::Null;
    if args.overlay
        && let Some(o) = publication.load_media_overlay(args.part, None)?
    {
        overlay = json!({"smil_path":o.smil_path,"duration_ms":o.duration_ms,"clips":o.clips.len(),"missing_audio":o.missing_audio,"unresolved_text":o.unresolved_text});
    }
    if !args.json && !args.navigation && !args.overlay {
        println!("{text}");
        return Ok(());
    }
    let stats = pager.chapter_statistics();
    super::print_json_value(&json!({
        "title":publication.title(),"part":args.part,"path":publication.parts()[args.part].path,
        "page":args.page,"start":span.start,"end":span.end,"lines":lines,"glyphs":glyphs,
        "text":text,"navigation":navigation,"overlay":overlay,
        "stats":{
            "book_bytes":stats.book_bytes,"index_bytes":stats.index_bytes,
            "parse_workspace_bytes":stats.parse_workspace_bytes,
            "peak_parse_workspace_bytes":stats.peak_parse_workspace_bytes,
            "projection_bytes":stats.projection_bytes,"node_count":stats.node_count,
            "page_cache_bytes":stats.page_cache_bytes,"checkpoint_bytes":stats.checkpoint_bytes,
            "explicit_snapshot_bytes":stats.explicit_snapshot_bytes,
            "windows_loaded":stats.windows_loaded,"windows_evicted":stats.windows_evicted
        }
    }))
}
