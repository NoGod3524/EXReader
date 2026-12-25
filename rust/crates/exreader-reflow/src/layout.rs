// SPDX-License-Identifier: MIT

//! Reflow CSS layout, horizontal & vertical pagination, BiDi line reordering,
//! images, floats, tables, pre-paginated fixed viewports, semantic blocks, and
//! hit testing mirroring `include/exr/layout.h` and `src/layout.c`/`src/flow.c`.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

use exreader_core::bitmap::Bitmap;
use exreader_core::document::{Document, NodeKind, Resource, local_name, parse_viewport};
use exreader_core::error::{Control, Error, Result, check_cancelled};
use exreader_core::text::{Direction, resolve_path};
mod cjk;
mod fixed;
mod floats;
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
    BorderSide, BorderStyle, ClearSide, CombineUpright, ComputedStyle, CssDisplay, CssLength,
    FloatSide, HyphensMode, PositionMode, StyleSheet, TextAlign, title_element,
};
use crate::graphics::decode_image;
use crate::pager::images::{Dimensions, IMAGE_BYTES, PageImages};
use crate::text::{
    BOUNDARY_GRAPHEME, BOUNDARY_LINE, BOUNDARY_MANDATORY, BidiAnalysis, FontSet, GLYPH_BOLD,
    GLYPH_COMBINED, GLYPH_HIDDEN, GLYPH_ITALIC, GLYPH_MISSING, GLYPH_SHAPED, GLYPH_SIDEWAYS,
    GLYPH_STRIKE, GLYPH_UNDERLINE, GLYPH_VERTICAL, Glyph, Hyphenator, ShapeOptions,
    TextOrientation, WritingMode, is_kinsoku_no_end, is_kinsoku_no_start,
    is_vertical_upright_default, text_analyze,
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
/// The content area must fit one line and one and a half ems of text.
pub fn validate_config(config: &LayoutConfig) -> Result<()> {
    if config
        .user_css
        .as_ref()
        .is_some_and(|css| css.len() > 1024 * 1024)
    {
        return Err(Error::limit("User stylesheet exceeds 1 MiB"));
    }
    let o = &config.page;
    if !o.width.is_finite()
        || !o.height.is_finite()
        || !o.margin.is_finite()
        || o.margin < 0.0
        || o.width > 16_384.0
        || o.height > 16_384.0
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

impl Layout {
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
            return fixed.build_native_page(control);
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

        let writing_mode = detect_writing_mode(doc, &styles);
        let source = DocumentFlowSource::borrowed(doc, styles);
        let mut builder = FlowBuilder::new(
            Box::new(source),
            effective_font,
            config.clone(),
            images,
            writing_mode,
        );
        builder.run(control)?;
        Ok(builder.finish())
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
            if x >= line.x - 0.01
                && x <= line.x + line.width + 0.01
                && y >= line.y - 0.01
                && y <= line.y + line.height + 0.01
            {
                let glyphs = &self.glyphs[line.glyph_start..line.glyph_start + line.glyph_count];
                let off = hit_line_cluster(glyphs, line, x, y);
                return Some(TextPosition { part, offset: off });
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

fn detect_writing_mode(doc: &Document, styles: &StyleSheet) -> WritingMode {
    let nodes = doc.nodes();
    // Choose the viewport from the first visible content. A later local
    // writing-mode declaration cannot rotate preceding paragraphs.
    for (idx, node) in nodes.iter().enumerate() {
        if node.kind != NodeKind::Image
            && (node.kind != NodeKind::Text
                || node
                    .text
                    .as_deref()
                    .is_none_or(|text| text.trim().is_empty()))
        {
            continue;
        }
        let mut at = Some(idx);
        let mut mode = None;
        while let Some(i) = at {
            let st = styles.get(i);
            if st.display == CssDisplay::None {
                mode = None;
                break;
            }
            if matches!(
                st.display,
                CssDisplay::Block | CssDisplay::ListItem | CssDisplay::Table
            ) && !matches!(nodes[i].kind, NodeKind::Chapter | NodeKind::Document)
                && nodes[i]
                    .name
                    .as_deref()
                    .is_none_or(|tag| !matches!(local_name(tag), "html" | "body"))
            {
                mode = Some(st.writing_mode);
            }
            if nodes[i].kind == NodeKind::Chapter {
                if st.writing_mode_declared {
                    mode = Some(st.writing_mode);
                } else {
                    mode.get_or_insert(st.writing_mode);
                }
            }
            at = nodes[i].parent;
        }
        if let Some(mode) = mode {
            return mode;
        }
    }
    WritingMode::HorizontalTb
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
    fn raw_text(&self, node: usize) -> Option<String>;
    fn text_slice_controlled(
        &self,
        _node: usize,
        start: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> String;
    fn style(&self, node: usize) -> &ComputedStyle;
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

    fn raw_text(&self, node: usize) -> Option<String> {
        self.doc.get().nodes()[node].text.clone()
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
    fn raw_text(&self, node: usize) -> Option<String> {
        self.0.raw_text(node)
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
    first_page: bool,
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
    ml: f32,
    mr: f32,
    has_open_box: bool,
    /// A title advances the page once, before its own margin and padding.
    title_seen: bool,
    inline_batch: Vec<InlineAtom>,
}

#[derive(Clone, Copy)]
enum FramePhase {
    Enter,
    /// The explicit break was taken, but the node has not been laid out yet.
    AfterBreak,
    Children(Option<usize>),
    LongRun {
        node: usize,
        at: usize,
        end: usize,
    },
    Exit,
}

/// A raw line that introduces a new block within a single projected text node.
#[derive(Clone, Copy)]
struct SourceBreak {
    start: usize,
    kind: BlockKind,
    indented: bool,
}

fn source_line_kind(line: &str) -> BlockKind {
    let chars = line.chars().filter(|c| !matches!(c, ' ' | '\t'));
    let count = chars.clone().count();
    if count >= 3 && chars.clone().all(|c| matches!(c, '_' | '-' | '—' | '―')) {
        return BlockKind::Ornament;
    }
    if count <= 120
        && let Some(rest) = line.strip_prefix('第')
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
fn source_breaks(raw: &str, run: &InlineRun, breaks: &mut Vec<SourceBreak>) {
    use exreader_core::document::is_projection_space;
    let mut projected = run
        .text
        .char_indices()
        .filter(|(_, c)| !is_projection_space(*c));
    let mut previous_special = false;
    for line in raw.lines() {
        let line = line.trim_start_matches([' ', '\t', '\r']);
        let mut begin = None;
        for ch in line.chars().filter(|c| !is_projection_space(*c)) {
            let Some((offset, actual)) = projected.next() else {
                return;
            };
            if actual != ch {
                return;
            }
            begin.get_or_insert(run.source_start + offset);
        }
        let Some(start) = begin else { continue };
        let kind = source_line_kind(line);
        let indented = line.starts_with("　　");
        if kind != BlockKind::Body || indented || previous_special {
            breaks.push(SourceBreak {
                start,
                kind,
                indented,
            });
        }
        previous_special = kind != BlockKind::Body;
    }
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
    starts_chapter: bool,
    block_kind: BlockKind,
    breaks: Arc<[SourceBreak]>,
    next_break: usize,
    range: (usize, usize),
    tail: Option<(usize, usize)>,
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
    floats: Vec<FloatRect>,
    pending_floats: Vec<floats::PendingFloat>,
    local_resume: Option<orthogonal::Local>,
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
    edge: f32,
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
    Break {
        node: usize,
        offset: usize,
    },
}

fn style_heap(style: &ComputedStyle) -> usize {
    style.lang.capacity() + style.family.capacity()
}

impl InlineAtom {
    fn heap(&self) -> usize {
        match self {
            Self::Text(run) => run.text.capacity() + style_heap(&run.style),
            Self::Combined { text, style, .. } => text.capacity() + style_heap(style),
            Self::Image { style, .. } => style_heap(style),
            Self::Break { .. } => 0,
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
    changed_spelling: bool,
    kern: f32,
    glyph: Glyph,
    break_ok: bool,
    mandatory_break: bool,
    is_space: bool,
    no_start: bool,
    no_end: bool,
    style_lang: String,
    style_hyphens: HyphensMode,
    image_box: Option<(usize, Option<usize>, f32, f32, bool, u32)>,
}

pub(crate) struct FlowBuilder<'a> {
    source: Box<dyn FlowSource + 'a>,
    page_images: Option<std::rc::Rc<PageImages>>,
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
    cursor_block: f32, // Y down in horizontal, X progression from margin in vertical
    fragment_top: f32, // first local page may start below the outer page origin
    floats: Vec<FloatRect>,
    pending_floats: Vec<floats::PendingFloat>,
    local_resume: Option<orthogonal::Local>,
    /// Most floats that may be live at once; table cells receive the unused share of their row.
    float_budget: usize,
    float_peak: usize,
    float_depth: usize,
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
}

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
            cursor_block: 0.0,
            fragment_top: 0.0,
            floats: Vec::new(),
            pending_floats: Vec::new(),
            local_resume: None,
            float_budget: 128,
            float_peak: 0,
            float_depth: 0,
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
        sub.context_depth = self.context_depth + 1;
        sub.allow_breaks = false;
        sub.cur_chapter = self.cur_chapter;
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
        let writing_mode = detect_writing_mode(&doc, &styles);
        let source = DocumentFlowSource::owned(doc, styles);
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
        let x = style.margin[3];
        let width = (builder.content_w - x - style.margin[1]).max(1.0);
        builder.layout_inline_or_children(0, x, width, &style, control)?;
        check_cancelled(control)?;
        Ok((builder.lines, builder.glyphs))
    }

    pub(crate) fn from_stream_source(
        source: Box<dyn FlowSource + 'a>,
        font: Option<Arc<FontSet>>,
        config: LayoutConfig,
        images: Arc<Vec<(usize, Bitmap)>>,
        writing_mode: WritingMode,
    ) -> Self {
        let mut builder = Self::new(source, font, config, images, writing_mode);
        builder.streaming = true;
        if builder.source.image_document().is_some() {
            builder.page_images = Some(std::rc::Rc::default());
        }
        builder
    }

    fn run(&mut self, control: Option<&Control<'_>>) -> Result<()> {
        let total_text = self.source.text_len() as u64;
        if let Some(ctrl) = control {
            ctrl.poll(exreader_core::error::Stage::Layout, 0, total_text)?;
        }
        let spine = self.source.spine_chapters();
        if spine.is_empty() && self.source.node_count() > 0 {
            self.cur_chapter = 1;
            self.chapter_started = true;
            self.layout_block_node(0, 0.0, self.inline_capacity(), control)?;
        } else {
            for (pos, (ch_idx, root)) in spine.into_iter().enumerate() {
                if let Some(ctrl) = control {
                    ctrl.poll(
                        exreader_core::error::Stage::Layout,
                        self.last_offset.min(self.source.text_len()) as u64,
                        total_text,
                    )?;
                }
                if pos > 0 && self.has_page_content() && self.allow_breaks {
                    self.advance_floats(control)?;
                }
                self.cur_chapter = ch_idx + 1;
                self.chapter_started = true;
                self.layout_block_node(root, 0.0, self.inline_capacity(), control)?;
            }
        }
        if let Some(ctrl) = control {
            ctrl.poll(exreader_core::error::Stage::Layout, total_text, total_text)?;
        }
        while !self.pending_floats.is_empty() {
            self.advance_floats(control)?;
        }
        // Close trailing page spans.
        let total_text = self.source.text_len();
        if let Some(last) = self.pages.last_mut() {
            last.end = total_text;
        }
        Ok(())
    }

    fn finish(self) -> Layout {
        let count = self.pages.len();
        let source_overlaps = self.pages.windows(2).any(|p| p[0].end > p[1].start);
        Layout {
            width: self.page_w,
            height: self.page_h,
            writing_mode: self.writing_mode,
            pages: self.pages,
            lines: self.lines,
            glyphs: self.glyphs,
            boxes: self.boxes,
            blocks: self.blocks,
            page_kinds: vec![PageKind::Body; count],
            fixed_viewport: FixedViewport::default(),
            positioned: None,
            paints: Vec::new(),
            images: self.images,
            font: self.font,
            source_overlaps,
            toc_entries: Vec::new(),
            toc_labels: Vec::new(),
            toc_row_boxes: Vec::new(),
        }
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
        let result = self.advance_page(control).and_then(|mut page| {
            if let (Some(layout), Some(assets), Some(doc)) =
                (&mut page, &self.page_images, self.source.image_document())
            {
                layout.images =
                    assets.finish(doc, &layout.boxes, self.config.decode_image.as_ref())?;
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

    fn advance_page(&mut self, control: Option<&Control<'_>>) -> Result<Option<Layout>> {
        if !self.streaming {
            return Err(Error::argument("Layout is not in streaming mode"));
        }
        loop {
            if let Some(page) = self.ready_pages.pop_front() {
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
            floats: self.floats.clone(),
            pending_floats: self.pending_floats.clone(),
            local_resume: self.local_resume.clone(),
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

    pub(crate) fn stream_position(&self) -> usize {
        self.stream_page_count
    }

    pub(crate) fn restore_checkpoint(&mut self, cp: FlowCheckpoint) {
        if let Some(assets) = &self.page_images {
            assets.clear();
        }
        self.page = cp.page;
        self.cursor_block = cp.cursor_block;
        self.floats = cp.floats;
        self.pending_floats = cp.pending_floats;
        self.local_resume = cp.local_resume;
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
        if self.table_resume.is_some() {
            return table::step_table_streaming(self, control);
        }
        if let Some(job) = self.resume.take() {
            return self.place_lines(job, control);
        }
        if self.frames.is_empty() {
            if self.spine_pos < self.spine.len() {
                let (ch_idx, root) = self.spine[self.spine_pos];
                if self.spine_pos > 0 && self.has_page_content() && self.allow_breaks {
                    self.advance_floats(control)?;
                }
                self.cur_chapter = if ch_idx == usize::MAX { 1 } else { ch_idx + 1 };
                self.chapter_started = true;
                self.spine_pos += 1;
                let st = self.source.style(root).clone();
                self.frames.push(FlowFrame {
                    node: root,
                    avail_x: 0.0,
                    avail_w: self.inline_capacity(),
                    inner_x: 0.0,
                    inner_w: 0.0,
                    st,
                    phase: FramePhase::Enter,
                    start_page: 0,
                    start_pos: 0.0,
                    min_block_size: 0.0,
                    pad_b: 0.0,
                    mb: 0.0,
                    ml: 0.0,
                    mr: 0.0,
                    has_open_box: false,
                    title_seen: false,
                    inline_batch: Vec::new(),
                });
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
            FramePhase::Enter | FramePhase::AfterBreak => self.stream_frame_enter(idx, control),
            FramePhase::Children(_) => self.stream_frame_children(idx, control),
            FramePhase::LongRun { node, at, end } => {
                self.stream_long_run(idx, node, at, end, control)
            }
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
            if self.source.style(node).display == CssDisplay::None {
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
        node: usize,
        at: usize,
        end: usize,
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
        let lines = (self.block_capacity() / (style.font_size * style.line_height).max(1.)).ceil();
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
        let text = loop {
            check_cancelled(control)?;
            let limit = at.saturating_add(window).min(end);
            let text = self.source.text_slice_controlled(node, at, limit, control);
            self.take_source_error()?;
            if text.is_empty() {
                return Err(Error::format("Missing paragraph continuation"));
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
        let finish = at + text.len();
        let atom = InlineAtom::Text(InlineRun {
            text,
            node,
            source_start: at,
            source_end: finish,
            style: self.source.style(node).clone(),
        });
        self.frames[idx].phase = FramePhase::Exit;
        self.layout_inline_atoms(
            owner,
            &[atom],
            x,
            width,
            &style,
            Some((node, finish, end)),
            control,
        )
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
                style.margin[side] = (percentage * 0.01) * basis;
            }
            // Floating boxes resolve percentage padding only after intrinsic
            // sizing. Its unresolved value is needed for the intrinsic inset.
            if style.float_side == FloatSide::None
                && let Some(percent) = style.padding_pct[side]
            {
                style.padding[side] = (percent * 0.01) * basis;
            }
        }
    }

    fn break_before_block(&self, style: &ComputedStyle) -> bool {
        self.allow_breaks
            && (self.pending_break_after
                || (style.page_break_before && self.cursor_block > self.fragment_top))
    }

    fn can_break_page(&self) -> bool {
        self.allow_breaks && self.has_page_content()
    }

    // A block which advances an EPUB page also gives the page its source
    // start, even if padding or an empty child precedes the first line.
    fn open_page_at(&mut self, node: usize) {
        let epub = self
            .source
            .image_document()
            .is_some_and(|doc| doc.format() == exreader_core::error::Format::Epub);
        if !epub || self.has_page_content() {
            return;
        }
        if let Some(start) = self.source.start(node) {
            let at = self.current_page_index();
            let page = &mut self.pages[at];
            page.start = page.start.max(start);
            page.end = page.end.max(start);
            self.page_opened = true;
        }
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
        let title = !std::mem::replace(&mut self.frames[idx].title_seen, true)
            && self.opens_title(node_idx, &st);
        if title {
            self.start_chapter();
        }
        if self.break_before_block(&st) || (title && self.can_break_page()) {
            self.frames[idx].phase = FramePhase::AfterBreak;
            self.advance_floats(control)?;
            self.open_page_at(node_idx);
            // The start margin belongs to the previous page. Keep the
            // block's padding and border on the new page.
            let side = self.block_start_side();
            self.frames[idx].st.margin[side] = 0.;
            self.frames[idx].st.margin_pct[side] = 0.;
            self.frames[idx].st.page_break_before = false;
            self.frames[idx].phase = FramePhase::Enter;
            // Re-enter on the next request, without decoding the next page's
            // images or charging its layout work to the current page.
            return Ok(());
        }
        if self.honor_absolute && st.position == PositionMode::Absolute {
            self.layout_absolute(node_idx, avail_x, st, control)?;
            self.frames.pop();
            return Ok(());
        }
        // Suspend before the blocked frame instead of materializing an
        // entire intervening run of float-only pages in a single checkpoint.
        if self.wait_for_float(st.clear_side, &st, avail_x, avail_w) {
            self.advance_floats(control)?;
            return Ok(());
        }
        self.clear_pending(st.clear_side, control)?;
        if st.clear_side != ClearSide::None && self.source.kind(node_idx) == NodeKind::Break {
            self.frames.pop();
            return Ok(());
        }
        if st.float_side != FloatSide::None && !self.writing_mode.is_vertical() {
            self.layout_float(node_idx, avail_x, avail_w, &st, control)?;
            self.frames.pop();
            return Ok(());
        }
        if self.local_mode(node_idx, &st) {
            self.local_block(node_idx, avail_x, avail_w, control)?;
            if self.local_resume.is_none() {
                self.frames.pop();
            }
            return Ok(());
        }
        let kind = self.source.kind(node_idx);
        // Table markup may be restyled as an ordinary block. Its rows and
        // cells then participate in normal flow, without column allocation.
        if st.display == CssDisplay::Table {
            self.layout_table(node_idx, avail_x, avail_w, &st, control)?;
            self.frames.pop();
            return Ok(());
        }
        if kind == NodeKind::Image {
            self.layout_block_image(node_idx, avail_x, avail_w, &st, control)?;
            self.frames.pop();
            return Ok(());
        }
        let vertical = self.writing_mode.is_vertical();
        let rl = self.writing_mode == WritingMode::VerticalRl;
        let pad_l = st.padding[3].max(0.0) + border_width(st.borders[3]);
        let pad_r = st.padding[1].max(0.0) + border_width(st.borders[1]);
        let pad_t = st.padding[0].max(0.0) + border_width(st.borders[0]);
        let pad_b = st.padding[2].max(0.0) + border_width(st.borders[2]);
        let (
            mt,
            mb,
            ml,
            mr,
            box_inline_start,
            box_inline_size,
            inner_x,
            inner_w,
            pad_blk_start,
            pad_blk_end,
            min_block_size,
        ) = if vertical {
            let m_top = st.margin[0].max(0.0);
            let m_bot = st.margin[2].max(0.0);
            let m_bs = if rl {
                st.margin[1].max(0.0)
            } else {
                st.margin[3].max(0.0)
            };
            let m_be = if rl {
                st.margin[3].max(0.0)
            } else {
                st.margin[1].max(0.0)
            };
            let p_bs = if rl { pad_r } else { pad_l };
            let p_be = if rl { pad_l } else { pad_r };
            let (box_y, box_h) =
                Self::vertical_inline_box(&st, avail_x, avail_w, pad_t + pad_b, m_top, m_bot);
            let min_bs = match st.width {
                CssLength::Px(v) if v > 0.0 => v + p_bs + p_be,
                CssLength::Percent(p) if p > 0.0 => self.content_w * p / 100.0 + p_bs + p_be,
                _ => 0.0,
            };
            (
                m_bs,
                m_be,
                m_top,
                m_bot,
                box_y,
                box_h,
                box_y + pad_t,
                (box_h - pad_t - pad_b).max(1.0),
                p_bs,
                p_be,
                min_bs,
            )
        } else {
            let m_top = st.margin[0].max(0.0);
            let m_bot = st.margin[2].max(0.0);
            let m_left = st.margin[3].max(0.0);
            let m_right = st.margin[1].max(0.0);
            let (box_x, box_w) =
                Self::horizontal_inline_box(&st, avail_x, avail_w, pad_l + pad_r, m_left, m_right);
            let min_bs = self.reflow_block_height(&st, pad_t + pad_b);
            (
                m_top,
                m_bot,
                m_left,
                m_right,
                box_x,
                box_w,
                box_x + pad_l,
                (box_w - pad_l - pad_r).max(1.0),
                pad_t,
                pad_b,
                min_bs,
            )
        };
        if mt > 0.0 {
            self.cursor_block += mt;
        }
        let has_box = (pad_blk_end > 0. && self.paginated_epub())
            || st.display == CssDisplay::TableCell
            || st.background != 0
            || st.borders.iter().any(|b| border_width(*b) > 0.0);
        if self.block_needs_break(st.display, min_block_size, pad_blk_start + pad_blk_end) {
            self.advance_floats(control)?;
            self.open_page_at(node_idx);
        }
        let start_page = self.page;
        let start_pos = self.cursor_block;
        if has_box {
            self.open_blocks.push(OpenBlockBox {
                node: node_idx,
                inline_start: box_inline_start,
                inline_size: box_inline_size,
                start_pos,
                first_page: true,
                box_insert_at: self.boxes.len(),
                st: st.clone(),
            });
        }
        if pad_blk_start > 0.0 {
            self.cursor_block += pad_blk_start;
        }
        let has_block_child = self.node_has_block_children(node_idx);
        if has_block_child {
            {
                let frame = &mut self.frames[idx];
                frame.start_page = start_page;
                frame.start_pos = start_pos;
                frame.min_block_size = min_block_size;
                frame.pad_b = pad_blk_end;
                frame.mb = mb;
                frame.ml = ml;
                frame.mr = mr;
                frame.has_open_box = has_box;
                frame.inner_x = inner_x;
                frame.inner_w = inner_w;
                frame.inline_batch.clear();
                frame.phase = FramePhase::Children(self.source.first_child(node_idx));
            }
        } else {
            {
                let frame = &mut self.frames[idx];
                frame.start_page = start_page;
                frame.start_pos = start_pos;
                frame.min_block_size = min_block_size;
                frame.pad_b = pad_blk_end;
                frame.mb = mb;
                frame.ml = ml;
                frame.mr = mr;
                frame.has_open_box = has_box;
                frame.inner_x = inner_x;
                frame.inner_w = inner_w;
            }
            if let Some((node, at, end)) = self.long_leaf(node_idx) {
                self.frames[idx].phase = FramePhase::LongRun { node, at, end };
            } else {
                self.frames[idx].phase = FramePhase::Exit;
                self.layout_inline_or_children(node_idx, inner_x, inner_w, &st, control)?;
            }
        }
        Ok(())
    }

    fn stream_frame_children(&mut self, idx: usize, control: Option<&Control<'_>>) -> Result<()> {
        check_cancelled(control)?;
        let node_idx = self.frames[idx].node;
        let st = self.frames[idx].st.clone();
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
            let is_blk = matches!(
                cst.display,
                CssDisplay::Block
                    | CssDisplay::ListItem
                    | CssDisplay::Table
                    | CssDisplay::TableRow
                    | CssDisplay::TableHeaderGroup
                    | CssDisplay::TableRowGroup
                    | CssDisplay::TableCell
            ) || self.source.kind(c) == NodeKind::Image
                || cst.float_side != FloatSide::None
                || (cst.clear_side != ClearSide::None && self.source.kind(c) == NodeKind::Break)
                || (self.honor_absolute && cst.position == PositionMode::Absolute);
            if is_blk {
                if !self.frames[idx].inline_batch.is_empty()
                    && !self.can_keep_inline(
                        &self.frames[idx].inline_batch,
                        &st,
                        &cst,
                        inner_w,
                        control,
                    )?
                {
                    let atoms = std::mem::take(&mut self.frames[idx].inline_batch);
                    self.layout_inline_atoms(
                        node_idx, &atoms, inner_x, inner_w, &st, None, control,
                    )?;
                }
                self.frames.push(FlowFrame {
                    node: c,
                    avail_x: inner_x,
                    avail_w: inner_w,
                    inner_x: 0.0,
                    inner_w: 0.0,
                    st: cst,
                    phase: FramePhase::Enter,
                    start_page: 0,
                    start_pos: 0.0,
                    min_block_size: 0.0,
                    pad_b: 0.0,
                    mb: 0.0,
                    ml: 0.0,
                    mr: 0.0,
                    has_open_box: false,
                    title_seen: false,
                    inline_batch: Vec::new(),
                });
            } else if self.frames[idx].inline_batch.is_empty()
                && following.is_none()
                && let Some((node, at, end)) = self.long_leaf(c)
            {
                // A preceding float is out of flow. Its following text can
                // still be shaped incrementally without a paragraph-sized checkpoint.
                self.frames[idx].phase = FramePhase::LongRun { node, at, end };
            } else {
                let mut batch = std::mem::take(&mut self.frames[idx].inline_batch);
                self.collect_inline_atoms(c, &mut batch, control);
                self.frames[idx].inline_batch = batch;
            }
            return Ok(());
        }
        if !self.frames[idx].inline_batch.is_empty() {
            let atoms = std::mem::take(&mut self.frames[idx].inline_batch);
            self.layout_inline_atoms(node_idx, &atoms, inner_x, inner_w, &st, None, control)?;
        }
        self.frames[idx].phase = FramePhase::Exit;
        Ok(())
    }

    fn stream_frame_exit(&mut self, idx: usize, control: Option<&Control<'_>>) -> Result<()> {
        let frame = self.frames.pop().expect("frame exists");
        if frame.pad_b > 0.0 {
            self.cursor_block += frame.pad_b;
        }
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
        let node_idx = frame.node;
        if frame.mb > 0.0 {
            self.cursor_block += frame.mb;
        }
        if break_after && self.allow_breaks {
            self.request_block_break(node_idx, control)?;
        }
        let _ = idx;
        Ok(())
    }

    // A break after the last child occurs after closing the containing
    // block's padding and border, without creating an empty tail fragment.
    fn request_block_break(&mut self, node: usize, control: Option<&Control<'_>>) -> Result<()> {
        // In an EPUB a break-after is consumed by the next visible
        // block or run, after its start margin. It survives empty parents,
        // coalesces with break-before, and has no effect at end of spine.
        if self
            .source
            .image_document()
            .is_some_and(|doc| doc.format() == exreader_core::error::Format::Epub)
        {
            self.pending_break_after = true;
            return Ok(());
        }
        if !self.has_page_content() {
            return Ok(());
        }
        if let Some(end) = self.source.end(node)
            && let Some(parent) = self.open_blocks.last_mut()
            && self.source.end(parent.node) == Some(end)
        {
            parent.st.page_break_after = true;
            Ok(())
        } else {
            self.advance_floats(control)
        }
    }

    fn reflow_block_height(&self, style: &ComputedStyle, insets: f32) -> f32 {
        // Paginated EPUB blocks grow with their contents. This includes
        // empty blocks and runs of markup breaks, which have no line box.
        // Fixed positioning and local layout still use declared heights.
        if !self.honor_absolute
            && self.allow_breaks
            && self
                .source
                .image_document()
                .is_some_and(|doc| doc.format() == exreader_core::error::Format::Epub)
        {
            return 0.;
        }
        match style.height {
            CssLength::Px(v) if v > 0. => v + insets,
            CssLength::Percent(p) if p > 0. => self.content_h * p / 100. + insets,
            _ => 0.,
        }
    }

    fn inside_flow_cell(&self) -> bool {
        self.open_blocks
            .last()
            .is_some_and(|ob| ob.st.display == CssDisplay::TableCell)
    }

    fn block_needs_break(&self, display: CssDisplay, min_size: f32, insets: f32) -> bool {
        if !self.allow_breaks {
            return false;
        }
        // Check after advancing each top margin, including empty blocks.
        // If that step overflowed, resume on a new page with the block's
        // padding and bottom margin still to come.
        let in_cell = self.inside_flow_cell();
        let check_insets = display == CssDisplay::TableCell || in_cell || self.paginated_epub();
        let required = if check_insets {
            min_size.max(insets) + self.open_bottom_inset()
        } else {
            min_size
        };
        (required > 0. || check_insets)
            && self.cursor_block + required > self.block_capacity() + 0.01
            && (self.has_page_content() || (in_cell && self.cursor_block > self.fragment_top))
    }

    // Even a transparent block can reserve bottom padding on every
    // fragment. Retain its geometry in the stack but emit no painted box.
    fn paginated_epub(&self) -> bool {
        !self.writing_mode.is_vertical()
            && self.allow_breaks
            && !self.honor_absolute
            && self
                .source
                .image_document()
                .is_some_and(|doc| doc.format() == exreader_core::error::Format::Epub)
    }

    fn open_bottom_inset(&self) -> f32 {
        if self.writing_mode.is_vertical() {
            return 0.;
        }
        self.open_blocks
            .iter()
            .map(|ob| ob.st.padding[2] + border_width(ob.st.borders[2]))
            .sum()
    }

    fn finalize_open_block(&mut self, ob: &OpenBlockBox, is_last: bool) {
        if ob.st.display != CssDisplay::TableCell
            && ob.st.background == 0
            && !ob.st.borders.iter().any(|b| border_width(*b) > 0.)
        {
            return;
        }
        let mut end_pos = self.cursor_block.min(self.block_capacity());
        if !is_last && !self.writing_mode.is_vertical() {
            let inset: f32 = self
                .open_blocks
                .iter()
                .take_while(|parent| parent.node != ob.node)
                .map(|parent| parent.st.padding[2] + border_width(parent.st.borders[2]))
                .sum();
            end_pos = self.block_capacity() - inset;
        }
        if end_pos <= ob.start_pos {
            return;
        }
        let vertical = self.writing_mode.is_vertical();
        let rl = self.writing_mode == WritingMode::VerticalRl;
        let (bx, by, bw, bh) = if vertical {
            let w = end_pos - ob.start_pos;
            let x = if rl {
                self.page_w - self.margin - end_pos
            } else {
                self.margin + ob.start_pos
            };
            (x, self.margin + ob.inline_start, w, ob.inline_size)
        } else {
            (
                self.margin + ob.inline_start,
                self.margin + ob.start_pos,
                ob.inline_size,
                end_pos - ob.start_pos,
            )
        };
        if bw <= 0.0 || bh <= 0.0 {
            return;
        }
        let mut borders = ob.st.borders;
        if vertical {
            if rl {
                if !ob.first_page {
                    borders[1] = BorderSide::default();
                }
                if !is_last {
                    borders[3] = BorderSide::default();
                }
            } else {
                if !ob.first_page {
                    borders[3] = BorderSide::default();
                }
                if !is_last {
                    borders[1] = BorderSide::default();
                }
            }
        }
        let page = &self.pages[self.current_page_index()];
        let start = page.start;
        let end = page.end.max(self.last_offset).max(start);
        let s_off = self.source.start(ob.node).unwrap_or(end).clamp(start, end);
        let e_off = self.source.end(ob.node).unwrap_or(s_off).clamp(s_off, end);
        let double = borders[0].style == BorderStyle::Double
            && borders.iter().all(|side| *side == borders[0]);
        let compact = if double {
            Some((borders[0].width, borders[0].color))
        } else {
            can_use_compact_border(borders)
        };
        let (box_bw, box_bc) = compact.unwrap_or((0.0, 0));
        let insert_at = ob.box_insert_at.min(self.boxes.len());
        self.insert_box(
            insert_at,
            LayoutBox {
                kind: if ob.st.display == CssDisplay::TableCell {
                    BoxKind::Cell
                } else {
                    BoxKind::Block
                },
                node: ob.node,
                page: self.page,
                resource: usize::MAX,
                start: s_off,
                end: e_off,
                x: bx,
                y: by,
                width: bw,
                height: bh,
                border_width: box_bw,
                background: ob.st.background,
                border_color: box_bc,
                flags: if double { BOX_DOUBLE } else { 0 },
            },
        );
        if compact.is_none() {
            self.emit_rect_borders(ob.node, self.page, s_off, e_off, bx, by, bw, bh, borders);
        }
    }

    fn insert_box(&mut self, at: usize, b: LayoutBox) {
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

    // The declared and maximum widths size the content. An automatic start
    // margin takes the remaining room, or shares it with the end margin.
    fn horizontal_inline_box(
        style: &ComputedStyle,
        origin: f32,
        available: f32,
        insets: f32,
        left: f32,
        right: f32,
    ) -> (f32, f32) {
        let room = (available - left - right).max(0.);
        let outer = |length| match length {
            CssLength::Px(px) => px + insets,
            CssLength::Percent(p) => available * p / 100. + insets,
            CssLength::Auto => room,
        };
        let width = room.min(outer(style.width)).min(outer(style.max_width));
        let offset = if style.margin_auto[3] {
            (room - width) / if style.margin_auto[1] { 2. } else { 1. }
        } else {
            left
        };
        (origin + offset, width)
    }

    // In vertical text the parent supplies a physical y interval. Resolve
    // percentage lengths against that interval, then center the outer box
    // only after clamping the content to max-height.
    fn vertical_inline_box(
        style: &ComputedStyle,
        origin: f32,
        available: f32,
        insets: f32,
        top: f32,
        bottom: f32,
    ) -> (f32, f32) {
        let room = (available - top - bottom).max(0.);
        let outer = |length| match length {
            CssLength::Px(px) => px + insets,
            CssLength::Percent(p) => available * (p / 100.) + insets,
            CssLength::Auto => room,
        };
        let height = room.min(outer(style.height)).min(outer(style.max_height));
        let offset = if style.margin_auto[0] {
            (room - height) / if style.margin_auto[2] { 2. } else { 1. }
        } else {
            top
        };
        (origin + offset, height)
    }

    fn block_capacity(&self) -> f32 {
        if self.writing_mode.is_vertical() {
            self.content_w
        } else {
            self.content_h
        }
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
        if let Some(cur) = self.pages.last_mut() {
            self.last_offset = self.last_offset.max(cur.end);
            cur.end = self.last_offset;
        }
        let prev_end = self.last_offset;
        let forced = std::mem::take(&mut self.pending_break_after);
        self.page_opened = false;
        self.fragment_top = 0.;
        if self.streaming {
            self.seal_current_page(forced);
            self.page += 1;
            self.cursor_block = 0.0;
            self.floats.clear();
            self.pages.clear();
            self.pages.push(Page {
                start: prev_end,
                end: prev_end,
                line_start: 0,
                line_count: 0,
                box_start: 0,
                box_count: 0,
            });
            for ob in &mut self.open_blocks {
                ob.first_page = false;
                ob.start_pos = 0.0;
                ob.box_insert_at = 0;
            }
            return;
        }
        self.page += 1;
        self.cursor_block = 0.0;
        self.floats.clear();
        let next_box_start = self.boxes.len();
        self.pages.push(Page {
            start: prev_end,
            end: prev_end,
            line_start: self.lines.len(),
            line_count: 0,
            box_start: next_box_start,
            box_count: 0,
        });
        for ob in &mut self.open_blocks {
            ob.first_page = false;
            ob.start_pos = 0.0;
            ob.box_insert_at = next_box_start;
        }
    }

    fn push_box(&mut self, mut b: LayoutBox) {
        if b.kind != BoxKind::Image {
            b.resource = usize::MAX;
        } else if b.flags & BOX_IMAGE_PLACEHOLDER == 0 && b.border_color == 0 {
            let st = self.source.style(b.node);
            if st.borders.iter().all(|side| *side == st.borders[0]) {
                b.border_color = if st.border_color_set[0] {
                    st.borders[0].color
                } else {
                    0x0000_00ff
                };
            }
        }
        let idx = self.current_page_index();
        let p = &mut self.pages[idx];
        if b.kind == BoxKind::Cell && p.line_count == 0 && p.box_count == 0 && self.page > 0 {
            p.start = b.start.min(self.source.text_len());
        }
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
        let page_end = page_meta
            .end
            .max(self.last_offset.min(self.source.text_len()));
        // An explicit break after leading margin or padding produces a
        // real blank page. Ordinary empty final pages are still suppressed.
        if page_meta.line_count == 0
            && page_meta.box_count == 0
            && page_end == page_start
            && !forced
            && !self
                .frames
                .last()
                .is_some_and(|frame| matches!(frame.phase, FramePhase::AfterBreak))
        {
            return false;
        }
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
        self.floats.retain(|f| f.end_pos > y + 0.01);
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
        self.prune_floats();
    }

    fn resolve_image_for_node(&self, node_idx: usize) -> Option<(usize, Dimensions)> {
        let src = IMAGE_SOURCES
            .iter()
            .find_map(|key| self.source.attr(node_idx, key))?;
        let base = self
            .source
            .chapter_of(node_idx)
            .and_then(|ci| self.source.chapter_path(ci))
            .unwrap_or_default();
        let resolved = resolve_path(&base, &src)?;
        let res_idx = self.source.resource_by_path(&resolved)?;
        if let Some(assets) = &self.page_images {
            let dimensions = assets.measure(
                self.source.image_document()?,
                res_idx,
                self.config.decode_image.as_ref(),
            )?;
            return Some((res_idx, dimensions));
        }
        let (_, bm) = self.images.iter().find(|(id, _)| *id == res_idx)?;
        Some((res_idx, bm.into()))
    }

    fn layout_block_node(
        &mut self,
        node_idx: usize,
        avail_x: f32,
        avail_w: f32,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        check_cancelled(control)?;
        self.source.prepare_node(node_idx, control)?;

        let mut st = self.source.style(node_idx).clone();
        Self::resolve_block_spacing(&mut st, avail_w);
        if st.display == CssDisplay::None {
            return Ok(());
        }
        let title = self.opens_title(node_idx, &st);
        if title {
            self.start_chapter();
        }
        if self.break_before_block(&st) || (title && self.can_break_page()) {
            self.advance_floats(control)?;
            self.open_page_at(node_idx);
            st.margin[self.block_start_side()] = 0.;
        }
        if self.honor_absolute && st.position == PositionMode::Absolute {
            return self.layout_absolute(node_idx, avail_x, st, control);
        }
        self.layout_in_flow(node_idx, avail_x, avail_w, &st, control)
    }

    fn layout_in_flow(
        &mut self,
        node_idx: usize,
        avail_x: f32,
        avail_w: f32,
        st: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let kind = self.source.kind(node_idx);
        self.clear_pending(st.clear_side, control)?;
        if st.clear_side != ClearSide::None && kind == NodeKind::Break {
            return Ok(());
        }
        if st.float_side != FloatSide::None && !self.writing_mode.is_vertical() {
            return self.layout_float(node_idx, avail_x, avail_w, st, control);
        }
        if self.local_mode(node_idx, st) {
            return self.local_block(node_idx, avail_x, avail_w, control);
        }
        if st.display == CssDisplay::Table {
            return self
                .layout_table(node_idx, avail_x, avail_w, st, control)
                .map(|_| ());
        }
        if kind == NodeKind::Image {
            self.layout_block_image(node_idx, avail_x, avail_w, st, control)?;
            self.take_source_error()?;
            return Ok(());
        }
        let vertical = self.writing_mode.is_vertical();
        let rl = self.writing_mode == WritingMode::VerticalRl;
        let pad_l = st.padding[3].max(0.0) + border_width(st.borders[3]);
        let pad_r = st.padding[1].max(0.0) + border_width(st.borders[1]);
        let pad_t = st.padding[0].max(0.0) + border_width(st.borders[0]);
        let pad_b = st.padding[2].max(0.0) + border_width(st.borders[2]);
        let (
            mt,
            mb,
            box_inline_start,
            box_inline_size,
            inner_x,
            inner_w,
            pad_blk_start,
            pad_blk_end,
            min_block_size,
        ) = if vertical {
            let m_top = st.margin[0].max(0.0);
            let m_bot = st.margin[2].max(0.0);
            let m_bs = if rl {
                st.margin[1].max(0.0)
            } else {
                st.margin[3].max(0.0)
            };
            let m_be = if rl {
                st.margin[3].max(0.0)
            } else {
                st.margin[1].max(0.0)
            };
            let p_bs = if rl { pad_r } else { pad_l };
            let p_be = if rl { pad_l } else { pad_r };
            let (box_y, box_h) =
                Self::vertical_inline_box(st, avail_x, avail_w, pad_t + pad_b, m_top, m_bot);
            let min_bs = match st.width {
                CssLength::Px(v) if v > 0.0 => v + p_bs + p_be,
                CssLength::Percent(p) if p > 0.0 => self.content_w * p / 100.0 + p_bs + p_be,
                _ => 0.0,
            };
            (
                m_bs,
                m_be,
                box_y,
                box_h,
                box_y + pad_t,
                (box_h - pad_t - pad_b).max(1.0),
                p_bs,
                p_be,
                min_bs,
            )
        } else {
            let m_top = st.margin[0].max(0.0);
            let m_bot = st.margin[2].max(0.0);
            let m_left = st.margin[3].max(0.0);
            let m_right = st.margin[1].max(0.0);
            let (box_x, box_w) =
                Self::horizontal_inline_box(st, avail_x, avail_w, pad_l + pad_r, m_left, m_right);
            let min_bs = self.reflow_block_height(st, pad_t + pad_b);
            (
                m_top,
                m_bot,
                box_x,
                box_w,
                box_x + pad_l,
                (box_w - pad_l - pad_r).max(1.0),
                pad_t,
                pad_b,
                min_bs,
            )
        };

        if mt > 0.0 {
            self.cursor_block += mt;
        }
        let has_box = (pad_blk_end > 0. && self.paginated_epub())
            || st.display == CssDisplay::TableCell
            || st.background != 0
            || st.borders.iter().any(|b| border_width(*b) > 0.0);
        if self.block_needs_break(st.display, min_block_size, pad_blk_start + pad_blk_end) {
            self.advance_floats(control)?;
            self.open_page_at(node_idx);
        }
        let start_page = self.page;
        let start_pos = self.cursor_block;
        if has_box {
            self.open_blocks.push(OpenBlockBox {
                node: node_idx,
                inline_start: box_inline_start,
                inline_size: box_inline_size,
                start_pos,
                first_page: true,
                box_insert_at: self.boxes.len(),
                st: st.clone(),
            });
        }
        if pad_blk_start > 0.0 {
            self.cursor_block += pad_blk_start;
        }

        // Check whether this block has block-level children or is a leaf inline container.
        let has_block_child = self.node_has_block_children(node_idx);
        if has_block_child {
            let mut child = self.source.first_child(node_idx);
            let mut inline_batch = Vec::new();
            while let Some(c) = child {
                if self.contains_flow_blocks(c) {
                    child = self.source.first_child(c);
                    continue;
                }
                let cst = self.source.style(c);
                let is_blk = cst.display != CssDisplay::None
                    && (matches!(
                        cst.display,
                        CssDisplay::Block
                            | CssDisplay::ListItem
                            | CssDisplay::Table
                            | CssDisplay::TableRow
                            | CssDisplay::TableHeaderGroup
                            | CssDisplay::TableRowGroup
                            | CssDisplay::TableCell
                    ) || self.source.kind(c) == NodeKind::Image
                        || cst.float_side != FloatSide::None
                        || (cst.clear_side != ClearSide::None
                            && self.source.kind(c) == NodeKind::Break)
                        || (self.honor_absolute && cst.position == PositionMode::Absolute));
                if is_blk {
                    if !inline_batch.is_empty()
                        && !self.can_keep_inline(&inline_batch, st, cst, inner_w, control)?
                    {
                        let atoms = std::mem::take(&mut inline_batch);
                        self.layout_inline_atoms(
                            node_idx, &atoms, inner_x, inner_w, st, None, control,
                        )?;
                    }
                    self.layout_block_node(c, inner_x, inner_w, control)?;
                } else if cst.display != CssDisplay::None {
                    self.collect_inline_atoms(c, &mut inline_batch, control);
                }
                child = self.next_in_flow(node_idx, c);
            }
            if !inline_batch.is_empty() {
                self.layout_inline_atoms(
                    node_idx,
                    &inline_batch,
                    inner_x,
                    inner_w,
                    st,
                    None,
                    control,
                )?;
            }
        } else {
            self.layout_inline_or_children(node_idx, inner_x, inner_w, st, control)?;
        }

        if pad_blk_end > 0.0 {
            self.cursor_block += pad_blk_end;
        }
        if self.page == start_page && min_block_size > 0.0 {
            self.cursor_block = self.cursor_block.max(start_pos + min_block_size);
        }
        let mut break_after = st.page_break_after;
        if has_box && let Some(ob) = self.open_blocks.pop() {
            break_after |= ob.st.page_break_after;
            self.finalize_open_block(&ob, true);
        }
        if mb > 0.0 {
            self.cursor_block += mb;
        }
        if break_after && self.allow_breaks {
            self.request_block_break(node_idx, control)?;
        }
        self.take_source_error()?;
        Ok(())
    }

    fn take_source_error(&self) -> Result<()> {
        if let Some(err) = self.source.take_error() {
            Err(err)
        } else {
            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_rect_borders(
        &mut self,
        node: usize,
        page: usize,
        start: usize,
        end: usize,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        borders: [BorderSide; 4],
    ) {
        let tw = border_width(borders[0]).min(height);
        let rw = border_width(borders[1]).min(width);
        let bw = border_width(borders[2]).min(height);
        let lw = border_width(borders[3]).min(width);
        let mid_y = y + tw;
        let mid_h = (height - tw - bw).max(0.0);

        let mut push_strip =
            |sx: f32, sy: f32, sw: f32, sh: f32, side: BorderSide, horizontal: bool| {
                if sw <= 0.0 || sh <= 0.0 || border_width(side) <= 0.0 {
                    return;
                }
                // The renderer splits double rules. Only pre-split when a short
                // segment would make it infer the wrong axis from the aspect ratio.
                if side.style == BorderStyle::Double && horizontal != (sw >= sh) {
                    let thickness = if horizontal { sh } else { sw };
                    if thickness >= 3.0 {
                        let t = (thickness / 3.0).floor().max(1.0);
                        let rects = if horizontal {
                            [(sx, sy, sw, t), (sx, sy + sh - t, sw, t)]
                        } else {
                            [(sx, sy, t, sh), (sx + sw - t, sy, t, sh)]
                        };
                        for (rx, ry, rw, rh) in rects {
                            self.push_box(LayoutBox {
                                kind: BoxKind::Block,
                                node,
                                page,
                                resource: 0,
                                start,
                                end,
                                x: rx,
                                y: ry,
                                width: rw,
                                height: rh,
                                border_width: 0.0,
                                background: side.color,
                                border_color: 0,
                                flags: BOX_BORDER,
                            });
                        }
                        return;
                    }
                }
                self.push_box(LayoutBox {
                    kind: BoxKind::Block,
                    node,
                    page,
                    resource: 0,
                    start,
                    end,
                    x: sx,
                    y: sy,
                    width: sw,
                    height: sh,
                    border_width: 0.0,
                    background: side.color,
                    border_color: 0,
                    flags: BOX_BORDER | border_style_flags(side.style),
                });
            };

        // Top and bottom span full width so corners belong cleanly to horizontal edges;
        // left and right span the interior height so translucent/dashed corners never double-paint.
        if tw > 0.0 {
            push_strip(x, y, width, tw, borders[0], true);
        }
        if rw > 0.0 && mid_h > 0.0 {
            push_strip(x + width - rw, mid_y, rw, mid_h, borders[1], false);
        }
        if bw > 0.0 {
            push_strip(x, y + height - bw, width, bw, borders[2], true);
        }
        if lw > 0.0 && mid_h > 0.0 {
            push_strip(x, mid_y, lw, mid_h, borders[3], false);
        }
    }

    fn layout_table(
        &mut self,
        table_node: usize,
        avail_x: f32,
        avail_w: f32,
        st: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<Option<f32>> {
        let reserved = self.floats.len();
        let mut resolved = st.clone();
        let (x, width) = if self.writing_mode.is_vertical() {
            let min = match st.height {
                CssLength::Px(h) => h,
                CssLength::Percent(p) => p * self.content_h / 100.0,
                CssLength::Auto => 1.0,
            };
            self.corridor(avail_x, avail_w.min(self.content_h), self.content_w, min)
        } else if self.floats.is_empty() {
            (avail_x, avail_w)
        } else {
            for (pad, pct) in resolved.padding.iter_mut().zip(st.padding_pct) {
                if let Some(p) = pct {
                    *pad = p * avail_w / 100.0;
                }
            }
            let inset = [1, 3]
                .into_iter()
                .map(|i| resolved.padding[i].max(0.0) + border_width(st.borders[i]))
                .sum::<f32>();
            let min = match st.width {
                CssLength::Px(v) => v + inset,
                CssLength::Percent(p) => p * avail_w / 100.0 + inset,
                CssLength::Auto => {
                    table::sizing::measure_node_intrinsic(self, table_node, false, control)?
                        .0
                        .max(1.0)
                }
            };
            if st.width != CssLength::Auto {
                resolved.width = CssLength::Px(min);
            }
            let min = min + st.margin[1].max(0.0) + st.margin[3].max(0.0);
            let mut height = st.font_size * st.line_height;
            loop {
                let (x, w) = self.corridor(avail_x, avail_w, height, min);
                let cap = self.block_capacity();
                let deferred = self.cursor_block >= cap - 0.01;
                if deferred && self.allow_breaks && self.has_page_content() {
                    self.advance_floats(control)?;
                    continue;
                }
                let shrink = st.width == CssLength::Auto && w + 0.01 < avail_w;
                if shrink
                    || self
                        .floats
                        .iter()
                        .any(|f| f.start_pos > self.cursor_block + height - 0.01)
                {
                    let (occupied, first_band) =
                        table::occupied_height(self, table_node, w, &resolved, control)?;
                    // Do not lock the column widths to a narrow corridor if
                    // it would split the opening band across pages.
                    if shrink && first_band > cap - self.cursor_block + 0.01 && self.allow_breaks {
                        self.cursor_block = self
                            .floats
                            .iter()
                            .fold(self.cursor_block, |end, f| end.max(f.end_pos));
                        if self.cursor_block >= cap - 0.01 && !self.has_page_content() {
                            break (x, w);
                        }
                        continue;
                    }
                    if occupied > height + 0.01 {
                        height = occupied;
                        continue;
                    }
                }
                // If no complete first line fits, auto table widths must
                // be resolved again in the following page's available space.
                let first = match st.height {
                    CssLength::Px(h) => h,
                    CssLength::Percent(p) => p * cap / 100.0,
                    CssLength::Auto if st.width == CssLength::Auto => st.font_size * st.line_height,
                    CssLength::Auto => 0.0,
                };
                if self.cursor_block > 0.0
                    && self.cursor_block + first > cap + 0.01
                    && self.allow_breaks
                    && self.has_page_content()
                {
                    self.advance_floats(control)?;
                    continue;
                }
                break (x, w);
            }
        };
        // An unfragmented table cell retains its preceding float cursors
        // through row-band measurement even after a nested table clears them.
        let budget = self.float_budget;
        if !self.allow_breaks {
            self.float_budget = budget.saturating_sub(reserved.saturating_sub(self.floats.len()));
        }
        let result = table::enter_table(self, table_node, x, width, &resolved, control);
        self.float_budget = budget;
        result
    }

    fn node_has_block_children(&self, node_idx: usize) -> bool {
        let mut child = self.source.first_child(node_idx);
        while let Some(c) = child {
            let st = self.source.style(c);
            if st.display != CssDisplay::None
                && (matches!(
                    st.display,
                    CssDisplay::Block
                        | CssDisplay::ListItem
                        | CssDisplay::Table
                        | CssDisplay::TableRow
                        | CssDisplay::TableHeaderGroup
                        | CssDisplay::TableRowGroup
                        | CssDisplay::TableCell
                ) || self.source.kind(c) == NodeKind::Image
                    || st.float_side != FloatSide::None
                    || (self.honor_absolute && st.position == PositionMode::Absolute))
            {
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
        self.collect_inline_atoms(node_idx, &mut atoms, control);
        if atoms.is_empty() {
            return Ok(());
        }
        self.layout_inline_atoms(node_idx, &atoms, avail_x, avail_w, st, None, control)
    }

    fn collect_inline_atoms(
        &self,
        node_idx: usize,
        out: &mut Vec<InlineAtom>,
        control: Option<&Control<'_>>,
    ) {
        let _ = self.source.prepare_node(node_idx, control);
        let kind = self.source.kind(node_idx);
        let st = self.source.style(node_idx);
        if st.display == CssDisplay::None {
            return;
        }
        if kind == NodeKind::Break {
            let off = self.source.start(node_idx).unwrap_or(self.last_offset);
            out.push(InlineAtom::Break {
                node: node_idx,
                offset: off,
            });
            return;
        }
        if kind == NodeKind::Image {
            let cap = self.block_capacity();
            let avail_h = if !self.has_page_content() && self.cursor_block > 0.0 && out.is_empty() {
                (cap - self.cursor_block).max(1.0)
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
            return;
        }
        if kind == NodeKind::Text {
            let src_start = self.source.start(node_idx).unwrap_or(self.last_offset);
            let src_end = self.source.end(node_idx).unwrap_or(src_start);
            if src_end <= src_start {
                return;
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
                if self.writing_mode.is_vertical() && st.combine_upright == CombineUpright::Digits {
                    vertical::digit_runs(&run, out);
                } else {
                    out.push(InlineAtom::Text(run));
                }
            }
            return;
        }
        // Check tate-chu-yoko combine-upright.
        if st.combine_upright == CombineUpright::All && self.writing_mode.is_vertical() {
            let mut combined = String::new();
            let mut s_start = None;
            let mut s_end = 0usize;
            self.gather_text(node_idx, &mut combined, &mut s_start, &mut s_end, control);
            if (1..=4).contains(&combined.chars().count()) {
                out.push(InlineAtom::Combined {
                    text: combined,
                    node: node_idx,
                    source_start: s_start.unwrap_or(self.last_offset),
                    source_end: s_end,
                    style: st.clone(),
                });
                return;
            }
        }
        let mut child = self.source.first_child(node_idx);
        while let Some(c) = child {
            self.collect_inline_atoms(c, out, control);
            child = self.source.next_sibling(c);
        }
    }

    fn gather_text(
        &self,
        node_idx: usize,
        buf: &mut String,
        start: &mut Option<usize>,
        end: &mut usize,
        control: Option<&Control<'_>>,
    ) {
        let _ = self.source.prepare_node(node_idx, control);
        if self.source.kind(node_idx) == NodeKind::Text {
            let s = self.source.start(node_idx).unwrap_or(self.last_offset);
            let e = self.source.end(node_idx).unwrap_or(s);
            if start.is_none() {
                *start = Some(s);
            }
            *end = (*end).max(e);
            if e > s && e <= self.source.text_len() {
                buf.push_str(&self.source.text_slice_controlled(node_idx, s, e, control));
            } else if let Some(t) = self.source.raw_text(node_idx) {
                buf.push_str(&t);
            }
            return;
        }
        let mut c = self.source.first_child(node_idx);
        while let Some(ci) = c {
            self.gather_text(ci, buf, start, end, control);
            c = self.source.next_sibling(ci);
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
        let vertical = self.writing_mode.is_vertical();
        // Build paragraph string for BiDi + UAX #14/29 analysis.
        let mut para_text = String::new();
        let mut atom_ranges: Vec<(usize, usize, &InlineAtom)> = Vec::new();
        for atom in atoms {
            let p0 = para_text.len();
            match atom {
                InlineAtom::Text(run) => para_text.push_str(&run.text),
                InlineAtom::Combined { text, .. } => para_text.push_str(text),
                InlineAtom::Image { .. } => para_text.push('\u{fffc}'),
                InlineAtom::Break { .. } => para_text.push('\n'),
            }
            atom_ranges.push((p0, para_text.len(), atom));
        }
        if para_text.is_empty() {
            return Ok(());
        }
        let scalars = para_text.chars().count();
        if self.streaming {
            // Preflight the item array, per-scalar break/BiDi scratch and
            // the caller's paragraph buffer before allocating shape results.
            let paragraph = para_text.capacity()
                + std::mem::size_of_val(atoms)
                + atoms.iter().map(InlineAtom::heap).sum::<usize>()
                + atom_ranges.capacity() * size_of::<(usize, usize, &InlineAtom)>();
            let scratch = paragraph + scalars * (size_of::<PlacedGlyphItem>() + 64);
            self.source
                .check_workspace(self.continuation_bytes(), scratch)?;
        }
        let boundaries = text_analyze(&para_text)?;
        let bidi = BidiAnalysis::analyze(&para_text, block_st.direction)?;

        let mut items: Vec<PlacedGlyphItem> = Vec::with_capacity(scalars);
        let mut scalar_idx = 0usize;
        let mut ranges = atom_ranges.into_iter().peekable();
        while let Some((p_start, _p_end, atom)) = ranges.next() {
            match atom {
                InlineAtom::Break { node, offset } => {
                    items.push(PlacedGlyphItem {
                        provider_break: None,
                        changed_spelling: false,
                        kern: 0.0,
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
                            line_height: block_st.font_size * block_st.line_height,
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
                        no_start: false,
                        no_end: false,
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
                        changed_spelling: false,
                        kern: 0.0,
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
                        no_start: false,
                        no_end: false,
                        style_lang: String::new(),
                        style_hyphens: HyphensMode::None,
                        image_box: Some((*node, *resource, *width, *height, *placeholder, 0)),
                    });
                    scalar_idx += 1;
                }
                InlineAtom::Combined { text, .. } => {
                    self.compose_upright(atom, &mut items, control)?;
                    scalar_idx += text.chars().count();
                }
                InlineAtom::Text(run) => {
                    // Adjacent runs separated only by out-of-flow content
                    // still share joining context. Keep source ownership for
                    // each resulting glyph, including multi-node ligatures.
                    let mut joined = None;
                    let mut ownership = Vec::new();
                    let mut last = run;
                    while let Some((_, _, InlineAtom::Text(next))) = ranges.peek() {
                        if last.source_end != next.source_start
                            || last.style != next.style
                            || !last.text.ends_with(char::is_alphabetic)
                            || !next.text.starts_with(char::is_alphabetic)
                        {
                            break;
                        }
                        let target = joined.get_or_insert_with(|| run.clone());
                        target.text.push_str(&next.text);
                        target.source_end = next.source_end;
                        ownership.push((next.source_start, next.node));
                        last = next;
                        ranges.next();
                    }
                    let run = joined.as_ref().unwrap_or(run);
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
                        &mut items,
                        control,
                    )?;
                    if !ownership.is_empty() {
                        for item in &mut items[item_start..] {
                            let idx =
                                ownership.partition_point(|(start, _)| *start <= item.glyph.start);
                            if idx > 0 {
                                item.glyph.node = ownership[idx - 1].1;
                            }
                        }
                    }
                    scalar_idx += run_scalars;
                }
            }
        }
        if items.is_empty() {
            return Ok(());
        }

        self.protect_spaces(&mut items);
        if self.streaming {
            let scratch = items.capacity() * size_of::<PlacedGlyphItem>()
                + items.iter().map(|i| i.style_lang.capacity()).sum::<usize>()
                + para_text.capacity()
                + scalars * 64;
            self.source
                .check_workspace(self.continuation_bytes(), scratch)?;
        }
        let title_root = self.title_root(owner_node);
        let title = title_root.is_some();
        let mut breaks = Vec::new();
        if !title && segment.is_none() {
            for atom in atoms {
                if let InlineAtom::Text(run) = atom
                    && let Some(raw) = self.source.raw_text(run.node)
                {
                    source_breaks(&raw, run, &mut breaks);
                }
            }
        }
        let block_kind = if title {
            BlockKind::Title
        } else if is_ornament_text(&para_text) {
            BlockKind::Ornament
        } else {
            BlockKind::Body
        };
        let mut style = block_st.clone();
        if style.direction == Direction::Auto {
            style.direction = if bidi.base_level(0) == 1 {
                Direction::Rtl
            } else {
                Direction::Ltr
            };
        }
        if !style.text_indent_declared
            && self.source.kind(owner_node) == NodeKind::Paragraph
            && para_text
                .chars()
                .any(|c| matches!(c as u32, 0x3400..=0x9fff|0xf900..=0xfaff|0x20000..=0x3347f))
        {
            style.text_indent = style.font_size * 2.;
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
        let starts_chapter = std::mem::take(&mut self.chapter_started);
        let ruby = if self.allow_breaks {
            Arc::new(self.ruby_groups(&mut items, avail_w)?)
        } else {
            Arc::default()
        };
        let mut items = Arc::new(items);
        if let Some(direction) =
            self.plan_directional_breaks(&mut items, avail_w, block_st, control)?
            && block_st.direction == Direction::Auto
        {
            style.direction = direction;
        }
        self.place_lines(
            LineContinuation {
                owner: owner_node,
                avail_x,
                avail_w,
                style,
                breaks: breaks.into(),
                next_break: 0,
                items,
                ruby,
                cursor: 0,
                first_line,
                starts_chapter,
                block_kind,
                range,
                tail,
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
            mut style,
            mut items,
            ruby,
            mut cursor,
            first_line: mut is_first_line,
            starts_chapter: mut pending_starts_chapter,
            mut block_kind,
            breaks,
            mut next_break,
            range: (mut block_src_start, block_src_end),
            tail,
        } = job;
        let vertical = self.writing_mode.is_vertical();
        let line_capacity = if vertical {
            avail_w.min(self.content_h)
        } else {
            avail_w
        };
        let mut recorded_start = self.lines.len();
        let mut recorded_page = self.page;
        let mut continuation = tail.map(|(_, finish)| finish);
        let east_asian = cjk::paragraph(&items);
        while cursor < items.len() {
            check_cancelled(control)?;
            // A markup break flushes pending inline content. At the start
            // of a line it has nothing to flush. Preserve source newlines,
            // which have non-empty byte ranges, including in preformatted text.
            let first = &items[cursor];
            if first.mandatory_break && first.glyph.start == first.glyph.end {
                cursor += 1;
                continue;
            }
            if let Some(&part) = breaks.get(next_break)
                && items[cursor].glyph.cluster_start >= part.start
            {
                if self.lines.len() > recorded_start {
                    self.blocks.push(LayoutBlock {
                        kind: block_kind,
                        node: owner_node,
                        start: block_src_start,
                        end: part.start,
                        page: recorded_page,
                        line_start: recorded_start,
                        line_count: self.lines.len() - recorded_start,
                        chapter_index: self.cur_chapter,
                        starts_chapter: pending_starts_chapter,
                    });
                    pending_starts_chapter = false;
                }
                if part.kind == BlockKind::Title {
                    self.cur_chapter += 1;
                    pending_starts_chapter = true;
                    if self.allow_breaks && self.has_page_content() {
                        self.advance_floats(control)?;
                    }
                }
                block_kind = part.kind;
                if part.indented {
                    style.text_indent = 2.0 * style.font_size
                        + if style.text_indent_declared && part.start == block_src_start {
                            style.text_indent
                        } else {
                            0.
                        };
                }
                block_src_start = part.start;
                recorded_page = self.page;
                recorded_start = self.lines.len();
                is_first_line = true;
                next_break += 1;
            }
            let block_st = &style;
            let (cor_x, cor_w) = self.corridor(
                avail_x,
                line_capacity,
                block_st.font_size * block_st.line_height,
                block_st.font_size.min(8.0),
            );
            let indent = if is_first_line && block_kind == BlockKind::Body {
                block_st.text_indent
            } else {
                0.0
            };
            let indent = if ruby.has(&items[cursor..=cursor]) {
                indent.min((cor_w - items[cursor].glyph.advance).max(0.0))
            } else {
                indent
            };
            let max_extent = (cor_w - indent).max(1.0);

            let mut end = cursor;
            let mut extent = 0.0f32;
            let mut punctuation = cjk::Measure::default();
            let mut fit = cjk::Fit::default();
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
                if items[end].mandatory_break {
                    end += 1;
                    forced_break = true;
                    break;
                }
                let glyph = &items[end].glyph;
                // A horizontal group is indivisible. Count its advance at the
                // leading boundary when fitting and at its tail when painting.
                let adv = if glyph.flags & GLYPH_COMBINED != 0 {
                    if items[end].break_ok {
                        items[end..]
                            .iter()
                            .take_while(|it| it.glyph.cluster_start == glyph.cluster_start)
                            .map(|it| it.glyph.advance)
                            .sum()
                    } else {
                        0.0
                    }
                } else {
                    glyph.advance + items[end].kern
                };
                let trim = if vertical {
                    punctuation.push(&items[cursor..=end], self.font.as_deref())
                } else {
                    0.
                };
                // Overflow anywhere in a glued unit moves the whole unit. A
                // later combining mark may have nonzero advance.
                if end > cursor
                    && hyphen::separate(&items[end - 1], &items[end])
                    && items[end].glyph.boundaries & u32::from(crate::text::BOUNDARY_GLUE) == 0
                {
                    unit = end;
                }
                let overflows = if vertical {
                    unit == end
                        && end > cursor
                        && extent + hyphen::required_width(&items, end) - trim > max_extent + 0.01
                } else {
                    // Each horizontal item is tested in turn, as closing
                    // marks after an exactly full line can share its last em.
                    unit > cursor
                        && extent + adv > max_extent + 0.01
                        && !fit.accepts(
                            &items[cursor..=end],
                            self.font.as_deref(),
                            max_extent,
                            east_asian,
                        )
                };
                if overflows {
                    end = unit;
                    if items[end].no_start
                        && let Some(b) = last_break
                    {
                        end = b;
                        break;
                    }
                    if let Some(pos) = self.try_hyphenate_break(
                        &mut items, cursor, end, max_extent, block_st, control,
                    )? {
                        end = pos;
                        forced_break = true;
                    } else if let Some(b) = last_break
                        && b > cursor
                    {
                        end = b;
                    }
                    break;
                }
                extent += adv;
                end += 1;
                if end < items.len()
                    && items[end].break_ok
                    && !items[end].no_start
                    && !items[end - 1].no_end
                    && !(items[end - 1].glyph.codepoint == 0xad
                        && items[end - 1].style_hyphens == HyphensMode::None)
                {
                    last_break = Some(end);
                }
            }
            if end == cursor {
                end = (cursor + 1).min(items.len());
            }

            if tail.is_some() && end == items.len() && cursor > 0 && !forced_break {
                continuation = Some(items[cursor].glyph.cluster_start);
                break;
            }
            // Compute line metrics.
            let mut max_lh = block_st.font_size * block_st.line_height;
            let mut max_ascent = 0.0_f32;
            let mut max_descent = 0.0_f32;
            for it in &items[cursor..end] {
                max_lh = max_lh.max(it.glyph.line_height);
                if let Some(ref f) = self.font
                    && let Ok(m) = f.metrics(it.glyph.font_index)
                {
                    // Fixed EPUB coordinates are scaled after placement.
                    // Grid fit only horizontal reflow metrics.
                    let metric = |em: f32| {
                        let pixels = em * it.glyph.size;
                        if self.honor_absolute || vertical {
                            pixels
                        } else {
                            pixels.ceil()
                        }
                    };
                    max_ascent = max_ascent.max(metric(m.ascent_em));
                    max_descent = max_descent.max(metric(m.descent_em.abs()));
                } else {
                    max_ascent = max_ascent.max(it.glyph.size * 0.8);
                    max_descent = max_descent.max(it.glyph.size * 0.2);
                }
            }
            let ruby_metrics = self.ruby_metrics(&ruby, &items[cursor..end]);
            if let Some(metrics) = ruby_metrics {
                max_lh = max_lh.max(metrics.height());
            }
            if self.allow_breaks && max_lh > self.block_capacity() + 0.01 {
                return Err(Error::limit("Unbreakable content exceeds page height"));
            }
            max_lh = max_lh.max(max_ascent + max_descent);
            // Pagination check.
            if self.cursor_block + max_lh + self.open_bottom_inset() > self.block_capacity() + 0.01
                && (self.has_page_content()
                    || (self.inside_flow_cell() && self.cursor_block > self.fragment_top))
                && self.allow_breaks
            {
                if self.lines.len() > recorded_start {
                    self.blocks.push(LayoutBlock {
                        kind: block_kind,
                        node: owner_node,
                        start: block_src_start,
                        end: block_src_end,
                        page: recorded_page,
                        line_start: recorded_start,
                        line_count: self.lines.len() - recorded_start,
                        chapter_index: self.cur_chapter,
                        starts_chapter: pending_starts_chapter,
                    });
                    pending_starts_chapter = false;
                }
                self.advance_floats(control)?;
                if self.streaming
                    && self.frames.last().is_some_and(|frame| {
                        frame.node == owner_node
                            && matches!(frame.phase, FramePhase::Exit | FramePhase::Children(_))
                    })
                {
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
                        starts_chapter: pending_starts_chapter,
                        block_kind,
                        breaks,
                        next_break,
                        range: (block_src_start, block_src_end),
                        tail,
                    });
                    return Ok(());
                }
                recorded_page = self.page;
                recorded_start = self.lines.len();
                // A fresh page may resume a different set of floating margins.
                continue;
            }

            // A wrapping space remains part of the source range and line
            // advance, even though it has no ink.
            let has_ruby = ruby_metrics.is_some();
            let mut adjusted = if has_ruby {
                None
            } else {
                self.shape_line_edges(&items, cursor, end, control)?
            };
            if end < items.len()
                && !forced_break
                && items[end - 1].glyph.codepoint == 0xad
                && items[end - 1].style_hyphens != HyphensMode::None
            {
                self.show_soft_hyphen(
                    adjusted.get_or_insert_with(|| items[cursor..end].to_vec()),
                    control,
                )?;
            }
            let visual_slice = adjusted.as_deref().unwrap_or(&items[cursor..end]);
            let compressed = if has_ruby {
                None
            } else {
                cjk::finish(visual_slice, self.font.as_deref(), max_extent, east_asian)
            };
            let visual_slice = compressed.as_deref().unwrap_or(visual_slice);
            // UAX #9 L1 resets trailing whitespace to the paragraph level.
            let tail_at = visual_slice
                .iter()
                .rposition(|it| {
                    !it.is_space && !matches!(it.glyph.codepoint, 0x0a | 0x0d | 0x202a..=0x202e | 0x2066..=0x2069)
                })
                .map_or(0, |i| i + 1);
            let line_level = |idx: usize| {
                if !vertical && idx >= tail_at {
                    u32::from(block_st.direction == Direction::Rtl)
                } else {
                    visual_slice[idx].glyph.bidi_level
                }
            };
            // Reorder visual items on horizontal lines using UAX #9 L2 levels.
            let mut order: Vec<usize> = (0..visual_slice.len()).collect();
            if !vertical {
                reorder_levels(&mut order, line_level);
            }
            let line_advance: f32 = visual_slice.iter().map(|i| i.glyph.advance + i.kern).sum();
            let slack = (max_extent - line_advance).max(0.0);
            let is_last_line = end >= items.len() || forced_break;
            let rtl = !vertical && block_st.direction == Direction::Rtl;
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
            // eligible CJK boundaries before considering inter-word space.
            let cjk_gap = if !vertical
                && !is_last_line
                && !has_ruby
                && block_kind == BlockKind::Body
                && east_asian
                && (matches!(block_st.text_align, TextAlign::Left | TextAlign::Justify)
                    || (block_st.text_align == TextAlign::Start && !rtl))
                && slack > 0.
            {
                let gaps = visual_slice
                    .windows(2)
                    .filter(|w| cjk::gap(&w[0], &w[1]))
                    .count();
                if gaps > 0 { slack / gaps as f32 } else { 0. }
            } else {
                0.
            };
            let justify_extra = if cjk_gap == 0.
                && block_kind == BlockKind::Body
                && block_st.text_align == TextAlign::Justify
                && !is_last_line
                && slack > 0.
            {
                let gaps = visual_slice.iter().filter(|i| i.is_space).count();
                if gaps > 0 { slack / gaps as f32 } else { 0. }
            } else {
                0.
            };

            let vertical_gap = if vertical
                && !is_last_line
                && matches!(block_st.text_align, TextAlign::Start | TextAlign::Justify)
                && !visual_slice.iter().any(|it| it.is_space)
            {
                let gaps = visual_slice
                    .windows(2)
                    .filter(|pair| pair[0].glyph.cluster_end <= pair[1].glyph.cluster_start)
                    .count();
                if gaps > 0 { slack / gaps as f32 } else { 0.0 }
            } else {
                0.0
            };
            let line_start_glyph = self.glyphs.len();
            let (line_x, line_y, line_w, line_h) = if vertical {
                let col_x = match self.writing_mode {
                    WritingMode::VerticalRl => {
                        self.page_w - self.margin - self.cursor_block - max_lh
                    }
                    WritingMode::VerticalLr | WritingMode::HorizontalTb => {
                        self.margin + self.cursor_block
                    }
                };
                (
                    col_x,
                    self.margin + cor_x + indent + align_shift,
                    max_lh,
                    if is_last_line && !has_ruby {
                        line_advance.min((cor_w - indent - align_shift).max(0.))
                    } else {
                        (cor_w - indent - align_shift).max(0.0)
                    },
                )
            } else {
                (
                    self.margin + cor_x + leading_indent + align_shift,
                    self.margin + self.cursor_block,
                    if justify_extra > 0.0 {
                        max_extent
                    } else if cjk_gap > 0. {
                        line_advance
                            + cjk_gap
                                * visual_slice
                                    .windows(2)
                                    .filter(|w| cjk::gap(&w[0], &w[1]))
                                    .count() as f32
                    } else {
                        line_advance
                    },
                    max_lh,
                )
            };
            let epub_page_origin = self.page > 0
                && !self.page_opened
                && !self.has_page_content()
                && self.cursor_block <= self.fragment_top
                && self
                    .source
                    .image_document()
                    .is_some_and(|doc| doc.format() == exreader_core::error::Format::Epub);
            if let Some(metrics) = ruby_metrics {
                // A ruby row can be emitted before the rest of the text.
                // Establish the logical start before splitting the line.
                if epub_page_origin {
                    let at = self.current_page_index();
                    self.pages[at].start = items[cursor..end]
                        .iter()
                        .fold(items[cursor].glyph.start, |offset, item| {
                            offset.min(item.glyph.cluster_start)
                        });
                }
                self.place_ruby_line(
                    &ruby,
                    visual_slice,
                    &order,
                    (line_x, line_y),
                    (max_lh, metrics),
                    vertical_gap,
                );
                self.cursor_block += max_lh;
                is_first_line = false;
                cursor = end;
                continue;
            }
            let mut pen = if vertical {
                self.margin + cor_x + indent + align_shift
            } else {
                line_x
            };
            let base_y = line_y + (max_lh - max_ascent - max_descent) * 0.5 + max_ascent;
            let mut l_start = usize::MAX;
            let mut l_end = 0usize;

            for &idx in &order {
                let it = &visual_slice[idx];
                if let Some((img_node, res, iw, ih, ph, _)) = it.image_box {
                    self.push_box(LayoutBox {
                        kind: BoxKind::Image,
                        node: img_node,
                        page: self.page,
                        resource: res.unwrap_or(0),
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
                // Standalone join controls carry a logical range but no
                // drawable glyph or fallback font of their own.
                if g.flags & GLYPH_HIDDEN != 0 && matches!(g.codepoint, 0x200c | 0x200d) {
                    g.glyph = 0;
                    g.font_index = 0;
                }
                // Preserve each span's own leading inside a taller line.
                if vertical {
                    g.line_height = max_lh;
                }
                if vertical {
                    g.x = line_x + max_lh * 0.5;
                    g.baseline = pen;
                    g.clip_left = line_y;
                    g.clip_right = line_y + line_h;
                } else {
                    pen += it.kern;
                    g.x = pen;
                    g.baseline = base_y;
                    g.clip_left = self.margin + cor_x;
                    g.clip_right = g.clip_left + cor_w;
                }
                let extra = if it.is_space {
                    justify_extra
                } else if cjk_gap > 0.
                    && visual_slice
                        .get(idx + 1)
                        .is_some_and(|next| cjk::gap(it, next))
                {
                    cjk_gap
                } else if vertical_gap > 0.0
                    && visual_slice
                        .get(idx + 1)
                        .is_some_and(|next| g.cluster_end <= next.glyph.cluster_start)
                {
                    vertical_gap
                } else {
                    0.0
                };
                pen += g.advance + extra;
                l_start = l_start.min(g.cluster_start);
                l_end = l_end.max(g.cluster_end);
                self.last_offset = self.last_offset.max(g.cluster_end);
                // Image and forced-break items participate in line metrics,
                // but have no text span to expose as a selectable glyph.
                if it.image_box.is_none()
                    && !(it.mandatory_break && g.start == g.end && g.flags & GLYPH_HIDDEN != 0)
                {
                    self.glyphs.push(g);
                }
            }
            if l_start == usize::MAX {
                l_start = block_src_start;
                l_end = block_src_start;
            }
            let glyph_count = self.glyphs.len() - line_start_glyph;
            let page_idx = self.current_page_index();
            let p_rec = &mut self.pages[page_idx];
            // A prior empty block or cell may already have established a
            // different start. Continuous documents keep their separators
            // inside continuing decorations.
            p_rec.start = if p_rec.line_count == 0
                && p_rec.box_count == 0
                && self.page > 0
                && !self.page_opened
                && (epub_page_origin
                    || (l_start == block_src_start
                        && (self.open_blocks.iter().all(|ob| ob.first_page)
                            || block_st.page_break_before
                            || self.open_blocks.last().is_some_and(|ob| {
                                ob.node == owner_node
                                    && ob.start_pos == 0.
                                    && (ob.st.padding[0] > 0.
                                        || border_width(ob.st.borders[0]) > 0.)
                            }))))
            {
                l_start
            } else {
                p_rec.start.min(l_start)
            };
            p_rec.end = p_rec.end.max(l_end);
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
            self.cursor_block += max_lh;
            is_first_line = false;
            cursor = end;
            // Skip single trailing horizontal space after soft wrap.
            while cursor < items.len() && items[cursor].is_space && !forced_break {
                cursor += 1;
            }
        }
        if self.lines.len() > recorded_start {
            self.blocks.push(LayoutBlock {
                kind: block_kind,
                node: owner_node,
                start: block_src_start,
                end: block_src_end,
                page: recorded_page,
                line_start: recorded_start,
                line_count: self.lines.len() - recorded_start,
                chapter_index: self.cur_chapter,
                starts_chapter: pending_starts_chapter,
            });
        }
        if let (Some((node, _)), Some(at)) = (tail, continuation) {
            let frame = self
                .frames
                .last_mut()
                .ok_or_else(|| Error::format("Missing inline continuation frame"))?;
            frame.phase = FramePhase::LongRun {
                node,
                at,
                end: block_src_end,
            };
        }
        Ok(())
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
        if let Some(font) = &self.font {
            faces.reserve_exact(chars.len());
            let chapter = self.source.chapter_of(run.node);
            let pick = |s: &str| {
                font.pick_scoped_face(s, &pref_fams, run.style.bold, run.style.italic, chapter)
            };
            for (offset, cluster) in paragraph[left..right].grapheme_indices(true) {
                let shared = pick(cluster);
                let base = left + offset;
                for (at, ch) in cluster.char_indices() {
                    if (para_start..para_start + run.text.len()).contains(&(base + at)) {
                        faces.push(
                            shared
                                .or_else(|| pick(ch.encode_utf8(&mut [0; 4])))
                                .unwrap_or(0),
                        );
                    }
                }
            }
        }
        let first_item = out.len();
        let mut i = 0;
        while i < chars.len() {
            let local_b = chars[i].0;
            let face_idx = faces.get(i).copied().unwrap_or(0);
            let level = bidi.scalars().get(scalar_base + i).map_or(0, |s| s.level);
            let eff_level = if level == u32::MAX { 0 } else { level };
            let mut j = i + 1;
            while j < chars.len() {
                let fi2 = faces.get(j).copied().unwrap_or(0);
                let lv2 = bidi.scalars().get(scalar_base + j).map_or(0, |s| s.level);
                // X9 controls do not start a new directional shaping run.
                let eff_lv2 = if lv2 == u32::MAX { eff_level } else { lv2 };
                if fi2 != face_idx || eff_lv2 != eff_level {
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
            let is_rtl = !vertical && (eff_level & 1) == 1;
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
                    opts.context_before = paragraph[..para_start + local_b]
                        .chars()
                        .next_back()
                        .filter(|c| matches!(c, '\u{600}'..='\u{8ff}'))
                        .map_or(0, u32::from);
                    opts.context_after = paragraph[para_start + slice_end..]
                        .chars()
                        .next()
                        .filter(|c| matches!(c, '\u{600}'..='\u{8ff}'))
                        .map_or(0, u32::from);
                }
                let (shaped, kern) =
                    line_shape::shape_for_line(font, face_idx, slice, &opts, vertical)?;
                // Also obtain horizontal shaping when vertical so we detect vert/vrt2
                // substitution and obtain true rotated horizontal advances for sideways runs.
                let horiz_shaped = if vertical
                    && matches!(
                        run.style.text_orientation,
                        TextOrientation::Mixed | TextOrientation::Sideways
                    ) {
                    let mut h_opts = opts.clone();
                    h_opts.direction = Direction::Ltr;
                    font.shape_for_layout(face_idx, slice, &h_opts, false).ok()
                } else {
                    None
                };

                for (gi, sg) in shaped.iter().enumerate() {
                    let byte_in_run = local_b + sg.start;
                    let byte_end_in_run = local_b + sg.end;
                    let src_s = run.source_start
                        + byte_in_run.min(run.source_end.saturating_sub(run.source_start));
                    let src_e = run.source_start
                        + byte_end_in_run.min(run.source_end.saturating_sub(run.source_start));
                    let ch_here = slice[sg.start..].chars().next().unwrap_or(' ');
                    // Shaping has already mirrored the visual glyph. The SDK
                    // codepoint remains the original logical scalar.
                    let cp = ch_here as u32;
                    let b_idx = para_start + byte_in_run;
                    let b_flag = boundaries.get(b_idx).copied().unwrap_or(BOUNDARY_GRAPHEME);
                    let mut flags = base_flags | sg.flags;
                    let mut is_sideways = false;
                    if vertical {
                        let sideways = match run.style.text_orientation {
                            TextOrientation::Upright => false,
                            TextOrientation::Sideways => true,
                            TextOrientation::Mixed => {
                                let substituted = horiz_shaped
                                    .as_ref()
                                    .and_then(|hg| hg.get(gi))
                                    .is_some_and(|h| h.glyph != sg.glyph);
                                !substituted && !is_vertical_upright_default(ch_here)
                            }
                        };
                        if sideways {
                            flags |= GLYPH_SIDEWAYS;
                            is_sideways = true;
                        }
                    }
                    let adv = if vertical {
                        if is_sideways
                            && let Some(h) = horiz_shaped.as_ref().and_then(|hg| hg.get(gi))
                        {
                            h.advance_x.max(0.0).round()
                        } else {
                            (-sg.advance_y).max(0.0).round()
                        }
                    } else {
                        line_shape::fitted_advance(sg.advance_x, run.style.font_size, flags)
                    } + run.style.letter_spacing;
                    // Sideways outlines use the horizontal pen rotated
                    // about the column centre, not the upright vertical bearing.
                    let (offset_x, offset_y) = if is_sideways
                        && let Some(h) = horiz_shaped.as_ref().and_then(|hg| hg.get(gi))
                    {
                        let metrics = font.metrics(face_idx)?;
                        (
                            h.offset_x,
                            h.offset_y
                                - (metrics.ascent_em + metrics.descent_em)
                                    * run.style.font_size
                                    * 0.5,
                        )
                    } else {
                        (sg.offset_x, sg.offset_y)
                    };
                    out.push(PlacedGlyphItem {
                        provider_break: None,
                        changed_spelling: false,
                        kern: kern.get(gi).copied().unwrap_or_default(),
                        glyph: Glyph {
                            start: src_s,
                            end: src_e,
                            codepoint: cp,
                            glyph: sg.glyph,
                            x: 0.0,
                            baseline: 0.0,
                            advance: adv.max(0.0),
                            size: run.style.font_size,
                            page: self.page,
                            node: run.node,
                            color: run.style.color,
                            flags,
                            clip_left: 0.0,
                            clip_right: 0.0,
                            line_height: run.style.font_size * run.style.line_height,
                            cluster_start: src_s,
                            cluster_end: src_e,
                            boundaries: u32::from(b_flag),
                            font_index: face_idx,
                            offset_x,
                            offset_y,
                            bidi_level: eff_level,
                        },
                        break_ok: (b_flag & BOUNDARY_LINE) != 0,
                        mandatory_break: (b_flag & BOUNDARY_MANDATORY) != 0 && ch_here == '\n',
                        is_space: ch_here == ' ' || ch_here == '\t',
                        no_start: is_kinsoku_no_start(ch_here),
                        no_end: is_kinsoku_no_end(ch_here),
                        style_lang: run.style.lang.clone(),
                        style_hyphens: run.style.hyphens,
                        image_box: None,
                    });
                }
            } else {
                // No font supplied: fallback metric boxes with GLYPH_MISSING so pagination & hit-test still work.
                for (sub_b, ch_here) in slice.char_indices() {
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
                        changed_spelling: false,
                        kern: 0.0,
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
                            line_height: em * run.style.line_height,
                            cluster_start: src_s,
                            cluster_end: src_e,
                            boundaries: u32::from(b_flag),
                            font_index: 0,
                            offset_x: 0.0,
                            offset_y: 0.0,
                            bidi_level: eff_level,
                        },
                        break_ok: (b_flag & BOUNDARY_LINE) != 0,
                        mandatory_break: (b_flag & BOUNDARY_MANDATORY) != 0 && ch_here == '\n',
                        is_space: ch_here == ' ' || ch_here == '\t',
                        no_start: is_kinsoku_no_start(ch_here),
                        no_end: is_kinsoku_no_end(ch_here),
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
        if left < para_start && first_item > 0 && first_item < out.len() {
            let width = out[first_item]
                .glyph
                .cluster_end
                .saturating_sub(out[first_item].glyph.cluster_start);
            if let Some(cluster) = paragraph.get(left..left + width) {
                if vertical {
                    let base = out[first_item - 1].glyph;
                    for item in out[first_item..]
                        .iter_mut()
                        .take_while(|item| item.glyph.cluster_start == base.cluster_start)
                    {
                        item.glyph.flags =
                            (item.glyph.flags & !GLYPH_SIDEWAYS) | (base.flags & GLYPH_SIDEWAYS);
                    }
                }
                self.join_inline_cluster(out, first_item, cluster, vertical, control)?;
            }
        }
        Ok(())
    }
}

fn border_width(b: BorderSide) -> f32 {
    if matches!(b.style, BorderStyle::None | BorderStyle::Hidden) || b.color.trailing_zeros() >= 8 {
        0.0
    } else {
        b.width.max(0.0)
    }
}

fn can_use_compact_border(borders: [BorderSide; 4]) -> Option<(f32, u32)> {
    let first = borders[0];
    if first.style == BorderStyle::Solid
        && border_width(first) > 0.0
        && borders[1] == first
        && borders[2] == first
        && borders[3] == first
    {
        Some((first.width, first.color))
    } else {
        None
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

fn reorder_levels(order: &mut [usize], level_of: impl Fn(usize) -> u32) {
    if order.len() <= 1 {
        return;
    }
    let mut max_lv = 0u32;
    let mut min_odd = u32::MAX;
    for &idx in order.iter() {
        let lv = level_of(idx);
        if lv > max_lv {
            max_lv = lv;
        }
        if (lv & 1) == 1 && lv < min_odd {
            min_odd = lv;
        }
    }
    if min_odd == u32::MAX {
        return;
    }
    let mut lv = max_lv;
    while lv >= min_odd {
        let mut i = 0usize;
        while i < order.len() {
            if level_of(order[i]) >= lv {
                let s = i;
                while i < order.len() && level_of(order[i]) >= lv {
                    i += 1;
                }
                order[s..i].reverse();
            } else {
                i += 1;
            }
        }
        if lv == 0 {
            break;
        }
        lv -= 1;
    }
}

fn is_ornament_text(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty()
        && trimmed.chars().count() <= 12
        && trimmed.chars().all(|c| {
            matches!(
                c,
                '*' | '-' | '─' | '—' | '·' | '•' | '◇' | '◆' | '✦' | '※' | ' '
            )
        })
}
