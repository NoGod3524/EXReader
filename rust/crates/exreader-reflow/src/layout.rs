// SPDX-License-Identifier: MIT

//! Reflow CSS layout, horizontal & vertical pagination, BiDi line reordering,
//! images, floats, tables, pre-paginated fixed viewports, semantic blocks, and
//! hit testing mirroring `include/exr/layout.h` and `src/layout.c`/`src/flow.c`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

use exreader_core::bitmap::Bitmap;
use exreader_core::document::{
    Document, NodeKind, Resource, is_projection_space, local_name, parse_viewport,
};
use exreader_core::error::{Control, Error, Format, Limits, Result, check_cancelled};
use exreader_core::text::{Direction, resolve_path};
mod cjk;
mod fixed;
mod floats;
mod fragment;
mod hyphen;
mod image;
mod ligatures;
mod line_shape;
pub use line_shape::shape_run;
mod orthogonal;
mod replay;
mod ruby;
mod table;
mod vertical;

use crate::css::{
    BorderCollapse, BorderSide, BorderStyle, ClearSide, CombineUpright, ComputedStyle, CssDisplay,
    CssLength, FloatSide, HyphensMode, PositionMode, RubyAlign, StyleSheet, TextAlign, share,
    title_element,
};
use crate::graphics::decode_image;
use crate::pager::images::{Dimensions, IMAGE_BYTES, PageImages};
use crate::text::{
    BOUNDARY_GRAPHEME, BOUNDARY_LINE, BOUNDARY_MANDATORY, BidiAnalysis, FontSet, GLYPH_BOLD,
    GLYPH_COMBINED, GLYPH_HIDDEN, GLYPH_ITALIC, GLYPH_MISSING, GLYPH_SHAPED, GLYPH_SIDEWAYS,
    GLYPH_STRIKE, GLYPH_UNDERLINE, GLYPH_VERTICAL, Glyph, Hyphenator, ShapeOptions,
    TextOrientation, WritingMode, hidden, text_analyze,
};

/// Image placeholder flag on [`LayoutBox`] (`flags & 1`).
pub const BOX_IMAGE_PLACEHOLDER: u32 = 1;
/// Table/block solid border layer flag (`EXR_BOX_BORDER`).
pub const BOX_BORDER: u32 = 2;
/// Dashed border layer flag (`EXR_BOX_DASHED`).
pub const BOX_DASHED: u32 = 4;
/// Dotted border layer flag (`EXR_BOX_DOTTED`).
pub const BOX_DOTTED: u32 = 8;
/// Double border layer flag (`EXR_BOX_DOUBLE`).
pub const BOX_DOUBLE: u32 = 16;

/// Custom image decoder callback (`exr_image_decode_fn`).
pub type ImageDecodeFn = Arc<dyn Fn(&[u8], &str) -> Result<Bitmap> + Send + Sync>;

#[cfg(test)]
mod image_decoder_tests;
#[cfg(test)]
mod source_tests;

// Preserve ImageDecodeFn's existing byte slice and MIME arguments. Only
// the synchronous adapter takes these owned fields. No document reference
// or borrow of thread-local state crosses a host callback.
thread_local! {
    static IMAGE_RESOURCE: std::cell::Cell<Option<Resource>> = const { std::cell::Cell::new(None) };
}

/// Adapt a decoder which needs the manifest entry to the layout callback.
/// The payload is passed separately in `bytes`. The entry's `data` is empty
/// even for inline images, so the adapter never duplicates image bytes.
pub fn resource_image_decoder(
    decode: impl Fn(&[u8], &Resource) -> Result<Bitmap> + Send + Sync + 'static,
) -> ImageDecodeFn {
    Arc::new(move |bytes, _| {
        let entry = IMAGE_RESOURCE
            .take()
            .ok_or_else(|| Error::argument("Image decoder requires a layout resource"))?;
        decode(bytes, &entry)
    })
}

pub(crate) fn decode_resource(
    bytes: &[u8],
    entry: &Resource,
    custom: Option<&ImageDecodeFn>,
) -> Result<Bitmap> {
    struct Restore(Option<Resource>);
    impl Drop for Restore {
        fn drop(&mut self) {
            IMAGE_RESOURCE.set(self.0.take());
        }
    }
    let Some(decode) = custom else {
        return decode_image(bytes);
    };
    let _restore = Restore(IMAGE_RESOURCE.replace(Some(Resource {
        id: entry.id.clone(),
        path: entry.path.clone(),
        media_type: entry.media_type.clone(),
        properties: entry.properties.clone(),
        data: None,
    })));
    decode(bytes, &entry.media_type)
}

/// Page geometry and default typography (`exr_layout_options`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutOptions {
    /// Total page width in CSS pixels.
    pub width: f32,
    /// Total page height in CSS pixels.
    pub height: f32,
    /// Uniform page margin in CSS pixels.
    pub margin: f32,
    /// Base body font size in pixels.
    pub font_size: f32,
    /// Base unitless line-height multiplier.
    pub line_height: f32,
    /// Default paragraph bottom spacing in pixels.
    pub paragraph_spacing: f32,
}

impl Default for LayoutOptions {
    fn default() -> Self {
        Self {
            width: 720.0,
            height: 1_040.0,
            margin: 48.0,
            font_size: 24.0,
            line_height: 1.6,
            paragraph_spacing: 12.0,
        }
    }
}

/// Full layout configuration (`exr_layout_config`).
#[derive(Clone)]
pub struct LayoutConfig {
    /// Page geometry and default typography.
    pub page: LayoutOptions,
    /// Optional UTF-8 override stylesheet.
    pub user_css: Option<String>,
    /// Enable book stylesheets and inline styles.
    pub document_css: bool,
    /// Paragraph base direction (`Auto` uses first strong scalar).
    pub direction: Direction,
    /// Load used local `@font-face` resources.
    pub embedded_fonts: bool,
    /// Optional host image decoder overriding the built-in `image` decoder.
    pub decode_image: Option<ImageDecodeFn>,
    /// Optional hyphenation dictionary.
    pub hyphenator: Option<Arc<Hyphenator>>,
}

impl std::fmt::Debug for LayoutConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayoutConfig")
            .field("page", &self.page)
            .field("document_css", &self.document_css)
            .field("direction", &self.direction)
            .field("embedded_fonts", &self.embedded_fonts)
            .finish_non_exhaustive()
    }
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            page: LayoutOptions::default(),
            user_css: None,
            document_css: true,
            direction: Direction::Auto,
            embedded_fonts: true,
            decode_image: None,
            hyphenator: None,
        }
    }
}

/// Reader preference helper (`exr_reader_style`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReaderStyle {
    /// Font size in CSS pixels (`12..=32`).
    pub font_size: f32,
    /// Line-height multiplier (`1.2..=2.2`).
    pub line_height: f32,
    /// Paragraph spacing in ems (`0..=1.5`).
    pub paragraph_spacing: f32,
    /// Physical top margin in CSS pixels (`0..=120`).
    pub top: f32,
    /// Physical right margin in CSS pixels (`0..=120`).
    pub right: f32,
    /// Physical bottom margin in CSS pixels (`0..=120`).
    pub bottom: f32,
    /// Physical left margin in CSS pixels (`0..=120`).
    pub left: f32,
    /// Letter spacing in ems (`-0.02..=0.06`).
    pub letter_spacing: f32,
}

impl Default for ReaderStyle {
    fn default() -> Self {
        Self {
            font_size: 18.0,
            line_height: 1.75,
            paragraph_spacing: 0.5,
            top: 40.0,
            right: 48.0,
            bottom: 40.0,
            left: 48.0,
            letter_spacing: 0.0,
        }
    }
}

/// Compute a [`LayoutConfig`] and override CSS string from [`ReaderStyle`] (`exr_reader_style_config`).
pub fn reader_style_config(
    style: &ReaderStyle,
    width: f32,
    height: f32,
    scale: f32,
    base: &LayoutConfig,
) -> Result<(LayoutConfig, String)> {
    if !scale.is_finite()
        || scale <= 0.0
        || scale > 8.0
        || !width.is_finite()
        || !height.is_finite()
        || !(12.0..=32.0).contains(&style.font_size)
        || !(1.2..=2.2).contains(&style.line_height)
        || !(0.0..=1.5).contains(&style.paragraph_spacing)
        || !(-0.02..=0.06).contains(&style.letter_spacing)
        || !(0.0..=120.0).contains(&style.top)
        || !(0.0..=120.0).contains(&style.right)
        || !(0.0..=120.0).contains(&style.bottom)
        || !(0.0..=120.0).contains(&style.left)
    {
        return Err(Error::argument("Reader style outside supported range"));
    }
    let content_w = width - (style.left + style.right) * scale;
    let content_h = height - (style.top + style.bottom) * scale;
    if content_w < 64.0 * scale || content_h < 64.0 * scale {
        return Err(Error::argument("Reader style content area too small"));
    }
    let mut next = base.clone();
    next.page = LayoutOptions {
        width: content_w,
        height: content_h,
        margin: 0.0,
        font_size: style.font_size * scale,
        line_height: style.line_height,
        paragraph_spacing: style.paragraph_spacing * style.font_size * scale,
    };
    validate_config(&next)?;
    let css = format!(
        "*{{line-height:{}!important;letter-spacing:{}em!important}}p{{margin-top:0!important;margin-bottom:{}em!important}}",
        style.line_height, style.letter_spacing, style.paragraph_spacing
    );
    next.user_css = Some(css.clone());
    Ok((next, css))
}

/// Validate [`LayoutConfig`] bounds (`exr_layout_validate`).
///
/// Both page dimensions must be between 32 and 16,384 pixels. The
/// content area must fit one line and one and a half ems of text.
pub fn validate_config(config: &LayoutConfig) -> Result<()> {
    if config
        .user_css
        .as_ref()
        .is_some_and(|css| css.len() > 1024 * 1024)
    {
        return Err(Error::limit("User stylesheet exceeds 1 MiB"));
    }
    let o = &config.page;
    if !(32.0..=16_384.0).contains(&o.width)
        || !(32.0..=16_384.0).contains(&o.height)
        || !o.margin.is_finite()
        || o.margin < 0.0
        || !(4.0..=256.0).contains(&o.font_size)
        || !(1.0..=5.0).contains(&o.line_height)
        || !(0.0..=1_024.0).contains(&o.paragraph_spacing)
        || o.width - 2.0 * o.margin < o.font_size * 1.5
        || o.height - 2.0 * o.margin < o.font_size * o.line_height
    {
        return Err(Error::argument("Invalid layout configuration"));
    }
    Ok(())
}

/// One laid-out horizontal line or vertical column (`exr_line`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    /// Start UTF-8 byte offset in document text.
    pub start: usize,
    /// Exclusive end UTF-8 byte offset.
    pub end: usize,
    /// First index in `Layout::glyphs()`.
    pub glyph_start: usize,
    /// Number of glyphs on this line.
    pub glyph_count: usize,
    /// Top Y coordinate in page space.
    pub y: f32,
    /// Owning zero-based page index.
    pub page: usize,
    /// Left X coordinate in page space.
    pub x: f32,
    /// Line box width.
    pub width: f32,
    /// Line box height.
    pub height: f32,
}

/// One paginated screen (`exr_page`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    /// Start UTF-8 byte offset in document text.
    pub start: usize,
    /// Exclusive end UTF-8 byte offset.
    pub end: usize,
    /// First line index in `Layout::lines()`.
    pub line_start: usize,
    /// Number of lines on this page.
    pub line_count: usize,
    /// First box index in `Layout::boxes()`.
    pub box_start: usize,
    /// Number of boxes on this page.
    pub box_count: usize,
}

/// Semantic block classification (`exr_block_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum BlockKind {
    /// Body paragraph/content.
    #[default]
    Body = 0,
    /// Heading/title block.
    Title = 1,
    /// Decorative ornament text block.
    Ornament = 2,
}

/// Semantic layout block record (`exr_layout_block`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutBlock {
    /// Semantic kind.
    pub kind: BlockKind,
    /// Owning DOM node index.
    pub node: usize,
    /// Normalized UTF-8 start offset.
    pub start: usize,
    /// Normalized UTF-8 exclusive end offset.
    pub end: usize,
    /// Page holding this fragment.
    pub page: usize,
    /// First line index.
    pub line_start: usize,
    /// Number of lines in this fragment.
    pub line_count: usize,
    /// One-based chapter index (`0` when unknown).
    pub chapter_index: usize,
    /// True when this block begins a chapter.
    pub starts_chapter: bool,
}

/// Page-level semantic summary (`exr_page_structure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PageStructure {
    /// True if any block on the page starts a chapter.
    pub starts_chapter: bool,
    /// True if the page contains a title block.
    pub contains_title: bool,
    /// One-based chapter index (`0` when unknown).
    pub chapter_index: usize,
    /// Count of title blocks on the page.
    pub title_block_count: usize,
}

/// Kind of page (`exr_page_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum PageKind {
    /// Normal publication body page.
    #[default]
    Body = 0,
    /// Synthetic generated table-of-contents page.
    Toc = 1,
}

/// Origin of a pre-paginated fixed layout viewport (`exr_viewport_source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u32)]
pub enum ViewportSource {
    /// Reflowable layout.
    #[default]
    None = 0,
    /// Content `<meta name="viewport">`.
    Content = 1,
    /// Package `rendition:viewport`.
    Package = 2,
    /// First image intrinsic dimensions.
    Image = 3,
    /// Requested page dimensions fallback.
    Page = 4,
}

/// Pre-paginated viewport mapping (`exr_fixed_viewport`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FixedViewport {
    /// True for fixed pre-paginated layouts.
    pub fixed: bool,
    /// Source that supplied the native dimensions.
    pub source: ViewportSource,
    /// Native viewport width.
    pub width: f32,
    /// Native viewport height.
    pub height: f32,
    /// Uniform scale into the requested page.
    pub scale: f32,
    /// Horizontal centering offset.
    pub x: f32,
    /// Vertical centering offset.
    pub y: f32,
}

/// Kind of rectangular layout box (`exr_box_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum BoxKind {
    /// Block/border/background box.
    Block = 1,
    /// Image or image placeholder box.
    Image = 2,
    /// Table cell box.
    Cell = 3,
}

/// Rectangular layout box (`exr_box`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutBox {
    /// Box kind.
    pub kind: BoxKind,
    /// Owning DOM node index.
    pub node: usize,
    /// Owning zero-based page index.
    pub page: usize,
    /// Backing resource index (valid for images).
    pub resource: usize,
    /// Source UTF-8 start offset.
    pub start: usize,
    /// Source UTF-8 exclusive end offset.
    pub end: usize,
    /// Left X coordinate in page space.
    pub x: f32,
    /// Top Y coordinate in page space.
    pub y: f32,
    /// Width in pixels.
    pub width: f32,
    /// Height in pixels.
    pub height: f32,
    /// Border thickness in pixels.
    pub border_width: f32,
    /// Background fill (`0xRRGGBBAA`).
    pub background: u32,
    /// Border stroke color (`0xRRGGBBAA`).
    pub border_color: u32,
    /// Bitmask of `BOX_*` flags.
    pub flags: u32,
}

/// Paint command kind for positioned layouts (`exr_paint_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum PaintKind {
    /// Paint a glyph at `index`.
    Glyph = 1,
    /// Paint a box at `index`.
    Box = 2,
}

/// Ordered paint command (`exr_paint`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaintCmd {
    /// Glyph or box command.
    pub kind: PaintKind,
    /// Reserved flags (0).
    pub flags: u32,
    /// Index into `Layout::glyphs()` or `Layout::boxes()`.
    pub index: usize,
}

/// Pre-positioned page descriptor (`exr_positioned_page`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionedPage {
    /// Native page width.
    pub width: f32,
    /// Native page height.
    pub height: f32,
    /// Content ranges.
    pub content: Page,
    /// Start index into `paints`.
    pub paint_start: usize,
    /// Paint command count.
    pub paint_count: usize,
}

/// Host pre-positioned input bundle (`exr_positioned_input`).
#[derive(Debug, Clone)]
pub struct PositionedInput {
    /// Pages in reading order.
    pub pages: Vec<PositionedPage>,
    /// Pre-positioned glyphs.
    pub glyphs: Vec<Glyph>,
    /// Pre-positioned lines.
    pub lines: Vec<Line>,
    /// Pre-positioned boxes.
    pub boxes: Vec<LayoutBox>,
    /// Ordered paint commands.
    pub paints: Vec<PaintCmd>,
}

/// Hit-test text position (`exr_text_position`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TextPosition {
    /// Publication part index.
    pub part: usize,
    /// Part-local normalized UTF-8 byte offset.
    pub offset: usize,
}

/// Complete immutable reflow or positioned layout (`exr_layout`).
#[derive(Clone)]
pub struct Layout {
    width: f32,
    height: f32,
    writing_mode: WritingMode,
    pages: Vec<Page>,
    lines: Vec<Line>,
    glyphs: Vec<Glyph>,
    boxes: Vec<LayoutBox>,
    blocks: Vec<LayoutBlock>,
    page_kinds: Vec<PageKind>,
    fixed_viewport: FixedViewport,
    positioned: Option<Vec<PositionedPage>>,
    paints: Vec<PaintCmd>,
    images: Arc<Vec<(usize, Bitmap)>>,
    font: Option<Arc<FontSet>>,
    source_overlaps: bool,
    pub(crate) toc_entries: Vec<(usize, usize, usize)>, // (page, first_entry, entry_count)
    pub(crate) toc_labels: Vec<String>,
    pub(crate) toc_row_boxes: Vec<(usize, f32, f32, usize, usize, usize)>, // (page, y0, y1, entry, start, end)
}

fn validate_positioned(input: &PositionedInput) -> Result<()> {
    if input.pages.len() > 10_000 {
        return Err(Error::limit("Too many positioned pages"));
    }
    let (mut line, mut glyph, mut paint, mut bx) = (0, 0, 0, 0);
    let span = |start: usize, len: usize, total: usize| {
        start
            .checked_add(len)
            .filter(|&end| end <= total)
            .ok_or_else(|| Error::argument("Positioned range out of bounds"))
    };
    for (page, p) in input.pages.iter().enumerate() {
        let c = p.content;
        if c.line_start != line || c.box_start != bx || p.paint_start != paint || c.start > c.end {
            return Err(Error::argument("Invalid positioned page ranges"));
        }
        let line_end = span(line, c.line_count, input.lines.len())?;
        let box_end = span(bx, c.box_count, input.boxes.len())?;
        let paint_end = span(paint, p.paint_count, input.paints.len())?;
        let glyph_first = glyph;
        for l in &input.lines[line..line_end] {
            if l.page != page
                || l.glyph_start != glyph
                || l.start > l.end
                || ![l.x, l.y, l.width, l.height].iter().all(|v| v.is_finite())
            {
                return Err(Error::argument("Invalid positioned line"));
            }
            let end = span(glyph, l.glyph_count, input.glyphs.len())?;
            for g in &input.glyphs[glyph..end] {
                if g.page != page
                    || g.start > g.end
                    || g.cluster_start > g.cluster_end
                    || ![
                        g.x,
                        g.baseline,
                        g.size,
                        g.advance,
                        g.line_height,
                        g.clip_left,
                        g.clip_right,
                        g.offset_x,
                        g.offset_y,
                    ]
                    .iter()
                    .all(|v| v.is_finite())
                {
                    return Err(Error::argument("Invalid positioned glyph"));
                }
            }
            glyph = end;
        }
        for b in &input.boxes[bx..box_end] {
            if b.page != page
                || ![b.x, b.y, b.width, b.height, b.border_width]
                    .iter()
                    .all(|v| v.is_finite())
                || b.width < 0.0
                || b.height < 0.0
                || b.border_width < 0.0
            {
                return Err(Error::argument("Invalid positioned box"));
            }
            if (b.flags & BOX_BORDER) != 0 {
                let allowed = BOX_BORDER | BOX_DASHED | BOX_DOTTED | BOX_DOUBLE;
                if b.kind != BoxKind::Block || b.border_width != 0.0 || (b.flags & !allowed) != 0 {
                    return Err(Error::argument("Invalid positioned border box"));
                }
            } else if b.kind == BoxKind::Image {
                if (b.flags & !BOX_IMAGE_PLACEHOLDER) != 0 {
                    return Err(Error::argument("Invalid positioned image box flags"));
                }
            } else if b.flags != 0 {
                return Err(Error::argument("Invalid positioned box flags"));
            }
        }
        for cmd in &input.paints[paint..paint_end] {
            let range = match cmd.kind {
                PaintKind::Glyph => glyph_first..glyph,
                PaintKind::Box => bx..box_end,
            };
            if cmd.flags != 0 || !range.contains(&cmd.index) {
                return Err(Error::argument("Invalid positioned paint reference"));
            }
        }
        line = line_end;
        bx = box_end;
        paint = paint_end;
    }
    if line != input.lines.len()
        || glyph != input.glyphs.len()
        || paint != input.paints.len()
        || bx != input.boxes.len()
    {
        return Err(Error::argument("Unreferenced positioned data"));
    }
    Ok(())
}

impl std::fmt::Debug for Layout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Layout")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("pages", &self.pages.len())
            .field("lines", &self.lines.len())
            .field("glyphs", &self.glyphs.len())
            .field("boxes", &self.boxes.len())
            .finish_non_exhaustive()
    }
}

/// Each public array has its own ceiling. Check before growing any of them.
fn check_document_items(used: [usize; 4], extra: [usize; 4], limit: usize) -> Result<()> {
    for (count, added) in used.into_iter().zip(extra) {
        if count.checked_add(added).is_none_or(|total| total > limit) {
            return Err(Error::limit("Whole-document layout exceeds item limits"));
        }
    }
    Ok(())
}

impl Layout {
    fn item_counts(&self) -> [usize; 4] {
        [
            self.glyphs.len(),
            self.lines.len(),
            self.boxes.len(),
            self.pages.len(),
        ]
    }

    fn append_page(&mut self, page: Layout) {
        let index = self.pages.len();
        let (glyphs, lines, boxes) = (self.glyphs.len(), self.lines.len(), self.boxes.len());
        for mut meta in page.pages {
            self.source_overlaps |= self.pages.last().is_some_and(|p| meta.start < p.end);
            meta.line_start += lines;
            meta.box_start += boxes;
            self.pages.push(meta);
        }
        self.glyphs.extend(page.glyphs.into_iter().map(|mut g| {
            g.page = index;
            g
        }));
        self.lines.extend(page.lines.into_iter().map(|mut line| {
            line.page = index;
            line.glyph_start += glyphs;
            line
        }));
        self.boxes.extend(page.boxes.into_iter().map(|mut b| {
            b.page = index;
            b
        }));
        self.blocks.extend(page.blocks.into_iter().map(|mut block| {
            block.page = index;
            block.line_start += lines;
            block
        }));
        self.page_kinds.extend(page.page_kinds);
    }

    /// Create a layout using default config overrides (`exr_layout_create`).
    pub fn create(
        doc: &Document,
        font: Option<Arc<FontSet>>,
        options: Option<LayoutOptions>,
    ) -> Result<Self> {
        let mut cfg = LayoutConfig::default();
        if let Some(o) = options {
            cfg.page = o;
        }
        Self::create_ex(doc, font, &cfg, None)
    }

    /// Create a layout with full CSS, embedded fonts, images, BiDi, vertical, and tables (`exr_layout_create_ex`).
    pub fn create_ex(
        doc: &Document,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        validate_config(config)?;
        check_cancelled(control)?;
        if let Some(chapter) = fixed::fixed_chapter(doc) {
            let fixed = FlowBuilder::for_fixed_page(
                DocumentRef::Borrowed(doc),
                chapter,
                font,
                config,
                control,
            )?;
            return fixed.build_native_page(control, Some(Limits::MAX_ITEMS));
        }
        let styles = StyleSheet::compute_layout(
            doc,
            config.page.font_size,
            config.page.line_height,
            config.page.paragraph_spacing,
            config.direction,
            config.document_css,
            config.user_css.as_deref(),
            control,
        )?;
        let effective_font = resolve_effective_font(doc, font, &styles, config.embedded_fonts)?;
        let images = decode_document_images(doc, config.decode_image.as_ref(), control)?;

        let mut source = DocumentFlowSource::borrowed(doc, styles);
        let writing_mode = orthogonal::resolve_viewport(&mut source);
        let builder = FlowBuilder::new(
            Box::new(source),
            effective_font,
            config.clone(),
            images,
            writing_mode,
        );
        builder.run(control, Some(Limits::MAX_ITEMS))
    }

    /// Create a layout from pre-positioned host arrays (`exr_layout_create_positioned`).
    pub fn create_positioned(
        font: Option<Arc<FontSet>>,
        input: PositionedInput,
        config: &LayoutConfig,
    ) -> Result<Self> {
        Self::create_positioned_inner(None, font, input, config, None)
    }

    /// Create a positioned layout validated against `doc` and decoding referenced images.
    pub fn create_positioned_for_document(
        doc: &Document,
        font: Option<Arc<FontSet>>,
        input: PositionedInput,
        config: &LayoutConfig,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Self::create_positioned_inner(Some(doc), font, input, config, control)
    }

