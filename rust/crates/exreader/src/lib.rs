// SPDX-License-Identifier: MIT

//! Unified safe Rust SDK for the EXReader document engine.
//!
//! # Crate layout
//!
//! - [`exreader_core`]: core error/status/limit types, byte sources, UTF decoding,
//!   exact KMP and Unicode-mapped search, structured reflow document model,
//!   anchors, W3C Web Annotation JSON, EPUB CFI 1.1, viewport math, bitmap/PNG/BMP,
//!   and format-independent fixed-page traits.
//! - [`exreader_pdf`] (feature `pdf`, enabled by default): pure-Rust PDF reader,
//!   full-page and tile renderer, positioned text extraction, hit testing,
//!   metadata/XMP, outlines, tagged structure, page labels, and link annotations.
//! - [`exreader_formats`] (feature `formats`, enabled by default): pure-Rust reflow
//!   decoders (`TXT`, `UTF-16`, `HTML`/`XHTML`, `FB2`/`FBZ`, `EPUB` 2/3, `DOCX`,
//!   `RTF`, `MOBI`/`KF8`), media/SMIL overlays, strict EPUB validator, and exporters.
//! - [`exreader_reflow`] (feature `reflow`, enabled by default): graphics canvas,
//!   image codecs, BiDi/shaping/hyphenation, font manager, CSS cascade, reflow
//!   pagination, bounded chapter sessions, swash rasterization, themes, and
//!   incremental editing reflow.

pub use exreader_core as core;
pub use exreader_core::anchor::{Anchor, TextAnnotation};
pub use exreader_core::bitmap::{Bitmap, PixelFormat};
pub use exreader_core::cfi::{Cfi, CfiDiagnostic, CfiErrorCode, CfiPoint, CfiRange};
pub use exreader_core::document::{
    Attribute, Chapter, ChapterInput, DocNavigation, DocNode, Document, DocumentInput,
    DocumentNodes, HeadingEntry, LinkInfo, LinkState, Location, MEDIA_AUTOPLAY, MEDIA_BACKGROUND,
    MEDIA_CONTROLS, MEDIA_COVER, MEDIA_DURATION_ESTIMATED, MEDIA_HIDDEN, MEDIA_LOOP, MEDIA_MUTED,
    MediaItem, MediaKind, MediaOverlay, MediaState, NodeInput, NodeKind, OverlayClip,
    PaginationBlock, PaginationInput, PaginationSpan, Rendition, Resource, ResourceInput,
    ResourceLoader, SpreadSide, Target, TextBlock, TocEntry, TocSource, parse_viewport,
};
pub use exreader_core::error::{Control, Error, Format, Limits, Result, Stage, Status};
pub use exreader_core::fixed::{
    AnchorMatch, AnchorState, FixedAnchor, FixedDocument, FixedPage, FixedText, LINK_PAGE,
    LINK_URI, LinearizedInfo, McidRange, McidRef, NavigationItem, PageAnnotation, READING_BIDI,
    READING_RTL, READING_VERTICAL, READING_Y_DOWN, REGION_INVISIBLE, REGION_VERTICAL, ReadingItem,
    RenderOptions, SearchMatch, TextRegion, TileRect,
};
pub use exreader_core::source::{ByteSource, CachedByteSource, FileSource, MemorySource};
pub use exreader_core::text::{Direction, MetadataEntry, SearchOptions};
pub use exreader_core::version::{ABI_VERSION, CORE_VERSION, PDF_VERSION, SDK_VERSION};
pub use exreader_core::viewport::{PageGeometry, Viewport};

#[cfg(feature = "fixed")]
pub use exreader_fixed as fixed;
#[cfg(feature = "fixed")]
pub use exreader_fixed::{
    CbzDocument, FixedDocumentKind, FixedFormat, PptDocument, PptxDocument, detect_fixed_format,
    open_fixed_memory, open_fixed_path,
};

