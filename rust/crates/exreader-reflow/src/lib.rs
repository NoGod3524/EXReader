// SPDX-License-Identifier: MIT

//! Pure-Rust EXReader reflow display stack covering:
//! - [`graphics`] (`include/exr/graphics.h`)
//! - [`text`] (`include/exr/text.h`)
//! - [`font_manager`] (`include/exr/font_manager.h`)
//! - [`css`] (CSS cascade, inheritance, `@font-face` discovery)
//! - [`layout`] (`include/exr/layout.h`)
//! - [`pager`] (publications, spreads, bounded pagers, LRU sessions, synthetic TOC pages)
//! - [`render`] (`include/exr/render.h` + reader themes)
//! - [`reflow`] (`include/exr/reflow.h`)
//! - [`ssml`] (W3C SSML 1.0 chunk generation from `include/exr/layout.h`)

pub mod css;
pub mod font_manager;
pub mod graphics;
pub mod layout;
pub mod pager;
pub mod reflow;
pub mod render;
pub mod ssml;
pub mod text;

pub use css::{
    BorderCollapse, BorderSide, BorderStyle, ClearSide, CombineUpright, ComputedStyle, CssDisplay,
    CssLength, FloatSide, FontFaceRule, HyphensMode, PositionMode, StyleSheet, TableLayout,
    TextAlign, VerticalAlign, parse_color,
};
pub use font_manager::{
    FONT_CHAIN_MAX, FONT_LOCATION_OPTIONAL, FONT_MANAGER_PLATFORM_DIRECTORIES, FONT_SCRIPT_CJK,
    FONT_SCRIPT_LATIN, FONT_SCRIPT_OTHER, FONT_STYLE_BOLD, FONT_STYLE_BOLD_ITALIC,
    FONT_STYLE_ITALIC, FONT_STYLE_REGULAR, FontCacheStatus, FontChainLink, FontFaceInfo,
    FontLocation, FontLocationKind, FontManager, FontManagerOptions, FontManagerSummary,
    FontPickResult, FontSkip, FontSkipReason, FontStep,
};
pub use graphics::{
    ALPHA_CONSTANT_SHAPE, ALPHA_IMAGE_SHAPE, BlendMode, Canvas, CanvasConfig, DRAW_FILL,
    DRAW_STROKE, DrawSink, DrawSinkEx, DrawState, DrawStyle, FillRule, GROUP_CMYK, GROUP_ISOLATED,
    GROUP_KNOCKOUT, GROUP_RGB, ImageLayer, LineCap, LineJoin, MASK_ALPHA, MASK_GRAY, MAX_IMAGE_DIM,
    MAX_IMAGE_PAGES, MAX_IMAGE_PIXELS, PaintSample, PaintSource, PathPoint, PathSegment,
    PathStroke, PathVerb, composite_pixel, decode_image, decode_image_page, image_page_count,
    image_page_dimensions, image_page_sizes, sample_rgba_bilinear,
};
pub use layout::{
    BOX_BORDER, BOX_DASHED, BOX_DOTTED, BOX_DOUBLE, BOX_IMAGE_PLACEHOLDER, BlockKind, BoxKind,
    FixedViewport, ImageDecodeFn, Layout, LayoutBlock, LayoutBox, LayoutConfig, LayoutOptions,
    Line, Page, PageKind, PageStructure, PaintCmd, PaintKind, PositionedInput, PositionedPage,
    ReaderStyle, TextPosition, ViewportSource, reader_style_config, validate_config,
};
pub use pager::{
    ChapterOptions, ChapterStats, ContentAnchor, ContentEndpoint, Footnote, FootnoteReference,
    INDEX_IGNORE_DIACRITICS, IndexCursor, IndexStats, LocateReport, Pager, PagerCacheStats,
    PagerStats, Part, PartLoadFn, PartRendition, Publication, RangeUnit, SEARCH_CASE_SENSITIVE,
    SEARCH_WHOLE_WORD, SPREAD_SINGLE, SearchResult, Session, Spread, TextRange, TextRangeMatch,
    TocPageOptions, toc_pages_create, toc_pages_entries, toc_pages_entry_at,
    toc_pages_entry_for_offset, toc_pages_label,
};
pub use reflow::{
    EditBlock, EditDirtyRange, EditDoc, EditId, EditPager, EditReflowStats, EditSource,
    EditViewAnchor, EditWork,
};
pub use render::{
    Theme, publication_warmup, render_page, render_page_background, render_page_color,
    render_page_ex, render_page_with_selection, render_page_with_theme,
};
pub use ssml::{
    SSML_HINT_IMAGES, SSML_HINT_NOTES, SSML_HINT_TABLES, SsmlChunk, SsmlPosition, SsmlSentence,
    document_ssml,
};
pub use text::{
    BOUNDARY_GLUE, BOUNDARY_GRAPHEME, BOUNDARY_LINE, BOUNDARY_MANDATORY, BidiAnalysis, BidiScalar,
    FONT_AXIS_HIDDEN, FaceMetrics, FontAxis, FontCacheStats, FontColorInfo, FontColorKind,
    FontColorLayer, FontCoordinate, FontInput, FontSet, GLYPH_BOLD, GLYPH_COMBINED,
    GLYPH_GENERATED, GLYPH_HIDDEN, GLYPH_IMAGE_OUTLINE_OVERLAY, GLYPH_ITALIC, GLYPH_MISSING,
    GLYPH_SHAPED, GLYPH_SIDEWAYS, GLYPH_STRIKE, GLYPH_UNDERLINE, GLYPH_VERTICAL, Glyph, GlyphImage,
    HyphenBreak, HyphenCasePolicy, HyphenDiscretionaryFn, HyphenPatternInput, HyphenProviderFn,
    Hyphenator, MAX_FONT_AXES, MAX_FONT_BYTES, MAX_FONT_COORDS, MAX_FONT_FACES,
    MAX_MANAGED_FONT_BYTES, ShapeFeature, ShapeOptions, ShapedGlyph, TextOrientation, WritingMode,
    bidi_mirror, glyph_matrix, hyphenation_memory_size, is_kinsoku_no_end, is_kinsoku_no_start,
    is_vertical_upright_default, ot_tag, ot_tag_bytes, text_analyze,
};