    fn create_positioned_inner(
        doc: Option<&Document>,
        font: Option<Arc<FontSet>>,
        input: PositionedInput,
        config: &LayoutConfig,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        let o = &config.page;
        if !o.width.is_finite()
            || !o.height.is_finite()
            || !o.margin.is_finite()
            || o.margin < 0.0
            || o.width - 2.0 * o.margin < 1.0
            || o.height - 2.0 * o.margin < 1.0
            || o.width > 16_384.0
            || o.height > 16_384.0
        {
            return Err(Error::argument("Invalid layout configuration"));
        }
        if input.pages.is_empty() {
            return Err(Error::argument(
                "Positioned input requires at least one page",
            ));
        }
        if font.is_none() && !input.glyphs.is_empty() {
            return Err(Error::argument("Positioned glyphs require a font set"));
        }
        if let Some(ref f) = font {
            let fc = f.count();
            if input.glyphs.iter().any(|g| g.font_index >= fc) {
                return Err(Error::argument("Positioned glyph font index out of range"));
            }
        }
        if let Some(d) = doc {
            let text = d.text();
            for pp in &input.pages {
                if pp.content.end > text.len()
                    || !text.is_char_boundary(pp.content.start)
                    || !text.is_char_boundary(pp.content.end)
                {
                    return Err(Error::argument(
                        "Positioned page range is not on UTF-8 document boundaries",
                    ));
                }
            }
        }
        validate_positioned(&input)?;
        let mut images = Vec::new();
        if let Some(d) = doc {
            let mut seen = Vec::new();
            let mut decoded_bytes = 0usize;
            for b in &input.boxes {
                if b.kind != BoxKind::Image || b.resource >= d.resources().len() {
                    continue;
                }
                if seen.contains(&b.resource) {
                    continue;
                }
                seen.push(b.resource);
                check_cancelled(control)?;
                let res = &d.resources()[b.resource];
                let Ok(raw) = d.resource_bytes(b.resource) else {
                    continue;
                };
                let bm = decode_resource(&raw, res, config.decode_image.as_ref())?;
                check_cancelled(control)?;
                decoded_bytes = decoded_bytes.saturating_add(bm.pixels.len());
                if decoded_bytes > 64 * 1024 * 1024 {
                    return Err(Error::limit("Decoded positioned images exceed 64 MiB"));
                }
                images.push((b.resource, bm));
            }
        }
        let mut pages = Vec::with_capacity(input.pages.len());
        let mut lines = input.lines;
        let mut glyphs = input.glyphs;
        let mut boxes = input.boxes;
        let mut paints = input.paints;
        let mut positioned = Vec::with_capacity(input.pages.len());
        let out_w = config.page.width;
        let out_h = config.page.height;
        for (pi, pp) in input.pages.iter().enumerate() {
            if pp.width <= 0.0
                || pp.height <= 0.0
                || !pp.width.is_finite()
                || !pp.height.is_finite()
            {
                return Err(Error::argument("Invalid positioned page size"));
            }
            let scale = (out_w / pp.width).min(out_h / pp.height);
            if !scale.is_finite() || scale <= 0. {
                return Err(Error::argument("Positioned scale out of range"));
            }
            let ox = (out_w - pp.width * scale) * 0.5;
            let oy = (out_h - pp.height * scale) * 0.5;
            for l in lines
                .iter_mut()
                .skip(pp.content.line_start)
                .take(pp.content.line_count)
            {
                l.page = pi;
                l.x = l.x * scale + ox;
                l.y = l.y * scale + oy;
                l.width *= scale;
                l.height *= scale;
                for g in glyphs.iter_mut().skip(l.glyph_start).take(l.glyph_count) {
                    g.page = pi;
                    g.x = g.x * scale + ox;
                    g.baseline = g.baseline * scale + oy;
                    g.advance *= scale;
                    g.size *= scale;
                    g.line_height *= scale;
                    g.offset_x *= scale;
                    g.offset_y *= scale;
                    g.clip_left = if (g.flags & GLYPH_VERTICAL) != 0 {
                        g.clip_left * scale + oy
                    } else {
                        g.clip_left * scale + ox
                    };
                    g.clip_right = if (g.flags & GLYPH_VERTICAL) != 0 {
                        g.clip_right * scale + oy
                    } else {
                        g.clip_right * scale + ox
                    };
                }
            }
            for b in boxes
                .iter_mut()
                .skip(pp.content.box_start)
                .take(pp.content.box_count)
            {
                b.page = pi;
                b.x = b.x * scale + ox;
                b.y = b.y * scale + oy;
                b.width *= scale;
                b.height *= scale;
                b.border_width *= scale;
            }
            pages.push(pp.content);
            positioned.push(*pp);
        }
        let source_overlaps = pages.windows(2).any(|p| p[0].end > p[1].start);
        pages.shrink_to_fit();
        lines.shrink_to_fit();
        glyphs.shrink_to_fit();
        boxes.shrink_to_fit();
        paints.shrink_to_fit();
        positioned.shrink_to_fit();
        let writing_mode = if glyphs.iter().any(|g| (g.flags & GLYPH_VERTICAL) != 0) {
            WritingMode::VerticalRl
        } else {
            WritingMode::HorizontalTb
        };
        Ok(Self {
            width: out_w,
            height: out_h,
            writing_mode,
            page_kinds: vec![PageKind::Body; pages.len()],
            pages,
            lines,
            glyphs,
            boxes,
            blocks: Vec::new(),
            fixed_viewport: FixedViewport::default(),
            positioned: Some(positioned),
            paints,
            images: Arc::new(images),
            font,
            source_overlaps,
            toc_entries: Vec::new(),
            toc_labels: Vec::new(),
            toc_row_boxes: Vec::new(),
        })
    }

    /// Construct a custom layout (used by synthetic TOC pages and edit reflow).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_parts(
        width: f32,
        height: f32,
        writing_mode: WritingMode,
        pages: Vec<Page>,
        lines: Vec<Line>,
        glyphs: Vec<Glyph>,
        boxes: Vec<LayoutBox>,
        blocks: Vec<LayoutBlock>,
        page_kinds: Vec<PageKind>,
        images: Arc<Vec<(usize, Bitmap)>>,
        font: Option<Arc<FontSet>>,
    ) -> Self {
        Self {
            width,
            height,
            writing_mode,
            pages,
            lines,
            glyphs,
            boxes,
            blocks,
            page_kinds,
            fixed_viewport: FixedViewport::default(),
            positioned: None,
            paints: Vec::new(),
            images,
            font,
            source_overlaps: false,
            toc_entries: Vec::new(),
            toc_labels: Vec::new(),
            toc_row_boxes: Vec::new(),
        }
    }

    /// Retarget a cached editable text page inside a verified unchanged suffix.
    /// All source positions on this page belong to that suffix.
    pub(crate) fn rebase_edit_page(&mut self, old: usize, new: usize) {
        debug_assert_eq!(self.pages.len(), 1);
        debug_assert!(self.boxes.is_empty() && self.positioned.is_none());
        if old == new {
            return;
        }
        let map = |pos: usize| new + (pos - old);
        let page = &mut self.pages[0];
        page.start = map(page.start);
        page.end = map(page.end);
        for b in &mut self.blocks {
            b.start = map(b.start);
            b.end = map(b.end);
        }
        for l in &mut self.lines {
            l.start = map(l.start);
            l.end = map(l.end);
        }
        for g in &mut self.glyphs {
            g.start = map(g.start);
            g.end = map(g.end);
            g.cluster_start = map(g.cluster_start);
            g.cluster_end = map(g.cluster_end);
        }
    }

    /// Extract one independent single-page [`Layout`] slice from an already complete layout.
    pub fn slice_page(&self, page_idx: usize) -> Result<Self> {
        let page = self
            .pages
            .get(page_idx)
            .ok_or_else(|| Error::argument("Page index out of range"))?;
        let mut lines = self.lines[page.line_start..page.line_start + page.line_count].to_vec();
        let mut glyphs = Vec::new();
        for l in &mut lines {
            let gs = glyphs.len();
            for mut g in self.glyphs[l.glyph_start..l.glyph_start + l.glyph_count]
                .iter()
                .copied()
            {
                g.page = 0;
                glyphs.push(g);
            }
            l.page = 0;
            l.glyph_start = gs;
        }
        let mut boxes = self.boxes[page.box_start..page.box_start + page.box_count].to_vec();
        for b in &mut boxes {
            b.page = 0;
        }
        let mut blocks = Vec::new();
        for blk in &self.blocks {
            if blk.page == page_idx {
                let mut b = *blk;
                b.page = 0;
                b.line_start = blk.line_start.saturating_sub(page.line_start);
                blocks.push(b);
            }
        }
        let new_page = Page {
            start: page.start,
            end: page.end,
            line_start: 0,
            line_count: lines.len(),
            box_start: 0,
            box_count: boxes.len(),
        };
        let pk = self
            .page_kinds
            .get(page_idx)
            .copied()
            .unwrap_or(PageKind::Body);
        Ok(Self {
            width: self.width,
            height: self.height,
            writing_mode: self.writing_mode,
            pages: vec![new_page],
            lines,
            glyphs,
            boxes,
            blocks,
            page_kinds: vec![pk],
            fixed_viewport: self.fixed_viewport,
            positioned: None,
            paints: Vec::new(),
            images: Arc::clone(&self.images),
            font: self.font.clone(),
            source_overlaps: self.source_overlaps,
            toc_entries: Vec::new(),
            toc_labels: self.toc_labels.get(page_idx).cloned().into_iter().collect(),
            toc_row_boxes: Vec::new(),
        })
    }

    /// Page width in CSS pixels.
    pub fn width(&self) -> f32 {
        self.width
    }

    /// Page height in CSS pixels.
    pub fn height(&self) -> f32 {
        self.height
    }

    /// Approximate resident memory size (`exr_layout_memory_size`).
    pub fn memory_size(&self) -> usize {
        size_of::<Self>()
            + self.pages.capacity() * size_of::<Page>()
            + self.lines.capacity() * size_of::<Line>()
            + self.glyphs.capacity() * size_of::<Glyph>()
            + self.boxes.capacity() * size_of::<LayoutBox>()
            + self.blocks.capacity() * size_of::<LayoutBlock>()
            + self.paints.capacity() * size_of::<PaintCmd>()
            + self.page_kinds.capacity() * size_of::<PageKind>()
            + self
                .positioned
                .as_ref()
                .map_or(0, |v| v.capacity() * size_of::<PositionedPage>())
            + self.toc_entries.capacity() * size_of::<(usize, usize, usize)>()
            + self.toc_labels.capacity() * size_of::<String>()
            + self.toc_labels.iter().map(String::capacity).sum::<usize>()
            + self.toc_row_boxes.capacity() * size_of::<(usize, f32, f32, usize, usize, usize)>()
            + self
                .images
                .iter()
                .map(|(_, bm)| bm.pixels.len())
                .sum::<usize>()
    }

    /// Effective writing mode (`exr_layout_writing_mode`).
    pub fn writing_mode(&self) -> WritingMode {
        self.writing_mode
    }

    /// Borrow effective [`FontSet`] (`exr_layout_font`).
    pub fn font(&self) -> Option<&Arc<FontSet>> {
        self.font.as_ref()
    }

    /// Pages slice (`exr_layout_pages`).
    pub fn pages(&self) -> &[Page] {
        &self.pages
    }

    /// Lines slice (`exr_layout_lines`).
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// Glyphs slice (`exr_layout_glyphs`).
    pub fn glyphs(&self) -> &[Glyph] {
        &self.glyphs
    }

    /// Boxes slice (`exr_layout_boxes`).
    pub fn boxes(&self) -> &[LayoutBox] {
        &self.boxes
    }

    /// Semantic blocks slice (`exr_layout_blocks`).
    pub fn blocks(&self) -> &[LayoutBlock] {
        &self.blocks
    }

    /// Page semantic summary (`exr_layout_page_structure`).
    pub fn page_structure(&self, page: usize) -> PageStructure {
        if page >= self.pages.len() {
            return PageStructure::default();
        }
        let mut out = PageStructure::default();
        for b in &self.blocks {
            if b.page != page {
                continue;
            }
            if out.chapter_index == 0 {
                out.chapter_index = b.chapter_index;
            }
            if b.starts_chapter {
                out.starts_chapter = true;
            }
            if b.kind == BlockKind::Title {
                out.contains_title = true;
                out.title_block_count += 1;
            }
        }
        out
    }

    /// Kind of `page` (`exr_layout_page_kind`).
    pub fn page_kind(&self, page: usize) -> PageKind {
        self.page_kinds.get(page).copied().unwrap_or(PageKind::Body)
    }

    /// Fixed viewport mapping (`exr_layout_fixed_viewport`).
    pub fn fixed_viewport(&self) -> FixedViewport {
        self.fixed_viewport
    }

    /// Ordered paint commands for a positioned page (`exr_layout_paints`).
    pub fn paints(&self, page: usize) -> Option<&[PaintCmd]> {
        let pos = self.positioned.as_ref()?.get(page)?;
        Some(&self.paints[pos.paint_start..pos.paint_start + pos.paint_count])
    }

    /// All decoded image resources retained by this immutable layout.
    pub fn images(&self) -> &[(usize, Bitmap)] {
        &self.images
    }

    /// Borrow decoded RGBA bitmap for `resource` (`exr_layout_image`).
    pub fn image(&self, resource: usize) -> Option<&Bitmap> {
        self.images
            .iter()
            .find(|(id, _)| *id == resource)
            .map(|(_, bm)| bm)
    }

    /// Page index containing normalized UTF-8 byte `offset` (`exr_layout_page_at`).
    pub fn page_at(&self, offset: usize) -> Option<usize> {
        if self.pages.is_empty() {
            return None;
        }
        if self.source_overlaps {
            let mut best: Option<(usize, usize)> = None;
            for g in &self.glyphs {
                if g.start <= offset && offset < g.end {
                    let span = g.end - g.start;
                    if best.is_none_or(|(_, bs)| span < bs) {
                        best = Some((g.page, span));
                    }
                }
            }
            if let Some((p, _)) = best {
                return Some(p);
            }
            return self
                .pages
                .iter()
                .enumerate()
                .filter(|(_, p)| p.start <= offset)
                .max_by_key(|(_, p)| p.start)
                .map(|(i, _)| i)
                .or(Some(0));
        }
        let mut lo = 0usize;
        let mut hi = self.pages.len();
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            if self.pages[mid].start <= offset {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Some(lo)
    }

    /// Nearest-line cluster-edge hit test (`exr_layout_hit_test`).
    pub fn hit_test(&self, page: usize, x: f32, y: f32) -> Option<usize> {
        let p = self.pages.get(page)?;
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let mut best: Option<(f32, &Line)> = None;
        for line in &self.lines[p.line_start..p.line_start + p.line_count] {
            let dx = (line.x - x).max(x - (line.x + line.width)).max(0.0);
            let dy = (line.y - y).max(y - (line.y + line.height)).max(0.0);
            let d = dx * dx + dy * dy;
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, line));
            }
        }
        let (_, line) = best.map_or((0.0, None), |(d, l)| (d, Some(l)));
        let Some(line) = line else {
            return Some(p.start);
        };
        let hit = hit_line_cluster(
            &self.glyphs[line.glyph_start..line.glyph_start + line.glyph_count],
            line,
            x,
            y,
        );
        Some(hit)
    }

    /// Exact text hit test returning `None` outside text lines or on images (`exr_hit_test`).
    pub fn hit_test_exact(&self, part: usize, page: usize, x: f32, y: f32) -> Option<TextPosition> {
        let p = self.pages.get(page)?;
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        for b in &self.boxes[p.box_start..p.box_start + p.box_count] {
            if b.kind == BoxKind::Image
                && x >= b.x
                && x <= b.x + b.width
                && y >= b.y
                && y <= b.y + b.height
            {
                return None;
            }
        }
        for line in &self.lines[p.line_start..p.line_start + p.line_count] {
            let glyphs = &self.glyphs[line.glyph_start..line.glyph_start + line.glyph_count];
            // Lines without visible source text have no position.
            let shown = |g: &Glyph| g.flags & (GLYPH_HIDDEN | crate::text::GLYPH_GENERATED) == 0;
            if x >= line.x
                && x <= line.x + line.width
                && y >= line.y
                && y <= line.y + line.height
                && glyphs.iter().any(shown)
            {
                let offset = self.hit_test(page, x, y)?;
                return Some(TextPosition { part, offset });
            }
        }
        None
    }

    /// Return the bounding rectangle of every glyph intersecting UTF-8 range `[start, end)` on `page`.
    pub fn selection_rects(&self, page: usize, start: usize, end: usize) -> Vec<[f32; 4]> {
        let Some(p) = self.pages.get(page) else {
            return Vec::new();
        };
        if start >= end {
            return Vec::new();
        }
        let mut rects = Vec::new();
        for line in &self.lines[p.line_start..p.line_start + p.line_count] {
            let mut cur: Option<[f32; 4]> = None;
            for g in &self.glyphs[line.glyph_start..line.glyph_start + line.glyph_count] {
                if (g.flags & GLYPH_HIDDEN) != 0 {
                    continue;
                }
                let overlaps = g.cluster_start < end && g.cluster_end > start;
                if !overlaps {
                    if let Some(r) = cur.take() {
                        rects.push(r);
                    }
                    continue;
                }
                let rect = if (g.flags & GLYPH_VERTICAL) != 0 {
                    [line.x, g.baseline, line.width, g.advance.max(0.0)]
                } else {
                    [g.x, line.y, g.advance.max(0.0), line.height]
                };
                cur = Some(match cur {
                    Some(prev) => {
                        let x0 = prev[0].min(rect[0]);
                        let y0 = prev[1].min(rect[1]);
                        let x1 = (prev[0] + prev[2]).max(rect[0] + rect[2]);
                        let y1 = (prev[1] + prev[3]).max(rect[1] + rect[3]);
                        [x0, y0, x1 - x0, y1 - y0]
                    }
                    None => rect,
                });
            }
            if let Some(r) = cur {
                rects.push(r);
            }
        }
        rects
    }
}

fn hit_line_cluster(glyphs: &[Glyph], line: &Line, x: f32, y: f32) -> usize {
    let mut i = 0usize;
    let mut last_visible: Option<&Glyph> = None;
    while i < glyphs.len() {
        let g = &glyphs[i];
        let mut end = i + 1;
        let mut visible = (g.flags & GLYPH_HIDDEN) == 0;
        let vertical = (g.flags & GLYPH_VERTICAL) != 0;
        let pos = if vertical { y } else { x };
        let mut left = if vertical { g.baseline } else { g.x };
        let mut right = left + g.advance;
        while end < glyphs.len()
            && glyphs[end].cluster_start == g.cluster_start
            && glyphs[end].bidi_level == g.bidi_level
        {
            let pen = if vertical {
                glyphs[end].baseline
            } else {
                glyphs[end].x
            };
            left = left.min(pen);
            right = right.max(pen + glyphs[end].advance);
            visible |= (glyphs[end].flags & GLYPH_HIDDEN) == 0;
            end += 1;
        }
        if visible {
            last_visible = Some(g);
            if pos <= right {
                let rtl = (g.bidi_level & 1) == 1;
                let before_mid = pos < f32::midpoint(left, right);
                return if before_mid == rtl {
                    g.cluster_end
                } else {
                    g.cluster_start
                };
            }
        }
        i = end;
    }
    if let Some(lv) = last_visible {
        if (lv.bidi_level & 1) == 1 {
            lv.cluster_start
        } else {
            lv.cluster_end
        }
    } else {
        line.end
    }
}

pub(crate) fn resolve_effective_font(
    doc: &Document,
    user_font: Option<Arc<FontSet>>,
    styles: &StyleSheet,
    embedded_fonts: bool,
) -> Result<Option<Arc<FontSet>>> {
    if !embedded_fonts {
        return Ok(user_font);
    }
    let (extras, faces) = styles.scoped_fonts(doc);
    if extras.is_empty() {
        return Ok(user_font);
    }
    let mut font = match user_font {
        Some(base) => base.with_extra_faces(&extras)?,
        None => FontSet::create_managed(&extras)?,
    };
    font.set_embedded_styles(&faces);
    Ok(Some(Arc::new(font)))
}

/// HTML pictures, then SVG images with a namespaced or plain reference.
const IMAGE_SOURCES: [&str; 3] = ["src", "http://www.w3.org/1999/xlink|href", "href"];

pub(crate) fn decode_document_images(
    doc: &Document,
    custom: Option<&ImageDecodeFn>,
    control: Option<&Control<'_>>,
) -> Result<Arc<Vec<(usize, Bitmap)>>> {
    let mut out = Vec::new();
    let mut remaining = IMAGE_BYTES;
    let mut seen = HashMap::new();
    for node in doc.nodes() {
        check_cancelled(control)?;
        if node.kind != NodeKind::Image {
            continue;
        }
        let Some(src) = IMAGE_SOURCES.iter().find_map(|key| node.attribute(key)) else {
            continue;
        };
        let base_path = node
            .chapter
            .and_then(|ci| doc.chapters().get(ci))
            .map_or("", |c| c.path.as_str());
        let Some(resolved) = resolve_path(base_path, src) else {
            continue;
        };
        let Some(res_idx) = doc.resources().iter().position(|r| r.path == resolved) else {
            continue;
        };
        if seen.contains_key(&res_idx) {
            continue;
        }
        seen.insert(res_idx, true);
        let Ok(bytes) = doc.resource_bytes(res_idx) else {
            continue;
        };
        let decoded = decode_resource(&bytes, &doc.resources()[res_idx], custom);
        check_cancelled(control)?;
        let bm = match decoded {
            Ok(bitmap) => bitmap,
            Err(error) if crate::pager::images::is_fatal(&error) => return Err(error),
            Err(_) => continue,
        };
        {
            remaining = remaining
                .checked_sub(bm.pixels.len())
                .ok_or_else(|| Error::limit("Decoded document images exceed 64 MiB"))?;
            out.push((res_idx, bm));
        }
    }
    Ok(Arc::new(out))
}

pub(crate) trait FlowSource {
    fn node_count(&self) -> usize;
    fn text_len(&self) -> usize;
    fn kind(&self, node: usize) -> NodeKind;
    fn parent(&self, node: usize) -> Option<usize>;
    fn first_child(&self, node: usize) -> Option<usize>;
    fn next_sibling(&self, node: usize) -> Option<usize>;
    fn chapter_of(&self, node: usize) -> Option<usize>;
    fn start(&self, node: usize) -> Option<usize>;
    fn end(&self, node: usize) -> Option<usize>;
    fn name(&self, node: usize) -> Option<String>;
    fn attr(&self, node: usize, name: &str) -> Option<String>;
    /// Source text with its line breaks, where they matter.
    fn raw_text(&self, node: usize) -> Option<Cow<'_, str>>;
    /// Whether the source text folds a run of this character.
    fn folds_space(&self, ch: char) -> bool {
        is_projection_space(ch)
    }
    fn text_slice_controlled(
        &self,
        _node: usize,
        start: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> String;
    fn style(&self, node: usize) -> &ComputedStyle;
    fn set_writing_mode(&mut self, _node: usize, _mode: WritingMode) {}
    /// Whether a text node has no visible characters.
    fn is_blank(&self, node: usize) -> bool {
        self.kind(node) == NodeKind::Text && self.end(node) <= self.start(node)
    }
    fn spine_chapters(&self) -> Vec<(usize, usize)>;
    fn chapter_path(&self, chapter: usize) -> Option<String>;
    fn resource_by_path(&self, path: &str) -> Option<usize>;
    fn image_document(&self) -> Option<&Document> {
        None
    }
    fn prepare_node(&self, node: usize, control: Option<&Control<'_>>) -> Result<()> {
        let _ = (node, control);
        Ok(())
    }
    fn text_memory(&self) -> (usize, usize, usize) {
        (0, 0, 0)
    }
    /// Preferred working set for shaping ordinary prose. The workspace
    /// check still applies to the actual batch, including any larger retry.
    fn prose_scratch_target(&self) -> Option<usize> {
        None
    }
    /// Only a complete in-memory document can reuse cell geometry
    /// without affecting chapter reads and their workspace limits.
    fn has_resident_text(&self) -> bool {
        false
    }
    fn check_workspace(&self, _live: usize, _scratch: usize) -> Result<()> {
        Ok(())
    }
    fn take_error(&self) -> Option<Error> {
        None
    }
}

enum DocumentRef<'a> {
    Borrowed(&'a Document),
    Owned(Arc<Document>),
}

impl DocumentRef<'_> {
    fn get(&self) -> &Document {
        match self {
            Self::Borrowed(doc) => doc,
            Self::Owned(doc) => doc.as_ref(),
        }
    }
}

struct DocumentFlowSource<'a> {
    doc: DocumentRef<'a>,
    styles: StyleSheet,
}

impl<'a> DocumentFlowSource<'a> {
    fn borrowed(doc: &'a Document, styles: StyleSheet) -> Self {
        Self {
            doc: DocumentRef::Borrowed(doc),
            styles,
        }
    }

    fn owned(doc: Arc<Document>, styles: StyleSheet) -> Self {
        Self {
            doc: DocumentRef::Owned(doc),
            styles,
        }
    }
}

impl FlowSource for DocumentFlowSource<'_> {
    fn has_resident_text(&self) -> bool {
        true
    }
    fn node_count(&self) -> usize {
        self.doc.get().nodes().len()
    }

    fn text_len(&self) -> usize {
        self.doc.get().text().len()
    }

    fn kind(&self, node: usize) -> NodeKind {
        self.doc.get().nodes()[node].kind
    }

    fn parent(&self, node: usize) -> Option<usize> {
        self.doc.get().nodes()[node].parent
    }

    fn first_child(&self, node: usize) -> Option<usize> {
        self.doc.get().nodes()[node].first_child
    }

    fn next_sibling(&self, node: usize) -> Option<usize> {
        self.doc.get().nodes()[node].next_sibling
    }

    fn chapter_of(&self, node: usize) -> Option<usize> {
        self.doc.get().nodes()[node].chapter
    }

    fn start(&self, node: usize) -> Option<usize> {
        self.doc.get().nodes()[node].start
    }

    fn end(&self, node: usize) -> Option<usize> {
        self.doc.get().nodes()[node].end
    }

    fn name(&self, node: usize) -> Option<String> {
        self.doc.get().nodes()[node].name.clone()
    }

    fn attr(&self, node: usize, name: &str) -> Option<String> {
        self.doc.get().nodes()[node]
            .attribute(name)
            .map(str::to_owned)
    }

    fn raw_text(&self, node: usize) -> Option<Cow<'_, str>> {
        let doc = self.doc.get();
        let text = doc.nodes()[node].text.as_deref()?;
        // Standalone HTML has blocks instead of raw lines.
        Some(
            if doc.format == Format::Html && text.contains(['\r', '\n']) {
                Cow::Owned(text.replace(['\r', '\n'], " "))
            } else {
                Cow::Borrowed(text)
            },
        )
    }

    fn folds_space(&self, ch: char) -> bool {
        self.doc.get().folds_space(ch)
    }

    fn text_slice_controlled(
        &self,
        _node: usize,
        start: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> String {
        let _ = control;
        let text = self.doc.get().text();
        text.get(start..text.floor_char_boundary(end))
            .unwrap_or("")
            .to_owned()
    }

    fn style(&self, node: usize) -> &ComputedStyle {
        self.styles.get(node)
    }

    fn set_writing_mode(&mut self, node: usize, mode: WritingMode) {
        self.styles.styles[node].writing_mode = mode;
    }

    fn is_blank(&self, node: usize) -> bool {
        let doc = self.doc.get();
        let range = self.start(node).zip(self.end(node));
        self.kind(node) == NodeKind::Text
            && range
                .and_then(|(start, end)| doc.text().get(start..end))
                .is_none_or(|text| text.trim_ascii().is_empty())
    }

    fn spine_chapters(&self) -> Vec<(usize, usize)> {
        self.doc
            .get()
            .chapters()
            .iter()
            .enumerate()
            .filter(|(_, c)| c.in_spine && c.linear)
            .map(|(i, c)| (i, c.root))
            .collect()
    }

    fn chapter_path(&self, chapter: usize) -> Option<String> {
        self.doc
            .get()
            .chapters()
            .get(chapter)
            .map(|c| c.path.clone())
    }

    fn image_document(&self) -> Option<&Document> {
        Some(self.doc.get())
    }
    fn resource_by_path(&self, path: &str) -> Option<usize> {
        self.doc
            .get()
            .resources()
            .iter()
            .position(|r| r.path == path)
    }
}

struct BorrowedFlowSource<'a>(&'a dyn FlowSource);

impl FlowSource for BorrowedFlowSource<'_> {
    fn has_resident_text(&self) -> bool {
        self.0.has_resident_text()
    }
    fn text_len(&self) -> usize {
        self.0.text_len()
    }
    fn node_count(&self) -> usize {
        self.0.node_count()
    }
    fn spine_chapters(&self) -> Vec<(usize, usize)> {
        self.0.spine_chapters()
    }
    fn chapter_path(&self, chapter: usize) -> Option<String> {
        self.0.chapter_path(chapter)
    }
    fn kind(&self, node: usize) -> NodeKind {
        self.0.kind(node)
    }
    fn parent(&self, node: usize) -> Option<usize> {
        self.0.parent(node)
    }
    fn first_child(&self, node: usize) -> Option<usize> {
        self.0.first_child(node)
    }
    fn next_sibling(&self, node: usize) -> Option<usize> {
        self.0.next_sibling(node)
    }
    fn name(&self, node: usize) -> Option<String> {
        self.0.name(node)
    }
    fn attr(&self, node: usize, name: &str) -> Option<String> {
        self.0.attr(node, name)
    }
    fn start(&self, node: usize) -> Option<usize> {
        self.0.start(node)
    }
    fn end(&self, node: usize) -> Option<usize> {
        self.0.end(node)
    }
    fn raw_text(&self, node: usize) -> Option<Cow<'_, str>> {
        self.0.raw_text(node)
    }
    fn folds_space(&self, ch: char) -> bool {
        self.0.folds_space(ch)
    }
    fn chapter_of(&self, node: usize) -> Option<usize> {
        self.0.chapter_of(node)
    }
    fn style(&self, node: usize) -> &ComputedStyle {
        self.0.style(node)
    }
    fn text_slice_controlled(
        &self,
        node: usize,
        start: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> String {
        self.0.text_slice_controlled(node, start, end, control)
    }
    fn prepare_node(&self, node: usize, control: Option<&Control<'_>>) -> Result<()> {
        self.0.prepare_node(node, control)
    }
    fn take_error(&self) -> Option<Error> {
        self.0.take_error()
    }
    fn check_workspace(&self, retained: usize, scratch: usize) -> Result<()> {
        self.0.check_workspace(retained, scratch)
    }
    fn text_memory(&self) -> (usize, usize, usize) {
        self.0.text_memory()
    }
    fn image_document(&self) -> Option<&Document> {
        self.0.image_document()
    }
    fn resource_by_path(&self, path: &str) -> Option<usize> {
        self.0.resource_by_path(path)
    }
}

