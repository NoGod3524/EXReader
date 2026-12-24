// SPDX-License-Identifier: MIT

//! Unified safe Rust SDK for the EXReader document engine.
//!
//! # Crate layout
//!
//! - [`exreader_core`]: core error/status/limit types, byte sources, UTF decoding,
//!   exact KMP and Unicode-mapped search, anchors, viewport math, bitmap/PNG/BMP,
//!   and format-independent fixed-page traits.
//! - [`exreader_pdf`] (feature `pdf`, enabled by default): pure-Rust PDF reader,
//!   full-page and tile renderer, positioned text extraction, hit testing,
//!   metadata/XMP, outlines, tagged structure, page labels, and link annotations.
//!
//! Planned workspace siblings (`reflow`, `library`, `audio`, `pdf-edit`, `abi`,
//! and `wasm`) will layer on top of `exreader_core` without inverting dependencies.

pub use exreader_core as core;
pub use exreader_core::bitmap::{Bitmap, PixelFormat};
pub use exreader_core::error::{Control, Error, Format, Limits, Result, Stage, Status};
pub use exreader_core::fixed::{
    AnchorMatch, AnchorState, FixedAnchor, FixedDocument, FixedPage, FixedText, LINK_PAGE,
    LINK_URI, LinearizedInfo, McidRange, McidRef, NavigationItem, PageAnnotation, READING_BIDI,
    READING_RTL, READING_VERTICAL, READING_Y_DOWN, REGION_INVISIBLE, REGION_VERTICAL, ReadingItem,
    RenderOptions, SearchMatch, TextRegion, TileRect,
};
pub use exreader_core::source::{ByteSource, CachedByteSource, FileSource, MemorySource};
pub use exreader_core::text::{MetadataEntry, SearchOptions};
pub use exreader_core::version::{ABI_VERSION, CORE_VERSION, PDF_VERSION, SDK_VERSION};
pub use exreader_core::viewport::{PageGeometry, Viewport};

#[cfg(feature = "pdf")]
pub use exreader_pdf as pdf;
#[cfg(feature = "pdf")]
pub use exreader_pdf::{
    PERMIT_ACCESSIBILITY, PERMIT_ANNOTATE, PERMIT_ASSEMBLE, PERMIT_COPY, PERMIT_FILL_FORMS,
    PERMIT_MODIFY, PERMIT_PRINT, PERMIT_PRINT_HIGH_QUALITY, PdfDocument, PdfOpenOptions,
    PdfSecurityInfo, inspect_linearized, parse_xmp,
};
