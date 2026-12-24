// SPDX-License-Identifier: MIT

//! Reflow CSS layout, horizontal & vertical pagination, BiDi line reordering,
//! images, floats, tables, pre-paginated fixed viewports, semantic blocks, and
//! hit testing mirroring `include/exr/layout.h` and `src/layout.c`/`src/flow.c`.

use std::collections::HashMap;
use std::sync::Arc;

use exreader_core::bitmap::Bitmap;
use exreader_core::document::{Document, NodeKind, local_name, parse_viewport};
use exreader_core::error::{Control, Error, Result, check_cancelled};
use exreader_core::text::{Direction, resolve_path};
use unicode_segmentation::UnicodeSegmentation;

use crate::css::{
    BorderCollapse, BorderSide, BorderStyle, ClearSide, CombineUpright, ComputedStyle, CssDisplay,
    CssLength, FloatSide, HyphensMode, PositionMode, StyleSheet, TableLayout, TextAlign,
    VerticalAlign,
};
use crate::graphics::decode_image;
use crate::text::{
    BOUNDARY_GRAPHEME, BOUNDARY_LINE, BOUNDARY_MANDATORY, BidiAnalysis, FontSet, GLYPH_BOLD,
    GLYPH_COMBINED, GLYPH_HIDDEN, GLYPH_ITALIC, GLYPH_MISSING, GLYPH_SHAPED, GLYPH_SIDEWAYS,
    GLYPH_STRIKE, GLYPH_UNDERLINE, GLYPH_VERTICAL, Glyph, Hyphenator, ShapeOptions,
    TextOrientation, WritingMode, bidi_mirror, is_kinsoku_no_end, is_kinsoku_no_start,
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
    let mut next = base.clone();
    next.page = LayoutOptions {
        width: width - (style.left + style.right) * scale,
        height: height - (style.top + style.bottom) * scale,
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
pub fn validate_config(config: &LayoutConfig) -> Result<()> {
    let o = &config.page;
    if !o.width.is_finite()
        || !o.height.is_finite()
        || !o.margin.is_finite()
        || !o.font_size.is_finite()
        || !o.line_height.is_finite()
        || !o.paragraph_spacing.is_finite()
        || o.margin < 0.0
        || o.width - 2.0 * o.margin < 1.0
        || o.height - 2.0 * o.margin < 1.0
        || o.width > 16_384.0
        || o.height > 16_384.0
        || o.font_size < 1.0
        || o.font_size > 1_024.0
        || o.line_height < 0.5
        || o.line_height > 5.0
        || o.paragraph_spacing < 0.0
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
        let styles = StyleSheet::compute(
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

        // Check if single-chapter pre-paginated fixed EPUB part.
        if doc.chapters().len() == 1
            && let Some(rend) = doc.rendition(0)
            && rend.fixed
        {
            return build_fixed_layout(doc, &styles, effective_font, images, rend, config, control);
        }

        let writing_mode = detect_writing_mode(doc, &styles);
        let mut builder = FlowBuilder::new(
            doc,
            &styles,
            effective_font,
            images,
            config,
            writing_mode,
            control,
        );
        builder.run()?;
        Ok(builder.finish())
    }

    /// Create a layout from pre-positioned host arrays (`exr_layout_create_positioned`).
    pub fn create_positioned(
        font: Option<Arc<FontSet>>,
        input: PositionedInput,
        config: &LayoutConfig,
    ) -> Result<Self> {
        validate_config(config)?;
        if input.pages.is_empty() {
            return Err(Error::argument(
                "Positioned input requires at least one page",
            ));
        }
        if font.is_none() && !input.glyphs.is_empty() {
            return Err(Error::argument("Positioned glyphs require a font set"));
        }
        let mut pages = Vec::with_capacity(input.pages.len());
        let mut lines = input.lines;
        let mut glyphs = input.glyphs;
        let mut boxes = input.boxes;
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
            paints: input.paints,
            images: Arc::new(Vec::new()),
            font,
            source_overlaps: false,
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

    /// Extract one independent single-page [`Layout`] slice (used by `Pager`).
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
        self.pages.len() * std::mem::size_of::<Page>()
            + self.lines.len() * std::mem::size_of::<Line>()
            + self.glyphs.len() * std::mem::size_of::<Glyph>()
            + self.boxes.len() * std::mem::size_of::<LayoutBox>()
            + self.blocks.len() * std::mem::size_of::<LayoutBlock>()
            + self.paints.len() * std::mem::size_of::<PaintCmd>()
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

fn resolve_effective_font(
    doc: &Document,
    user_font: Option<Arc<FontSet>>,
    styles: &StyleSheet,
    embedded_fonts: bool,
) -> Result<Option<Arc<FontSet>>> {
    if !embedded_fonts {
        return Ok(user_font);
    }
    let extras = styles.load_embedded_fonts(doc);
    if extras.is_empty() {
        return Ok(user_font);
    }
    match user_font {
        Some(base) => Ok(Some(Arc::new(base.with_extra_faces(&extras)?))),
        None => Ok(Some(Arc::new(FontSet::create_managed(&extras)?))),
    }
}

fn decode_document_images(
    doc: &Document,
    custom: Option<&ImageDecodeFn>,
    control: Option<&Control<'_>>,
) -> Result<Arc<Vec<(usize, Bitmap)>>> {
    let mut out = Vec::new();
    let mut seen = HashMap::new();
    for node in doc.nodes() {
        check_cancelled(control)?;
        if node.kind != NodeKind::Image {
            continue;
        }
        let Some(src) = node.attribute("src").or_else(|| node.attribute("href")) else {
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
        let media_type = &doc.resources()[res_idx].media_type;
        let decoded = match custom {
            Some(cb) => cb(&bytes, media_type),
            None => decode_image(&bytes),
        };
        if let Ok(bm) = decoded {
            out.push((res_idx, bm));
        }
    }
    Ok(Arc::new(out))
}

fn detect_writing_mode(doc: &Document, styles: &StyleSheet) -> WritingMode {
    for (idx, node) in doc.nodes().iter().enumerate() {
        if node.kind == NodeKind::Text || styles.get(idx).display == CssDisplay::None {
            continue;
        }
        let wm = styles.get(idx).writing_mode;
        if wm.is_vertical() {
            return wm;
        }
    }
    WritingMode::HorizontalTb
}

fn build_fixed_layout(
    doc: &Document,
    styles: &StyleSheet,
    font: Option<Arc<FontSet>>,
    images: Arc<Vec<(usize, Bitmap)>>,
    rend: exreader_core::document::Rendition,
    config: &LayoutConfig,
    control: Option<&Control<'_>>,
) -> Result<Layout> {
    // 1. Content <meta name="viewport">
    let mut vp: Option<(f32, f32, ViewportSource)> = None;
    for node in doc.nodes() {
        if node
            .name
            .as_deref()
            .map(local_name)
            .is_some_and(|t| t.eq_ignore_ascii_case("meta"))
            && node
                .attribute("name")
                .is_some_and(|n| n.eq_ignore_ascii_case("viewport"))
            && let Some(content) = node.attribute("content")
            && let Some((w, h)) = parse_viewport(content)
        {
            vp = Some((w, h, ViewportSource::Content));
            break;
        }
    }
    // 2. Package rendition:viewport
    if vp.is_none() && rend.viewport_width >= 1.0 && rend.viewport_height >= 1.0 {
        vp = Some((
            rend.viewport_width,
            rend.viewport_height,
            ViewportSource::Package,
        ));
    }
    // 3. First image intrinsic size
    if vp.is_none()
        && let Some((_, bm)) = images.first()
    {
        vp = Some((bm.width as f32, bm.height as f32, ViewportSource::Image));
    }
    // 4. Fallback to requested page size
    let (nw, nh, source) =
        vp.unwrap_or((config.page.width, config.page.height, ViewportSource::Page));
    let scale = (config.page.width / nw).min(config.page.height / nh);
    let ox = (config.page.width - nw * scale) * 0.5;
    let oy = (config.page.height - nh * scale) * 0.5;

    let mut native_cfg = config.clone();
    native_cfg.page.width = nw;
    native_cfg.page.height = nh;
    native_cfg.page.margin = 0.0;
    let mut builder = FlowBuilder::new(
        doc,
        styles,
        font,
        images,
        &native_cfg,
        WritingMode::HorizontalTb,
        control,
    );
    builder.allow_breaks = false;
    builder.honor_absolute = true;
    builder.run()?;
    let mut lay = builder.finish();
    // Scale and center single page uniformly.
    lay.width = config.page.width;
    lay.height = config.page.height;
    lay.pages.truncate(1);
    if let Some(p) = lay.pages.first_mut() {
        p.line_start = 0;
        p.line_count = lay.lines.len();
        p.box_start = 0;
        p.box_count = lay.boxes.len();
    }
    for l in &mut lay.lines {
        l.page = 0;
        l.x = l.x * scale + ox;
        l.y = l.y * scale + oy;
        l.width *= scale;
        l.height *= scale;
    }
    for g in &mut lay.glyphs {
        g.page = 0;
        g.x = g.x * scale + ox;
        g.baseline = g.baseline * scale + oy;
        g.advance *= scale;
        g.size *= scale;
        g.line_height *= scale;
        g.offset_x *= scale;
        g.offset_y *= scale;
        g.clip_left = g.clip_left * scale + ox;
        g.clip_right = g.clip_right * scale + ox;
    }
    for b in &mut lay.boxes {
        b.page = 0;
        b.x = b.x * scale + ox;
        b.y = b.y * scale + oy;
        b.width *= scale;
        b.height *= scale;
        b.border_width *= scale;
    }
    lay.fixed_viewport = FixedViewport {
        fixed: true,
        source,
        width: nw,
        height: nh,
        scale,
        x: ox,
        y: oy,
    };
    Ok(lay)
}

#[derive(Clone, Copy)]
struct FloatRect {
    side: FloatSide,
    end_pos: f32,
    width: f32,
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

#[derive(Clone)]
struct PlacedGlyphItem {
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

struct FlowBuilder<'a> {
    doc: &'a Document,
    styles: &'a StyleSheet,
    font: Option<Arc<FontSet>>,
    images: Arc<Vec<(usize, Bitmap)>>,
    config: &'a LayoutConfig,
    control: Option<&'a Control<'a>>,
    writing_mode: WritingMode,
    margin: f32,
    page_w: f32,
    page_h: f32,
    content_w: f32,
    content_h: f32,
    allow_breaks: bool,
    honor_absolute: bool,
    page: usize,
    cursor_block: f32, // Y down in horizontal, X progression from margin in vertical
    floats: Vec<FloatRect>,
    pages: Vec<Page>,
    lines: Vec<Line>,
    glyphs: Vec<Glyph>,
    boxes: Vec<LayoutBox>,
    blocks: Vec<LayoutBlock>,
    cur_chapter: usize, // 1-based
    chapter_started: bool,
    last_offset: usize,
}

impl<'a> FlowBuilder<'a> {
    fn new(
        doc: &'a Document,
        styles: &'a StyleSheet,
        font: Option<Arc<FontSet>>,
        images: Arc<Vec<(usize, Bitmap)>>,
        config: &'a LayoutConfig,
        writing_mode: WritingMode,
        control: Option<&'a Control<'a>>,
    ) -> Self {
        let margin = config.page.margin;
        let content_w = (config.page.width - 2.0 * margin).max(1.0);
        let content_h = (config.page.height - 2.0 * margin).max(1.0);
        Self {
            doc,
            styles,
            font,
            images,
            config,
            control,
            writing_mode,
            margin,
            page_w: config.page.width,
            page_h: config.page.height,
            content_w,
            content_h,
            allow_breaks: true,
            honor_absolute: false,
            page: 0,
            cursor_block: 0.0,
            floats: Vec::new(),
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
            last_offset: 0,
        }
    }

    fn run(&mut self) -> Result<()> {
        let spine: Vec<(usize, usize)> = self
            .doc
            .chapters()
            .iter()
            .enumerate()
            .filter(|(_, c)| c.in_spine && c.linear)
            .map(|(i, c)| (i, c.root))
            .collect();
        if spine.is_empty() && !self.doc.nodes().is_empty() {
            self.cur_chapter = 1;
            self.chapter_started = true;
            self.layout_block_node(0, 0.0, self.content_w)?;
        } else {
            for (pos, (ch_idx, root)) in spine.into_iter().enumerate() {
                check_cancelled(self.control)?;
                if pos > 0 && self.has_page_content() && self.allow_breaks {
                    self.new_page();
                }
                self.cur_chapter = ch_idx + 1;
                self.chapter_started = true;
                self.layout_block_node(root, 0.0, self.content_w)?;
            }
        }
        // Close trailing page spans.
        let total_text = self.doc.text().len();
        if let Some(last) = self.pages.last_mut() {
            last.end = last.end.max(self.last_offset.min(total_text));
        }
        Ok(())
    }

    fn finish(self) -> Layout {
        let count = self.pages.len();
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
            source_overlaps: false,
            toc_entries: Vec::new(),
            toc_labels: Vec::new(),
            toc_row_boxes: Vec::new(),
        }
    }

    fn block_capacity(&self) -> f32 {
        if self.writing_mode.is_vertical() {
            self.content_w
        } else {
            self.content_h
        }
    }

    fn has_page_content(&self) -> bool {
        let p = &self.pages[self.page];
        p.line_count > 0 || p.box_count > 0
    }

    fn new_page(&mut self) {
        let prev_end = self.last_offset;
        if let Some(cur) = self.pages.last_mut() {
            cur.end = cur.end.max(prev_end);
        }
        self.page += 1;
        self.cursor_block = 0.0;
        self.floats.clear();
        self.pages.push(Page {
            start: prev_end,
            end: prev_end,
            line_start: self.lines.len(),
            line_count: 0,
            box_start: self.boxes.len(),
            box_count: 0,
        });
    }

    fn push_box(&mut self, b: LayoutBox) {
        let p = &mut self.pages[self.page];
        if p.box_count == 0 && p.line_count == 0 {
            p.start = b.start;
        }
        p.end = p.end.max(b.end);
        p.box_count += 1;
        self.boxes.push(b);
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

    fn corridor(&mut self, base_x: f32, base_w: f32) -> (f32, f32) {
        self.prune_floats();
        let mut left = base_x;
        let mut right = base_x + base_w;
        for f in &self.floats {
            if f.side == FloatSide::Left {
                left += f.width;
            } else if f.side == FloatSide::Right {
                right -= f.width;
            }
        }
        (left, (right - left).max(16.0))
    }

    fn resolve_image_for_node(&self, node_idx: usize) -> Option<(usize, Bitmap)> {
        let node = &self.doc.nodes()[node_idx];
        let src = node.attribute("src").or_else(|| node.attribute("href"))?;
        let base = node
            .chapter
            .and_then(|ci| self.doc.chapters().get(ci))
            .map_or("", |c| c.path.as_str());
        let resolved = resolve_path(base, src)?;
        let res_idx = self
            .doc
            .resources()
            .iter()
            .position(|r| r.path == resolved)?;
        let (_, bm) = self.images.iter().find(|(id, _)| *id == res_idx)?;
        Some((res_idx, bm.clone()))
    }

    fn layout_block_node(&mut self, node_idx: usize, avail_x: f32, avail_w: f32) -> Result<()> {
        check_cancelled(self.control)?;
        let node = &self.doc.nodes()[node_idx];
        let st = self.styles.get(node_idx).clone();
        if st.display == CssDisplay::None {
            return Ok(());
        }
        if st.page_break_before && self.has_page_content() && self.allow_breaks {
            self.new_page();
        }
        if self.honor_absolute && st.position == PositionMode::Absolute {
            let x = match st.inset[3] {
                CssLength::Px(v) => v,
                CssLength::Percent(p) => self.content_w * p / 100.0,
                CssLength::Auto => avail_x,
            };
            let y = match st.inset[0] {
                CssLength::Px(v) => v,
                CssLength::Percent(p) => self.content_h * p / 100.0,
                CssLength::Auto => self.cursor_block,
            };
            let w = match st.width {
                CssLength::Px(v) => v,
                CssLength::Percent(p) => self.content_w * p / 100.0,
                CssLength::Auto => (self.content_w - x).max(16.0),
            };
            let saved = self.cursor_block;
            self.cursor_block = y;
            self.layout_inline_or_children(node_idx, x, w, &st)?;
            self.cursor_block = saved;
            return Ok(());
        }
        self.clear_floats(st.clear_side);
        if st.float_side != FloatSide::None && !self.writing_mode.is_vertical() {
            return self.layout_float(node_idx, avail_x, avail_w, &st);
        }
        if st.display == CssDisplay::Table || node.kind == NodeKind::Table {
            return self.layout_table(node_idx, avail_x, avail_w, &st);
        }
        if node.kind == NodeKind::Image {
            self.layout_block_image(node_idx, avail_x, avail_w, &st);
            return Ok(());
        }
        let mt = st.margin[0].max(0.0);
        let mb = st.margin[2].max(0.0);
        let pad_l = st.padding[3].max(0.0) + border_width(st.borders[3]);
        let pad_r = st.padding[1].max(0.0) + border_width(st.borders[1]);
        let pad_t = st.padding[0].max(0.0) + border_width(st.borders[0]);
        let pad_b = st.padding[2].max(0.0) + border_width(st.borders[2]);
        let ml = st.margin[3].max(0.0);
        let mr = st.margin[1].max(0.0);
        let inner_x = avail_x + ml + pad_l;
        let inner_w = (avail_w - ml - mr - pad_l - pad_r).max(16.0);

        if self.cursor_block > 0.0 && !self.writing_mode.is_vertical() {
            self.cursor_block += mt;
        }
        let start_page = self.page;
        let start_pos = self.cursor_block;
        if pad_t > 0.0 {
            self.cursor_block += pad_t;
        }

        // Check whether this block has block-level children or is a leaf inline container.
        let has_block_child = self.node_has_block_children(node_idx);
        if has_block_child {
            let mut child = node.first_child;
            let mut inline_batch = Vec::new();
            while let Some(c) = child {
                let cst = self.styles.get(c);
                let is_blk = cst.display != CssDisplay::None
                    && (matches!(
                        cst.display,
                        CssDisplay::Block
                            | CssDisplay::ListItem
                            | CssDisplay::Table
                            | CssDisplay::TableRow
                            | CssDisplay::TableHeaderGroup
                            | CssDisplay::TableRowGroup
                    ) || cst.float_side != FloatSide::None
                        || (self.honor_absolute && cst.position == PositionMode::Absolute));
                if is_blk {
                    if !inline_batch.is_empty() {
                        let atoms = std::mem::take(&mut inline_batch);
                        self.layout_inline_atoms(node_idx, &atoms, inner_x, inner_w, &st, None)?;
                    }
                    self.layout_block_node(c, inner_x, inner_w)?;
                } else if cst.display != CssDisplay::None {
                    self.collect_inline_atoms(c, &mut inline_batch);
                }
                child = self.doc.nodes()[c].next_sibling;
            }
            if !inline_batch.is_empty() {
                self.layout_inline_atoms(node_idx, &inline_batch, inner_x, inner_w, &st, None)?;
            }
        } else {
            let prefix = if st.display == CssDisplay::ListItem && !st.list_style_none {
                Some(self.list_marker(node_idx))
            } else {
                None
            };
            self.layout_inline_or_children(node_idx, inner_x, inner_w, &st)?;
            let _ = prefix;
        }

        if pad_b > 0.0 {
            self.cursor_block += pad_b;
        }
        // Emit block background & border boxes when on the same page.
        let end_pos = self.cursor_block;
        if self.page == start_page
            && !self.writing_mode.is_vertical()
            && (st.background != 0 || st.borders.iter().any(|b| border_width(*b) > 0.0))
            && end_pos > start_pos
        {
            let bx = self.margin + avail_x + ml;
            let by = self.margin + start_pos;
            let bw = (avail_w - ml - mr).max(0.0);
            let bh = end_pos - start_pos;
            let s_off = self.doc.nodes()[node_idx].start.unwrap_or(self.last_offset);
            let e_off = self.doc.nodes()[node_idx].end.unwrap_or(s_off);
            if st.background != 0 {
                self.push_box(LayoutBox {
                    kind: BoxKind::Block,
                    node: node_idx,
                    page: start_page,
                    resource: 0,
                    start: s_off,
                    end: e_off,
                    x: bx,
                    y: by,
                    width: bw,
                    height: bh,
                    border_width: 0.0,
                    background: st.background,
                    border_color: 0,
                    flags: 0,
                });
            }
            self.emit_rect_borders(
                node_idx, start_page, s_off, e_off, bx, by, bw, bh, st.borders,
            );
        }
        if mb > 0.0 {
            self.cursor_block += mb;
        }
        if st.page_break_after && self.has_page_content() && self.allow_breaks {
            self.new_page();
        }
        Ok(())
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
        w: f32,
        h: f32,
        borders: [BorderSide; 4],
    ) {
        let uniform =
            borders[0] == borders[1] && borders[1] == borders[2] && borders[2] == borders[3];
        if uniform && border_width(borders[0]) > 0.0 {
            let flags = BOX_BORDER | border_style_flags(borders[0].style);
            self.push_box(LayoutBox {
                kind: BoxKind::Block,
                node,
                page,
                resource: 0,
                start,
                end,
                x,
                y,
                width: w,
                height: h,
                border_width: borders[0].width,
                background: 0,
                border_color: borders[0].color,
                flags,
            });
            return;
        }
        // Per-side borders grouped under the same node ID so translucent junctions composite cleanly.
        let sides = [
            (borders[0], x, y, w, borders[0].width),
            (borders[1], x + w - borders[1].width, y, borders[1].width, h),
            (borders[2], x, y + h - borders[2].width, w, borders[2].width),
            (borders[3], x, y, borders[3].width, h),
        ];
        for (side, sx, sy, sw, sh) in sides {
            if border_width(side) <= 0.0 {
                continue;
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
                border_width: side.width,
                background: side.color,
                border_color: side.color,
                flags: BOX_BORDER | border_style_flags(side.style),
            });
        }
    }

    fn layout_float(
        &mut self,
        node_idx: usize,
        avail_x: f32,
        avail_w: f32,
        st: &ComputedStyle,
    ) -> Result<()> {
        let mut fw = match st.width {
            CssLength::Px(v) => v,
            CssLength::Percent(p) => avail_w * p / 100.0,
            CssLength::Auto => avail_w * 0.35,
        }
        .clamp(16.0, avail_w * 0.9);
        if let CssLength::Px(mw) = st.max_width {
            fw = fw.min(mw);
        } else if let CssLength::Percent(mp) = st.max_width {
            fw = fw.min(avail_w * mp / 100.0);
        }
        let fx = if st.float_side == FloatSide::Left {
            avail_x
        } else {
            avail_x + avail_w - fw
        };
        let saved_cursor = self.cursor_block;
        let saved_page = self.page;
        let float_h = if self.doc.nodes()[node_idx].kind == NodeKind::Image {
            let (rw, rh, res, ph) = self.measure_image_box(node_idx, fw, self.content_h * 0.8, st);
            if saved_cursor + rh > self.block_capacity()
                && self.has_page_content()
                && self.allow_breaks
            {
                self.new_page();
            }
            self.push_box(LayoutBox {
                kind: BoxKind::Image,
                node: node_idx,
                page: self.page,
                resource: res.unwrap_or(0),
                start: self.doc.nodes()[node_idx].start.unwrap_or(self.last_offset),
                end: self.doc.nodes()[node_idx].end.unwrap_or(self.last_offset),
                x: self.margin + fx,
                y: self.margin + self.cursor_block,
                width: rw,
                height: rh,
                border_width: 0.0,
                background: if ph { 0xeeee_eeff } else { 0 },
                border_color: if ph { 0x9999_99ff } else { 0 },
                flags: u32::from(ph) * BOX_IMAGE_PLACEHOLDER,
            });
            rh
        } else {
            let mut atoms = Vec::new();
            self.collect_inline_atoms(node_idx, &mut atoms);
            self.layout_inline_atoms(node_idx, &atoms, fx, fw, st, None)?;
            if self.page == saved_page {
                (self.cursor_block - saved_cursor).max(st.font_size * st.line_height)
            } else {
                0.0
            }
        };
        if self.page == saved_page {
            let margin_gap = st.margin[1].max(st.margin[3]).max(8.0);
            self.floats.push(FloatRect {
                side: st.float_side,
                end_pos: saved_cursor + float_h + st.margin[2].max(0.0),
                width: fw + margin_gap,
            });
            self.cursor_block = saved_cursor;
        }
        Ok(())
    }

    fn measure_image_box(
        &self,
        node_idx: usize,
        max_w: f32,
        max_h: f32,
        st: &ComputedStyle,
    ) -> (f32, f32, Option<usize>, bool) {
        if let Some((res_idx, bm)) = self.resolve_image_for_node(node_idx) {
            let mut w = bm.width as f32;
            let mut h = bm.height as f32;
            if let CssLength::Px(ew) = st.width {
                let ratio = ew / w.max(1.0);
                w = ew;
                h *= ratio;
            } else if let CssLength::Percent(p) = st.width {
                let ew = max_w * p / 100.0;
                let ratio = ew / w.max(1.0);
                w = ew;
                h *= ratio;
            }
            if let CssLength::Px(eh) = st.height {
                h = eh;
            }
            let mw = match st.max_width {
                CssLength::Px(v) => v.min(max_w),
                CssLength::Percent(p) => (max_w * p / 100.0).min(max_w),
                CssLength::Auto => max_w,
            };
            let mh = match st.max_height {
                CssLength::Px(v) => v.min(max_h),
                CssLength::Percent(p) => (max_h * p / 100.0).min(max_h),
                CssLength::Auto => max_h,
            };
            let scale = (mw / w.max(1.0)).min(mh / h.max(1.0)).min(1.0);
            (w * scale, h * scale, Some(res_idx), false)
        } else {
            let w = max_w.min(120.0);
            let h = max_h.min(80.0);
            (w, h, None, true)
        }
    }

    fn layout_block_image(
        &mut self,
        node_idx: usize,
        avail_x: f32,
        avail_w: f32,
        st: &ComputedStyle,
    ) {
        let (w, h, res, placeholder) =
            self.measure_image_box(node_idx, avail_w, self.content_h, st);
        if self.cursor_block + h > self.block_capacity()
            && self.has_page_content()
            && self.allow_breaks
        {
            self.new_page();
        }
        let s_off = self.doc.nodes()[node_idx].start.unwrap_or(self.last_offset);
        let e_off = self.doc.nodes()[node_idx].end.unwrap_or(s_off);
        self.push_box(LayoutBox {
            kind: BoxKind::Image,
            node: node_idx,
            page: self.page,
            resource: res.unwrap_or(0),
            start: s_off,
            end: e_off,
            x: self.margin + avail_x,
            y: self.margin + self.cursor_block,
            width: w,
            height: h,
            border_width: if placeholder { 1.0 } else { 0.0 },
            background: if placeholder { 0xeeee_eeff } else { 0 },
            border_color: if placeholder { 0x8888_88ff } else { 0 },
            flags: u32::from(placeholder) * BOX_IMAGE_PLACEHOLDER,
        });
        if self.chapter_started {
            self.blocks.push(LayoutBlock {
                kind: BlockKind::Body,
                node: node_idx,
                start: s_off,
                end: e_off,
                page: self.page,
                line_start: self.lines.len(),
                line_count: 0,
                chapter_index: self.cur_chapter,
                starts_chapter: true,
            });
            self.chapter_started = false;
        }
        self.cursor_block += h + st.margin[2].max(0.0);
    }

    fn layout_table(
        &mut self,
        table_node: usize,
        avail_x: f32,
        avail_w: f32,
        st: &ComputedStyle,
    ) -> Result<()> {
        let mut header_rows = Vec::new();
        let mut body_rows = Vec::new();
        self.collect_table_rows(table_node, false, &mut header_rows, &mut body_rows);
        let all_rows: Vec<(usize, bool)> = header_rows
            .iter()
            .map(|&r| (r, true))
            .chain(body_rows.iter().map(|&r| (r, false)))
            .collect();
        if all_rows.is_empty() {
            return Ok(());
        }

        // Build 2D occupancy grid handling colspan and rowspan.
        let mut grid: Vec<Vec<TableCellSlot>> = Vec::new(); // (cell_node, colspan, rowspan, is_origin)
        let mut max_cols = 0usize;
        for (ri, &(row_node, _)) in all_rows.iter().enumerate() {
            if grid.len() <= ri {
                grid.push(Vec::new());
            }
            let mut ci = 0usize;
            let mut child = self.doc.nodes()[row_node].first_child;
            while let Some(cell) = child {
                let cnode = &self.doc.nodes()[cell];
                let cdisp = self.styles.get(cell).display;
                if cnode.kind == NodeKind::Cell || cdisp == CssDisplay::TableCell {
                    while grid[ri].get(ci).is_some_and(Option::is_some) {
                        ci += 1;
                    }
                    let colspan = cnode
                        .attribute("colspan")
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(1)
                        .clamp(1, 64);
                    let rowspan = cnode
                        .attribute("rowspan")
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(1)
                        .clamp(1, 64);
                    for dr in 0..rowspan {
                        while grid.len() <= ri + dr {
                            grid.push(Vec::new());
                        }
                        while grid[ri + dr].len() < ci + colspan {
                            grid[ri + dr].push(None);
                        }
                        for dc in 0..colspan {
                            grid[ri + dr][ci + dc] =
                                Some((cell, colspan, rowspan, dr == 0 && dc == 0));
                        }
                    }
                    ci += colspan;
                    max_cols = max_cols.max(ci);
                }
                child = cnode.next_sibling;
            }
        }
        if max_cols == 0 {
            return Ok(());
        }

        let collapse = st.border_collapse == BorderCollapse::Collapse;
        let spacing = if collapse {
            0.0
        } else {
            st.border_spacing.max(0.0)
        };
        let table_w = match st.width {
            CssLength::Px(v) => v.min(avail_w),
            CssLength::Percent(p) => (avail_w * p / 100.0).min(avail_w),
            CssLength::Auto => avail_w,
        };
        let total_spacing = spacing * (max_cols as f32 + 1.0);
        let usable_w = (table_w - total_spacing).max(max_cols as f32 * 8.0);
        let mut col_widths = vec![usable_w / max_cols as f32; max_cols];
        if st.table_layout == TableLayout::Auto {
            let mut weights = vec![1.0f32; max_cols];
            for row in &grid {
                for (ci, slot) in row.iter().enumerate() {
                    if let Some((cell, 1, _, true)) = *slot {
                        let c_st = self.styles.get(cell);
                        let est = match c_st.width {
                            CssLength::Px(v) => v.max(12.0),
                            CssLength::Percent(p) => (usable_w * p / 100.0).max(12.0),
                            CssLength::Auto => {
                                let len = self.node_plain_len(cell);
                                (len as f32 * c_st.font_size * 0.55
                                    + c_st.padding[1]
                                    + c_st.padding[3])
                                    .clamp(20.0, usable_w)
                            }
                        };
                        if est > weights[ci] {
                            weights[ci] = est;
                        }
                    }
                }
            }
            let sum: f32 = weights.iter().sum();
            if sum > 0.0 {
                for (cw, w) in col_widths.iter_mut().zip(weights.iter()) {
                    *cw = usable_w * (*w / sum);
                }
            }
        }

        let mut col_x = vec![avail_x + spacing; max_cols];
        for i in 1..max_cols {
            col_x[i] = col_x[i - 1] + col_widths[i - 1] + spacing;
        }
        let header_count = header_rows.len();
        let mut ri = 0usize;
        while ri < all_rows.len() {
            let row_node = all_rows[ri].0;
            let row_cells = &grid[ri];
            // Measure row height by laying out each cell into a temporary line collector.
            let row_h = self.measure_table_row_height(row_cells, &col_widths, spacing, collapse);
            if self.cursor_block + row_h > self.block_capacity()
                && self.has_page_content()
                && self.allow_breaks
            {
                self.new_page();
                // Repeat thead header rows at top of continuation pages.
                if ri >= header_count && header_count > 0 {
                    for hri in 0..header_count {
                        let hh = self.measure_table_row_height(
                            &grid[hri],
                            &col_widths,
                            spacing,
                            collapse,
                        );
                        self.render_table_row(
                            all_rows[hri].0,
                            &grid[hri],
                            &col_x,
                            &col_widths,
                            hh,
                            table_node,
                            st,
                            collapse,
                        )?;
                        self.cursor_block += hh + spacing;
                    }
                }
            }
            self.render_table_row(
                row_node,
                row_cells,
                &col_x,
                &col_widths,
                row_h,
                table_node,
                st,
                collapse,
            )?;
            self.cursor_block += row_h + spacing;
            ri += 1;
        }
        self.cursor_block += st.margin[2].max(0.0);
        Ok(())
    }

    fn collect_table_rows(
        &self,
        parent: usize,
        in_thead: bool,
        headers: &mut Vec<usize>,
        bodies: &mut Vec<usize>,
    ) {
        let mut child = self.doc.nodes()[parent].first_child;
        while let Some(c) = child {
            let st = self.styles.get(c);
            let kind = self.doc.nodes()[c].kind;
            match st.display {
                CssDisplay::TableHeaderGroup => self.collect_table_rows(c, true, headers, bodies),
                CssDisplay::TableRowGroup => self.collect_table_rows(c, false, headers, bodies),
                CssDisplay::TableRow => {
                    if in_thead {
                        headers.push(c);
                    } else {
                        bodies.push(c);
                    }
                }
                _ if kind == NodeKind::Row => {
                    if in_thead {
                        headers.push(c);
                    } else {
                        bodies.push(c);
                    }
                }
                _ => {}
            }
            child = self.doc.nodes()[c].next_sibling;
        }
    }

    fn node_plain_len(&self, node: usize) -> usize {
        let n = &self.doc.nodes()[node];
        if let (Some(s), Some(e)) = (n.start, n.end) {
            return e.saturating_sub(s);
        }
        let mut sum = n.text.as_deref().map_or(0, str::len);
        let mut c = n.first_child;
        while let Some(ci) = c {
            sum += self.node_plain_len(ci);
            c = self.doc.nodes()[ci].next_sibling;
        }
        sum
    }

    fn measure_table_row_height(
        &self,
        row_cells: &[Option<(usize, usize, usize, bool)>],
        col_widths: &[f32],
        spacing: f32,
        _collapse: bool,
    ) -> f32 {
        let mut max_h = self.config.page.font_size * self.config.page.line_height + 8.0;
        for (ci, slot) in row_cells.iter().enumerate() {
            let Some((cell, colspan, _, true)) = *slot else {
                continue;
            };
            let span_w: f32 = (ci..(ci + colspan).min(col_widths.len()))
                .map(|k| col_widths[k])
                .sum::<f32>()
                + spacing * colspan.saturating_sub(1) as f32;
            let cst = self.styles.get(cell);
            let pad_x = cst.padding[1] + cst.padding[3];
            let pad_y = cst.padding[0] + cst.padding[2];
            let inner_w = (span_w - pad_x).max(8.0);
            let chars = self.node_plain_len(cell);
            let line_h = cst.font_size * cst.line_height;
            let approx_lines =
                (((chars as f32 * cst.font_size * 0.58) / inner_w).ceil() as usize).max(1);
            let h = approx_lines as f32 * line_h + pad_y;
            max_h = max_h.max(h);
        }
        max_h
    }

    #[allow(clippy::too_many_arguments)]
    fn render_table_row(
        &mut self,
        _row_node: usize,
        row_cells: &[Option<(usize, usize, usize, bool)>],
        col_x: &[f32],
        col_widths: &[f32],
        row_h: f32,
        table_node: usize,
        table_st: &ComputedStyle,
        collapse: bool,
    ) -> Result<()> {
        let row_y = self.cursor_block;
        let spacing = if collapse {
            0.0
        } else {
            table_st.border_spacing.max(0.0)
        };
        for (ci, slot) in row_cells.iter().enumerate() {
            let Some((cell, colspan, _, true)) = *slot else {
                continue;
            };
            let cst = self.styles.get(cell).clone();
            let cw: f32 = (ci..(ci + colspan).min(col_widths.len()))
                .map(|k| col_widths[k])
                .sum::<f32>()
                + spacing * colspan.saturating_sub(1) as f32;
            let cx = col_x[ci];
            let s_off = self.doc.nodes()[cell].start.unwrap_or(self.last_offset);
            let e_off = self.doc.nodes()[cell].end.unwrap_or(s_off);
            let bx = self.margin + cx;
            let by = self.margin + row_y;
            self.push_box(LayoutBox {
                kind: BoxKind::Cell,
                node: cell,
                page: self.page,
                resource: 0,
                start: s_off,
                end: e_off,
                x: bx,
                y: by,
                width: cw,
                height: row_h,
                border_width: 0.0,
                background: cst.background,
                border_color: 0,
                flags: 0,
            });
            // Borders: use cell border if declared, else table border when collapse mode.
            let borders = if cst.borders.iter().any(|b| border_width(*b) > 0.0) {
                cst.borders
            } else if collapse && table_st.borders.iter().any(|b| border_width(*b) > 0.0) {
                table_st.borders
            } else {
                [BorderSide::default(); 4]
            };
            self.emit_rect_borders(
                if collapse { table_node } else { cell },
                self.page,
                s_off,
                e_off,
                bx,
                by,
                cw,
                row_h,
                borders,
            );

            // Lay out cell text with vertical-align support.
            let inner_x = cx + cst.padding[3];
            let inner_w = (cw - cst.padding[1] - cst.padding[3]).max(8.0);
            let line_before = self.lines.len();
            let saved_allow = self.allow_breaks;
            self.allow_breaks = false;
            self.cursor_block = row_y + cst.padding[0];
            let mut atoms = Vec::new();
            self.collect_inline_atoms(cell, &mut atoms);
            self.layout_inline_atoms(cell, &atoms, inner_x, inner_w, &cst, None)?;
            self.allow_breaks = saved_allow;
            let content_h = (self.cursor_block - (row_y + cst.padding[0])).max(0.0);
            let avail_h = (row_h - cst.padding[0] - cst.padding[2]).max(0.0);
            let shift = match cst.vertical_align {
                VerticalAlign::Middle => ((avail_h - content_h) * 0.5).max(0.0),
                VerticalAlign::Bottom => (avail_h - content_h).max(0.0),
                _ => 0.0,
            };
            if shift > 0.01 {
                for l in &mut self.lines[line_before..] {
                    l.y += shift;
                    for g in &mut self.glyphs[l.glyph_start..l.glyph_start + l.glyph_count] {
                        g.baseline += shift;
                    }
                }
            }
        }
        self.cursor_block = row_y;
        Ok(())
    }

    fn node_has_block_children(&self, node_idx: usize) -> bool {
        let mut child = self.doc.nodes()[node_idx].first_child;
        while let Some(c) = child {
            let st = self.styles.get(c);
            if st.display != CssDisplay::None
                && (matches!(
                    st.display,
                    CssDisplay::Block
                        | CssDisplay::ListItem
                        | CssDisplay::Table
                        | CssDisplay::TableRow
                        | CssDisplay::TableHeaderGroup
                        | CssDisplay::TableRowGroup
                ) || st.float_side != FloatSide::None
                    || (self.honor_absolute && st.position == PositionMode::Absolute))
            {
                return true;
            }
            child = self.doc.nodes()[c].next_sibling;
        }
        false
    }

    fn list_marker(&self, li_node: usize) -> String {
        let parent = self.doc.nodes()[li_node].parent;
        let is_ol = parent.is_some_and(|p| {
            self.doc.nodes()[p]
                .name
                .as_deref()
                .map(local_name)
                .is_some_and(|t| t.eq_ignore_ascii_case("ol"))
        });
        if is_ol {
            let mut n = 1usize;
            if let Some(p) = parent {
                let mut c = self.doc.nodes()[p].first_child;
                while let Some(ci) = c {
                    if ci == li_node {
                        break;
                    }
                    if self.doc.nodes()[ci].kind == NodeKind::ListItem {
                        n += 1;
                    }
                    c = self.doc.nodes()[ci].next_sibling;
                }
            }
            format!("{n}. ")
        } else {
            "\u{2022} ".to_owned()
        }
    }

    fn layout_inline_or_children(
        &mut self,
        node_idx: usize,
        avail_x: f32,
        avail_w: f32,
        st: &ComputedStyle,
    ) -> Result<()> {
        let mut atoms = Vec::new();
        if st.display == CssDisplay::ListItem && !st.list_style_none {
            let marker = self.list_marker(node_idx);
            let s_off = self.doc.nodes()[node_idx].start.unwrap_or(self.last_offset);
            atoms.push(InlineAtom::Text(InlineRun {
                text: marker,
                node: node_idx,
                source_start: s_off,
                source_end: s_off,
                style: st.clone(),
            }));
        }
        self.collect_inline_atoms(node_idx, &mut atoms);
        if atoms.is_empty() {
            return Ok(());
        }
        self.layout_inline_atoms(node_idx, &atoms, avail_x, avail_w, st, None)
    }

    fn collect_inline_atoms(&self, node_idx: usize, out: &mut Vec<InlineAtom>) {
        let node = &self.doc.nodes()[node_idx];
        let st = self.styles.get(node_idx);
        if st.display == CssDisplay::None {
            return;
        }
        if node.kind == NodeKind::Break {
            let off = node.start.unwrap_or(self.last_offset);
            out.push(InlineAtom::Break {
                node: node_idx,
                offset: off,
            });
            return;
        }
        if node.kind == NodeKind::Image {
            let (w, h, res, placeholder) =
                self.measure_image_box(node_idx, self.content_w * 0.9, self.content_h * 0.6, st);
            out.push(InlineAtom::Image {
                node: node_idx,
                resource: res,
                width: w,
                height: h,
                placeholder,
                style: st.clone(),
            });
            return;
        }
        if node.kind == NodeKind::Text {
            let raw = node.text.as_deref().unwrap_or("");
            if raw.is_empty() {
                return;
            }
            let src_start = node.start.unwrap_or(self.last_offset);
            let src_end = node.end.unwrap_or(src_start);
            if src_end == src_start && raw.chars().all(char::is_whitespace) {
                return;
            }
            // Pull text from projected slice when exact bounds exist so offsets stay 1:1.
            let text = if src_end > src_start && src_end <= self.doc.text().len() {
                self.doc.text()[src_start..src_end].to_owned()
            } else {
                raw.trim_matches(['\r', '\n']).to_owned()
            };
            if !text.is_empty() {
                out.push(InlineAtom::Text(InlineRun {
                    text,
                    node: node_idx,
                    source_start: src_start,
                    source_end: src_end,
                    style: st.clone(),
                }));
            }
            return;
        }
        // Check tate-chu-yoko combine-upright.
        if st.combine_upright == CombineUpright::All && self.writing_mode.is_vertical() {
            let mut combined = String::new();
            let mut s_start = None;
            let mut s_end = 0usize;
            self.gather_text(node_idx, &mut combined, &mut s_start, &mut s_end);
            if !combined.is_empty() {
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
        let mut child = node.first_child;
        while let Some(c) = child {
            self.collect_inline_atoms(c, out);
            child = self.doc.nodes()[c].next_sibling;
        }
    }

    fn gather_text(
        &self,
        node_idx: usize,
        buf: &mut String,
        start: &mut Option<usize>,
        end: &mut usize,
    ) {
        let n = &self.doc.nodes()[node_idx];
        if n.kind == NodeKind::Text {
            let s = n.start.unwrap_or(self.last_offset);
            let e = n.end.unwrap_or(s);
            if start.is_none() {
                *start = Some(s);
            }
            *end = (*end).max(e);
            if e > s && e <= self.doc.text().len() {
                buf.push_str(&self.doc.text()[s..e]);
            } else if let Some(t) = n.text.as_deref() {
                buf.push_str(t);
            }
            return;
        }
        let mut c = n.first_child;
        while let Some(ci) = c {
            self.gather_text(ci, buf, start, end);
            c = self.doc.nodes()[ci].next_sibling;
        }
    }

    fn layout_inline_atoms(
        &mut self,
        owner_node: usize,
        atoms: &[InlineAtom],
        avail_x: f32,
        avail_w: f32,
        block_st: &ComputedStyle,
        _override_dir: Option<Direction>,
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
        let boundaries = text_analyze(&para_text)?;
        let bidi = BidiAnalysis::analyze(&para_text, block_st.direction)?;

        let mut items: Vec<PlacedGlyphItem> = Vec::new();
        let mut scalar_idx = 0usize;
        for (p_start, p_end, atom) in atom_ranges {
            match atom {
                InlineAtom::Break { node, offset } => {
                    items.push(PlacedGlyphItem {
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
                    let s_off = self.doc.nodes()[*node].start.unwrap_or(self.last_offset);
                    items.push(PlacedGlyphItem {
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
                InlineAtom::Combined {
                    text,
                    node,
                    source_start,
                    source_end,
                    style,
                } => {
                    let count = text.chars().count();
                    let em = style.font_size;
                    let sub_size = (em * 0.9 / (count.max(1) as f32).sqrt()).min(em * 0.65);
                    let mut x_off = -(em * 0.4);
                    for (ci, ch) in text.chars().enumerate() {
                        let (fi, gid) = self
                            .font
                            .as_ref()
                            .and_then(|f| f.map_fallback(ch as u32))
                            .unwrap_or((0, 0));
                        let adv = if ci == 0 { em } else { 0.0 };
                        items.push(PlacedGlyphItem {
                            glyph: Glyph {
                                start: *source_start,
                                end: *source_end,
                                codepoint: ch as u32,
                                glyph: gid,
                                x: 0.0,
                                baseline: 0.0,
                                advance: adv,
                                size: sub_size,
                                page: self.page,
                                node: *node,
                                color: style.color,
                                flags: GLYPH_VERTICAL | GLYPH_COMBINED | GLYPH_SHAPED,
                                clip_left: 0.0,
                                clip_right: 0.0,
                                line_height: em * style.line_height,
                                cluster_start: *source_start,
                                cluster_end: *source_end,
                                boundaries: if ci == 0 {
                                    u32::from(BOUNDARY_GRAPHEME | BOUNDARY_LINE)
                                } else {
                                    0
                                },
                                font_index: fi,
                                offset_x: x_off,
                                offset_y: 0.0,
                                bidi_level: 0,
                            },
                            break_ok: ci == 0,
                            mandatory_break: false,
                            is_space: false,
                            no_start: false,
                            no_end: false,
                            style_lang: style.lang.clone(),
                            style_hyphens: HyphensMode::None,
                            image_box: None,
                        });
                        x_off += sub_size * 0.65;
                    }
                    scalar_idx += count;
                }
                InlineAtom::Text(run) => {
                    let run_slice = &para_text[p_start..p_end];
                    let run_scalars = run_slice.chars().count();
                    self.shape_inline_run(
                        run,
                        p_start,
                        &boundaries,
                        &bidi,
                        scalar_idx,
                        vertical,
                        &mut items,
                    )?;
                    scalar_idx += run_scalars;
                }
            }
        }
        if items.is_empty() {
            return Ok(());
        }

        // Line breaking.
        let line_capacity = if vertical { self.content_h } else { avail_w };
        let mut cursor = 0usize;
        let mut is_first_line = true;
        let block_start_page = self.page;
        let block_start_line = self.pages[self.page].line_count
            + self
                .lines
                .len()
                .saturating_sub(self.pages[self.page].line_count);
        let _ = block_start_line;
        let mut recorded_start = self.lines.len();
        let mut recorded_page = self.page;
        let block_kind = match self.doc.nodes()[owner_node].kind {
            NodeKind::Heading => BlockKind::Title,
            _ if is_ornament_text(&para_text) => BlockKind::Ornament,
            _ => BlockKind::Body,
        };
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
        let mut pending_starts_chapter = self.chapter_started;
        self.chapter_started = false;

        while cursor < items.len() {
            let (cor_x, cor_w) = if vertical {
                (0.0, line_capacity)
            } else {
                self.corridor(avail_x, avail_w)
            };
            let indent = if is_first_line {
                block_st.text_indent
            } else {
                0.0
            };
            let max_extent = (cor_w - indent).max(block_st.font_size.max(8.0));

            let mut end = cursor;
            let mut extent = 0.0f32;
            let mut last_break: Option<usize> = None;
            let mut forced_break = false;
            while end < items.len() {
                if items[end].mandatory_break {
                    end += 1;
                    forced_break = true;
                    break;
                }
                let adv = items[end].glyph.advance;
                if end > cursor && extent + adv > max_extent + 0.01 {
                    if items[end].no_start && last_break.is_some_and(|b| b > cursor) {
                        break;
                    }
                    if let Some(b) = last_break
                        && b > cursor
                    {
                        end = b;
                    } else if let Some(hyph_pos) =
                        self.try_hyphenate_break(&items, cursor, end, max_extent)
                    {
                        end = hyph_pos;
                    }
                    break;
                }
                extent += adv;
                end += 1;
                if end < items.len()
                    && items[end].break_ok
                    && !items[end].no_start
                    && !items[end - 1].no_end
                {
                    last_break = Some(end);
                }
            }
            if end == cursor {
                end = (cursor + 1).min(items.len());
            }

            // Compute line metrics.
            let mut max_font = block_st.font_size;
            let mut max_lh = block_st.font_size * block_st.line_height;
            let mut max_ascent = max_font * 0.8;
            for it in &items[cursor..end] {
                max_font = max_font.max(it.glyph.size);
                max_lh = max_lh.max(it.glyph.line_height);
                if let Some(ref f) = self.font
                    && let Ok(m) = f.metrics(it.glyph.font_index)
                {
                    max_ascent = max_ascent.max(m.ascent_em * it.glyph.size);
                }
            }
            // Pagination check.
            if self.cursor_block + max_lh > self.block_capacity() + 0.01
                && self.has_page_content()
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
                self.new_page();
                recorded_page = self.page;
                recorded_start = self.lines.len();
            }

            // Visual line slice: drop trailing spaces for alignment width calculation.
            let mut slice_end = end;
            while slice_end > cursor && items[slice_end - 1].is_space {
                slice_end -= 1;
            }
            let visual_slice = &items[cursor..slice_end];
            // Reorder visual items on horizontal lines using UAX #9 L2 levels.
            let mut order: Vec<usize> = (0..visual_slice.len()).collect();
            if !vertical {
                reorder_levels(&mut order, |idx| visual_slice[idx].glyph.bidi_level);
            }
            let line_advance: f32 = visual_slice.iter().map(|i| i.glyph.advance).sum();
            let slack = (max_extent - line_advance).max(0.0);
            let is_last_line = end >= items.len() && !forced_break;
            let align_shift = match block_st.text_align {
                TextAlign::Right => slack,
                TextAlign::Center => slack * 0.5,
                TextAlign::Start if block_st.direction == Direction::Rtl && !vertical => slack,
                _ => 0.0,
            };
            let justify_extra =
                if block_st.text_align == TextAlign::Justify && !is_last_line && slack > 0.0 {
                    let gaps = visual_slice.iter().filter(|i| i.is_space).count();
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
                    self.margin + indent + align_shift,
                    max_lh,
                    self.content_h,
                )
            } else {
                (
                    self.margin + cor_x + indent,
                    self.margin + self.cursor_block,
                    cor_w - indent,
                    max_lh,
                )
            };
            let mut pen = if vertical {
                self.margin + indent + align_shift
            } else {
                self.margin + cor_x + indent + align_shift
            };
            let base_y = line_y + (max_lh - max_font) * 0.5 + max_ascent;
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
                g.page = self.page;
                g.line_height = max_lh;
                if vertical {
                    g.x = line_x + max_lh * 0.5;
                    g.baseline = pen;
                    g.clip_left = self.margin;
                    g.clip_right = self.margin + self.content_h;
                } else {
                    g.x = pen;
                    g.baseline = base_y;
                    g.clip_left = line_x;
                    g.clip_right = line_x + line_w;
                }
                let extra = if it.is_space { justify_extra } else { 0.0 };
                pen += g.advance + extra;
                l_start = l_start.min(g.cluster_start);
                l_end = l_end.max(g.cluster_end);
                self.last_offset = self.last_offset.max(g.cluster_end);
                self.glyphs.push(g);
            }
            if l_start == usize::MAX {
                l_start = block_src_start;
                l_end = block_src_start;
            }
            let glyph_count = self.glyphs.len() - line_start_glyph;
            let p_rec = &mut self.pages[self.page];
            if p_rec.line_count == 0 && p_rec.box_count == 0 {
                p_rec.start = l_start;
            }
            p_rec.end = p_rec.end.max(l_end);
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
        let _ = block_start_page;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_inline_run(
        &self,
        run: &InlineRun,
        para_start: usize,
        boundaries: &[u8],
        bidi: &BidiAnalysis,
        scalar_base: usize,
        vertical: bool,
        out: &mut Vec<PlacedGlyphItem>,
    ) -> Result<()> {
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
        let mut i = 0usize;
        while i < chars.len() {
            let (local_b, ch) = chars[i];
            let face_idx = self
                .font
                .as_ref()
                .and_then(|f| {
                    f.pick_face_for_char(ch, &pref_fams, run.style.bold, run.style.italic)
                })
                .unwrap_or(0);
            let level = bidi.scalars().get(scalar_base + i).map_or(0, |s| s.level);
            let eff_level = if level == u32::MAX { 0 } else { level };
            let mut j = i + 1;
            while j < chars.len() {
                let (_, ch2) = chars[j];
                let fi2 = self
                    .font
                    .as_ref()
                    .and_then(|f| {
                        f.pick_face_for_char(ch2, &pref_fams, run.style.bold, run.style.italic)
                    })
                    .unwrap_or(0);
                let lv2 = bidi.scalars().get(scalar_base + j).map_or(0, |s| s.level);
                let eff_lv2 = if lv2 == u32::MAX { 0 } else { lv2 };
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
                let mut opts = ShapeOptions::new(run.style.font_size);
                opts.style_flags = base_flags;
                opts.direction = if is_rtl {
                    Direction::Rtl
                } else {
                    Direction::Ltr
                };
                opts.control = self.control;
                let shaped = if vertical {
                    font.shape_vertical(face_idx, slice, &opts)?
                } else {
                    font.shape(face_idx, slice, &opts)?
                };
                // Also obtain horizontal glyph IDs when vertical so we detect vert/vrt2 substitution.
                let horiz_gids: Option<Vec<u32>> =
                    if vertical && run.style.text_orientation == TextOrientation::Mixed {
                        let mut h_opts = opts.clone();
                        h_opts.direction = Direction::Ltr;
                        font.shape(face_idx, slice, &h_opts)
                            .ok()
                            .map(|v| v.into_iter().map(|g| g.glyph).collect())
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
                    let cp = if is_rtl {
                        bidi_mirror(ch_here as u32)
                    } else {
                        ch_here as u32
                    };
                    let b_idx = para_start + byte_in_run;
                    let b_flag = boundaries.get(b_idx).copied().unwrap_or(BOUNDARY_GRAPHEME);
                    let mut flags = base_flags | sg.flags;
                    if vertical {
                        let sideways = match run.style.text_orientation {
                            TextOrientation::Upright => false,
                            TextOrientation::Sideways => true,
                            TextOrientation::Mixed => {
                                let substituted = horiz_gids
                                    .as_ref()
                                    .and_then(|hg| hg.get(gi))
                                    .is_some_and(|&h_gid| h_gid != sg.glyph);
                                !substituted && !is_vertical_upright_default(ch_here)
                            }
                        };
                        if sideways {
                            flags |= GLYPH_SIDEWAYS;
                        }
                    }
                    let adv = if vertical {
                        (-sg.advance_y).max(0.0)
                    } else {
                        sg.advance_x.max(0.0)
                    } + run.style.letter_spacing;
                    out.push(PlacedGlyphItem {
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
                            offset_x: sg.offset_x,
                            offset_y: sg.offset_y,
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
        Ok(())
    }

    fn try_hyphenate_break(
        &self,
        items: &[PlacedGlyphItem],
        cursor: usize,
        limit_idx: usize,
        _max_extent: f32,
    ) -> Option<usize> {
        let hyph = self.config.hyphenator.as_ref()?;
        let lang = &items[limit_idx.min(items.len() - 1)].style_lang;
        if items[cursor].style_hyphens != HyphensMode::Auto {
            return None;
        }
        let mut word = String::new();
        let mut byte_to_item = Vec::new();
        for (idx, it) in items.iter().enumerate().skip(cursor) {
            if it.is_space {
                break;
            }
            if let Some(ch) = char::from_u32(it.glyph.codepoint) {
                byte_to_item.push((word.len(), idx));
                word.push(ch);
            }
        }
        if word.len() < 4 || word.graphemes(true).count() < 4 {
            return None;
        }
        let breaks = hyph.breaks(lang, &word, self.control).ok()?;
        let mut best = None;
        for (b_pos, item_idx) in byte_to_item {
            if item_idx > cursor && item_idx <= limit_idx && breaks.get(b_pos) == Some(&1) {
                best = Some(item_idx);
            }
        }
        best
    }
}

fn border_width(b: BorderSide) -> f32 {
    if matches!(b.style, BorderStyle::None | BorderStyle::Hidden) || b.color.trailing_zeros() >= 8 {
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

type TableCellSlot = Option<(usize, usize, usize, bool)>;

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