#[derive(Clone)]
struct OpenBlockBox {
    node: usize,
    inline_start: f32,
    inline_size: f32,
    start_pos: f32,
    /// Padding and borders below the enclosing blocks.
    parent_inset: f32,
    box_insert_at: usize,
    st: ComputedStyle,
}

#[derive(Clone)]
struct FlowFrame {
    node: usize,
    avail_x: f32,
    avail_w: f32,
    inner_x: f32,
    inner_w: f32,
    st: ComputedStyle,
    phase: FramePhase,
    start_page: usize,
    start_pos: f32,
    min_block_size: f32,
    pad_b: f32,
    mb: f32,
    /// Padding, border and margin after the content on the inline axis.
    inline_end: f32,
    /// Inline extent this block claims on every page, or zero.
    min_inline: f32,
    has_open_box: bool,
    /// A title advances the page once, before its own margin and padding.
    title_seen: bool,
    inline_batch: Vec<InlineAtom>,
    /// The batch starts a paragraph, or follows this character of it.
    batch_first: bool,
    batch_before: Before,
    /// Han text of the same paragraph in front of this batch and behind it.
    batch_han: [bool; 2],
    /// Lines in front of a float were requested, and the last one is held.
    batch_held: bool,
    /// A split table in this block moved a pending line and its float together.
    deferred_table_float: bool,
}

/// Inline position and size of a border box and its content.
struct InlineBox {
    start: f32,
    size: f32,
    inner: f32,
    content: f32,
}

#[derive(Clone, Copy)]
enum FramePhase {
    Enter,
    /// The box is open, but its picture did not fit the previous page.
    Image,
    Children(Option<usize>),
    LongRun {
        node: usize,
        at: usize,
        end: usize,
        /// Whether the paragraph which continues here runs right to left.
        rtl: Option<bool>,
        /// A smaller batch did not fill a line at this source offset.
        full_window: bool,
        /// The unsplit directional context of a batch of raw lines.
        raw_window: Option<RawWindow>,
    },
    Exit,
}

/// A raw line that introduces a new block within a single projected text node.
#[derive(Clone, Copy)]
struct SourceBreak {
    node: usize,
    start: usize,
    end: usize,
    kind: BlockKind,
    indented: bool,
    /// The line opens its text node.
    leads: bool,
    /// The text continues in another node, without a new first line.
    resumes: bool,
}

/// Raw lines of a text node which is laid out in windows.
struct RawLines {
    node: usize,
    breaks: Vec<SourceBreak>,
    han: bool,
    ascii_prose: bool,
    pending: Option<Box<PendingLines>>,
}

// A window normally covers at most 2048 projected bytes. Keep a previous
// break for its opening context, plus one at the end of the window.
const RAW_BREAK_BATCH: usize = 2048 + 2;

/// Splitting the glyph buffer at a raw line must not change which strong
/// character determines the direction of the original text window.
#[derive(Clone, Copy)]
struct RawWindow {
    start: usize,
    end: usize,
    scalars: usize,
}

/// Raw and projected UTF-8 offsets after the last complete source line.
#[derive(Default)]
struct LineScan {
    raw: usize,
    projected: usize,
    previous_special: bool,
}

/// Only nodes with more than a batch of special lines need their original
/// text again. Use the projection directly for lookbacks as well as layout.
struct PendingLines {
    raw: String,
    run: InlineRun,
    scan: LineScan,
    more: bool,
}

impl RawLines {
    fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.breaks.capacity() * size_of::<SourceBreak>()
            + self.pending.as_ref().map_or(0, |input| {
                size_of::<PendingLines>()
                    + input.raw.capacity()
                    + input.run.text.capacity()
                    + style_heap(&input.run.style)
            })
    }

    fn advance(&mut self, source: &dyn FlowSource, at: usize) {
        let Some(input) = &mut self.pending else {
            return;
        };
        // A restored page can start many batches into the node. Keep the
        // break before it, then scan from each saved offset only once.
        while input.more {
            let past = self.breaks.partition_point(|part| part.start < at);
            if past <= 1 {
                break;
            }
            self.breaks.drain(..past - 1);
            input.more = scan_breaks(
                source,
                &input.raw,
                &input.run,
                &mut self.breaks,
                &mut input.scan,
                RAW_BREAK_BATCH,
            );
        }
    }
}

/// Shorten a batch only between two words, retaining the intervening space.
/// A sparse or unbroken run keeps its normal look-ahead.
fn prose_cut(text: &str, limit: usize) -> Option<usize> {
    let prefix = text.as_bytes().get(..=limit)?;
    let cut = prefix
        .windows(3)
        .rposition(|s| s[1] == b' ' && s[0].is_ascii_alphabetic() && s[2].is_ascii_alphabetic())?
        + 2;
    (cut >= limit / 2).then_some(cut)
}

fn source_line_kind(line: &str) -> BlockKind {
    let chars = line.chars().filter(|c| !matches!(c, ' ' | '\t'));
    if chars.clone().take(3).count() == 3
        && chars.clone().all(|c| matches!(c, '_' | '-' | '—' | '―'))
    {
        return BlockKind::Ornament;
    }
    if let Some(rest) = line.strip_prefix('第')
        && chars.take(121).count() <= 120
    {
        let suffix = rest.trim_start_matches(|c: char| {
            c.is_ascii_digit() || "〇零一二三四五六七八九十百千".contains(c)
        });
        if suffix.len() < rest.len() && suffix.starts_with(['回', '章', '节']) {
            return BlockKind::Title;
        }
    }
    BlockKind::Body
}

// Walk the raw and collapsed UTF-8 strings in lockstep. A newline may have
// become a space or disappeared between two CJK characters.
fn source_breaks(
    source: &dyn FlowSource,
    raw: &str,
    run: &InlineRun,
    breaks: &mut Vec<SourceBreak>,
) {
    scan_breaks(
        source,
        raw,
        run,
        breaks,
        &mut LineScan::default(),
        usize::MAX,
    );
}

/// Return true when another batch is needed, with both UTF-8 cursors on
/// scalar boundaries. A split never loses the body following an ornament.
fn scan_breaks(
    source: &dyn FlowSource,
    raw: &str,
    run: &InlineRun,
    breaks: &mut Vec<SourceBreak>,
    scan: &mut LineScan,
    limit: usize,
) -> bool {
    // A long unbroken body line has no special offsets to translate.
    // Avoid walking the projected and raw scalars in lockstep for it.
    if scan.raw == 0 && raw.len() > 128 && !raw.as_bytes().contains(&b'\n') {
        let line = raw.trim_start_matches([' ', '\t', '\r']);
        if !line.starts_with("　　") && source_line_kind(line) == BlockKind::Body {
            return false;
        }
    }
    let base = scan.projected;
    let mut projected = run.text[base..]
        .char_indices()
        .filter(|(_, c)| !source.folds_space(*c));
    for line in raw[scan.raw..].split_inclusive('\n') {
        scan.raw += line.len();
        let line = line
            .strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .unwrap_or(line);
        let line = line.trim_start_matches([' ', '\t', '\r']);
        let mut begin = None;
        let mut end = run.source_start;
        for ch in line.chars().filter(|c| !source.folds_space(*c)) {
            let Some((offset, actual)) = projected.next() else {
                return false;
            };
            if actual != ch {
                return false;
            }
            let offset = base + offset;
            // Plain text keeps its ideographic spaces. They open the line.
            begin.get_or_insert_with(|| {
                let front = run.text[..offset].trim_end_matches('\u{3000}');
                run.source_start + front.len()
            });
            end = run.source_start + offset + ch.len_utf8();
        }
        let Some(start) = begin else { continue };
        let mut kind = source_line_kind(line);
        // Chapter labels in a linked table of contents are navigation, even
        // when a span wraps the label. Named anchors can mark actual titles.
        if kind == BlockKind::Title
            && std::iter::successors(source.parent(run.node), |&at| source.parent(at))
                .any(|at| source.kind(at) == NodeKind::Link && source.attr(at, "href").is_some())
        {
            kind = BlockKind::Body;
        }
        let indented = line.starts_with("　　") && source.folds_space('\u{3000}');
        let record = kind != BlockKind::Body || indented || scan.previous_special;
        scan.projected = end - run.source_start;
        scan.previous_special = kind != BlockKind::Body;
        if record {
            breaks.push(SourceBreak {
                leads: start == run.source_start,
                resumes: false,
                node: run.node,
                start,
                end,
                kind,
                indented,
            });
            if breaks.len() == limit {
                return true;
            }
        }
    }
    if scan.previous_special {
        breaks.push(SourceBreak {
            node: run.node,
            start: run.source_end,
            end: run.source_end,
            kind: BlockKind::Body,
            indented: false,
            leads: false,
            resumes: true,
        });
    }
    false
}

/// Characters which end a bidi paragraph.
fn separates(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2029}')
}

/// Whether two neighbouring texts are shaped as one. Block properties which
/// an inline element passes on do not separate its letters from others.
fn same_run(a: &InlineRun, b: &InlineRun) -> bool {
    let (left, right) = (&a.style, &b.style);
    let soft = |run: &InlineRun| run.text.contains('\u{ad}');
    let look = |st: &ComputedStyle| {
        (
            [st.font_size, st.letter_spacing].map(f32::to_bits),
            [st.bold, st.italic, st.underline, st.strike, st.ruby_note],
            (st.color, st.ruby_root),
        )
    };
    a.source_end <= b.source_start
        && look(left) == look(right)
        && left.family == right.family
        && (left.hyphens == right.hyphens || !(soft(a) || soft(b)))
}

type JoinedRun<'a> = (
    std::borrow::Cow<'a, InlineRun>,
    Vec<(usize, usize)>,
    Vec<(usize, usize)>,
);

/// Neighbouring runs separated at most by out-of-flow content are shaped as
/// one. Returns the text of all of them, the start and node of each further run
/// so that glyphs keep their owner, and where `skip_gaps` moves offsets. The
/// joined run counts its source offsets as if nothing lay between its texts.
fn join_runs<'a>(
    run: &'a InlineRun,
    ranges: &mut std::iter::Peekable<impl Iterator<Item = (usize, usize, &'a InlineAtom)>>,
) -> JoinedRun<'a> {
    let mut joined = std::borrow::Cow::Borrowed(run);
    let mut owners = Vec::new();
    let mut gaps = Vec::new();
    let mut last = run;
    while let Some((_, _, InlineAtom::Text(next))) = ranges.peek() {
        if !same_run(last, next) {
            break;
        }
        let target = joined.to_mut();
        let start = target.source_end;
        target.text.push_str(&next.text);
        target.source_end += next.source_end - next.source_start;
        owners.push((start, next.node));
        let skipped = next.source_start - start;
        if skipped != gaps.last().map_or(0, |&(_, skipped)| skipped) {
            gaps.push((start, skipped));
        }
        last = next;
        ranges.next();
    }
    (joined, owners, gaps)
}

/// Return glyphs of a joined run to their real source offsets.
fn skip_gaps(items: &mut [PlacedGlyphItem], gaps: &[(usize, usize)]) {
    if gaps.is_empty() {
        return;
    }
    // An end belongs to the text in front of it.
    let real = |at: usize, end: bool| {
        let next = gaps.partition_point(|&(start, _)| start < at || !end && start == at);
        at + next.checked_sub(1).map_or(0, |i| gaps[i].1)
    };
    for item in items {
        let g = &mut item.glyph;
        g.end = real(g.end, g.end > g.start);
        g.cluster_end = real(g.cluster_end, g.cluster_end > g.cluster_start);
        g.start = real(g.start, false);
        g.cluster_start = real(g.cluster_start, false);
    }
}

/// Last two characters in front of a batch. A break behind a hyphen depends on
/// both of them.
type Before = [Option<char>; 2];

fn last_two(text: &str) -> Before {
    let mut chars = text.chars().rev();
    let last = chars.next();
    [chars.next(), last]
}

/// How a batch of inline content joins the text around it.
#[derive(Clone, Copy)]
struct InlineMode {
    /// The batch opens its paragraph and takes the first line's indent.
    first_line: bool,
    /// Text of the paragraph in front of this batch.
    before: Before,
    /// Report the last line instead of placing it. It can still share its
    /// height with a following float.
    hold: bool,
    /// More text follows, so the last line is broken like any other.
    soft: bool,
    /// A word boundary shortened this batch of a long paragraph.
    compact: bool,
    /// Source offsets only. The scanner already owns the projected text.
    raw_window: Option<RawWindow>,
    /// Han text in front of the batch or behind it selects East Asian spacing
    /// up to a picture or markup break.
    han: [bool; 2],
}
impl Default for InlineMode {
    fn default() -> Self {
        Self {
            first_line: true,
            before: [None; 2],
            hold: false,
            soft: false,
            compact: false,
            raw_window: None,
            han: [false; 2],
        }
    }
}

/// The unfinished line in front of a float.
#[derive(Clone, Copy)]
struct HeldLine {
    start: usize,
    width: f32,
    indent: f32,
    first_line: bool,
}

#[derive(Clone)]
struct LineContinuation {
    owner: usize,
    avail_x: f32,
    avail_w: f32,
    style: ComputedStyle,
    items: Arc<Vec<PlacedGlyphItem>>,
    ruby: Arc<ruby::Groups>,
    cursor: usize,
    first_line: bool,
    block_kind: BlockKind,
    breaks: Arc<[SourceBreak]>,
    next_break: usize,
    /// The window of a long paragraph ends together with a raw line.
    ends_raw: bool,
    range: (usize, usize),
    tail: Option<(usize, usize)>,
    mode: InlineMode,
}

impl LineContinuation {
    fn memory_size(&self) -> usize {
        std::mem::size_of_val(self.breaks.as_ref())
            + self.ruby.bytes()
            + self.items.capacity() * std::mem::size_of::<PlacedGlyphItem>()
            + self
                .items
                .iter()
                .map(|it| it.style_lang.capacity())
                .sum::<usize>()
            + self.style.lang.capacity()
            + self.style.family.capacity()
    }
}

#[derive(Clone)]
pub(crate) struct FlowCheckpoint {
    packed: Option<Arc<replay::PackedLine>>,
    page: usize,
    cursor_block: f32,
    bottom_inset: f32,
    // Percentage block sizes in a local context keep their original
    // basis when the containing page or its open insets change.
    page_reference: f32,
    floats: Vec<FloatRect>,
    pending_floats: Vec<floats::PendingFloat>,
    local_resume: Option<orthogonal::Local>,
    beside: Option<floats::BesideTable>,
    held: Option<HeldLine>,
    floats_due: bool,
    root: Option<fragment::Root>,
    used_inline: f32,
    inline_end: f32,
    ready_extents: VecDeque<fragment::PageExtent>,
    page_baseline: Option<f32>,
    pages: Vec<Page>,
    lines: Vec<Line>,
    glyphs: Vec<Glyph>,
    boxes: Vec<LayoutBox>,
    blocks: Vec<LayoutBlock>,
    cur_chapter: usize,
    chapter_started: bool,
    pending_break_after: bool,
    page_opened: bool,
    last_offset: usize,
    streaming: bool,
    resume: Option<LineContinuation>,
    table_resume: Option<table::TableContinuation>,
    ready_pages: VecDeque<Layout>,
    frames: Vec<FlowFrame>,
    open_blocks: Vec<OpenBlockBox>,
    spine: Vec<(usize, usize)>,
    spine_pos: usize,
    stream_started: bool,
    stream_finished: bool,
    final_emitted: bool,
    stream_page_count: usize,
    allow_breaks: bool,
    honor_absolute: bool,
}

#[derive(Clone, Copy)]
struct FloatRect {
    side: FloatSide,
    start_pos: f32,
    end_pos: f32,
    x: f32,
    width: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunPurpose {
    Measure,
    Final,
}

#[derive(Clone)]
struct InlineRun {
    text: String,
    node: usize,
    source_start: usize,
    source_end: usize,
    style: ComputedStyle,
}

#[derive(Clone)]
enum InlineAtom {
    Text(InlineRun),
    Combined {
        text: String,
        node: usize,
        source_start: usize,
        source_end: usize,
        style: ComputedStyle,
    },
    Image {
        node: usize,
        resource: Option<usize>,
        width: f32,
        height: f32,
        placeholder: bool,
        style: ComputedStyle,
    },
    /// One base of a ruby element, or all of them.
    Ruby {
        node: usize,
        part: u32,
        source_start: usize,
        source_end: usize,
    },
    Break {
        node: usize,
        offset: usize,
    },
}

fn style_heap(style: &ComputedStyle) -> usize {
    style.lang.capacity() + style.family.capacity()
}

impl InlineAtom {
    fn last_two(&self) -> Before {
        match self {
            Self::Text(run) => last_two(&run.text),
            Self::Combined { text, .. } => last_two(text),
            Self::Image { .. } | Self::Ruby { .. } => [None, Some('\u{fffc}')],
            Self::Break { .. } => [None; 2],
        }
    }

    fn heap(&self) -> usize {
        match self {
            Self::Text(run) => run.text.capacity() + style_heap(&run.style),
            Self::Combined { text, style, .. } => text.capacity() + style_heap(style),
            Self::Image { style, .. } => style_heap(style),
            Self::Break { .. } | Self::Ruby { .. } => 0,
        }
    }
}
impl FlowFrame {
    fn heap(&self) -> usize {
        style_heap(&self.st)
            + self.inline_batch.capacity() * size_of::<InlineAtom>()
            + self
                .inline_batch
                .iter()
                .map(InlineAtom::heap)
                .sum::<usize>()
    }
}

#[derive(Clone)]
struct PlacedGlyphItem {
    provider_break: Option<bool>,
    /// Base direction of the paragraph.
    rtl: bool,
    changed_spelling: bool,
    glyph: Glyph,
    break_ok: bool,
    mandatory_break: bool,
    is_space: bool,
    style_lang: String,
    style_hyphens: HyphensMode,
    image_box: Option<(usize, Option<usize>, f32, f32, bool, u32)>,
}

/// The workspace estimate combines a real item reservation with the existing
/// per-scalar allowance for breaks, bidi and shaping temporaries.
const ANALYSIS_BYTES: usize = 64;
const INLINE_BYTES: usize = size_of::<PlacedGlyphItem>() + ANALYSIS_BYTES;

impl PlacedGlyphItem {
    /// A break of the markup, and neither a source newline nor a hyphen.
    fn markup_break(&self) -> bool {
        self.mandatory_break && self.glyph.codepoint == 0xa && self.glyph.start == self.glyph.end
    }
}

pub(crate) struct FlowBuilder<'a> {
    source: Box<dyn FlowSource + 'a>,
    page_images: Option<std::rc::Rc<PageImages>>,
    definite_checks: fragment::DefiniteChecks,
    font: Option<Arc<FontSet>>,
    images: Arc<Vec<(usize, Bitmap)>>,
    config: LayoutConfig,
    writing_mode: WritingMode,
    margin: f32,
    page_w: f32,
    page_h: f32,
    content_w: f32,
    content_h: f32,
    allow_breaks: bool,
    honor_absolute: bool,
    fixed_page: Option<FixedViewport>,
    containing_block: Option<fixed::ContainingBlock>,
    page: usize,
    /// Block position on the page, including its margin.
    cursor_block: f32,
    /// Padding and borders below the open blocks, which stay free on a page.
    bottom_inset: f32,
    /// Physical block start of a `vertical-rl` page. Local contexts count
    /// from zero to the left.
    origin_x: f32,
    floats: Vec<FloatRect>,
    pending_floats: Vec<floats::PendingFloat>,
    local_resume: Option<orthogonal::Local>,
    beside: Option<floats::BesideTable>,
    /// Text around the next batch which shares its bidi paragraph.
    bidi_around: [String; 2],
    inline_mode: InlineMode,
    held: Option<HeldLine>,
    /// Unfinished floats still have to continue on the current page.
    floats_due: bool,
    root: Option<fragment::Root>,
    /// Content is taller than an empty page of this local context.
    unfit: bool,
    /// A float failed while its preceding line was still provisional.
    unfit_float: bool,
    /// Reject rows taller than a page instead of splitting their cells.
    defer_tall_rows: bool,
    /// This context can wait for the next page if it does not fit here.
    postponable: bool,
    /// Width probes inside a table inherit its containing block's earlier failure.
    inherited_table_overflow: bool,
    /// Inline extent used on this page, and the insets after the current block.
    used_inline: f32,
    inline_end: f32,
    /// Extents of the ready pages and of the last one taken.
    ready_extents: VecDeque<fragment::PageExtent>,
    page_extent: fragment::PageExtent,
    /// First line or table baseline in the flow of this page.
    page_baseline: Option<f32>,
    /// Room of the page which a local context belongs to, or zero.
    page_reference: f32,
    float_depth: usize,
    /// Node, offered widths and intrinsic widths of the last measured float. A
    /// float without room is tried again on every page which looks ahead to it.
    float_widths: Option<(usize, [u32; 2], (f32, f32))>,
    context_depth: usize,
    pages: Vec<Page>,
    lines: Vec<Line>,
    glyphs: Vec<Glyph>,
    boxes: Vec<LayoutBox>,
    blocks: Vec<LayoutBlock>,
    cur_chapter: usize, // 1-based
    chapter_started: bool,
    pending_break_after: bool,
    page_opened: bool,
    last_offset: usize,
    streaming: bool,
    resume: Option<LineContinuation>,
    table_resume: Option<table::TableContinuation>,
    ready_pages: VecDeque<Layout>,
    frames: Vec<FlowFrame>,
    open_blocks: Vec<OpenBlockBox>,
    spine: Vec<(usize, usize)>,
    spine_pos: usize,
    stream_started: bool,
    stream_finished: bool,
    final_emitted: bool,
    stream_page_count: usize,
    raw_lines: Option<Box<RawLines>>,
}

/// Attempts to settle one line between floats of different heights.
const RETRY_LINES: usize = 256;

impl<'a> FlowBuilder<'a> {
    fn new(
        source: Box<dyn FlowSource + 'a>,
        font: Option<Arc<FontSet>>,
        config: LayoutConfig,
        images: Arc<Vec<(usize, Bitmap)>>,
        writing_mode: WritingMode,
    ) -> Self {
        let margin = config.page.margin;
        let page_w = config.page.width;
        let page_h = config.page.height;
        let content_w = (config.page.width - 2.0 * margin).max(1.0);
        let content_h = (config.page.height - 2.0 * margin).max(1.0);
        Self {
            source,
            page_images: None,
            definite_checks: fragment::DefiniteChecks::default(),
            font,
            images,
            config,
            writing_mode,
            margin,
            page_w,
            page_h,
            content_w,
            content_h,
            allow_breaks: true,
            honor_absolute: false,
            fixed_page: None,
            containing_block: None,
            page: 0,
            cursor_block: margin,
            bottom_inset: 0.,
            origin_x: page_w,
            floats: Vec::new(),
            pending_floats: Vec::new(),
            local_resume: None,
            beside: None,
            bidi_around: Default::default(),
            inline_mode: InlineMode::default(),
            held: None,
            floats_due: false,
            root: None,
            unfit: false,
            unfit_float: false,
            defer_tall_rows: false,
            postponable: false,
            inherited_table_overflow: false,
            used_inline: 0.,
            inline_end: 0.,
            ready_extents: VecDeque::new(),
            page_extent: fragment::PageExtent::default(),
            page_baseline: None,
            page_reference: 0.,
            float_depth: 0,
            float_widths: None,
            context_depth: 0,
            pages: vec![Page {
                start: 0,
                end: 0,
                line_start: 0,
                line_count: 0,
                box_start: 0,
                box_count: 0,
            }],
            lines: Vec::new(),
            glyphs: Vec::new(),
            boxes: Vec::new(),
            blocks: Vec::new(),
            cur_chapter: 0,
            chapter_started: false,
            pending_break_after: false,
            page_opened: false,
            last_offset: 0,
            streaming: false,
            resume: None,
            table_resume: None,
            ready_pages: VecDeque::new(),
            frames: Vec::new(),
            open_blocks: Vec::new(),
            spine: Vec::new(),
            spine_pos: 0,
            stream_started: false,
            raw_lines: None,
            stream_finished: false,
            final_emitted: false,
            stream_page_count: 0,
        }
    }