#[cfg(feature = "pdf")]
pub use exreader_pdf as pdf;
#[cfg(feature = "pdf")]
pub use exreader_pdf::{
    OcgItem, PDF_FORM_ACTIONS, PDF_FORM_DIRECT, PDF_FORM_UNSUPPORTED, PDF_FORM_XFA,
    PDF_XFA_APPROXIMATE, PDF_XFA_HIDDEN, PDF_XFA_MULTILINE, PDF_XFA_READ_ONLY, PDF_XFA_REQUIRED,
    PDF_XFA_WIDGET, PdfAnnotationWriteOptions, PdfChainState, PdfFieldKind, PdfFieldOption,
    PdfFieldWidget, PdfFormChange, PdfFormField, PdfFormFont, PdfFormOptions, PdfFormWriteOptions,
    PdfMetadataChange, PdfRevocationState, PdfSignatureCheck, PdfSignatureInfo, PdfSignatureReport,
    PdfSignatureState, PdfTrustOptions, PdfXfaCalculation, PdfXfaField, PdfXfaKind,
    annotation_remove, annotation_write, metadata_write, read_forms, read_ocgs, read_signatures,
    read_xfa, verify_signature, verify_signature_with_policy, write_forms, write_forms_calculated,
    write_forms_extended, write_xfa, write_xfa_calculated, xfa_layout_read,
};
#[cfg(feature = "pdf")]
pub use exreader_pdf::{
    PERMIT_ACCESSIBILITY, PERMIT_ANNOTATE, PERMIT_ASSEMBLE, PERMIT_COPY, PERMIT_FILL_FORMS,
    PERMIT_MODIFY, PERMIT_PRINT, PERMIT_PRINT_HIGH_QUALITY, PdfDocument, PdfOpenOptions,
    PdfSecurityInfo, inspect_linearized, parse_xmp,
};

#[cfg(feature = "formats")]
pub use exreader_formats as formats;
#[cfg(feature = "formats")]
pub use exreader_formats::chapter::{
    ByteSourceChapterSource, ChapterIndex, ChapterSource, ChapterTextReader, ChapterWindow,
    SliceChapterSource, TextWindowStats,
};
#[cfg(feature = "formats")]
pub use exreader_formats::{
    EpubCover, LcpContext, detect_format, docx_edit, epub_metadata_write, export_document,
    export_epub, export_html_bundle, open as open_document, open_lcp,
    open_memory as open_document_memory,
    open_memory_with_passphrase as open_document_memory_with_passphrase,
    open_with_passphrase as open_document_with_passphrase, parse_epub_source,
    parse_epub_source_with_passphrase, parse_epub_with_passphrase, read_xmp, scan_txt_source,
    txt_anchor_create_source, txt_anchor_resolve_source, validate_epub, validate_epub_memory,
    write_durable_file,
};
#[cfg(feature = "formats")]
pub use exreader_formats::{EpubIndex, kf8::Kf8Index};

#[cfg(feature = "reflow")]
pub use exreader_reflow as reflow;
#[cfg(feature = "reflow")]
pub use exreader_reflow::{
    BidiAnalysis, BidiScalar, BlendMode, BlockKind, BorderCollapse, BorderSide, BorderStyle,
    BoxKind, Canvas, CanvasConfig, ChapterOptions, ChapterStats, ClearSide, CombineUpright,
    ComputedStyle, CssDisplay, CssLength, DrawStyle, EditBlock, EditDirtyRange, EditDoc, EditId,
    EditPager, EditReflowStats, EditViewAnchor, FaceMetrics, FillRule, FixedViewport, FloatSide,
    FontAxis, FontCacheStats, FontCacheStatus, FontChainLink, FontColorInfo, FontColorKind,
    FontColorLayer, FontCoordinate, FontFaceInfo, FontFaceRule, FontInput, FontLocation,
    FontLocationKind, FontManager, FontManagerOptions, FontManagerSummary, FontPickResult, FontSet,
    FontSkip, FontSkipReason, FontStep, Footnote, FootnoteReference, Glyph, GlyphImage,
    HyphenBreak, HyphenCasePolicy, HyphenPatternInput, Hyphenator, HyphensMode, ImageDecodeFn,
    ImageLayer, Layout, LayoutBlock, LayoutBox, LayoutConfig, LayoutOptions, Line, LineCap,
    LineJoin, LocateReport, Pager, PagerCacheStats, PagerStats, PaintCmd, PaintKind, Part,
    PartLoadFn, PartRendition, PathPoint, PathSegment, PathStroke, PathVerb, PositionMode,
    PositionedInput, PositionedPage, Publication, RangeUnit, ReaderStyle, SearchResult, Session,
    ShapeFeature, ShapeOptions, ShapedGlyph, Spread, StyleSheet, TableLayout, TextAlign,
    TextOrientation, TextPosition, Theme, TocPageOptions, VerticalAlign, ViewportSource,
    WritingMode, bidi_mirror, composite_pixel, decode_image, decode_image_page, glyph_matrix,
    image_page_count, image_page_dimensions, image_page_sizes, publication_warmup,
    reader_style_config, render_page, render_page_background, render_page_color, render_page_ex,
    render_page_with_selection, render_page_with_theme, text_analyze, toc_pages_create,
    toc_pages_entries, toc_pages_entry_at, toc_pages_entry_for_offset, toc_pages_label,
    validate_config,
};
#[cfg(feature = "reflow")]
pub use exreader_reflow::{
    SSML_HINT_IMAGES, SSML_HINT_NOTES, SSML_HINT_TABLES, SsmlChunk, SsmlPosition, SsmlSentence,
    document_ssml,
};

#[cfg(feature = "library")]
pub use exreader_library as library;
#[cfg(feature = "library")]
pub use exreader_library::{
    AudioBookmark, AudioCheckpoint, Book, EpubInfo, EpubLocation, EpubNote, FixedNote, Library,
    LibraryRelocation, Note, NoteRelocation, StoredFixed, StoredSource, TextHit, TextIndex,
    TextQuery,
};

#[cfg(feature = "audio")]
pub use exreader_audio as audio;
#[cfg(feature = "audio")]
pub use exreader_audio::{
    AUDIO_VERSION, AacInfo, AacReader, Audio, AudioBackend, AudioChapter, AudioCommand,
    AudioCommandKind, AudioInput, AudioOutput, AudioOutputBackend, AudioPlayback, AudioPlayer,
    AudioPosition, AudioSync, AudioTrack, FlacInfo, FlacReader, M4bCover, M4bInfo, M4bInspection,
    M4bReader, MAX_AUDIO_CHAPTERS, MAX_AUDIO_READ_FRAMES, MAX_AUDIO_STRING_BUDGET,
    MAX_AUDIO_STRING_BYTES, MAX_AUDIO_SYNCS, MAX_AUDIO_TABLE_BYTES, MAX_AUDIO_TRACKS, MemoryOutput,
    MemoryOutputState, Mp3Info, Mp3Reader, OutputWriteError, PcmInfo, PcmProvider, PcmReader,
    SilentOutput, Stretch, StretchState, UNKNOWN_FRAMES, WaveInfo, WaveReader, aac_available,
    audio_output_backend, f32_to_pcm16, m4b_available, mp3_available,
};

#[cfg(feature = "dictionary")]
pub use exreader_dictionary as dictionary;
#[cfg(feature = "dictionary")]
pub use exreader_dictionary::{
    Dictionary, DictionaryInfo, DictionaryIo, DictionaryMatch, DictionaryResult,
};

#[cfg(feature = "opds")]
pub use exreader_opds as opds;
#[cfg(feature = "opds")]
pub use exreader_opds::{
    OpdsEntry, OpdsFeed, expand_search_url, parse_opds, parse_opensearch, resolve_url,
};