    fn sub_builder(&self, config: LayoutConfig, writing_mode: WritingMode) -> FlowBuilder<'_> {
        let mut sub = FlowBuilder::new(
            Box::new(BorrowedFlowSource(self.source.as_ref())),
            self.font.clone(),
            config,
            Arc::clone(&self.images),
            writing_mode,
        );
        sub.page_images.clone_from(&self.page_images);
        sub.definite_checks.clone_from(&self.definite_checks);
        sub.inherited_table_overflow = self.table_float_overflow();
        sub.context_depth = self.context_depth;
        sub.allow_breaks = false;
        sub.cur_chapter = self.cur_chapter;
        sub.chapter_started = self.chapter_started;
        sub
    }

    pub(crate) fn from_document_stream(
        doc: Arc<Document>,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        validate_config(config)?;
        check_cancelled(control)?;
        if let Some(chapter) = fixed::fixed_chapter(&doc) {
            let fixed = FlowBuilder::for_fixed_page(
                DocumentRef::Owned(doc),
                chapter,
                font,
                config,
                control,
            )?;
            return Ok(fixed);
        }
        let styles = StyleSheet::compute_layout(
            &doc,
            config.page.font_size,
            config.page.line_height,
            config.page.paragraph_spacing,
            config.direction,
            config.document_css,
            config.user_css.as_deref(),
            control,
        )?;
        let effective_font = resolve_effective_font(&doc, font, &styles, config.embedded_fonts)?;
        let images = Arc::new(Vec::new());
        let mut source = DocumentFlowSource::owned(doc, styles);
        let writing_mode = orthogonal::resolve_viewport(&mut source);
        let mut builder = Self::new(
            Box::new(source),
            effective_font,
            config.clone(),
            images,
            writing_mode,
        );
        builder.streaming = true;
        builder.page_images = Some(std::rc::Rc::default());
        Ok(builder)
    }

    /// Resolve model offsets and styles through the same BiDi, shaping,
    /// wrapping and alignment code as the normal document flow. The editing
    /// pager supplies the vertical placement and page boundaries separately.
    pub(crate) fn shape_edit_paragraph(
        source: Box<dyn FlowSource + 'a>,
        font: Option<Arc<FontSet>>,
        config: &LayoutConfig,
        control: Option<&Control<'_>>,
    ) -> Result<(Vec<Line>, Vec<Glyph>)> {
        let style = source.style(0).clone();
        let mut builder = Self::new(
            source,
            font,
            config.clone(),
            Arc::default(),
            WritingMode::HorizontalTb,
        );
        builder.allow_breaks = false;
        let x = builder.margin + style.margin[3];
        let width = (builder.content_w - style.margin[3] - style.margin[1]).max(1.0);
        builder.layout_inline_or_children(0, x, width, &style, control)?;
        check_cancelled(control)?;
        Ok((builder.lines, builder.glyphs))
    }

    /// Stream a bounded source. Without a mode the content decides it.
    pub(crate) fn from_stream_source(
        mut source: Box<dyn FlowSource + 'a>,
        font: Option<Arc<FontSet>>,
        config: LayoutConfig,
        images: Arc<Vec<(usize, Bitmap)>>,
        writing_mode: Option<WritingMode>,
    ) -> Self {
        let writing_mode =
            writing_mode.unwrap_or_else(|| orthogonal::resolve_viewport(source.as_mut()));
        let mut builder = Self::new(source, font, config, images, writing_mode);
        builder.streaming = true;
        if builder.source.image_document().is_some() {
            builder.page_images = Some(std::rc::Rc::default());
        }
        builder
    }

    /// Collect a document, or render a single native viewport for a pager.
    fn run(mut self, control: Option<&Control<'_>>, item_limit: Option<usize>) -> Result<Layout> {
        if let Some(ctrl) = control {
            let total = self.source.text_len() as u64;
            ctrl.poll(exreader_core::error::Stage::Layout, 0, total)?;
        }
        self.streaming = true;
        let mut all: Option<Layout> = None;
        while let Some(page) = self.advance_root_page(control)? {
            if let Some(limit) = item_limit {
                let used = all.as_ref().map_or([0; 4], Layout::item_counts);
                check_document_items(used, page.item_counts(), limit)?;
            }
            if let Some(layout) = &mut all {
                layout.append_page(page);
            } else {
                all = Some(page);
            }
        }
        all.ok_or_else(|| Error::format("No layout content"))
    }

    pub(crate) fn set_stream_hyphenator(&mut self, hyphenator: Option<Arc<Hyphenator>>) {
        self.config.hyphenator = hyphenator;
    }

    pub(crate) fn next_stream_page(
        &mut self,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Layout>> {
        check_cancelled(control)?;
        if self.fixed_page.is_some() {
            return self.next_fixed_page(control);
        }
        let before = self.checkpoint();
        let result = self.advance_root_page(control).and_then(|mut page| {
            if let (Some(layout), Some(assets), Some(doc)) =
                (&mut page, &self.page_images, self.source.image_document())
            {
                layout.images =
                    assets.finish(doc, &layout.boxes, self.config.decode_image.as_ref())?;
            }
            if page.is_none()
                && let Some(assets) = &self.page_images
            {
                assets.clear();
            }
            self.source.check_workspace(self.continuation_bytes(), 0)?;
            Ok(page)
        });
        if result.is_err() {
            if let Some(assets) = &self.page_images {
                assets.take_error();
            }
            self.restore_checkpoint(before);
            let _ = self.source.check_workspace(self.continuation_bytes(), 0);
            self.source.take_error();
        }
        result
    }

    /// All nested fragments of one page share successful width checks. Never
    /// reuse them on a retry, after a configuration change or on another page.
    fn advance_root_page(&mut self, control: Option<&Control<'_>>) -> Result<Option<Layout>> {
        let result = self.advance_page(control);
        self.definite_checks = fragment::DefiniteChecks::default();
        result
    }

    fn advance_page(&mut self, control: Option<&Control<'_>>) -> Result<Option<Layout>> {
        if !self.streaming {
            return Err(Error::argument("Layout is not in streaming mode"));
        }
        loop {
            if let Some(page) = self.ready_pages.pop_front() {
                self.page_extent = self.ready_extents.pop_front().unwrap_or_default();
                self.stream_page_count += 1;
                if let Some(ctrl) = control {
                    let total = self.source.text_len() as u64;
                    let done = page
                        .pages()
                        .last()
                        .map_or(0, |p| p.end)
                        .max(self.last_offset)
                        .min(self.source.text_len()) as u64;
                    ctrl.poll(exreader_core::error::Stage::Layout, done, total)?;
                }
                return Ok(Some(page));
            }
            if !self.stream_started {
                self.stream_started = true;
                self.spine = self.source.spine_chapters();
                if self.spine.is_empty() && self.source.node_count() > 0 {
                    self.spine.push((usize::MAX, 0));
                }
                if self.spine.is_empty() {
                    self.stream_finished = true;
                }
            }
            check_cancelled(control)?;
            if self.stream_finished {
                if !self.final_emitted {
                    self.final_emitted = true;
                    self.last_offset = self.source.text_len();
                    if self.seal_current_page(false) {
                        continue;
                    }
                    if self.stream_page_count == 0 {
                        let page = Page {
                            start: 0,
                            end: 0,
                            line_start: 0,
                            line_count: 0,
                            box_start: 0,
                            box_count: 0,
                        };
                        self.stream_page_count += 1;
                        return Ok(Some(Layout {
                            width: self.page_w,
                            height: self.page_h,
                            writing_mode: self.writing_mode,
                            pages: vec![page],
                            lines: Vec::new(),
                            glyphs: Vec::new(),
                            boxes: Vec::new(),
                            blocks: Vec::new(),
                            page_kinds: vec![PageKind::Body],
                            fixed_viewport: FixedViewport::default(),
                            positioned: None,
                            paints: Vec::new(),
                            images: Arc::clone(&self.images),
                            font: self.font.clone(),
                            source_overlaps: false,
                            toc_entries: Vec::new(),
                            toc_labels: Vec::new(),
                            toc_row_boxes: Vec::new(),
                        }));
                    }
                }
                self.take_source_error()?;
                return Ok(None);
            }
            self.stream_advance(control)?;
            self.take_source_error()?;
            if let Some(page) = self.ready_pages.pop_front() {
                self.check_float_cursors()?;
                self.page_extent = self.ready_extents.pop_front().unwrap_or_default();
                self.stream_page_count += 1;
                if let Some(ctrl) = control {
                    let total = self.source.text_len() as u64;
                    let done = page
                        .pages()
                        .last()
                        .map_or(0, |p| p.end)
                        .min(self.source.text_len()) as u64;
                    ctrl.poll(exreader_core::error::Stage::Layout, done, total)?;
                }
                return Ok(Some(page));
            }
        }
    }

    pub(crate) fn text_memory(&self) -> (usize, usize, usize) {
        let (live, peak, count) = self.source.text_memory();
        let state = self.continuation_bytes();
        (live + state, peak + state, count)
    }

    fn continuation_bytes(&self) -> usize {
        size_of::<Self>()
            + self.definite_checks.bytes()
            + self.raw_lines.as_ref().map_or(0, |lines| lines.bytes())
            + self.spine.capacity() * size_of::<(usize, usize)>()
            + self.frames.capacity() * size_of::<FlowFrame>()
            + self.frames.iter().map(FlowFrame::heap).sum::<usize>()
            + self
                .local_resume
                .as_ref()
                .map_or(0, orthogonal::Local::bytes)
            + self.pending_floats.capacity() * size_of::<floats::PendingFloat>()
            + self
                .pending_floats
                .iter()
                .map(floats::PendingFloat::bytes)
                .sum::<usize>()
            + self.floats.capacity() * size_of::<FloatRect>()
            + self
                .resume
                .as_ref()
                .map_or(0, LineContinuation::memory_size)
            + self
                .table_resume
                .as_ref()
                .map_or(0, table::TableContinuation::memory_size)
            + self
                .ready_pages
                .iter()
                .map(Layout::memory_size)
                .sum::<usize>()
    }

    pub(crate) fn checkpoint(&self) -> FlowCheckpoint {
        FlowCheckpoint {
            packed: None,
            page: self.page,
            cursor_block: self.cursor_block,
            bottom_inset: self.bottom_inset,
            page_reference: self.page_reference,
            floats: self.floats.clone(),
            pending_floats: self.pending_floats.clone(),
            local_resume: self.local_resume.clone(),
            beside: self.beside.clone(),
            held: self.held,
            floats_due: self.floats_due,
            root: self.root,
            used_inline: self.used_inline,
            inline_end: self.inline_end,
            ready_extents: self.ready_extents.clone(),
            page_baseline: self.page_baseline,
            pages: self.pages.clone(),
            lines: self.lines.clone(),
            glyphs: self.glyphs.clone(),
            boxes: self.boxes.clone(),
            blocks: self.blocks.clone(),
            cur_chapter: self.cur_chapter,
            chapter_started: self.chapter_started,
            pending_break_after: self.pending_break_after,
            page_opened: self.page_opened,
            last_offset: self.last_offset,
            streaming: self.streaming,
            resume: self.resume.clone(),
            table_resume: self.table_resume.clone(),
            ready_pages: self.ready_pages.clone(),
            frames: self.frames.clone(),
            open_blocks: self.open_blocks.clone(),
            spine: self.spine.clone(),
            spine_pos: self.spine_pos,
            stream_started: self.stream_started,
            stream_finished: self.stream_finished,
            final_emitted: self.final_emitted,
            stream_page_count: self.stream_page_count,
            allow_breaks: self.allow_breaks,
            honor_absolute: self.honor_absolute,
        }
    }

    #[cfg(test)]
    pub(crate) fn page_images_for_test(&self) -> Option<&PageImages> {
        self.page_images.as_deref()
    }

    pub(crate) fn stream_position(&self) -> usize {
        self.stream_page_count
    }

    pub(crate) fn restore_checkpoint(&mut self, cp: FlowCheckpoint) {
        // The raw line cursor is a forward-only cache, outside the checkpoint.
        self.raw_lines = None;
        if let Some(assets) = &self.page_images {
            assets.clear();
        }
        self.page = cp.page;
        self.cursor_block = cp.cursor_block;
        self.bottom_inset = cp.bottom_inset;
        self.page_reference = cp.page_reference;
        self.floats = cp.floats;
        self.pending_floats = cp.pending_floats;
        self.local_resume = cp.local_resume;
        self.beside = cp.beside;
        self.held = cp.held;
        self.floats_due = cp.floats_due;
        self.root = cp.root;
        self.used_inline = cp.used_inline;
        self.inline_end = cp.inline_end;
        self.ready_extents = cp.ready_extents;
        self.page_baseline = cp.page_baseline;
        self.pages = cp.pages;
        self.lines = cp.lines;
        self.glyphs = cp.glyphs;
        self.boxes = cp.boxes;
        self.blocks = cp.blocks;
        self.cur_chapter = cp.cur_chapter;
        self.chapter_started = cp.chapter_started;
        self.pending_break_after = cp.pending_break_after;
        self.page_opened = cp.page_opened;
        self.last_offset = cp.last_offset;
        self.streaming = cp.streaming;
        self.resume = cp.resume;
        if let (Some(line), Some(packed)) = (&mut self.resume, cp.packed) {
            line.items = Arc::new(packed.decode());
        }
        self.table_resume = cp.table_resume;
        self.ready_pages = cp.ready_pages;
        self.frames = cp.frames;
        self.open_blocks = cp.open_blocks;
        self.spine = cp.spine;
        self.spine_pos = cp.spine_pos;
        self.stream_started = cp.stream_started;
        self.stream_finished = cp.stream_finished;
        self.final_emitted = cp.final_emitted;
        self.stream_page_count = cp.stream_page_count;
        self.allow_breaks = cp.allow_breaks;
        self.honor_absolute = cp.honor_absolute;
    }

    pub(crate) fn checkpoint_memory(cp: &FlowCheckpoint) -> usize {
        std::mem::size_of::<FlowCheckpoint>()
            + cp.resume.as_ref().map_or(0, LineContinuation::memory_size)
            + cp.packed
                .as_deref()
                .map_or(0, replay::PackedLine::memory_size)
            + cp.table_resume
                .as_ref()
                .map_or(0, table::TableContinuation::memory_size)
            + cp.pages.capacity() * std::mem::size_of::<Page>()
            + cp.lines.capacity() * std::mem::size_of::<Line>()
            + cp.glyphs.capacity() * std::mem::size_of::<Glyph>()
            + cp.boxes.capacity() * std::mem::size_of::<LayoutBox>()
            + cp.blocks.capacity() * std::mem::size_of::<LayoutBlock>()
            + cp.frames.capacity() * std::mem::size_of::<FlowFrame>()
            + cp.open_blocks.capacity() * std::mem::size_of::<OpenBlockBox>()
            + cp.local_resume.as_ref().map_or(0, orthogonal::Local::bytes)
            + cp.beside.as_ref().map_or(0, floats::BesideTable::bytes)
            + cp.pending_floats.capacity() * size_of::<floats::PendingFloat>()
            + cp.pending_floats
                .iter()
                .map(floats::PendingFloat::bytes)
                .sum::<usize>()
            + cp.floats.capacity() * std::mem::size_of::<FloatRect>()
            + cp.spine.capacity() * std::mem::size_of::<(usize, usize)>()
            + cp.frames.iter().map(FlowFrame::heap).sum::<usize>()
            + cp.ready_pages
                .iter()
                .map(Layout::memory_size)
                .sum::<usize>()
    }

    fn stream_advance(&mut self, control: Option<&Control<'_>>) -> Result<()> {
        self.resume_due(control)?;
        if self.table_resume.is_some() {
            return self.step_table(control);
        }
        if let Some(job) = self.resume.take() {
            return self.place_lines(job, control);
        }
        if let Some(table) = self.beside.take() {
            self.step_beside(table, control)?;
            return Ok(());
        }
        if self.frames.is_empty() {
            if self.spine_pos < self.spine.len() {
                let (_, root) = self.spine[self.spine_pos];
                if self.spine_pos > 0 && self.allow_breaks {
                    // Floats of the finished chapter end in front of the next one.
                    if !self.pending_floats.is_empty() {
                        return self.advance_floats(control);
                    }
                    if self.has_page_content() {
                        self.advance_floats(control)?;
                    }
                }
                self.cur_chapter += 1;
                self.chapter_started = true;
                self.spine_pos += 1;
                let st = self.source.style(root).clone();
                let width = self.inline_capacity();
                self.frames
                    .push(FlowFrame::new(root, self.margin, width, st));
                return Ok(());
            }
            if !self.pending_floats.is_empty() {
                self.advance_floats(control)?;
                return Ok(());
            }
            self.stream_finished = true;
            return Ok(());
        }
        let idx = self.frames.len() - 1;
        let phase = self.frames[idx].phase;
        match phase {
            FramePhase::Enter => self.stream_frame_enter(idx, control),
            FramePhase::Image => self.stream_frame_image(idx, control),
            FramePhase::Children(_) => self.stream_frame_children(idx, control),
            FramePhase::LongRun {
                node,
                at,
                end,
                rtl,
                full_window,
                raw_window,
            } => self.stream_long_run(idx, (node, at, end), rtl, full_window, raw_window, control),
            FramePhase::Exit => {
                self.stream_frame_exit(idx, control)?;
                Ok(())
            }
        }
    }

    // A long, single-run paragraph does not need to be shaped in full to
    // produce its first page. Keep a bounded look-ahead and reconsider the
    // last (incomplete) line in the next segment.
    fn long_leaf(&self, mut node: usize) -> Option<(usize, usize, usize)> {
        loop {
            let style = self.source.style(node);
            if style.display == CssDisplay::None || style.ruby_root.is_some() {
                return None;
            }
            if self.source.kind(node) == NodeKind::Text {
                let start = self.source.start(node)?;
                let end = self.source.end(node)?;
                // A spelling change can alter the base direction and the
                // break points of earlier words. Keep a dictionary paragraph
                // together when the trial and final buffers fit the 16 MiB
                // inline budget, reserving room for expansion and shaping.
                if self
                    .config
                    .hyphenator
                    .as_ref()
                    .is_some_and(|h| h.native_patterns())
                {
                    let live_cursors = 1 + self.float_depth + self.pending_floats.len();
                    let projected = end
                        .saturating_sub(start)
                        .saturating_mul(2 * (size_of::<PlacedGlyphItem>() + size_of::<Glyph>()))
                        .saturating_mul(live_cursors);
                    if projected <= 16 * 1024 * 1024 {
                        return None;
                    }
                }
                // Each concurrent float owns a line continuation. Avoid
                // retaining a full paragraph for every live cursor.
                let threshold = if self.float_depth == 0 && self.pending_floats.is_empty() {
                    4096
                } else {
                    320
                };
                return (end.saturating_sub(start) > threshold).then_some((node, start, end));
            }
            if self.source.style(node).combine_upright == CombineUpright::All
                || self.source.style(node).display == CssDisplay::ListItem
            {
                return None;
            }
            node = self.source.first_child(node)?;
            if self.source.next_sibling(node).is_some() {
                return None;
            }
        }
    }

    fn stream_long_run(
        &mut self,
        idx: usize,
        (node, at, end): (usize, usize, usize),
        rtl: Option<bool>,
        full_window: bool,
        raw_window: Option<RawWindow>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        self.source.prepare_node(node, control)?;
        let frame = &self.frames[idx];
        let owner = frame.node;
        let x = frame.inner_x;
        let width = frame.inner_w;
        let style = frame.st.clone();
        // Bound checkpoint payloads by the amount of text visible on a
        // page. Small viewports need less look-ahead than desktop pages.
        let lines = (self.block_capacity() / style.leading().max(1.)).ceil();
        let columns = (width / style.font_size.max(1.)).ceil();
        let mut window = if self.float_depth == 0 && self.pending_floats.is_empty() {
            // Reserve room for discretionary insertions and their source
            // maps so adjacent replay points fit the same cache budget.
            let cap = if self.config.hyphenator.is_some() {
                1280
            } else {
                2048
            };
            (((lines + 2.) * columns * 8.) as usize).clamp(384, cap)
        } else {
            (((lines + 2.) * columns * 4.) as usize).clamp(128, 256)
        };
        self.prepare_raw_lines(node, at, control)?;
        let raw = self.raw_lines.as_deref().unwrap();
        let mut text = loop {
            check_cancelled(control)?;
            let limit = raw_window.map_or(at.saturating_add(window).min(end), |raw| raw.end);
            if raw.pending.is_some() {
                // A glued first cluster may grow past the normal look-ahead.
                // Charge the copy before taking it from the saved projection.
                self.source
                    .check_workspace(self.continuation_bytes(), limit - at)?;
            }
            let mut text = self.long_slice(node, at, limit, control);
            self.take_source_error()?;
            if text.is_empty() {
                return Err(Error::format("Missing paragraph continuation"));
            }
            if raw_window.is_some() {
                // Both ends were already selected at complete raw lines.
                break text;
            }
            // In plain ASCII prose the space between two letters guarantees
            // a break within the batch. Shape only up to that word boundary.
            // The unfinished last line will be shaped again in context.
            if raw.ascii_prose
                && !full_window
                && raw.breaks.is_empty()
                && !self.writing_mode.is_vertical()
                && style.direction != Direction::Rtl
                && rtl != Some(true)
                && self.config.hyphenator.is_none()
                && self.float_depth == 0
                && self.pending_floats.is_empty()
                && self.floats.is_empty()
                && let Some(target) = self.source.prose_scratch_target()
                && let Some(cut) = prose_cut(&text, target / INLINE_BYTES)
            {
                // The input string keeps its original, fully charged capacity.
                // Fewer scalars reduce the actual item array allocated below.
                text.truncate(cut);
                self.inline_mode.compact = true;
                break text;
            }
            // A segmented paragraph must never cut through a sequence of
            // graphemes linked by word joiners, NBSP or other Unicode glue.
            // Grow only while the first indivisible unit fills the window.
            let map = text_analyze(&text)?;
            let next = map[1..text.len()]
                .iter()
                .position(|&flags| {
                    flags & BOUNDARY_GRAPHEME != 0 && flags & crate::text::BOUNDARY_GLUE == 0
                })
                .map_or(text.len(), |pos| pos + 1);
            if text[..next]
                .chars()
                .count()
                .saturating_mul(size_of::<Glyph>())
                > 16 * 1024 * 1024
            {
                return Err(Error::limit("Line buffer exceeds 16 MiB"));
            }
            if next < text.len() || limit == end {
                break text;
            }
            window = window.saturating_mul(2);
        };
        // A raw line ends its paragraph. Leave the last one of a window to the
        // next, where all of its beginning is known.
        let limit = at + text.len();
        if raw_window.is_none()
            && (limit < end || raw.pending.as_ref().is_some_and(|input| input.more))
        {
            let past = raw.breaks.partition_point(|part| part.start <= limit);
            if let Some(cut) = raw.breaks[..past].last()
                && cut.start > at
            {
                text.truncate(cut.start - at);
            }
        }
        // Keeping both texts for the scanner can leave too little space to
        // shape a wide page's normal look-ahead. Retry only at a complete
        // raw line. The full allocation checks in layout_inline_atoms still
        // apply to the final batch, even if a single line cannot fit.
        if raw.pending.is_some() {
            let live = self.continuation_bytes();
            let atom =
                size_of::<InlineAtom>() + style_heap(self.source.style(node)) + text.capacity();
            let context = raw_window.unwrap_or_else(|| RawWindow {
                start: at,
                end: at + text.len(),
                scalars: text.chars().count(),
            });
            let first = raw.breaks.partition_point(|part| part.start <= at);
            let cuts = &raw.breaks[first..];
            loop {
                let scratch = atom
                    + text.len()
                    + text.chars().count() * size_of::<PlacedGlyphItem>()
                    + context.scalars * ANALYSIS_BYTES;
                let Err(error) = self.source.check_workspace(live, scratch) else {
                    break;
                };
                let count = cuts.partition_point(|part| part.start < at + text.len());
                if count == 0 || error.status != exreader_core::error::Status::Limit {
                    return Err(error);
                }
                text.truncate(cuts[count / 2].start - at);
            }
            if raw_window.is_some() || at + text.len() < context.end {
                self.inline_mode.raw_window = Some(context);
            }
        }
        let finish = at + text.len();
        self.inline_mode.han = [raw.han; 2];
        let atom = InlineAtom::Text(InlineRun {
            text,
            node,
            source_start: at,
            source_end: finish,
            style: self.source.style(node).clone(),
        });
        self.frames[idx].phase = FramePhase::Exit;
        // The first strong character of a paragraph decides the direction of
        // all of its windows, not only of the one which holds it.
        if let Some(rtl) = rtl
            && style.direction == Direction::Auto
            && raw_window.is_none()
        {
            let start = self.source.start(node).unwrap_or(at);
            let head = (0..4)
                .map(|shift| at.saturating_sub(64 + shift).max(start))
                .map(|from| self.long_slice(node, from, at, control))
                .find(|head| !head.is_empty())
                .unwrap_or_default();
            let mark = if rtl { '\u{200f}' } else { '\u{200e}' };
            self.bidi_around[0] = format!("{mark}{head}");
        }
        let result = self.layout_inline_atoms(
            owner,
            &[atom],
            x,
            width,
            &style,
            Some((node, finish, end)),
            control,
        );
        if finish == end {
            // A page continuation already owns its own slice of the breaks.
            self.raw_lines = None;
        }
        result
    }

    // Resolve on a copy of the cascaded style. Replays and resized
    // layouts must use the current parent box, not the original viewport.
    fn resolve_block_spacing(style: &mut ComputedStyle, basis: f32) {
        // The grid consumes row groups itself. In ordinary flow they only
        // group children and transmit inherited styles, with no outer box.
        if matches!(
            style.display,
            CssDisplay::TableRowGroup | CssDisplay::TableHeaderGroup
        ) {
            style.margin = [0.; 4];
            style.padding = [0.; 4];
            style.borders = [BorderSide::default(); 4];
            style.background = 0;
            style.width = CssLength::Auto;
            style.height = CssLength::Auto;
            style.page_break_before = false;
            style.page_break_after = false;
            return;
        }
        for side in 0..4 {
            let percentage = style.margin_pct[side];
            if percentage != 0. {
                style.margin[side] = share(percentage, basis);
            }
            // Floating boxes resolve percentage padding only after intrinsic
            // sizing. Its unresolved value is needed for the intrinsic inset.
            if style.float_side == FloatSide::None
                && let Some(percent) = style.padding_pct[side]
            {
                style.padding[side] = share(percent, basis);
            }
        }
    }

    fn break_before_block(&self, style: &ComputedStyle) -> bool {
        self.allow_breaks
            && (self.pending_break_after
                || (style.page_break_before && self.cursor_block > self.margin))
    }

    fn can_break_page(&self) -> bool {
        self.allow_breaks && self.has_page_content()
    }

    // The first block, line, image or row placed on a page gives the page
    // its source start, even if padding or an empty child precedes the text.
    fn open_page_at(&mut self, node: usize) {
        if let Some(start) = self.source.start(node) {
            self.open_page(start);
        }
    }

    fn open_page(&mut self, start: usize) {
        if self.page_opened {
            return;
        }
        let at = self.current_page_index();
        let page = &mut self.pages[at];
        page.start = start;
        page.end = page.end.max(start);
        self.page_opened = true;
    }

    /// Open the page for a floating picture. It precedes the text of the
    /// paragraph which has requested the page.
    fn open_page_for_float(&mut self, node: usize) {
        if !self.has_page_content() {
            self.page_opened = false;
        }
        self.open_page_at(node);
    }

    fn start_chapter(&mut self) {
        if !self.chapter_started {
            self.cur_chapter += 1;
            self.chapter_started = true;
        }
    }

    fn title_node(&self, node: usize) -> bool {
        title_element(
            self.source.kind(node),
            self.source.attr(node, "role").as_deref(),
            self.source.attr(node, "class").as_deref(),
        )
    }

    // The outermost title containing `node`. Its descendants, including
    // nested headings, belong to the same chapter opening.
    fn title_root(&self, node: usize) -> Option<usize> {
        std::iter::successors(Some(node), |&at| self.source.parent(at))
            .filter(|&at| self.title_node(at))
            .last()
    }

    // Floats, absolute boxes and local writing modes lay out their title in
    // a separate flow. Images and table parts are not entered as blocks.
    fn opens_title(&self, node: usize, style: &ComputedStyle) -> bool {
        self.title_node(node)
            && style.display != CssDisplay::None
            && style.float_side == FloatSide::None
            && !(self.honor_absolute && style.position == PositionMode::Absolute)
            && !matches!(
                self.source.kind(node),
                NodeKind::Image | NodeKind::Row | NodeKind::Cell
            )
            && !self.local_mode(node, style)
            && self.title_root(node) == Some(node)
    }

    fn block_start_side(&self) -> usize {
        match self.writing_mode {
            WritingMode::VerticalRl => 1,
            WritingMode::VerticalLr => 3,
            WritingMode::HorizontalTb => 0,
        }
    }

    fn stream_frame_enter(&mut self, idx: usize, control: Option<&Control<'_>>) -> Result<()> {
        check_cancelled(control)?;
        let node_idx = self.frames[idx].node;
        self.source.prepare_node(node_idx, control)?;
        let avail_x = self.frames[idx].avail_x;
        let avail_w = self.frames[idx].avail_w;
        let mut st = self.frames[idx].st.clone();
        Self::resolve_block_spacing(&mut st, avail_w);
        if st.display == CssDisplay::None {
            self.frames.pop();
            return Ok(());
        }
        if self.honor_absolute && st.position == PositionMode::Absolute {
            self.layout_absolute(node_idx, avail_x, st, control)?;
            self.frames.pop();
            return Ok(());
        }
        if st.float_side != FloatSide::None {
            // Floats ignore their own page breaks. They wait for a break
            // requested by a preceding block and for floats they clear.
            if (self.pending_break_after && self.allow_breaks) || self.wait_for_float(st.clear_side)
            {
                self.advance_floats(control)?;
                return Ok(());
            }
            if let Some(parent) = idx.checked_sub(1)
                && !self.frames[parent].batch_held
                && !self.frames[parent].inline_batch.is_empty()
            {
                self.hold_batch(parent, control)?;
                if self.resume.is_some() {
                    return Ok(());
                }
            }
            let raw = self.source.style(node_idx).clone();
            if self.layout_float(node_idx, avail_x, avail_w, &raw, control)? {
                self.frames.pop();
            }
            return Ok(());
        }
        if self.local_mode(node_idx, &st) {
            if self.local_resume.is_none() && self.break_before_block(&st) {
                return self.break_above_frame(idx, control);
            }
            if self.local_block(idx, control)? {
                self.frames.pop();
            }
            return Ok(());
        }
        let title = !self.frames[idx].title_seen && self.opens_title(node_idx, &st);
        if title {
            self.start_chapter();
        }
        // Suspend before the blocked frame instead of materializing an
        // entire intervening run of float-only pages in a single checkpoint.
        if self.wait_for_float(st.clear_side) {
            self.advance_floats(control)?;
            return Ok(());
        }
        let title = title && self.can_break_page();
        self.clear_floats(st.clear_side);
        self.frames[idx].title_seen = true;
        if self.break_before_block(&st) || title {
            self.break_above_frame(idx, control)?;
            return Ok(());
        }
        if st.clear_side != ClearSide::None && self.source.kind(node_idx) == NodeKind::Break {
            self.frames.pop();
            return Ok(());
        }
        let kind = self.source.kind(node_idx);
        // Table markup may be restyled as an ordinary block. Its rows and
        // cells then participate in normal flow, without column allocation.
        let decorated = has_box_decoration(&st);
        if st.display == CssDisplay::Table {
            if !self.floats.is_empty() && self.root.is_none_or(|_| idx > 0) {
                let raw = self.source.style(node_idx).clone();
                self.frames.pop();
                let table = self.beside_table(node_idx, avail_x, avail_w, &raw, control)?;
                self.step_beside(table, control)?;
                return Ok(());
            }
            if st.border_collapse == BorderCollapse::Collapse {
                // The grid paints the outer border as well.
                st.padding = [0.; 4];
                st.borders = [BorderSide::default(); 4];
            }
        }
        if kind == NodeKind::Image {
            return self.enter_block_image(idx, &st, control);
        }
        let vertical = self.writing_mode.is_vertical();
        let sides = floats::logical_sides(self.writing_mode);
        let [mut mt, mr, mut mb, _] = sides.map(|i| st.margin[i].max(0.));
        // A paragraph without content does not separate its neighbours.
        if kind == NodeKind::Paragraph
            && !decorated
            && self.prose_gap(node_idx).is_some()
            && self.vacant(node_idx)
        {
            (mt, mb) = (0., 0.);
        }
        let [pad_blk_start, _, pad_blk_end, _] =
            sides.map(|i| st.padding[i].max(0.) + border_width(st.borders[i]));
        let block = if vertical { st.width } else { st.height };
        let basis = self.block_capacity();
        let min_block_size = self.reflow_block_extent(block, basis, pad_blk_start + pad_blk_end);
        let InlineBox {
            start: box_inline_start,
            size: box_inline_size,
            inner: inner_x,
            content: inner_w,
        } = self.inline_box(&st, avail_x, avail_w)?;
        if mt > 0.0 {
            self.cursor_block += mt;
        }
        // Padding taller than the rest of a page moves with its content. On a
        // page of its own it may continue on the next one.
        if self.postponable && pad_blk_start + pad_blk_end > self.flow_room() + 0.01 {
            self.unfit = true;
            return Err(fragment::too_small());
        }
        if self.block_needs_break(min_block_size, pad_blk_start + pad_blk_end) {
            self.break_above_frame(idx, control)?;
            return Ok(());
        }
        self.open_page_at(node_idx);
        let start_page = self.page;
        let start_pos = self.cursor_block;
        if decorated {
            self.open_blocks.push(OpenBlockBox {
                node: node_idx,
                inline_start: box_inline_start,
                inline_size: box_inline_size,
                start_pos,
                parent_inset: self.bottom_inset,
                box_insert_at: self.boxes.len(),
                st: st.clone(),
            });
        }
        if self.allow_breaks {
            self.bottom_inset += pad_blk_end;
        }
        self.cursor_block += pad_blk_start;
        let inline_end = mr + st.padding[sides[1]].max(0.) + border_width(st.borders[sides[1]]);
        let sized = decorated || declares_inline(&st, vertical);
        let min_inline = if sized {
            box_inline_start + box_inline_size + mr + self.inline_end
        } else {
            0.
        };
        self.used_inline = self.used_inline.max(min_inline);
        self.inline_end += inline_end;
        let frame = &mut self.frames[idx];
        frame.start_page = start_page;
        frame.start_pos = start_pos;
        frame.min_block_size = min_block_size;
        frame.pad_b = pad_blk_end;
        frame.mb = mb;
        frame.inline_end = inline_end;
        frame.min_inline = min_inline;
        frame.has_open_box = decorated;
        frame.inner_x = inner_x;
        frame.inner_w = inner_w;
        if st.display == CssDisplay::Table {
            frame.phase = FramePhase::Exit;
            let used = self.open_table(node_idx, inner_x, inner_w, &st, control)?;
            if let (Some((x, width)), true) = (used, decorated)
                && let Some(ob) = self.open_blocks.last_mut()
            {
                ob.inline_start += x - inner_x;
                ob.inline_size -= inner_w - width;
            }
        } else if self.node_has_block_children(node_idx) {
            let child = self.source.first_child(node_idx);
            let frame = &mut self.frames[idx];
            frame.inline_batch.clear();
            frame.phase = FramePhase::Children(child);
        } else if let Some((node, at, end)) = self.long_leaf(node_idx) {
            self.frames[idx].phase = FramePhase::LongRun {
                node,
                at,
                end,
                rtl: None,
                full_window: false,
                raw_window: None,
            };
        } else {
            self.frames[idx].phase = FramePhase::Exit;
            self.layout_inline_or_children(node_idx, inner_x, inner_w, &st, control)?;
        }
        Ok(())
    }

    /// Move a block which has not started to the next page. It is entered
    /// again on the next request, without decoding the next page's images or
    /// charging its layout work to the current page.
    fn break_above_frame(&mut self, idx: usize, control: Option<&Control<'_>>) -> Result<()> {
        // The start margin belongs to the previous page. Keep the block's
        // padding and border on the new page.
        let side = self.block_start_side();
        let st = &mut self.frames[idx].st;
        st.margin[side] = 0.;
        st.margin_pct[side] = 0.;
        st.page_break_before = false;
        self.advance_floats(control)
    }

    fn stream_frame_children(&mut self, idx: usize, control: Option<&Control<'_>>) -> Result<()> {
        check_cancelled(control)?;
        let node_idx = self.frames[idx].node;
        let inner_x = self.frames[idx].inner_x;
        let inner_w = self.frames[idx].inner_w;
        let next_child = match self.frames[idx].phase {
            FramePhase::Children(child) => child,
            _ => None,
        };
        if let Some(c) = next_child {
            self.source.prepare_node(c, control)?;
            if self.contains_flow_blocks(c) {
                self.frames[idx].phase = FramePhase::Children(self.source.first_child(c));
                return Ok(());
            }
            let following = self.next_in_flow(node_idx, c);
            self.frames[idx].phase = FramePhase::Children(following);
            let cst = self.source.style(c).clone();
            if cst.display == CssDisplay::None {
                return Ok(());
            }
            if self.is_flow_block(c, &cst) {
                if cst.float_side == FloatSide::None {
                    self.flush_batch(idx, false, control)?;
                } else if !self.frames[idx].inline_batch.is_empty() {
                    self.frames[idx].batch_han[1] = self.han_behind(node_idx, following);
                }
                self.frames.push(FlowFrame::new(c, inner_x, inner_w, cst));
            } else if self.frames[idx].inline_batch.is_empty()
                && following.is_none()
                && let Some((node, at, end)) = self.long_leaf(c)
            {
                // A preceding float is out of flow. Its following text can
                // still be shaped incrementally without a paragraph-sized checkpoint.
                self.frames[idx].phase = FramePhase::LongRun {
                    node,
                    at,
                    end,
                    rtl: None,
                    full_window: false,
                    raw_window: None,
                };
            } else {
                let mut batch = std::mem::take(&mut self.frames[idx].inline_batch);
                self.collect_inline_atoms(c, &mut batch, control)?;
                self.frames[idx].inline_batch = batch;
            }
            return Ok(());
        }
        self.flush_batch(idx, false, control)?;
        self.frames[idx].phase = FramePhase::Exit;
        Ok(())
    }

    /// Fit the inline batch against the floats on this page, leaving
    /// its unfinished line for the float to anchor to. A page break
    /// before the float can change the available room on a retry.
    fn hold_batch(&mut self, idx: usize, control: Option<&Control<'_>>) -> Result<()> {
        let node = self.frames[idx].node;
        self.bidi_around = self.text_around(node, &self.frames[idx].inline_batch);
        let frame = &mut self.frames[idx];
        frame.batch_held = true;
        self.inline_mode = InlineMode {
            first_line: frame.batch_first,
            before: frame.batch_before,
            hold: true,
            soft: true,
            compact: false,
            raw_window: None,
            han: frame.batch_han,
        };
        let (x, width) = (frame.inner_x, frame.inner_w);
        let atoms = frame.inline_batch.clone();
        let st = frame.st.clone();
        self.layout_inline_atoms(node, &atoms, x, width, &st, None, control)
    }

    /// Place the collected inline content of a block. `soft` breaks its last
    /// line although the paragraph continues behind a float.
    fn flush_batch(&mut self, idx: usize, soft: bool, control: Option<&Control<'_>>) -> Result<()> {
        let atoms = std::mem::take(&mut self.frames[idx].inline_batch);
        let last = if soft {
            self.open_text(&atoms)
        } else {
            [None; 2]
        };
        let frame = &mut self.frames[idx];
        let first_line = std::mem::replace(&mut frame.batch_first, !soft);
        let before = std::mem::replace(&mut frame.batch_before, last);
        let han = frame.batch_han;
        frame.batch_han = [soft && cjk::ends_in_han(&atoms, han[0]), false];
        if atoms.is_empty() {
            return Ok(());
        }
        let (node, x, width) = (frame.node, frame.inner_x, frame.inner_w);
        let st = frame.st.clone();
        self.inline_mode = InlineMode {
            first_line,
            before,
            hold: false,
            soft,
            compact: false,
            raw_window: None,
            han,
        };
        if !first_line || soft {
            self.bidi_around = self.text_around(node, &atoms);
        }
        self.layout_inline_atoms(node, &atoms, x, width, &st, None, control)?;
        // A displayed hyphen can force an earlier break. Keep the source
        // until the float retries placement with the remaining held text.
        if soft && (self.held.is_some() || self.resume.is_some()) {
            let frame = &mut self.frames[idx];
            frame.inline_batch = atoms;
            frame.batch_before = before;
            frame.batch_han = han;
            frame.batch_held = true;
        }
        Ok(())
    }

    /// End of the text which continues a paragraph. A raw title or ornament
    /// finishes its own.
    fn open_text(&self, atoms: &[InlineAtom]) -> Before {
        let Some(last) = atoms.last() else {
            return [None; 2];
        };
        let breaks = self.raw_breaks(std::slice::from_ref(last));
        if breaks.last().is_some_and(|part| part.resumes) {
            return [None; 2];
        }
        last.last_two()
    }

    /// Keep only the held line of the batch in front of a float. Returns the
    /// extent it needs beside the float, or zero without such a line.
    fn settle_batch(&mut self) -> f32 {
        let Some(idx) = self.frames.len().checked_sub(2) else {
            return 0.;
        };
        if std::mem::take(&mut self.frames[idx].batch_held) {
            let held = self.held.take();
            let mut atoms = std::mem::take(&mut self.frames[idx].inline_batch);
            let mut before = self.frames[idx].batch_before;
            // Breaks in front of all text do not open the paragraph.
            let blank = atoms
                .iter()
                .all(|atom| matches!(atom, InlineAtom::Break { .. }));
            let first = blank && self.frames[idx].batch_first;
            let mut removed: Vec<InlineAtom>;
            if let Some(line) = held {
                let start = |node: usize| self.source.start(node).unwrap_or(line.start);
                let kept = atoms
                    .iter()
                    .position(|atom| match atom {
                        InlineAtom::Text(run) => run.source_end > line.start,
                        InlineAtom::Combined { source_end, .. }
                        | InlineAtom::Ruby { source_end, .. } => *source_end > line.start,
                        InlineAtom::Image { node, .. } => start(*node) >= line.start,
                        InlineAtom::Break { offset, .. } => *offset >= line.start,
                    })
                    .unwrap_or(atoms.len());
                removed = atoms.drain(..kept).collect();
                if let Some(atom) = removed.last() {
                    before = atom.last_two();
                }
                if let Some(InlineAtom::Text(run)) = atoms.first_mut()
                    && let Some((head, rest)) = line
                        .start
                        .checked_sub(run.source_start)
                        .and_then(|at| run.text.split_at_checked(at))
                {
                    let [first, last] = last_two(head);
                    before = match last {
                        Some(_) => [first.or(before[1]), last],
                        None => before,
                    };
                    let (head, rest) = (head.to_owned(), rest.to_owned());
                    let mut start = run.clone();
                    start.text = head;
                    removed.push(InlineAtom::Text(start));
                    run.text = rest;
                    run.source_start = line.start.max(run.source_start);
                }
            } else {
                before = self.open_text(&atoms);
                removed = std::mem::take(&mut atoms);
            }
            let frame = &mut self.frames[idx];
            frame.batch_han[0] = cjk::ends_in_han(&removed, frame.batch_han[0]);
            frame.inline_batch = atoms;
            frame.batch_before = before;
            frame.batch_first = held.map_or(first, |line| line.first_line);
            return held.map_or(0., |line| line.width + line.indent);
        }
        0.
    }

    /// Whether the inline text of a paragraph from `node` on contains Han.
    fn han_behind(&self, root: usize, mut node: Option<usize>) -> bool {
        while let Some(at) = node {
            let style = self.source.style(at);
            node = self.next_in_flow(root, at);
            if style.display == CssDisplay::None || style.float_side != FloatSide::None {
                continue;
            }
            match self.source.kind(at) {
                NodeKind::Text => {
                    let range = self.source.start(at).zip(self.source.end(at));
                    let text = range.map(|(start, end)| {
                        self.source.text_slice_controlled(at, start, end, None)
                    });
                    if text.is_some_and(|text| cjk::has_han(&text)) {
                        return true;
                    }
                }
                NodeKind::Break | NodeKind::Image => return false,
                _ if self.is_flow_block(at, style) => return false,
                _ if self
                    .source
                    .name(at)
                    .is_some_and(|name| local_name(&name) == "ruby") => {}
                _ => node = self.source.first_child(at).or(node),
            }
        }
        false
    }

    /// Text of the bidi paragraph in front of the atoms and behind them, if
    /// floats separate it. Floats have a paragraph of their own.
    fn text_around(&self, root: usize, atoms: &[InlineAtom]) -> [String; 2] {
        let range = |atom: &InlineAtom| match atom {
            InlineAtom::Text(run) => (run.source_start, run.source_end),
            InlineAtom::Combined {
                source_start,
                source_end,
                ..
            }
            | InlineAtom::Ruby {
                source_start,
                source_end,
                ..
            } => (*source_start, *source_end),
            InlineAtom::Image { node, .. } => {
                let start = self.source.start(*node).unwrap_or(self.last_offset);
                (start, start)
            }
            InlineAtom::Break { offset, .. } => (*offset, *offset),
        };
        let (Some(first), Some(last)) = (atoms.first().map(range), atoms.last().map(range)) else {
            return Default::default();
        };
        let (from, to) = (first.0, last.1);
        let [mut before, mut after] = [String::new(), String::new()];
        let mut next = self.source.first_child(root);
        while let Some(at) = next {
            let style = self.source.style(at);
            next = self.next_in_flow(root, at);
            if style.display == CssDisplay::None || style.float_side != FloatSide::None {
                continue;
            }
            let start = self.source.start(at).unwrap_or(0);
            let end = self.source.end(at).unwrap_or(start);
            let ruby = (self.source.name(at)).is_some_and(|name| local_name(&name) == "ruby");
            let ends = match self.source.kind(at) {
                NodeKind::Text => {
                    let slice = |from, to| self.source.text_slice_controlled(at, from, to, None);
                    if start < from {
                        before.push_str(&slice(start, end.min(from)));
                    }
                    if end > to {
                        after.push_str(&slice(start.max(to), end));
                    }
                    false
                }
                NodeKind::Break => true,
                kind if kind == NodeKind::Image || ruby => {
                    if start < from {
                        &mut before
                    } else {
                        &mut after
                    }
                    .push('\u{fffc}');
                    false
                }
                _ if self.is_flow_block(at, style) => true,
                _ => {
                    next = self.source.first_child(at).or(next);
                    false
                }
            };
            if ends && start >= to {
                break;
            }
            if ends && end <= from {
                before.clear();
            }
        }
        [before, after]
    }

    fn stream_frame_exit(&mut self, idx: usize, control: Option<&Control<'_>>) -> Result<()> {
        if idx == 0 && !self.close_root(control)? {
            return Ok(());
        }
        if self.allow_breaks {
            // Margins at the end of a page do not displace the block's frame.
            self.cursor_block = self.cursor_block.min(self.flow_bottom());
        }
        let frame = self.frames.pop().expect("frame exists");
        self.inline_end -= frame.inline_end;
        if self.allow_breaks {
            self.bottom_inset -= frame.pad_b;
        }
        self.cursor_block += frame.pad_b;
        if self.page == frame.start_page && frame.min_block_size > 0.0 {
            self.cursor_block = self
                .cursor_block
                .max(frame.start_pos + frame.min_block_size);
        }
        let mut break_after = frame.st.page_break_after;
        if frame.has_open_box
            && let Some(ob) = self.open_blocks.pop()
        {
            break_after |= ob.st.page_break_after;
            self.finalize_open_block(&ob, true);
        }
        if frame.mb > 0.0 {
            self.cursor_block += frame.mb;
        }
        if break_after && self.allow_breaks {
            self.request_block_break();
        }
        Ok(())
    }

    // A break after the last child occurs after closing the containing
    // block's padding and border, without creating an empty tail fragment.
    fn request_block_break(&mut self) {
        // A break-after is consumed by the next visible block or run, after
        // its start margin. It survives empty parents, coalesces with
        // break-before, and has no effect at the end of the spine.
        self.pending_break_after = true;
    }

    fn reflow_block_extent(&self, declared: CssLength, basis: f32, insets: f32) -> f32 {
        // Reflowed blocks grow with their contents. This includes empty
        // blocks and runs of markup breaks, which have no line box.
        // Fixed positioning still uses declared heights.
        match declared {
            _ if !self.honor_absolute => 0.,
            CssLength::Px(v) if v > 0. => v + insets,
            CssLength::Percent(p) if p > 0. => share(p, basis) + insets,
            _ => 0.,
        }
    }

    fn block_needs_break(&self, min_size: f32, insets: f32) -> bool {
        if !self.allow_breaks {
            return false;
        }
        // Check after advancing each top margin, including empty blocks.
        // If that step overflowed, resume on a new page with the block's
        // padding and bottom margin still to come.
        let required = min_size.max(insets);
        self.cursor_block + required > self.flow_bottom() && self.cursor_block > self.margin
    }

    fn finalize_open_block(&mut self, ob: &OpenBlockBox, is_last: bool) {
        let end_pos = if is_last {
            self.cursor_block
        } else {
            self.block_extent() - self.margin - ob.parent_inset
        };
        // An empty block still owns a decoration of no height.
        let block = (end_pos - ob.start_pos).max(0.);
        let at = [ob.inline_start, ob.start_pos];
        let size = [ob.inline_size, block];
        let [x, y, width, height] = self.physical(at, size);
        // Sealing restricts the range to the text of the finished page.
        let s_off = self.source.start(ob.node).unwrap_or(self.last_offset);
        let e_off = self.source.end(ob.node).unwrap_or(s_off);
        let cell = ob.st.display == CssDisplay::TableCell;
        let shared =
            ob.st.display == CssDisplay::Table && ob.st.border_collapse == BorderCollapse::Collapse;
        let uniform = self.uniform_border(ob.node);
        let insert_at = ob.box_insert_at.min(self.boxes.len());
        self.insert_box(
            insert_at,
            LayoutBox {
                kind: if cell { BoxKind::Cell } else { BoxKind::Block },
                node: ob.node,
                page: self.page,
                resource: usize::MAX,
                start: s_off,
                end: e_off,
                x,
                y,
                width,
                height,
                border_width: uniform.filter(|_| !shared).map_or(0., border_width),
                background: ob.st.background,
                border_color: 0,
                flags: 0,
            },
        );
        // The rows of a table paint the borders of their cells.
        if uniform.is_none() && !cell && !shared {
            self.flow_borders(ob.node, ob.st.borders, at, size);
        }
    }

    fn insert_box(&mut self, at: usize, mut b: LayoutBox) {
        self.set_box_metadata(&mut b);
        let idx = self.current_page_index();
        let p = &mut self.pages[idx];
        if b.kind == BoxKind::Image {
            p.end = p.end.max(b.end);
        }
        p.box_count += 1;
        self.boxes.insert(at, b);
        for ob in &mut self.open_blocks {
            // Ancestors sharing the insertion point must paint behind
            // their first child, whose box was finalized first.
            if ob.box_insert_at > at {
                ob.box_insert_at += 1;
            }
        }
    }

    fn inline_capacity(&self) -> f32 {
        if self.writing_mode.is_vertical() {
            self.content_h
        } else {
            self.content_w
        }
    }

    /// Both constraints follow the inline axis during measurement and placement.
    fn inline_lengths(&self, style: &ComputedStyle) -> (CssLength, CssLength) {
        if self.writing_mode.is_vertical() {
            (style.height, style.max_height)
        } else {
            (style.width, style.max_width)
        }
    }

    /// The declared and maximum widths size the content. An automatic start
    /// margin takes the remaining room, or shares it with the end margin.
    fn inline_box(&self, style: &ComputedStyle, x: f32, width: f32) -> Result<InlineBox> {
        let [_, end, _, start] = floats::logical_sides(self.writing_mode);
        let [left, right] = [start, end].map(|i| style.margin[i].max(0.));
        let [before, after] =
            [start, end].map(|i| style.padding[i].max(0.) + border_width(style.borders[i]));
        let used = |length| match length {
            CssLength::Px(px) => px,
            CssLength::Percent(p) => share(p, width),
            CssLength::Auto => f32::INFINITY,
        };
        let (declared, limit) = self.inline_lengths(style);
        let content = (width - left - right - before - after)
            .min(used(declared))
            .min(used(limit));
        let content = self.content_measure(content)?;
        let size = content + before + after;
        let mut outer = x + left;
        if style.margin_auto[start] {
            let room = (width - size - right).max(0.);
            outer += room / if style.margin_auto[end] { 2. } else { 1. };
        }
        Ok(InlineBox {
            start: outer,
            size,
            inner: outer + before,
            content,
        })
    }

    /// A native split stops at the oversized float. We can still complete
    /// the layout, but if a cell in this block proves too narrow the first
    /// failure takes precedence. A table at the root owns its own scope.
    fn table_float_overflow(&self) -> bool {
        self.inherited_table_overflow
            || self.frames.split_last().is_some_and(|(frame, parents)| {
                frame.st.display == CssDisplay::Table
                    && parents.last().unwrap_or(frame).deferred_table_float
            })
    }

    // Validate after resolving the block's inline margins, padding,
    // borders and preferred width. Clamping a collapsed measure to a
    // pixel would paginate an entire book one glyph per line.
    fn content_measure(&self, value: f32) -> Result<f32> {
        if value.is_finite() && value >= 1.0 {
            Ok(value)
        } else if self.table_float_overflow() {
            Err(floats::oversized_content())
        } else {
            Err(Error::argument("CSS leaves no content width"))
        }
    }

    fn block_capacity(&self) -> f32 {
        if self.writing_mode.is_vertical() {
            self.content_w
        } else {
            self.content_h
        }
    }

    fn line_metrics(&self, font: &FontSet, face: usize, size: f32) -> Result<(f32, f32)> {
        // Fixed pages are scaled after placement and keep their fractions.
        if self.honor_absolute {
            let m = font.metrics(face)?;
            return Ok((m.ascent_em * size, m.descent_em.abs() * size));
        }
        font.line_metrics(face, size)
    }

    /// Line height, ascent and descent of one inline item.
    fn item_height(&self, glyph: &Glyph) -> (f32, f32, f32) {
        if glyph.flags & ruby::GLYPH_RUBY != 0 {
            return (glyph.line_height, glyph.offset_x, glyph.offset_y);
        }
        let (ascent, descent) = self
            .font
            .as_ref()
            .and_then(|f| self.line_metrics(f, glyph.font_index, glyph.size).ok())
            .unwrap_or((glyph.size * 0.8, glyph.size * 0.2));
        (glyph.line_height.max(ascent + descent), ascent, descent)
    }

    /// Line height, ascent and descent of a line with the hyphen it shows.
    fn line_extent(
        &self,
        items: &[PlacedGlyphItem],
        line: std::ops::Range<usize>,
        wrapped: bool,
        control: Option<&Control<'_>>,
    ) -> Result<[f32; 3]> {
        let hyphen = self.shown_hyphen(items, line.clone(), wrapped, control)?;
        let [mut height, mut above, mut below] = [0_f32; 3];
        for it in items[line].iter().chain(&hyphen) {
            if it.markup_break() {
                continue;
            }
            let (_, ascent, descent) = self.item_height(&it.glyph);
            height = height.max(it.glyph.line_height);
            above = above.max(ascent);
            below = below.max(descent);
        }
        Ok([height.max(above + below), above, below])
    }

    fn has_page_content(&self) -> bool {
        let p = &self.pages[self.current_page_index()];
        p.line_count > 0 || p.box_count > 0
    }

    fn current_page_index(&self) -> usize {
        if self.streaming { 0 } else { self.page }
    }

    fn new_page(&mut self) {
        if !self.open_blocks.is_empty() {
            let snapshot = self.open_blocks.clone();
            for ob in snapshot.iter().rev() {
                self.finalize_open_block(ob, false);
            }
        }
        // A long float or table cell can continue after adjacent text from
        // much later in the document. Only progress uses the furthest offset.
        // Carry the previous end as a provisional start, but accumulate each
        // page's end from its own lines, images and structural fragments.
        let (prev_start, prev_end) = self.pages.last_mut().map_or((0, 0), |cur| {
            cur.end = cur.end.max(cur.start);
            (cur.start, cur.end)
        });
        // A float can fill a page with its declared extent alone. Its next
        // fragment opens at the source cursor, which has read no more text.
        if prev_end > prev_start || self.root.is_none_or(|root| !root.floating) {
            self.last_offset = self.last_offset.max(prev_end);
        }
        let forced = std::mem::take(&mut self.pending_break_after);
        let sealed = self.streaming.then(|| self.seal_current_page(forced));
        self.page_opened = false;
        self.page_baseline = None;
        self.used_inline = self
            .frames
            .iter()
            .fold(0., |used: f32, frame| used.max(frame.min_inline));
        if sealed.is_some() {
            self.page += 1;
            self.cursor_block = self.margin;
            self.floats.clear();
            self.pages.clear();
            self.pages.push(Page {
                start: prev_end,
                end: 0,
                line_start: 0,
                line_count: 0,
                box_start: 0,
                box_count: 0,
            });
            for ob in &mut self.open_blocks {
                ob.start_pos = self.margin;
                ob.box_insert_at = 0;
            }
            return;
        }
        self.page += 1;
        self.cursor_block = self.margin;
        self.floats.clear();
        let next_box_start = self.boxes.len();
        self.pages.push(Page {
            start: prev_end,
            end: 0,
            line_start: self.lines.len(),
            line_count: 0,
            box_start: next_box_start,
            box_count: 0,
        });
        for ob in &mut self.open_blocks {
            ob.start_pos = self.margin;
            ob.box_insert_at = next_box_start;
        }
    }

    fn set_box_metadata(&self, b: &mut LayoutBox) {
        if b.kind != BoxKind::Image {
            b.resource = usize::MAX;
        }
        if b.flags & (BOX_BORDER | BOX_IMAGE_PLACEHOLDER) != 0 || b.border_color != 0 {
            return;
        }
        // The top color stays even for a frame without any width.
        if let Some(top) = self.uniform_border(b.node) {
            b.border_color = top.color;
            b.flags |= border_style_flags(top.style);
        }
    }

    /// The common border of all four sides, which one box can represent.
    /// With four "none" styles the widths and colors need not agree.
    fn uniform_border(&self, node: usize) -> Option<BorderSide> {
        let st = self.source.style(node);
        let top = st.borders[0];
        let uniform = if top.style == BorderStyle::None {
            st.borders.iter().all(|s| s.style == BorderStyle::None)
        } else {
            st.borders.iter().all(|side| *side == top)
        };
        uniform.then_some(top)
    }

    fn push_box(&mut self, mut b: LayoutBox) {
        // Transparent edges occupy space, but emit no separate paint strip.
        if b.flags & BOX_BORDER != 0 && (b.background | b.border_color).trailing_zeros() >= 8 {
            return;
        }
        self.set_box_metadata(&mut b);
        let idx = self.current_page_index();
        let p = &mut self.pages[idx];
        if b.kind == BoxKind::Image {
            p.end = p.end.max(b.end);
        }
        p.box_count += 1;
        self.boxes.push(b);
    }

    fn seal_current_page(&mut self, forced: bool) -> bool {
        if !self.streaming || self.pages.is_empty() {
            return false;
        }
        let idx = self.current_page_index();
        let page_meta = self.pages[idx];
        let page_start = page_meta.start;
        let page_end = if self.final_emitted {
            self.source.text_len()
        } else {
            page_meta.end.max(page_start)
        };
        // Content which could not start below a margin leaves a blank page
        // behind. A page without any block or run was never started.
        if !self.page_opened && !forced && page_meta.line_count == 0 && page_meta.box_count == 0 {
            return false;
        }
        let extent = self.measure_page(!self.final_emitted);
        self.ready_extents.push_back(extent);
        let mut lines = std::mem::take(&mut self.lines);
        let mut glyphs = std::mem::take(&mut self.glyphs);
        let mut boxes = std::mem::take(&mut self.boxes);
        let mut blocks = std::mem::take(&mut self.blocks);
        for line in &mut lines {
            line.page = 0;
        }
        for glyph in &mut glyphs {
            glyph.page = 0;
        }
        for bx in &mut boxes {
            bx.page = 0;
            bx.start = bx.start.clamp(page_start, page_end);
            bx.end = bx.end.clamp(bx.start, page_end);
        }
        boxes.sort_by(box_order);
        for block in &mut blocks {
            block.page = 0;
        }
        let page = Page {
            start: page_start,
            end: page_end,
            line_start: 0,
            line_count: lines.len(),
            box_start: 0,
            box_count: boxes.len(),
        };
        let layout = Layout {
            width: self.page_w,
            height: self.page_h,
            writing_mode: self.writing_mode,
            pages: vec![page],
            lines,
            glyphs,
            boxes,
            blocks,
            page_kinds: vec![PageKind::Body],
            fixed_viewport: FixedViewport::default(),
            positioned: None,
            paints: Vec::new(),
            images: Arc::clone(&self.images),
            font: self.font.clone(),
            source_overlaps: false,
            toc_entries: Vec::new(),
            toc_labels: Vec::new(),
            toc_row_boxes: Vec::new(),
        };
        // Keep page counters in sync with the sealed payload.
        if let Some(cur) = self.pages.get_mut(idx) {
            cur.line_count = 0;
            cur.box_count = 0;
        }
        self.ready_pages.push_back(layout);
        true
    }

    fn prune_floats(&mut self) {
        let y = self.cursor_block;
        self.floats.retain(|f| f.end_pos > y + 0.001);
    }

    fn clear_floats(&mut self, clear: ClearSide) {
        if clear == ClearSide::None {
            return;
        }
        let mut target = self.cursor_block;
        for f in &self.floats {
            let matches = matches!(
                (clear, f.side),
                (ClearSide::Both, _)
                    | (ClearSide::Left, FloatSide::Left)
                    | (ClearSide::Right, FloatSide::Right)
            );
            if matches {
                target = target.max(f.end_pos);
            }
        }
        self.cursor_block = target;
    }

    fn image_resource_for_node(&self, node_idx: usize) -> Option<usize> {
        let src = IMAGE_SOURCES
            .iter()
            .find_map(|key| self.source.attr(node_idx, key))?;
        let base = self
            .source
            .chapter_of(node_idx)
            .and_then(|ci| self.source.chapter_path(ci))
            .unwrap_or_default();
        let resolved = resolve_path(&base, &src)?;
        self.source.resource_by_path(&resolved)
    }

    /// Resource of a picture, without dimensions if it cannot be decoded.
    fn resolve_image_for_node(&self, node_idx: usize) -> Option<(usize, Option<Dimensions>)> {
        let res_idx = self.image_resource_for_node(node_idx)?;
        if let Some(assets) = &self.page_images {
            let dimensions = assets.measure(
                self.source.image_document()?,
                res_idx,
                self.config.decode_image.as_ref(),
            );
            return Some((res_idx, dimensions));
        }
        let decoded = self.images.iter().find(|(id, _)| *id == res_idx);
        Some((res_idx, decoded.map(|(_, bitmap)| bitmap.into())))
    }

    /// Lay out one block without page breaks through the stream of frames.
    fn layout_in_flow(
        &mut self,
        node: usize,
        x: f32,
        width: f32,
        st: ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let depth = self.frames.len();
        let mut frame = FlowFrame::new(node, x, width, st);
        frame.title_seen = true;
        self.frames.push(frame);
        while self.frames.len() > depth {
            self.stream_advance(control)?;
        }
        self.take_source_error()
    }

    fn take_source_error(&self) -> Result<()> {
        if let Some(err) = self.source.take_error() {
            Err(err)
        } else {
            Ok(())
        }
    }

    /// Whether a child is laid out on its own instead of joining the text.
    fn is_flow_block(&self, node: usize, st: &ComputedStyle) -> bool {
        let kind = self.source.kind(node);
        st.display != CssDisplay::None
            && (matches!(
                st.display,
                CssDisplay::Block
                    | CssDisplay::ListItem
                    | CssDisplay::Table
                    | CssDisplay::TableRow
                    | CssDisplay::TableHeaderGroup
                    | CssDisplay::TableRowGroup
                    | CssDisplay::TableCell
            ) || kind == NodeKind::Image
                || st.float_side != FloatSide::None
                || (st.clear_side != ClearSide::None && kind == NodeKind::Break)
                || (self.honor_absolute && st.position == PositionMode::Absolute))
    }

    fn node_has_block_children(&self, node_idx: usize) -> bool {
        let mut child = self.source.first_child(node_idx);
        while let Some(c) = child {
            let st = self.source.style(c);
            // A cleared break stays in the text of a paragraph.
            if self.source.kind(c) != NodeKind::Break && self.is_flow_block(c, st) {
                return true;
            }
            child = if self.transparent_inline(c)
                && let Some(inner) = self.source.first_child(c)
            {
                Some(inner)
            } else {
                self.next_in_flow(node_idx, c)
            };
        }
        false
    }

    // An inline element generates no box of its own. Ruby is laid out as
    // one unit, and leaves have no element children to descend into.
    fn transparent_inline(&self, node: usize) -> bool {
        let st = self.source.style(node);
        st.display == CssDisplay::Inline
            && st.float_side == FloatSide::None
            && st.ruby_root.is_none()
            && !matches!(
                self.source.kind(node),
                NodeKind::Text | NodeKind::Break | NodeKind::Image
            )
    }

    // Blocks inside an inline element interrupt its text and use the same
    // containing block. The caller continues with the element's children.
    fn contains_flow_blocks(&self, node: usize) -> bool {
        self.transparent_inline(node) && self.node_has_block_children(node)
    }

    // Document order after `node`, leaving inline elements opened by the
    // walk but never the containing block `root`.
    fn next_in_flow(&self, root: usize, mut node: usize) -> Option<usize> {
        loop {
            if let Some(next) = self.source.next_sibling(node) {
                return Some(next);
            }
            node = self.source.parent(node).filter(|&parent| parent != root)?;
        }
    }

    fn layout_inline_or_children(
        &mut self,
        node_idx: usize,
        avail_x: f32,
        avail_w: f32,
        st: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let mut atoms = Vec::new();
        // List labels supplied by the format provider are already part of
        // the projection. Synthesizing another prefix creates zero-byte glyphs.
        self.collect_inline_atoms(node_idx, &mut atoms, control)?;
        if atoms.is_empty() {
            return Ok(());
        }
        self.layout_inline_atoms(node_idx, &atoms, avail_x, avail_w, st, None, control)
    }

    fn collect_inline_atoms(
        &self,
        root: usize,
        out: &mut Vec<InlineAtom>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        self.walk_inline(root, control, |node| {
            self.collect_inline_node(node, out, control)
        })
    }

    fn walk_inline(
        &self,
        root: usize,
        control: Option<&Control<'_>>,
        mut visit: impl FnMut(usize) -> Result<Option<usize>>,
    ) -> Result<()> {
        // Walk the subtree in document order. Keep the large temporaries for
        // a text run or image off the stack of every enclosing inline element.
        let mut next = Some(root);
        while let Some(node) = next {
            self.source.prepare_node(node, control)?;
            next = match visit(node)? {
                Some(child) => Some(child),
                None if node == root => None,
                None => self.next_in_flow(root, node),
            };
        }
        Ok(())
    }

    /// Append a leaf or return the first child of an inline container.
    fn collect_inline_node(
        &self,
        node_idx: usize,
        out: &mut Vec<InlineAtom>,
        control: Option<&Control<'_>>,
    ) -> Result<Option<usize>> {
        let kind = self.source.kind(node_idx);
        let st = self.source.style(node_idx);
        if st.display == CssDisplay::None {
            return Ok(None);
        }
        if kind == NodeKind::Break {
            let off = self.source.start(node_idx).unwrap_or(self.last_offset);
            out.push(InlineAtom::Break {
                node: node_idx,
                offset: off,
            });
            return Ok(None);
        }
        if kind == NodeKind::Image {
            let cap = self.block_capacity();
            let left = self.block_extent() - self.margin - self.cursor_block;
            let avail_h = if !self.has_page_content() && left < cap && out.is_empty() {
                left.max(1.0)
            } else {
                cap
            };
            let vertical = self.writing_mode.is_vertical();
            let size =
                self.image_size(node_idx, st, vertical, self.inline_capacity(), cap, avail_h);
            let (width, height) = size.physical(vertical);
            out.push(InlineAtom::Image {
                node: node_idx,
                resource: size.resource,
                width,
                height,
                placeholder: size.placeholder,
                style: st.clone(),
            });
            return Ok(None);
        }
        if kind == NodeKind::Text {
            let src_start = self.source.start(node_idx).unwrap_or(self.last_offset);
            let src_end = self.source.end(node_idx).unwrap_or(src_start);
            if src_end <= src_start {
                return Ok(None);
            }
            let text = self
                .source
                .text_slice_controlled(node_idx, src_start, src_end, control);
            if !text.is_empty() {
                let run = InlineRun {
                    text,
                    node: node_idx,
                    source_start: src_start,
                    source_end: src_end,
                    style: st.clone(),
                };
                if self.writing_mode.is_vertical() {
                    vertical::combine(run, out);
                } else {
                    out.push(InlineAtom::Text(run));
                }
            }
            return Ok(None);
        }
        if self.is_ruby(node_idx) {
            self.ruby_atoms(node_idx, out, control)?;
            return Ok(None);
        }
        Ok(self.source.first_child(node_idx))
    }

    /// Lines of the source which are titles, ornaments or indented.
    fn raw_breaks(&self, atoms: &[InlineAtom]) -> Vec<SourceBreak> {
        let mut breaks = Vec::new();
        for atom in atoms {
            if let InlineAtom::Text(run) = atom
                && let Some(raw) = self.source.raw_text(run.node)
            {
                let start = self.source.start(run.node).unwrap_or(run.source_start);
                if start == run.source_start {
                    source_breaks(self.source.as_ref(), &raw, run, &mut breaks);
                    continue;
                }
                // Raw lines are found from the start of their node, also for
                // the rest of a run behind a float.
                let end = run.source_end;
                let text = self
                    .source
                    .text_slice_controlled(run.node, start, end, None);
                let whole = InlineRun {
                    text,
                    source_start: start,
                    ..run.clone()
                };
                let mut lines = Vec::new();
                source_breaks(self.source.as_ref(), &raw, &whole, &mut lines);
                lines.retain(|part| part.start >= run.source_start);
                breaks.extend(lines);
            }
        }
        breaks
    }

    fn long_slice(
        &self,
        node: usize,
        start: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> String {
        if let Some(lines) = &self.raw_lines
            && lines.node == node
            && let Some(input) = &lines.pending
        {
            let run = &input.run;
            let text = &run.text;
            return text
                .get(start - run.source_start..text.floor_char_boundary(end - run.source_start))
                .unwrap_or_default()
                .to_owned();
        }
        self.source.text_slice_controlled(node, start, end, control)
    }

    fn prepare_raw_lines(
        &mut self,
        node: usize,
        at: usize,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if let Some(lines) = &mut self.raw_lines
            && lines.node == node
        {
            lines.advance(self.source.as_ref(), at);
            return Ok(());
        }
        self.raw_lines = None;
        let live = self.continuation_bytes();
        self.source.check_workspace(live, 0)?;
        let start = self.source.start(node).unwrap_or(0);
        let end = self.source.end(node).unwrap_or(start);
        let text = self.source.text_slice_controlled(node, start, end, control);
        self.take_source_error()?;
        let ascii = text.is_ascii();
        let han = !ascii && cjk::has_han(&text);
        let title = self.title_root(node).is_some();
        let ascii_prose = !title
            && ascii
            && self.source.prose_scratch_target().is_some()
            && text.bytes().all(|b| b == b' ' || b.is_ascii_graphic());
        let mut breaks = Vec::new();
        let mut pending = None;
        if !title && let Some(raw) = self.source.raw_text(node) {
            let run = InlineRun {
                text,
                node,
                source_start: start,
                source_end: end,
                style: self.source.style(node).clone(),
            };
            if matches!(raw, Cow::Owned(_)) && raw.contains('\n') {
                let raw = raw.into_owned();
                // At most one record per raw line plus a terminal restart.
                // Reserve once before scanning, never while a batch is live.
                let count = raw
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .take(RAW_BREAK_BATCH - 2)
                    .count()
                    + 2;
                let scratch = size_of::<RawLines>()
                    + size_of::<PendingLines>()
                    + raw.capacity()
                    + run.text.capacity()
                    + style_heap(&run.style)
                    + count * size_of::<SourceBreak>();
                self.source.check_workspace(live, scratch)?;
                breaks.reserve_exact(count);
                let mut scan = LineScan::default();
                if scan_breaks(
                    self.source.as_ref(),
                    &raw,
                    &run,
                    &mut breaks,
                    &mut scan,
                    RAW_BREAK_BATCH,
                ) {
                    pending = Some(Box::new(PendingLines {
                        raw,
                        run,
                        scan,
                        more: true,
                    }));
                } else if breaks.is_empty() {
                    breaks = Vec::new();
                }
            } else {
                source_breaks(self.source.as_ref(), &raw, &run, &mut breaks);
            }
        }
        self.take_source_error()?;
        // source_breaks advances a single projected character iterator for
        // this node. Both window boundaries can use the same ordered list.
        debug_assert!(breaks.is_sorted_by_key(|part| part.start));
        let mut lines = Box::new(RawLines {
            node,
            breaks,
            han,
            ascii_prose,
            pending,
        });
        lines.advance(self.source.as_ref(), at);
        self.raw_lines = Some(lines);
        self.source.check_workspace(self.continuation_bytes(), 0)
    }

    /// Offset from which text selects the spacing and indent of a raw line. It
    /// only shares the text of its own node.
    fn raw_context(&self, part: &SourceBreak) -> usize {
        match self.source.start(part.node) {
            Some(start) if !part.resumes => start,
            _ => part.start,
        }
    }

    /// Space behind each line of prose which ends with a markup break in
    /// standalone HTML. Such files rarely mark up their paragraphs, and the
    /// lines take their place, also outside of any paragraph element.
    fn prose_gap(&self, owner: usize) -> Option<f32> {
        use NodeKind::{Cell, Heading, List, ListItem, Paragraph, Row, Table};
        let html = |doc: &Document| doc.format() == Format::Html;
        if !self.source.image_document().is_some_and(html) {
            return None;
        }
        let spacing = self.config.page.paragraph_spacing;
        let style = self.source.style(owner);
        if self.source.kind(owner) == Paragraph {
            let end = floats::logical_sides(self.writing_mode)[2];
            return Some(style.margin[end].clamp(0., spacing));
        }
        let structured =
            std::iter::successors(Some(owner), |&at| self.source.parent(at)).any(|at| {
                matches!(
                    self.source.kind(at),
                    Heading | List | ListItem | Table | Row | Cell
                )
            });
        let plain = matches!(
            style.text_align,
            TextAlign::Start | TextAlign::Left | TextAlign::Justify
        ) && style.float_side == FloatSide::None
            && style.position == PositionMode::Static
            && matches!(style.display, CssDisplay::Block | CssDisplay::Inline);
        (plain && !structured).then_some(spacing)
    }

    /// Whether a node shows neither text nor pictures.
    fn vacant(&self, node: usize) -> bool {
        let children = std::iter::successors(self.source.first_child(node), |&at| {
            self.source.next_sibling(at)
        });
        self.source.start(node) == self.source.end(node)
            && self.source.kind(node) != NodeKind::Image
            && children.into_iter().all(|at| self.vacant(at))
    }

    /// Indent which the style gives to a raw line.
    fn styled_indent(&self, owner: usize, style: &ComputedStyle, east_asian: bool) -> f32 {
        if style.text_indent_declared
            || (self.source.kind(owner) != NodeKind::Paragraph && self.prose_gap(owner).is_none())
        {
            style.text_indent
        } else if east_asian {
            2. * style.font_size
        } else {
            0.
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_inline_atoms(
        &mut self,
        owner_node: usize,
        atoms: &[InlineAtom],
        avail_x: f32,
        avail_w: f32,
        block_st: &ComputedStyle,
        segment: Option<(usize, usize, usize)>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let mode = std::mem::take(&mut self.inline_mode);
        let [before, after] = std::mem::take(&mut self.bidi_around);
        let vertical = self.writing_mode.is_vertical();
        // Build paragraph string for BiDi + UAX #14/29 analysis.
        let mut para_text = String::new();
        let mut atom_ranges: Vec<(usize, usize, &InlineAtom)> = Vec::new();
        for atom in atoms {
            let p0 = para_text.len();
            match atom {
                InlineAtom::Text(run) => para_text.push_str(&run.text),
                InlineAtom::Combined { text, .. } => para_text.push_str(text),
                InlineAtom::Image { .. } | InlineAtom::Ruby { .. } => para_text.push('\u{fffc}'),
                InlineAtom::Break { .. } => para_text.push('\n'),
            }
            atom_ranges.push((p0, para_text.len(), atom));
        }
        if para_text.is_empty() {
            return Ok(());
        }
        let scalars = para_text.chars().count();
        // The BiDi vectors keep their original capacity after selecting a
        // subrange. Only the shaped glyph allocation is reduced by splitting.
        let analysis = mode.raw_window.map_or(scalars, |window| window.scalars) * ANALYSIS_BYTES;
        if self.streaming {
            // Preflight the item array, per-scalar break/BiDi scratch and
            // the caller's paragraph buffer before allocating shape results.
            let paragraph = para_text.capacity()
                + std::mem::size_of_val(atoms)
                + atoms.iter().map(InlineAtom::heap).sum::<usize>()
                + atom_ranges.capacity() * size_of::<(usize, usize, &InlineAtom)>();
            let scratch = paragraph + scalars * size_of::<PlacedGlyphItem>() + analysis;
            self.source
                .check_workspace(self.continuation_bytes(), scratch)?;
        }
        let mut boundaries = text_analyze(&para_text)?;
        // A paragraph continues behind a float, and a long one is analyzed in
        // windows. The text in front of its first character still decides how
        // that may break, together with the text behind it.
        let mut head: String = mode.before.into_iter().flatten().collect();
        if let Some((node, finish, _)) = segment {
            let at = finish.saturating_sub(para_text.len());
            let start = self.source.start(node).unwrap_or(at);
            if start < at {
                head = (0..4)
                    .map(|shift| at.saturating_sub(64 + shift).max(start))
                    .map(|from| self.long_slice(node, from, at, control))
                    .find(|head| !head.is_empty())
                    .unwrap_or_default();
            }
        }
        if !head.is_empty() {
            // Some marks hold on across spaces to what follows them.
            let spaces = para_text.len() - para_text.trim_start_matches(' ').len();
            let next: String = para_text[spaces..].graphemes(true).take(4).collect();
            let whole = text_analyze(&format!("{head}{}{next}", &para_text[..spaces]))?;
            let known = (spaces + 1).min(para_text.len());
            boundaries[..known].copy_from_slice(&whole[head.len()..head.len() + known]);
        }
        let (bidi_text, offset) =
            if let (Some(window), Some((_, finish, _))) = (mode.raw_window, segment) {
                let context = self
                    .raw_lines
                    .as_ref()
                    .and_then(|lines| lines.pending.as_ref())
                    .and_then(|input| {
                        let base = input.run.source_start;
                        input.run.text.get(window.start - base..window.end - base)
                    })
                    .ok_or_else(|| Error::format("Missing raw line context"))?;
                (context, finish - para_text.len() - window.start)
            } else {
                (para_text.as_str(), 0)
            };
        let mut bidi = if before.is_empty() && after.is_empty() {
            let resolved = BidiAnalysis::analyze(bidi_text, block_st.direction)?;
            if mode.raw_window.is_some() {
                resolved.within(offset..offset + para_text.len())
            } else {
                resolved
            }
        } else {
            let whole = [before.as_str(), bidi_text, &after].concat();
            let start = before.len() + offset;
            let own = start..start + para_text.len();
            BidiAnalysis::analyze(&whole, block_st.direction)?.within(own)
        };
        let title_root = self.title_root(owner_node);
        let title = title_root.is_some();
        let mut next_break = 0;
        let mut ends_raw = false;
        let breaks = if title {
            Vec::new()
        } else if let Some((node, finish, _)) = segment {
            // A window can start inside of a raw line.
            let raw = self.raw_lines.as_deref().unwrap();
            debug_assert_eq!(raw.node, node);
            let at = finish.saturating_sub(para_text.len());
            let past = raw.breaks.partition_point(|part| part.start < finish);
            ends_raw = raw
                .breaks
                .get(past)
                .is_some_and(|part| part.start == finish);
            let lines = &raw.breaks[..past];
            let first = lines.partition_point(|part| part.start < at);
            next_break = first.min(1);
            lines[first - next_break..].to_vec()
        } else {
            self.raw_breaks(atoms)
        };
        // Raw lines are paragraphs of their own, resolved from the start of
        // their node or behind it.
        let mut restarts = Vec::new();
        if !breaks.is_empty() && bidi.directional() {
            // A restart replaces the whole suffix. Further raw lines resolved
            // from the same node already have their levels in that suffix.
            let mut resolved = (before.is_empty() && after.is_empty()).then_some((0, 0));
            for part in &breaks {
                let mut texts = atom_ranges
                    .iter()
                    .filter_map(|(from, to, atom)| match atom {
                        InlineAtom::Text(run) if run.node == part.node => Some((*from, *to, run)),
                        _ => None,
                    });
                let Some((first, _, run)) = texts.clone().next() else {
                    continue;
                };
                let (from, at) = if part.resumes {
                    let end = texts.next_back().map_or(first, |(_, to, _)| to);
                    (end, end)
                } else {
                    (first, first + part.start.saturating_sub(run.source_start))
                };
                if at < para_text.len() && para_text.is_char_boundary(at) {
                    let base = if resolved.is_some_and(|(head, first)| head == from && first <= at)
                    {
                        let scalar = bidi.scalars().partition_point(|s| s.start < at);
                        bidi.base_level(scalar)
                    } else {
                        let mut own =
                            BidiAnalysis::analyze(&bidi_text[from..], block_st.direction)?;
                        if mode.raw_window.is_some() {
                            // The first raw-line restart removes an inherited
                            // direction mark, keeping the original look-ahead.
                            own = own.within(offset..offset + para_text.len() - from);
                        }
                        resolved = Some((from, at));
                        bidi.restart(at, &own, from)
                    };
                    restarts.push((part.start, base));
                }
            }
        }
        let mut restarts = restarts.into_iter().peekable();

        let mut items: Vec<PlacedGlyphItem> = Vec::with_capacity(scalars);
        let mut ruby = ruby::Groups::default();
        let mut scalar_idx = 0usize;
        let mut ranges = atom_ranges.into_iter().peekable();
        while let Some((p_start, _p_end, atom)) = ranges.next() {
            match atom {
                InlineAtom::Break { node, offset } => {
                    items.push(PlacedGlyphItem {
                        provider_break: None,
                        rtl: false,
                        changed_spelling: false,
                        glyph: Glyph {
                            start: *offset,
                            end: *offset,
                            codepoint: u32::from(b'\n'),
                            glyph: 0,
                            x: 0.0,
                            baseline: 0.0,
                            advance: 0.0,
                            size: block_st.font_size,
                            page: self.page,
                            node: *node,
                            color: block_st.color,
                            flags: GLYPH_HIDDEN | if vertical { GLYPH_VERTICAL } else { 0 },
                            clip_left: 0.0,
                            clip_right: 0.0,
                            line_height: block_st.leading(),
                            cluster_start: *offset,
                            cluster_end: *offset,
                            boundaries: u32::from(BOUNDARY_MANDATORY | BOUNDARY_GRAPHEME),
                            font_index: 0,
                            offset_x: 0.0,
                            offset_y: 0.0,
                            bidi_level: 0,
                        },
                        break_ok: true,
                        mandatory_break: true,
                        is_space: false,
                        style_lang: block_st.lang.clone(),
                        style_hyphens: block_st.hyphens,
                        image_box: None,
                    });
                    scalar_idx += 1;
                }
                InlineAtom::Image {
                    node,
                    resource,
                    width,
                    height,
                    placeholder,
                    style,
                } => {
                    let s_off = self.source.start(*node).unwrap_or(self.last_offset);
                    items.push(PlacedGlyphItem {
                        provider_break: None,
                        rtl: false,
                        changed_spelling: false,
                        glyph: Glyph {
                            start: s_off,
                            end: s_off,
                            codepoint: 0xfffc,
                            glyph: 0,
                            x: 0.0,
                            baseline: 0.0,
                            advance: if vertical { *height } else { *width },
                            size: style.font_size,
                            page: self.page,
                            node: *node,
                            color: style.color,
                            flags: GLYPH_HIDDEN | if vertical { GLYPH_VERTICAL } else { 0 },
                            clip_left: 0.0,
                            clip_right: 0.0,
                            line_height: if vertical { *width } else { *height },
                            cluster_start: s_off,
                            cluster_end: s_off,
                            boundaries: u32::from(BOUNDARY_GRAPHEME | BOUNDARY_LINE),
                            font_index: 0,
                            offset_x: 0.0,
                            offset_y: 0.0,
                            bidi_level: 0,
                        },
                        break_ok: true,
                        mandatory_break: false,
                        is_space: false,
                        style_lang: String::new(),
                        style_hyphens: HyphensMode::None,
                        image_box: Some((*node, *resource, *width, *height, *placeholder, 0)),
                    });
                    scalar_idx += 1;
                }
                InlineAtom::Ruby { .. } => {
                    let level = bidi.line_level(scalar_idx);
                    self.push_ruby(
                        &mut ruby,
                        &mut items,
                        atom,
                        boundaries[p_start],
                        level,
                        control,
                    )?;
                    scalar_idx += 1;
                }
                InlineAtom::Combined { text, .. } => {
                    let context: Vec<_> = (text.char_indices().enumerate())
                        .map(|(i, (at, _))| {
                            (boundaries[p_start + at], bidi.line_level(scalar_idx + i))
                        })
                        .collect();
                    self.compose_upright(atom, &context, &mut items, control)?;
                    scalar_idx += context.len();
                }
                InlineAtom::Text(run) => {
                    let (run, ownership, gaps) = join_runs(run, &mut ranges);
                    let run = run.as_ref();
                    let run_scalars = run.text.chars().count();
                    let item_start = items.len();
                    self.shape_inline_run(
                        run,
                        p_start,
                        &para_text,
                        &boundaries,
                        &bidi,
                        scalar_idx,
                        vertical,
                        RunPurpose::Measure,
                        &ownership,
                        &mut items,
                        control,
                    )?;
                    skip_gaps(&mut items[item_start..], &gaps);
                    scalar_idx += run_scalars;
                }
            }
        }
        if items.is_empty() {
            return Ok(());
        }

        // Every paragraph resolves its own base direction.
        let mut paragraphs = std::iter::once(0)
            .chain(
                (para_text.chars().enumerate())
                    .filter(|(_, c)| separates(*c))
                    .map(|(i, _)| i + 1),
            )
            .map(|first| bidi.base_level(first) == 1);
        let mut rtl = paragraphs.next().unwrap_or(false);
        for it in &mut items {
            while let Some((_, base)) = restarts.next_if(|part| part.0 <= it.glyph.start) {
                rtl = base == 1;
            }
            it.rtl = rtl;
            if char::from_u32(it.glyph.codepoint).is_some_and(separates) {
                rtl = paragraphs.next().unwrap_or(rtl);
            }
        }
        self.protect_spaces(&mut items, &head);
        // Text after a markup break starts a new boundary context.
        for i in 1..items.len() {
            if items[i - 1].markup_break() {
                items[i].glyph.boundaries &= u32::from(BOUNDARY_GRAPHEME);
            }
        }
        if self.streaming {
            let scratch = items.capacity() * size_of::<PlacedGlyphItem>()
                + items.iter().map(|i| i.style_lang.capacity()).sum::<usize>()
                + para_text.capacity()
                + analysis;
            self.source
                .check_workspace(self.continuation_bytes(), scratch)?;
        }
        let block_kind = if title {
            BlockKind::Title
        } else {
            let part = next_break.checked_sub(1).map(|at| &breaks[at]);
            part.map_or(BlockKind::Body, |part| part.kind)
        };
        // A raw line starts a new boundary context as well.
        for it in &mut items {
            let start = it.glyph.cluster_start;
            if breaks
                .binary_search_by_key(&start, |part| part.start)
                .is_ok()
            {
                it.glyph.boundaries &= u32::from(BOUNDARY_GRAPHEME);
            }
        }
        let mut style = block_st.clone();
        if style.direction == Direction::Auto {
            style.direction = if bidi.base_level(0) == 1 {
                Direction::Rtl
            } else {
                Direction::Ltr
            };
        }
        if !style.text_indent_declared && cjk::opens_paragraph(atoms, mode.han) {
            style.text_indent = self.styled_indent(owner_node, &style, true);
        }
        let block_src_start = items
            .iter()
            .map(|i| i.glyph.cluster_start)
            .min()
            .unwrap_or(0);
        let block_src_end = items
            .iter()
            .map(|i| i.glyph.cluster_end)
            .max()
            .unwrap_or(block_src_start);
        let (range, tail, first_line) = if let Some((node, finish, end)) = segment {
            let start = self.source.start(node).unwrap_or(block_src_start);
            (
                (start, end),
                (finish < end).then_some((node, finish)),
                start == block_src_start,
            )
        } else {
            ((block_src_start, block_src_end), None, true)
        };
        if let Some(root) = title_root
            && first_line
            && !self.chapter_started
            && !self.opens_title(root, self.source.style(root))
        {
            self.start_chapter();
            if self.can_break_page() {
                self.advance_floats(control)?;
            }
        }
        let mut items = Arc::new(items);
        if let Some(direction) =
            self.plan_directional_breaks(&mut items, avail_w, block_st, control)?
            && block_st.direction == Direction::Auto
        {
            style.direction = direction;
            for it in Arc::make_mut(&mut items) {
                it.rtl = direction == Direction::Rtl;
            }
        }
        self.place_lines(
            LineContinuation {
                owner: owner_node,
                avail_x,
                avail_w,
                style,
                breaks: breaks.into(),
                next_break,
                ends_raw,
                items,
                ruby: Arc::new(ruby),
                cursor: 0,
                first_line: first_line && mode.first_line,
                block_kind,
                range,
                tail,
                mode,
            },
            control,
        )
    }

    fn place_lines(&mut self, job: LineContinuation, control: Option<&Control<'_>>) -> Result<()> {
        if self.pending_break_after && job.cursor < job.items.len() {
            self.advance_floats(control)?;
            if self.streaming {
                self.resume = Some(job);
                return Ok(());
            }
        }
        let LineContinuation {
            owner: owner_node,
            avail_x,
            avail_w,
            style,
            mut items,
            ruby,
            mut cursor,
            first_line: mut is_first_line,
            mut block_kind,
            breaks,
            mut next_break,
            ends_raw,
            range: (mut block_src_start, block_src_end),
            tail,
            mut mode,
        } = job;
        let vertical = self.writing_mode.is_vertical();
        let line_capacity = if vertical {
            avail_w.min(self.content_h)
        } else {
            avail_w
        };
        let mut continuation = tail.map(|(_, finish)| finish);
        let mut full_window = false;
        let mut context = 0..0;
        let mut east_asian = false;
        let prose = self.prose_gap(owner_node);
        // Height of the line being fitted beside floats, once it is known.
        let mut slot_height = None;
        let mut attempts = 0;
        while cursor < items.len() {
            check_cancelled(control)?;
            // A markup break flushes pending inline content. At the start
            // of a line it has nothing to flush. Preserve source newlines,
            // which have non-empty byte ranges, including in preformatted text.
            let first = &items[cursor];
            if first.markup_break() {
                cursor += 1;
                continue;
            }
            let known = next_break;
            while let Some(&part) = breaks.get(next_break)
                && items[cursor].glyph.cluster_start >= part.start
            {
                if part.kind == BlockKind::Title {
                    self.cur_chapter += 1;
                    self.chapter_started = true;
                    if self.allow_breaks && self.has_page_content() {
                        self.advance_floats(control)?;
                        self.resume_due(control)?;
                    }
                }
                block_kind = part.kind;
                block_src_start = part.start;
                is_first_line |= !part.resumes;
                next_break += 1;
            }
            let raw_line = next_break.checked_sub(1).map(|at| breaks[at]);
            if next_break > known || !context.contains(&items[cursor].glyph.cluster_start) {
                let from = raw_line.map_or(0, |part| self.raw_context(&part));
                (context, east_asian) = cjk::paragraph(&items, cursor, from, mode.han);
            }
            // A line which starts within a joined word shows other forms than
            // the whole word has, which can also be narrower. Fit those.
            if cursor > 0
                && !items[cursor].break_ok
                && line_shape::joining(line_shape::scalars(&items[..cursor]).rev()) != 0
                && line_shape::joining(line_shape::scalars(&items[cursor..])) != 0
            {
                // Bounded, as every line of an endless word comes here.
                let most = items.len().min(cursor + 256);
                let end = (cursor + 1..most)
                    .find(|&at| items[at].break_ok)
                    .unwrap_or(most);
                if let Some(edges) = self.finish_line(&items, cursor, end, false, control)? {
                    Arc::make_mut(&mut items).splice(cursor..end, edges);
                }
            }
            let block_st = &style;
            let opens = prose.is_some()
                && !block_st.text_indent_declared
                && cursor > 0
                && items[cursor - 1].markup_break();
            is_first_line |= opens;
            self.prune_floats();
            let beside = !self.floats.is_empty();
            // Another corridor needs the text without the hyphen of this one.
            let unbroken = beside.then(|| Arc::clone(&items));
            let (cor_x, cor_w) = if beside {
                let first = &items[cursor].glyph;
                let height = slot_height.unwrap_or_else(|| self.item_height(first).0);
                let (x, room, _) = self.space_at(self.cursor_block, height, avail_x, line_capacity);
                (x, room.max(1.))
            } else {
                (avail_x, line_capacity)
            };
            // Two ideographic spaces in front of a raw line indent it.
            let indent = match raw_line {
                _ if !is_first_line || block_kind != BlockKind::Body => 0.,
                Some(part) if part.indented => {
                    let declared = block_st.text_indent_declared && part.leads;
                    2. * block_st.font_size + if declared { block_st.text_indent } else { 0. }
                }
                Some(_) => self.styled_indent(owner_node, block_st, east_asian),
                None if opens => self.styled_indent(owner_node, block_st, east_asian),
                None => block_st.text_indent,
            };
            let max_extent = (cor_w - indent).max(1.0);

            let mut end = cursor;
            let mut extent = 0.0f32;
            let mut fit = cjk::Fit::default();
            let mut overflow_at = None;
            let mut unit = cursor;
            let mut last_break: Option<usize> = None;
            let mut forced_break = false;
            while end < items.len() {
                if breaks
                    .get(next_break)
                    .is_some_and(|b| items[end].glyph.cluster_start >= b.start)
                {
                    forced_break = true;
                    break;
                }
                let glyph = &items[end].glyph;
                // A hyphen which was planned for another line can be too wide.
                let planned = end > cursor
                    && glyph.flags & crate::text::GLYPH_GENERATED != 0
                    && extent + glyph.advance > max_extent;
                if items[end].mandatory_break && !planned {
                    end += 1;
                    forced_break = true;
                    break;
                }
                // A horizontal group is indivisible. Count its advance at the
                // leading boundary when fitting and at its tail when painting.
                let adv = if glyph.flags & GLYPH_COMBINED != 0 {
                    if end == cursor || items[end - 1].glyph.cluster_start != glyph.cluster_start {
                        items[end..]
                            .iter()
                            .take_while(|it| it.glyph.cluster_start == glyph.cluster_start)
                            .map(|it| it.glyph.advance)
                            .sum()
                    } else {
                        0.0
                    }
                } else {
                    let kern = if end > cursor {
                        line_shape::kerning(self.font.as_deref(), &items, end)
                    } else {
                        0.
                    };
                    glyph.advance + kern
                };
                // Overflow anywhere in a glued unit moves the whole unit. A
                // later combining mark may have nonzero advance.
                if end > cursor
                    && hyphen::separate(&items[end - 1], &items[end])
                    && items[end].glyph.boundaries & u32::from(crate::text::BOUNDARY_GLUE) == 0
                {
                    unit = end;
                }
                // Every item is tested in turn, as closing marks after an
                // exactly full line can share its last em.
                let overflows = unit > cursor
                    && extent + adv > max_extent
                    && !fit.accepts(
                        &items[cursor..=end],
                        self.font.as_deref(),
                        max_extent,
                        east_asian,
                    );
                if overflows {
                    overflow_at = Some(end);
                    let mut line = hyphen::Overflow {
                        start: cursor,
                        floor: last_break.unwrap_or(cursor),
                        at: end,
                        width: max_extent,
                        east_asian,
                    };
                    end = last_break.unwrap_or(unit);
                    while self.config.hyphenator.is_some() {
                        if let Some(pos) =
                            self.try_hyphenate_break(&mut items, &line, block_st, control)?
                        {
                            end = pos;
                            forced_break = true;
                            break;
                        }
                        // The hyphen of a soft break can be too wide as well.
                        let at = line.floor;
                        let edges = self.finish_line(&items, cursor, at, true, control)?;
                        if edges.is_none_or(|edges| {
                            cjk::line_width(&edges, self.font.as_deref(), max_extent, east_asian)
                                <= max_extent + 0.001
                        }) {
                            end = if at > cursor { at } else { end };
                            break;
                        }
                        line.at = at;
                        line.floor = opportunity(&items, cursor, at).unwrap_or(cursor);
                    }
                    break;
                }
                extent += adv;
                end += 1;
                if end < items.len()
                    && items[end].break_ok
                    && !(items[end - 1].glyph.codepoint == 0xad
                        && items[end - 1].style_hyphens == HyphensMode::None)
                {
                    last_break = Some(end);
                }
            }
            if end == items.len() && ends_raw {
                forced_break = true;
            }
            if end == cursor {
                end = (cursor + 1).min(items.len());
            }
            // A float can break at the end of a batch. A line still held
            // for placement, a title or an ornament has no such break.
            let raw_end = raw_line.is_some_and(|part| part.kind != BlockKind::Body);
            let soft_end = mode.soft && !mode.hold && !raw_end;
            let batch_end = items.len();
            let wrapped = |at: usize, forced: bool| !forced && (at < batch_end || soft_end);
            // A cut within a word removes the kerning at its edge, and a soft
            // one adds a hyphen. Either can make the line too wide again, also
            // in front of a forced break.
            loop {
                let edges =
                    self.finish_line(&items, cursor, end, wrapped(end, forced_break), control)?;
                // A column is fitted with the forms which its marks have alone,
                // and can be too long with the ones which it shows.
                let line = match &edges {
                    Some(edges) => edges.as_slice(),
                    None if items[cursor..end].iter().any(cjk::upright_mark) => &items[cursor..end],
                    None => break,
                };
                if cjk::line_width(line, self.font.as_deref(), max_extent, east_asian)
                    <= max_extent + 0.001
                {
                    break;
                }
                let Some(at) = earlier_break(&items, cursor, end) else {
                    break;
                };
                end = at;
                forced_break = false;
            }

            if tail.is_some() && end == items.len() && (cursor > 0 || mode.compact) && !forced_break
            {
                // An unusually wide first line can consume the entire shorter
                // batch. Retry once at the same offset with the original
                // look-ahead instead of emitting a spurious line break.
                full_window = cursor == 0;
                continuation = Some(items[cursor].glyph.cluster_start);
                break;
            }
            // A float can still precede this whole line. Save the pending
            // text before searching for a corridor, which can move the
            // block cursor below earlier floats.
            if mode.hold && end == items.len() && !forced_break && !raw_end {
                self.held = Some(HeldLine {
                    start: items[cursor].glyph.cluster_start,
                    width: cjk::line_width(
                        &items[cursor..end],
                        self.font.as_deref(),
                        f32::INFINITY,
                        east_asian,
                    ),
                    first_line: is_first_line,
                    indent,
                });
                break;
            }
            // Compute line metrics. Only the line's own items set its height.
            // The block contributes no strut, and a markup break which ends
            // the line has no extent.
            let [mut max_lh, mut max_ascent, mut max_descent] =
                self.line_extent(&items, cursor..end, wrapped(end, forced_break), control)?;
            if self.allow_breaks && max_lh > self.flow_room() + 0.01 {
                self.unfit = true;
                return Err(fragment::too_small());
            }
            if beside && attempts < RETRY_LINES {
                // The slot must hold the first cluster after normal edge
                // spacing. Only the full line can request further compression.
                let edges =
                    self.finish_line(&items, cursor, end, wrapped(end, forced_break), control)?;
                let line = edges.as_deref().unwrap_or(&items[cursor..end]);
                let minimum = cjk::first_cluster_width(line, self.font.as_deref());
                let y = self.cursor_block;
                let (x, room) =
                    self.corridor(avail_x, line_capacity, max_lh, (minimum + indent).max(1.));
                if self.cursor_block > y || (x, room) != (cor_x, cor_w) {
                    attempts += 1;
                    slot_height = (self.cursor_block <= y).then_some(max_lh);
                    if let Some(unbroken) = unbroken {
                        items = unbroken;
                    }
                    continue;
                }
                let limit = (line_capacity - indent).max(1.);
                let font = self.font.as_deref();
                let fits = |at: usize| -> Result<bool> {
                    let soft = wrapped(at, forced_break && at == end);
                    let edges = self.finish_line(&items, cursor, at, soft, control)?;
                    let line = edges.as_deref().unwrap_or(&items[cursor..at]);
                    Ok(cjk::line_width(line, font, limit, east_asian) <= max_extent + 0.001)
                };
                let mut fitted = end;
                while !fits(fitted)? {
                    let Some(at) = earlier_break(&items, cursor, fitted) else {
                        break;
                    };
                    fitted = at;
                }
                if fitted < end {
                    end = fitted;
                    forced_break = false;
                    [max_lh, max_ascent, max_descent] =
                        self.line_extent(&items, cursor..end, true, control)?;
                }
            }
            // The float corridor checks page height at each candidate,
            // even if it moves below the last float before retrying.
            let float_slot = beside || attempts != 0;
            slot_height = None;
            attempts = 0;
            // A title or an ornament ends with its text.
            forced_break |= end == items.len() && raw_end;
            // Compare line edges directly. The tolerance above applies
            // only to rejecting a line taller than the available page.
            let next_page = self.cursor_block + max_lh > self.flow_bottom()
                && self.cursor_block > self.margin
                && self.allow_breaks;
            // Without floats the inline pass rejects an overwide group
            // before a table starts its next cell. A floating line which
            // crosses the page boundary must instead wait for a new slot.
            let mut groups = items[cursor..end]
                .iter()
                .filter(|it| it.glyph.flags & ruby::GLYPH_RUBY != 0)
                .peekable();
            let has_ruby = groups.peek().is_some();
            if !(next_page && float_slot) && groups.any(|it| it.glyph.advance > max_extent + 0.001)
            {
                return Err(Error::limit("Ruby group exceeds the inline page extent"));
            }
            if next_page {
                self.advance_floats(control)?;
                // The block behind the lines can already wait for its turn.
                let mut started = (self.frames.iter().rev())
                    .skip_while(|frame| matches!(frame.phase, FramePhase::Enter));
                if self.streaming
                    && started.next().is_some_and(|frame| {
                        frame.node == owner_node
                            && matches!(frame.phase, FramePhase::Exit | FramePhase::Children(_))
                    })
                {
                    let scanned = overflow_at.unwrap_or(end - 1).min(items.len() - 1);
                    self.note_float_read(&items[scanned..]);
                    // Splicing discretionary breaks can double a vector's
                    // capacity. Avoid retaining unused space in checkpoints.
                    if self.config.hyphenator.is_some()
                        && let Some(unique) = Arc::get_mut(&mut items)
                    {
                        unique.shrink_to_fit();
                    }
                    self.resume = Some(LineContinuation {
                        owner: owner_node,
                        avail_x,
                        avail_w,
                        style,
                        items,
                        ruby,
                        cursor,
                        first_line: is_first_line,
                        block_kind,
                        breaks,
                        next_break,
                        ends_raw,
                        range: (block_src_start, block_src_end),
                        tail,
                        mode,
                    });
                    return Ok(());
                }
                // A fresh page may resume a different set of floating margins.
                continue;
            }

            if self.respells(&items, cursor..end, wrapped(end, forced_break), control) {
                let until = breaks.get(next_break).map(|part| part.start);
                let items = Arc::make_mut(&mut items).as_mut_slice();
                hyphen::settle_display(items, end, cursor, until, self.dash())?;
                if let Some(font) = &self.font {
                    line_shape::adopt_controls(font, items, cursor);
                }
            }
            // A wrapping space remains part of the source range and line
            // advance, even though it has no ink.
            let adjusted =
                self.finish_line(&items, cursor, end, wrapped(end, forced_break), control)?;
            // A float requests just one line. If fitting ended it early,
            // the remaining text can still share a line with the float.
            if mode.soft && end < batch_end {
                mode.hold = true;
            }
            let visual_slice = adjusted.as_deref().unwrap_or(&items[cursor..end]);
            let compressed = cjk::finish(
                visual_slice,
                self.font.as_deref(),
                if beside {
                    (line_capacity - indent).max(1.)
                } else {
                    max_extent
                },
                east_asian,
            );
            let visual_slice = compressed.as_deref().unwrap_or(visual_slice);
            // UAX #9 L1 resets trailing whitespace to the paragraph level.
            let removed = |it: &PlacedGlyphItem| crate::text::removed_control(it.glyph.codepoint);
            let tail_at = visual_slice
                .iter()
                .rposition(|it| !removed(it) && !crate::text::trailing_space(it.glyph.codepoint))
                .map_or(0, |i| i + 1);
            let rtl = items[cursor].rtl;
            let line_level = |idx: usize| match visual_slice[idx].glyph.bidi_level {
                u32::MAX => u32::MAX,
                _ if idx >= tail_at && !removed(&visual_slice[idx]) => u32::from(rtl),
                level => level,
            };
            let levels = cluster_levels(visual_slice, line_level);
            let line_level = |idx: usize| levels[idx];
            let order = visual_order(visual_slice, &levels);
            let font = self.font.as_deref();
            let line_advance: f32 = (visual_slice.iter().enumerate())
                .map(|(i, it)| it.glyph.advance + line_shape::kerning(font, visual_slice, i))
                .sum();
            let slack = (max_extent - line_advance).max(0.0);
            let last = &items[end - 1];
            let hyphenated =
                last.mandatory_break && last.glyph.flags & crate::text::GLYPH_GENERATED != 0;
            let is_last_line = !hyphenated && ((end >= items.len() && !mode.soft) || forced_break);
            let leading_indent = if rtl { 0.0 } else { indent };
            let align_shift = match block_st.text_align {
                TextAlign::Right => slack,
                TextAlign::Center => slack * 0.5,
                TextAlign::Start if rtl => slack,
                TextAlign::End if !rtl => slack,
                TextAlign::Justify if rtl && (is_last_line || block_kind != BlockKind::Body) => {
                    slack
                }
                _ => 0.0,
            };
            // Mixed-script body lines distribute remaining width over
            // eligible CJK boundaries, never over inter-word space.
            let ideographic = block_kind == BlockKind::Body
                && east_asian
                && match block_st.text_align {
                    TextAlign::Left | TextAlign::Justify => true,
                    TextAlign::Start => !rtl,
                    TextAlign::End => rtl,
                    TextAlign::Right | TextAlign::Center => false,
                };
            let ends = |idx: usize, next: Option<&usize>| {
                next.is_none_or(|&next| {
                    visual_slice[next].glyph.cluster_start != visual_slice[idx].glyph.cluster_start
                })
            };
            let mut spread = vec![false; visual_slice.len()];
            if ideographic && !is_last_line {
                for pair in order.windows(2) {
                    spread[pair[0]] = cjk::gap(&visual_slice[pair[0]], &visual_slice[pair[1]]);
                }
            } else if block_kind == BlockKind::Body
                && block_st.text_align == TextAlign::Justify
                && !is_last_line
            {
                for (at, &idx) in order.iter().enumerate() {
                    let space = visual_slice[idx].glyph.codepoint == u32::from(b' ');
                    spread[idx] = space && ends(idx, order.get(at + 1));
                }
            }
            let gaps = spread.iter().filter(|&&gap| gap).count() as f32;
            let stretch = if gaps > 0. { slack / gaps } else { 0. };

            let line_start_glyph = self.glyphs.len();
            let first_line = self.lines.len();
            let text = |it: &&PlacedGlyphItem| it.image_box.is_none() && !it.markup_break();
            let first_node = order
                .iter()
                .map(|&i| &visual_slice[i])
                .find(text)
                .map_or(owner_node, |it| it.glyph.node);
            let raw_line = raw_line.filter(|part| part.kind != BlockKind::Body);
            // Project the occupied advance, including justified gaps. The
            // available interval remains the glyph clip in both directions.
            let occupied = line_advance + stretch * gaps;
            let half_leading = (max_lh - max_ascent - max_descent) * 0.5;
            let baseline = self.cursor_block + max_ascent + half_leading;
            let top = baseline - max_ascent - half_leading;
            let mut pen = cor_x + leading_indent + align_shift;
            let [line_x, line_y, line_w, line_h] = self.physical([pen, top], [occupied, max_lh]);
            self.open_page(
                items[cursor..end]
                    .iter()
                    .filter(|item| item.glyph.start != usize::MAX)
                    .map(|item| item.glyph.cluster_start)
                    .min()
                    .unwrap_or(block_src_start),
            );
            if self.page_baseline.is_none() {
                let top = self.cursor_block;
                let orientation = self.source.style(owner_node).text_orientation;
                self.page_baseline = Some(match self.writing_mode {
                    WritingMode::HorizontalTb => baseline,
                    _ if orientation != TextOrientation::Sideways => top + max_lh / 2.,
                    WritingMode::VerticalRl => baseline,
                    WritingMode::VerticalLr => 2. * top + max_lh - baseline,
                });
            }
            let extra = |idx: usize| if spread[idx] { stretch } else { 0. };
            if has_ruby {
                for it in &items[cursor..end] {
                    let page = self.current_page_index();
                    let page = &mut self.pages[page];
                    page.start = page.start.min(it.glyph.cluster_start);
                    page.end = page.end.max(it.glyph.cluster_end);
                    self.last_offset = self.last_offset.max(it.glyph.cluster_end);
                }
                let line = ruby::RubyLine {
                    items: visual_slice,
                    order: &order,
                    start: pen,
                    baseline,
                    clip: [cor_x, cor_x + cor_w],
                };
                self.place_ruby_line(&ruby, &line, line_level, extra);
                self.note_semantics(first_line, first_node, raw_line);
                self.cursor_block += max_lh;
                is_first_line = false;
                cursor = end;
                while cursor < items.len() && items[cursor].is_space && !forced_break {
                    cursor += 1;
                }
                continue;
            }
            // A sideways run rotates around the shared line baseline. Upright
            // and combined glyphs use the axis.
            let rl = self.writing_mode == WritingMode::VerticalRl;
            let (sideways, upright) = if rl {
                let axis = self.origin_x - top - max_lh / 2.;
                (self.origin_x - baseline, axis)
            } else {
                (2. * top + max_lh - baseline, top + max_lh / 2.)
            };
            let mut l_start = usize::MAX;
            let mut l_end = 0usize;
            let mut break_at = None;

            let mut left: Option<Glyph> = None;
            for &idx in &order {
                let it = &visual_slice[idx];
                if let Some((img_node, res, iw, ih, ph, _)) = it.image_box {
                    self.push_box(LayoutBox {
                        kind: BoxKind::Image,
                        node: img_node,
                        page: self.page,
                        resource: res.unwrap_or(usize::MAX),
                        start: it.glyph.cluster_start,
                        end: it.glyph.cluster_end,
                        x: if vertical {
                            line_x + (max_lh - iw) * 0.5
                        } else {
                            pen
                        },
                        y: if vertical { pen } else { line_y + max_lh - ih },
                        width: iw,
                        height: ih,
                        border_width: if ph { 1.0 } else { 0.0 },
                        background: if ph { 0xeeee_eeff } else { 0 },
                        border_color: if ph { 0x8888_88ff } else { 0 },
                        flags: u32::from(ph) * BOX_IMAGE_PLACEHOLDER,
                    });
                }
                let mut g = it.glyph;
                g.bidi_level = line_level(idx);
                g.page = self.page;
                ruby::hide(&mut g);
                if let (Some(font), Some(left)) = (&self.font, left.replace(g)) {
                    pen += font.line_kerning(&left, &g);
                }
                if vertical {
                    g.x = if g.flags & GLYPH_SIDEWAYS != 0 {
                        sideways
                    } else {
                        upright
                    };
                    g.baseline = pen;
                } else {
                    g.x = pen;
                    g.baseline = baseline;
                }
                g.clip_left = cor_x;
                g.clip_right = g.clip_left + cor_w;
                pen += g.advance;
                pen += extra(idx);
                self.last_offset = self.last_offset.max(g.cluster_end);
                // A break behind hidden or floating text does not add that
                // text to the line.
                if it.markup_break() {
                    break_at = Some(g.cluster_start);
                } else {
                    l_start = l_start.min(g.cluster_start);
                    l_end = l_end.max(g.cluster_end);
                }
                // Image and forced-break items participate in line metrics,
                // but have no text span to expose as a selectable glyph.
                if text(&it) {
                    self.glyphs.push(g);
                }
            }
            if l_start == usize::MAX {
                l_start = break_at.unwrap_or(block_src_start);
                l_end = l_start;
            }
            let glyph_count = self.glyphs.len() - line_start_glyph;
            let page_idx = self.current_page_index();
            let p_rec = &mut self.pages[page_idx];
            p_rec.start = p_rec.start.min(l_start);
            p_rec.end = p_rec.end.max(l_end);
            // The spare advance behind the last glyph is not occupied.
            let mut shown = order.iter().map(|&i| &visual_slice[i]).filter(text);
            let inline_extent = match (self.glyphs.get(line_start_glyph), shown.next_back()) {
                (Some(first), Some(_)) => {
                    let last = self.glyphs[self.glyphs.len() - 1];
                    let at = |g: &Glyph| if vertical { g.baseline } else { g.x };
                    at(first) + (at(&last) + last.advance - at(first))
                }
                _ => pen,
            };
            if glyph_count != 0 {
                p_rec.line_count += 1;
                self.lines.push(Line {
                    start: l_start,
                    end: l_end,
                    glyph_start: line_start_glyph,
                    glyph_count,
                    y: line_y,
                    page: self.page,
                    x: line_x,
                    width: line_w,
                    height: line_h,
                });
            }
            if self.lines.len() > first_line {
                self.note_semantics(first_line, first_node, raw_line);
            }
            self.note_inline(inline_extent);
            self.cursor_block += max_lh;
            is_first_line = false;
            cursor = end;
            if let Some(gap) = prose {
                let more = items[end..].iter().any(|it| !it.markup_break());
                let paragraph = self.source.kind(owner_node) == NodeKind::Paragraph;
                let ends = if more {
                    forced_break
                } else {
                    !paragraph && !mode.soft && tail.is_none()
                };
                if ends {
                    self.cursor_block += gap;
                }
            }
            // Skip single trailing horizontal space after soft wrap.
            while cursor < items.len() && items[cursor].is_space && !forced_break {
                cursor += 1;
            }
        }
        if let (Some((node, _)), Some(at)) = (tail, continuation) {
            let rtl = (items.iter().rev())
                .find(|item| item.glyph.cluster_start < at)
                .filter(|item| !char::from_u32(item.glyph.codepoint).is_some_and(separates))
                .map(|item| item.rtl);
            let frame = self
                .frames
                .last_mut()
                .ok_or_else(|| Error::format("Missing inline continuation frame"))?;
            frame.phase = FramePhase::LongRun {
                node,
                at,
                end: block_src_end,
                rtl,
                full_window,
                raw_window: mode.raw_window.filter(|window| at < window.end),
            };
        }
        Ok(())
    }

    /// Record the lines from `first` on. Titles cover their outermost element
    /// and raw lines cover themselves. Consecutive lines with the same owner
    /// share one record.
    fn note_semantics(&mut self, first: usize, node: usize, raw: Option<SourceBreak>) {
        let html = self
            .source
            .image_document()
            .filter(|doc| doc.format() == Format::Html);
        let range = |node: usize| {
            let start = self.source.start(node).unwrap_or(self.last_offset);
            (start, self.source.end(node).unwrap_or(start))
        };
        let (kind, node, (start, end)) = if let Some(part) = raw {
            (part.kind, part.node, (part.start, part.end))
        } else if let Some(root) = self.title_root(node) {
            (BlockKind::Title, root, range(root))
        } else {
            let lines = self.lines.get(first).zip(self.lines.last());
            let (start, end) = lines.map_or_else(|| range(node), |(a, b)| (a.start, b.end));
            // Standalone HTML retains inline elements. The first visual glyph
            // may belong to a text node that covers only part of this line.
            let owner = if html.is_some() {
                std::iter::successors(Some(node), |&at| self.source.parent(at))
                    .take_while(|&at| {
                        !matches!(self.source.kind(at), NodeKind::Chapter | NodeKind::Document)
                    })
                    .find(|&at| {
                        let (lo, hi) = range(at);
                        lo <= start && end <= hi
                    })
                    .unwrap_or(node)
            } else {
                node
            };
            (BlockKind::Body, owner, (start, end))
        };
        let block = LayoutBlock {
            kind,
            node,
            start,
            end,
            page: self.page,
            line_start: first,
            line_count: self.lines.len() - first,
            chapter_index: self.cur_chapter,
            starts_chapter: std::mem::take(&mut self.chapter_started),
        };
        if let Some(last) = self.blocks.last_mut()
            && !block.starts_chapter
            && (last.kind, last.node, last.page) == (kind, node, block.page)
            && last.chapter_index == block.chapter_index
            && last.line_start + last.line_count == first
            && (kind == BlockKind::Body || (last.start, last.end) == (start, end))
            // A projected newline separates blocks, even within the same
            // inline element. Soft wraps can leave a gap of spaces.
            && !html.is_some_and(|doc| {
                doc.text()
                    .as_bytes()
                    .get(last.end..start)
                    .is_some_and(|gap| gap.contains(&b'\n'))
            })
        {
            last.line_count += block.line_count;
            last.end = end;
        } else {
            self.blocks.push(block);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_inline_run(
        &self,
        run: &InlineRun,
        para_start: usize,
        paragraph: &str,
        boundaries: &[u8],
        bidi: &BidiAnalysis,
        scalar_base: usize,
        vertical: bool,
        purpose: RunPurpose,
        owners: &[(usize, usize)],
        out: &mut Vec<PlacedGlyphItem>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        // A block nested under an inline wrapper establishes a local
        // writing mode, while its inline siblings keep the host direction.
        let vertical = if let Some(block) = self.source.parent(run.node)
            && self.source.style(block).display == CssDisplay::Block
            && self
                .source
                .parent(block)
                .is_some_and(|parent| self.source.style(parent).display == CssDisplay::Inline)
        {
            self.source.style(block).writing_mode.is_vertical()
        } else {
            vertical
        };
        let chars: Vec<(usize, char)> = run.text.char_indices().collect();
        if chars.is_empty() {
            return Ok(());
        }
        let pref_fams: Vec<&str> = run
            .style
            .family
            .split(',')
            .map(|f| f.trim().trim_matches(['\'', '"']))
            .filter(|f| !f.is_empty())
            .collect();
        let mut faces = Vec::new();
        // A grapheme can cross inline style boundaries. Select a common face
        // for the complete cluster while retaining the style on each scalar.
        let mut left = para_start;
        let mut right = para_start + run.text.len();
        while left > 0 && boundaries[left] & BOUNDARY_GRAPHEME == 0 {
            left -= 1;
        }
        while right < paragraph.len() && boundaries[right] & BOUNDARY_GRAPHEME == 0 {
            right += 1;
        }
        if let Some(font) = &self.font
            && font.count() > 1
        {
            faces.reserve_exact(chars.len());
            let chapter = self.source.chapter_of(run.node);
            // Fonts of a book are searched one by one, so remember letters.
            let mut ascii = [None; 128];
            let mut known = std::collections::HashMap::new();
            let mut pick = |s: &str| {
                let search = || {
                    font.pick_scoped_face(s, &pref_fams, run.style.bold, run.style.italic, chapter)
                };
                if let [byte] = s.as_bytes() {
                    return *ascii[usize::from(*byte)].get_or_insert_with(search);
                }
                let mut chars = s.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => *known.entry(c).or_insert_with(search),
                    _ => search(),
                }
            };
            for (offset, cluster) in paragraph[left..right].grapheme_indices(true) {
                let base = left + offset;
                // The face list already counts all preceding scalars in
                // this run, including hidden controls. Only RTL text needs
                // a lookup of the mirrored form.
                let level = bidi.line_level(scalar_base + faces.len());
                let odd = level != u32::MAX && level & 1 == 1;
                let shown = |ch: char| {
                    if odd {
                        char::from_u32(crate::text::bidi_mirror(u32::from(ch))).unwrap_or(ch)
                    } else {
                        ch
                    }
                };
                let shared = if odd {
                    let first = cluster.chars().next().unwrap();
                    if first.len_utf8() == cluster.len() {
                        pick(shown(first).encode_utf8(&mut [0; 4]))
                    } else {
                        pick(&cluster.chars().map(shown).collect::<String>())
                    }
                } else {
                    pick(cluster)
                };
                for (at, ch) in cluster.char_indices() {
                    if !(para_start..para_start + run.text.len()).contains(&(base + at)) {
                        continue;
                    }
                    // Hidden characters keep the first face.
                    let face = if hidden(ch) {
                        None
                    } else {
                        shared.or_else(|| pick(shown(ch).encode_utf8(&mut [0; 4])))
                    };
                    faces.push(face.unwrap_or(0));
                }
            }
        }
        let first_item = out.len();
        // A leading control can belong to the previous style, even when
        // the following visible mark must keep the current font size.
        let split_controls = left < para_start
            && hidden(chars[0].1)
            && out
                .last()
                .is_some_and(|item| item.glyph.size.to_bits() != run.style.font_size.to_bits());
        // Rotated text keeps its horizontal shape in a column. Clusters which
        // rotate only without a vertical alternate are resolved separately.
        let orientations = if vertical {
            column_orientations(&chars, &boundaries[para_start..], |at| {
                let source = run.source_start + at;
                match owners.partition_point(|(start, _)| *start <= source) {
                    0 => run.style.text_orientation,
                    next => self.source.style(owners[next - 1].1).text_orientation,
                }
            })
        } else {
            Vec::new()
        };
        let script = |i: usize| crate::text::script_of(u32::from(chars[i].1));
        // Separators such as U+2028 end a line within the text.
        let ends_line =
            |at: usize| at < paragraph.len() && boundaries[at] & BOUNDARY_MANDATORY != 0;
        let mut i = 0;
        while i < chars.len() {
            let local_b = chars[i].0;
            let tab = chars[i].1 == '\t';
            let orientation = orientations.get(i).copied();
            let face_idx = faces.get(i).copied().unwrap_or(0);
            // Both line fitting and intrinsic sizing measure each segment
            // between breaks. A final upright run can kern or form ligatures
            // across the breaks that were not taken.
            let layout_tables = self
                .font
                .as_ref()
                .is_some_and(|f| f.uses_layout_tables(face_idx));
            let segmented = layout_tables
                && (purpose == RunPurpose::Measure
                    || orientation.is_none_or(|o| o == ColumnOrientation::Rotated));
            let level = bidi.line_level(scalar_base + i);
            let mut j = i + 1;
            // The scalar is in the first cluster of the run.
            let mut first_cluster = true;
            let mut current = script(i).filter(|_| layout_tables);
            while j < chars.len() && !tab && chars[j].1 != '\t' {
                if layout_tables && let Some(next) = script(j) {
                    if current.is_some_and(|script| script != next) {
                        break;
                    }
                    current = Some(next);
                }
                let next_level = bidi.line_level(scalar_base + j);
                let own_cluster = boundaries[para_start + chars[j].0] & BOUNDARY_GRAPHEME != 0;
                first_cluster &= !own_cluster;
                // Removed controls and hidden characters of the first cluster
                // are only context for the text around them.
                let context = hidden(chars[j].1) && (next_level == u32::MAX || first_cluster);
                // Shapers of syllables attach joiners and marks to a control
                // in front.
                if (i == 0 && split_controls && !hidden(chars[j].1))
                    || (own_cluster
                        && hidden(chars[j - 1].1)
                        && crate::text::extends(chars[j].1)
                        && !crate::text::plain_script(&run.text[local_b..]))
                    || (!context
                        && (faces.get(j).copied().unwrap_or(0) != face_idx
                            || next_level != level
                            || orientations.get(j).copied() != orientation))
                    || ((segmented || (layout_tables && chars[j - 1].1 == '\u{ad}'))
                        && boundaries[para_start + chars[j].0] & BOUNDARY_LINE != 0
                        && !self.keeps_space(paragraph, para_start + chars[j].0, face_idx)
                        && !(run.style.hyphens == HyphensMode::None && chars[j - 1].1 == '\u{ad}'))
                {
                    break;
                }
                j += 1;
            }
            let slice_end = if j < chars.len() {
                chars[j].0
            } else {
                run.text.len()
            };
            let slice = &run.text[local_b..slice_end];
            let is_rtl = level != u32::MAX && level & 1 == 1;
            let base_flags = (u32::from(run.style.bold) * GLYPH_BOLD)
                | (u32::from(run.style.italic) * GLYPH_ITALIC)
                | (u32::from(run.style.underline) * GLYPH_UNDERLINE)
                | (u32::from(run.style.strike) * GLYPH_STRIKE)
                | (u32::from(vertical) * GLYPH_VERTICAL);

            if let Some(ref font) = self.font {
                let base_flags = font.synthetic_style(face_idx, base_flags);
                let mut opts = ShapeOptions::new(run.style.font_size);
                opts.style_flags = base_flags & (GLYPH_BOLD | GLYPH_ITALIC);
                opts.direction = if is_rtl {
                    Direction::Rtl
                } else {
                    Direction::Ltr
                };
                opts.control = control;
                if is_rtl {
                    // Arabic joining continues through a decoration boundary,
                    // even when different styles need separate glyph runs.
                    let before = paragraph[..para_start + local_b].chars().rev();
                    opts.context_before = line_shape::joining(before.map(u32::from));
                    let after = paragraph[para_start + slice_end..].chars();
                    opts.context_after = line_shape::joining(after.map(u32::from));
                }
                let mut upright =
                    orientation.is_some_and(|o| !matches!(o, ColumnOrientation::Rotated));
                // A tab is as wide as four spaces.
                let slice = if tab { " " } else { slice };
                let mut shaped = line_shape::shape_for_line(font, face_idx, slice, &opts, upright)?;
                if let Some(ColumnOrientation::Alternate(_)) = orientation {
                    let rotated = line_shape::shape_for_line(font, face_idx, slice, &opts, false)?;
                    if shaped
                        .iter()
                        .map(|g| g.glyph)
                        .eq(rotated.iter().map(|g| g.glyph))
                    {
                        shaped = rotated;
                        upright = false;
                    }
                }

                for (gi, sg) in shaped.iter().enumerate() {
                    let byte_in_run = local_b + sg.start;
                    let byte_end_in_run = local_b + sg.end;
                    let src_s = run.source_start
                        + byte_in_run.min(run.source_end.saturating_sub(run.source_start));
                    let src_e = run.source_start
                        + byte_end_in_run.min(run.source_end.saturating_sub(run.source_start));
                    let ch_here = if tab {
                        '\t'
                    } else {
                        slice[sg.start..].chars().next().unwrap_or(' ')
                    };
                    // Shaping has already mirrored the visual glyph. The SDK
                    // codepoint remains the original logical scalar.
                    let cp = ch_here as u32;
                    let b_idx = para_start + byte_in_run;
                    let scalar = i + chars[i..j].partition_point(|c| c.0 < byte_in_run);
                    let bidi_level = bidi.line_level(scalar_base + scalar);
                    let mut b_flag = boundaries.get(b_idx).copied().unwrap_or(BOUNDARY_GRAPHEME);
                    if run.style.hyphens == HyphensMode::None
                        && paragraph[..b_idx].ends_with('\u{ad}')
                    {
                        b_flag &= !BOUNDARY_LINE;
                    }
                    let mut flags = base_flags | sg.flags;
                    if bidi_level == u32::MAX {
                        flags |= GLYPH_HIDDEN;
                    }
                    if tab {
                        flags &= !GLYPH_SHAPED;
                    }
                    let glyph = sg.glyph;
                    if vertical && !upright {
                        flags |= GLYPH_SIDEWAYS;
                    }
                    let adv = if upright {
                        (-sg.advance_y).max(0.)
                    } else {
                        sg.advance_x
                    } * if tab { 4. } else { 1. };
                    let font_index = faces.get(scalar).copied().unwrap_or(face_idx);
                    let (mut offset_x, mut offset_y) = (sg.offset_x, sg.offset_y);
                    if upright
                        && let Some(metrics) =
                            font.column_glyph(font_index, glyph, run.style.font_size)
                    {
                        offset_x += metrics.origin[0];
                        offset_y += metrics.origin[1];
                    }
                    out.push(PlacedGlyphItem {
                        provider_break: None,
                        rtl: false,
                        changed_spelling: false,
                        glyph: Glyph {
                            start: src_s,
                            end: src_e,
                            codepoint: cp,
                            glyph,
                            x: 0.0,
                            baseline: 0.0,
                            advance: adv,
                            size: run.style.font_size,
                            page: self.page,
                            node: run.node,
                            color: run.style.color,
                            flags,
                            clip_left: 0.0,
                            clip_right: 0.0,
                            line_height: run.style.leading(),
                            cluster_start: src_s,
                            cluster_end: src_e,
                            boundaries: u32::from(b_flag),
                            font_index,
                            offset_x,
                            offset_y,
                            bidi_level,
                        },
                        // Multiple substitution can yield several glyphs for
                        // one scalar. Only its first glyph owns the preceding
                        // break. Splitting here would reshape it on both lines.
                        break_ok: (b_flag & BOUNDARY_LINE) != 0
                            && (gi == 0 || shaped[gi - 1].start != sg.start),
                        mandatory_break: ends_line(para_start + byte_end_in_run),
                        is_space: ch_here == ' ' || ch_here == '\t',
                        style_lang: run.style.lang.clone(),
                        style_hyphens: run.style.hyphens,
                        image_box: None,
                    });
                }
            } else {
                // No font supplied: fallback metric boxes with GLYPH_MISSING so pagination & hit-test still work.
                for (nth, (sub_b, ch_here)) in slice.char_indices().enumerate() {
                    let byte_in_run = local_b + sub_b;
                    let src_s = run.source_start + byte_in_run;
                    let src_e = (src_s + ch_here.len_utf8()).min(run.source_end.max(src_s));
                    let b_idx = para_start + byte_in_run;
                    let b_flag = boundaries.get(b_idx).copied().unwrap_or(BOUNDARY_GRAPHEME);
                    let em = run.style.font_size;
                    let adv =
                        if ch_here.is_ascii() { em * 0.55 } else { em } + run.style.letter_spacing;
                    out.push(PlacedGlyphItem {
                        provider_break: None,
                        rtl: false,
                        changed_spelling: false,
                        glyph: Glyph {
                            start: src_s,
                            end: src_e,
                            codepoint: ch_here as u32,
                            glyph: 0,
                            x: 0.0,
                            baseline: 0.0,
                            advance: adv.max(0.0),
                            size: em,
                            page: self.page,
                            node: run.node,
                            color: run.style.color,
                            flags: base_flags | GLYPH_MISSING,
                            clip_left: 0.0,
                            clip_right: 0.0,
                            line_height: run.style.leading(),
                            cluster_start: src_s,
                            cluster_end: src_e,
                            boundaries: u32::from(b_flag),
                            font_index: 0,
                            offset_x: 0.0,
                            offset_y: 0.0,
                            bidi_level: bidi.line_level(scalar_base + i + nth),
                        },
                        break_ok: (b_flag & BOUNDARY_LINE) != 0,
                        mandatory_break: ends_line(b_idx + ch_here.len_utf8()),
                        is_space: ch_here == ' ' || ch_here == '\t',
                        style_lang: run.style.lang.clone(),
                        style_hyphens: run.style.hyphens,
                        image_box: None,
                    });
                }
            }
            i = j;
        }
        for item in &mut out[first_item..] {
            let g = &mut item.glyph;
            let mut start = para_start + g.start.saturating_sub(run.source_start);
            let mut end = para_start + g.end.saturating_sub(run.source_start);
            while start > left && boundaries[start] & BOUNDARY_GRAPHEME == 0 {
                start -= 1;
                g.cluster_start = g.cluster_start.saturating_sub(1);
            }
            while end < right && boundaries[end] & BOUNDARY_GRAPHEME == 0 {
                end += 1;
                g.cluster_end += 1;
            }
        }
        if let Some(font) = &self.font {
            line_shape::track(&mut out[first_item..], run.style.letter_spacing);
            line_shape::adopt_controls(font, out, first_item);
        }
        // Only the first glyph of a shaped cluster owns its boundaries.
        for i in first_item + 1..out.len() {
            let shaped = out[i - 1].glyph.flags & out[i].glyph.flags & GLYPH_SHAPED != 0;
            if shaped && !hyphen::separate(&out[i - 1], &out[i]) {
                out[i].glyph.boundaries = 0;
            }
        }
        if left < para_start && first_item > 0 && first_item < out.len() {
            let end = (para_start..right)
                .find(|&at| boundaries[at] & BOUNDARY_GRAPHEME != 0)
                .unwrap_or(right);
            if vertical {
                let base = out[first_item - 1].glyph;
                let cluster_start = out[first_item].glyph.cluster_start;
                for item in out[first_item..]
                    .iter_mut()
                    .take_while(|item| item.glyph.cluster_start == cluster_start)
                {
                    item.glyph.flags =
                        (item.glyph.flags & !GLYPH_SIDEWAYS) | (base.flags & GLYPH_SIDEWAYS);
                }
            }
            self.join_inline_cluster(out, first_item, &paragraph[left..end], control)?;
        }
        // Intrinsic column measurement and line fitting both need the
        // style that owns a discretionary break. In particular, a dash
        // inside an upright span uses the span's vertical advance.
        if !owners.is_empty() {
            for item in &mut out[first_item..] {
                let idx = owners.partition_point(|(start, _)| *start <= item.glyph.start);
                if idx > 0 {
                    item.glyph.node = owners[idx - 1].1;
                    let own = self.source.style(item.glyph.node);
                    item.style_lang.clone_from(&own.lang);
                    item.style_hyphens = own.hyphens;
                    item.glyph.line_height = own.leading();
                }
            }
        }
        Ok(())
    }
}

/// How one scalar is set in a column.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ColumnOrientation {
    Upright,
    Rotated,
    /// Upright only if the font substitutes a vertical form for this cluster.
    Alternate(usize),
}

fn column_orientations(
    chars: &[(usize, char)],
    boundaries: &[u8],
    orientation: impl Fn(usize) -> TextOrientation,
) -> Vec<ColumnOrientation> {
    use icu_properties::{CodePointMapData, props::VerticalOrientation as Class};
    let classes = CodePointMapData::<Class>::new();
    let mut current = ColumnOrientation::Upright;
    chars
        .iter()
        .enumerate()
        .map(|(i, &(at, ch))| {
            // A cluster follows its first scalar.
            if i == 0
                || boundaries
                    .get(at)
                    .is_none_or(|b| b & BOUNDARY_GRAPHEME != 0)
            {
                current = match orientation(at) {
                    TextOrientation::Upright => ColumnOrientation::Upright,
                    TextOrientation::Sideways => ColumnOrientation::Rotated,
                    TextOrientation::Mixed => match classes.get(ch) {
                        Class::Upright | Class::TransformedUpright => ColumnOrientation::Upright,
                        Class::TransformedRotated => ColumnOrientation::Alternate(i),
                        _ => ColumnOrientation::Rotated,
                    },
                };
            }
            current
        })
        .collect()
}

/// Paint order of one page: decorations in document order, then the strips
/// of border layers from the thinnest to the widest.
fn box_order(a: &LayoutBox, b: &LayoutBox) -> std::cmp::Ordering {
    let border = |b: &LayoutBox| b.flags & BOX_BORDER != 0;
    let strips = |a: &LayoutBox, b: &LayoutBox| {
        (a.width.min(a.height))
            .total_cmp(&b.width.min(b.height))
            .then(a.y.total_cmp(&b.y))
            .then(a.x.total_cmp(&b.x))
            .then(a.background.cmp(&b.background))
    };
    border(a)
        .cmp(&border(b))
        .then(a.node.cmp(&b.node))
        .then_with(|| {
            if border(a) {
                strips(a, b)
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .then((a.kind as u32).cmp(&(b.kind as u32)))
}

/// The previous place to end a line, between words or else in a word.
fn earlier_break(items: &[PlacedGlyphItem], start: usize, end: usize) -> Option<usize> {
    let mut earlier = (start + 1..end).rev();
    opportunity(items, start, end).or_else(|| earlier.find(|i| separable(&items[*i])))
}

/// The previous line-breaking opportunity.
fn opportunity(items: &[PlacedGlyphItem], start: usize, end: usize) -> Option<usize> {
    let mut earlier = (start + 1..end).rev();
    earlier.find(|i| items[*i].break_ok && separable(&items[*i]))
}

fn separable(item: &PlacedGlyphItem) -> bool {
    let boundaries = item.glyph.boundaries;
    boundaries & u32::from(BOUNDARY_GRAPHEME) != 0
        && boundaries & u32::from(crate::text::BOUNDARY_GLUE) == 0
}

fn has_box_decoration(st: &ComputedStyle) -> bool {
    st.display == CssDisplay::TableCell
        || st.background.trailing_zeros() < 8
        || st.borders.iter().any(|b| border_width(*b) > 0.)
}

fn declares_inline(st: &ComputedStyle, vertical: bool) -> bool {
    let declared = if vertical { st.height } else { st.width };
    declared != CssLength::Auto
}

fn border_width(b: BorderSide) -> f32 {
    if matches!(b.style, BorderStyle::None | BorderStyle::Hidden) {
        0.0
    } else {
        b.width.max(0.0)
    }
}

fn border_style_flags(style: BorderStyle) -> u32 {
    match style {
        BorderStyle::Dashed => BOX_DASHED,
        BorderStyle::Dotted => BOX_DOTTED,
        BorderStyle::Double => BOX_DOUBLE,
        _ => 0,
    }
}

/// Level of every item in a line. All glyphs of a cluster share the level of
/// its first visible one.
fn cluster_levels(items: &[PlacedGlyphItem], level_of: impl Fn(usize) -> u32) -> Vec<u32> {
    let mut levels = Vec::with_capacity(items.len());
    for cluster in items.chunk_by(|a, b| !hyphen::separate(a, b)) {
        let range = levels.len()..levels.len() + cluster.len();
        let level = range
            .clone()
            .map(&level_of)
            .find(|&level| level != u32::MAX);
        levels.resize(range.end, level.unwrap_or(u32::MAX));
    }
    levels
}

/// Items of a line from left to right by UAX #9 L2. The glyphs of a cluster
/// keep their order. Removed controls have no place in the line and keep their
/// source ranges at the end.
fn visual_order(items: &[PlacedGlyphItem], levels: &[u32]) -> Vec<usize> {
    let mut start = 0;
    let (mut clusters, removed): (Vec<_>, Vec<_>) = items
        .chunk_by(|a, b| !hyphen::separate(a, b))
        .map(|cluster| {
            let range = start..start + cluster.len();
            start = range.end;
            range
        })
        .partition(|range| levels[range.start] != u32::MAX);
    let level = |range: &std::ops::Range<usize>| levels[range.start];
    let odd = clusters
        .iter()
        .map(level)
        .filter(|level| level & 1 == 1)
        .min();
    if let (Some(low), Some(high)) = (odd, clusters.iter().map(level).max()) {
        for limit in (low..=high).rev() {
            for run in clusters.chunk_by_mut(|a, b| (level(a) >= limit) == (level(b) >= limit)) {
                if level(&run[0]) >= limit {
                    run.reverse();
                }
            }
        }
    }
    clusters.into_iter().chain(removed).flatten().collect()
}
