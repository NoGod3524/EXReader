// SPDX-License-Identifier: MIT

//! Status codes, format identifiers, resource limits, errors, and control hooks.

use std::fmt;

/// Result alias using EXReader's structured [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Public status codes matching `exr_status` in `include/exr/base.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Status {
    /// Operation succeeded.
    Ok = 0,
    /// Invalid argument, index, range, or configuration.
    Argument = 1,
    /// Memory allocation failure.
    Memory = 2,
    /// Source callback or filesystem I/O failure.
    Io = 3,
    /// Invalid text encoding.
    Encoding = 4,
    /// Malformed format structure or unsupported syntax.
    Format = 5,
    /// Explicit resource budget or implementation ceiling exceeded.
    Limit = 6,
    /// Persistent library/database error.
    Database = 7,
    /// Font parsing or fallback error.
    Font = 8,
    /// Operation cancelled through [`Control`].
    Cancelled = 9,
    /// Missing or incorrect PDF password.
    Password = 10,
    /// Recognized feature requires an unavailable or unsupported component.
    Unsupported = 11,
    /// Requested page or document contains no semantic text layer.
    NoTextLayer = 12,
    /// Page contains text, but no visible text quad covers the queried point.
    NoTextAtPoint = 13,
    /// Host must supply an LCP passphrase.
    DrmPassphraseRequired = 14,
    /// Supplied passphrase failed LCP key check.
    DrmPassphraseIncorrect = 15,
    /// License expiry reached.
    DrmLicenseExpired = 16,
    /// Unsupported DRM scheme, profile, algorithm, or build.
    DrmUnsupported = 17,
    /// Malformed license/ciphertext or license not yet valid.
    DrmLicenseInvalid = 18,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Ok => "EXR_OK",
            Self::Argument => "EXR_ARGUMENT",
            Self::Memory => "EXR_MEMORY",
            Self::Io => "EXR_IO",
            Self::Encoding => "EXR_ENCODING",
            Self::Format => "EXR_FORMAT",
            Self::Limit => "EXR_LIMIT",
            Self::Database => "EXR_DATABASE",
            Self::Font => "EXR_FONT",
            Self::Cancelled => "EXR_CANCELLED",
            Self::Password => "EXR_PASSWORD",
            Self::Unsupported => "EXR_UNSUPPORTED",
            Self::NoTextLayer => "EXR_NO_TEXT_LAYER",
            Self::NoTextAtPoint => "EXR_NO_TEXT_AT_POINT",
            Self::DrmPassphraseRequired => "EXR_DRM_PASSPHRASE_REQUIRED",
            Self::DrmPassphraseIncorrect => "EXR_DRM_PASSPHRASE_INCORRECT",
            Self::DrmLicenseExpired => "EXR_DRM_LICENSE_EXPIRED",
            Self::DrmUnsupported => "EXR_DRM_UNSUPPORTED",
            Self::DrmLicenseInvalid => "EXR_DRM_LICENSE_INVALID",
        };
        f.write_str(name)
    }
}

/// Document format identifiers matching `exr_format` in `include/exr/base.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Format {
    /// Custom host-constructed document tree.
    Custom = 0,
    /// Plain text.
    Txt = 1,
    /// HTML document.
    Html = 2,
    /// FictionBook 2.
    Fb2 = 3,
    /// EPUB publication.
    Epub = 4,
    /// Office Open XML Word document.
    Docx = 5,
    /// Rich Text Format.
    Rtf = 6,
    /// Mobipocket / KF8 ebook.
    Mobi = 7,
    /// Portable Document Format.
    Pdf = 8,
    /// Comic book ZIP archive.
    Cbz = 9,
    /// Legacy PowerPoint 97-2003 compound document.
    Ppt = 10,
    /// PresentationML PowerPoint deck.
    Pptx = 11,
    /// Linear EPUB text preview mode.
    EpubText = 12,
}

impl Format {
    /// Human-readable short name matching CLI conventions.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Custom => "custom",
            Self::Txt => "TXT",
            Self::Html => "HTML",
            Self::Fb2 => "FB2",
            Self::Epub => "EPUB",
            Self::Docx => "DOCX",
            Self::Rtf => "RTF",
            Self::Mobi => "MOBI",
            Self::Pdf => "PDF",
            Self::Cbz => "CBZ",
            Self::Ppt => "PPT",
            Self::Pptx => "PPTX",
            Self::EpubText => "EPUB_TEXT",
        }
    }

    /// Whether this format is a fixed-layout page format.
    pub fn is_fixed(self) -> bool {
        matches!(self, Self::Pdf | Self::Cbz | Self::Ppt | Self::Pptx)
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Processing stages reported to [`Control`] progress callbacks (`exr_stage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Stage {
    /// Reading/parsing input bytes or metadata.
    Read = 1,
    /// Resolving styles.
    Style = 2,
    /// Computing layout and pagination.
    Layout = 3,
    /// Text shaping.
    Shape = 4,
    /// Rendering pixels or streaming draw commands.
    Render = 5,
    /// Exporting output artifacts.
    Export = 6,
}

/// Structured error returned by EXReader operations (`exr_error`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    /// Machine-readable status code.
    pub status: Status,
    /// Human-readable UTF-8 diagnostic message.
    pub message: String,
}

impl Error {
    /// Create a new error with the given status and message.
    pub fn new(status: Status, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    /// Convenience constructor for [`Status::Argument`].
    pub fn argument(message: impl Into<String>) -> Self {
        Self::new(Status::Argument, message)
    }

    /// Convenience constructor for [`Status::Io`].
    pub fn io(message: impl Into<String>) -> Self {
        Self::new(Status::Io, message)
    }

    /// Convenience constructor for [`Status::Encoding`].
    pub fn encoding(message: impl Into<String>) -> Self {
        Self::new(Status::Encoding, message)
    }

    /// Convenience constructor for [`Status::Format`].
    pub fn format(message: impl Into<String>) -> Self {
        Self::new(Status::Format, message)
    }

    /// Convenience constructor for [`Status::Limit`].
    pub fn limit(message: impl Into<String>) -> Self {
        Self::new(Status::Limit, message)
    }

    /// Convenience constructor for [`Status::Cancelled`].
    pub fn cancelled() -> Self {
        Self::new(Status::Cancelled, "Operation cancelled")
    }

    /// Convenience constructor for [`Status::Password`].
    pub fn password(message: impl Into<String>) -> Self {
        Self::new(Status::Password, message)
    }

    /// Convenience constructor for [`Status::Unsupported`].
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(Status::Unsupported, message)
    }

    /// Convenience constructor for [`Status::NoTextLayer`].
    pub fn no_text_layer(message: impl Into<String>) -> Self {
        Self::new(Status::NoTextLayer, message)
    }

    /// Convenience constructor for [`Status::NoTextAtPoint`].
    pub fn no_text_at_point(message: impl Into<String>) -> Self {
        Self::new(Status::NoTextAtPoint, message)
    }

    /// Format the message into a fixed 256-byte NUL-terminated buffer matching
    /// `exr_error::message`, truncating on a UTF-8 scalar boundary.
    pub fn to_abi_message(&self) -> [u8; 256] {
        let mut out = [0u8; 256];
        let bytes = self.message.as_bytes();
        let mut len = bytes.len().min(255);
        while len > 0 && len < bytes.len() && (bytes[len] & 0xc0) == 0x80 {
            len -= 1;
        }
        out[..len].copy_from_slice(&bytes[..len]);
        out
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.message.is_empty() {
            write!(f, "{}", self.status)
        } else {
            write!(f, "{}: {}", self.status, self.message)
        }
    }
}

impl std::error::Error for Error {}

/// Engine resource ceilings matching the C SDK specifications.
pub struct Limits;

impl Limits {
    /// Maximum default input file/memory size (128 MiB, `EXR_MAX_INPUT`).
    pub const MAX_INPUT: u64 = 128 * 1024 * 1024;
    /// Maximum decoded text buffer size (64 MiB, `EXR_MAX_TEXT`).
    pub const MAX_TEXT: usize = 64 * 1024 * 1024;
    /// Maximum region/item count in a fixed text snapshot (`EXR_MAX_ITEMS`).
    pub const MAX_ITEMS: usize = 4 * 1024 * 1024;
    /// Maximum document tree node count (`EXR_MAX_NODES`).
    pub const MAX_NODES: usize = 262_144;
    /// Maximum search query length (1 MiB).
    pub const MAX_QUERY: usize = 1024 * 1024;
    /// Maximum bitmap width or height in pixels.
    pub const MAX_BITMAP_DIM: u32 = 16_384;
    /// Maximum bitmap pixel buffer size (64 MiB).
    pub const MAX_BITMAP_BYTES: usize = 64 * 1024 * 1024;
    /// Maximum absolute coordinate, scale, or matrix magnitude.
    pub const MAX_COORD: f64 = 1e7;
    /// Maximum number of pages in a fixed document.
    pub const MAX_PAGES: usize = 10_000;
    /// Maximum total bytes in a fixed text snapshot.
    pub const MAX_FIXED_TEXT_SNAPSHOT_BYTES: usize = 128 * 1024 * 1024;
    /// Maximum number of metadata entries.
    pub const MAX_METADATA_ENTRIES: usize = 4_096;
    /// Maximum single metadata string length in bytes.
    pub const MAX_METADATA_VALUE_BYTES: usize = 65_536;
    /// Maximum total metadata snapshot bytes (8 MiB).
    pub const MAX_METADATA_BYTES: usize = 8 * 1024 * 1024;
    /// Maximum annotations per page.
    pub const MAX_ANNOTATIONS: usize = 4_096;
    /// Maximum annotation snapshot bytes per page (8 MiB).
    pub const MAX_ANNOTATION_BYTES: usize = 8 * 1024 * 1024;
    /// Maximum flattened navigation items (outlines + structure).
    pub const MAX_NAVIGATION_ITEMS: usize = 4_096;
    /// Maximum navigation tree depth.
    pub const MAX_NAVIGATION_DEPTH: usize = 64;
    /// Maximum navigation resolution steps.
    pub const MAX_NAVIGATION_STEPS: usize = 262_144;
    /// Maximum structure MCID references.
    pub const MAX_MCID_REFS: usize = 65_536;
    /// Maximum words processed by reading-order layout.
    pub const MAX_READING_ORDER_WORDS: usize = 262_144;
    /// Default layer/group memory budget (64 MiB).
    pub const DEFAULT_LAYER_BUDGET: usize = 64 * 1024 * 1024;
    /// Default per-page raster work unit ceiling.
    pub const DEFAULT_WORK_BUDGET: usize = 268_435_456;
    /// Maximum anchor quote byte length (64 KiB).
    pub const ANCHOR_QUOTE_LIMIT: usize = 65_536;
    /// Maximum anchor context byte length per side.
    pub const ANCHOR_CONTEXT_BYTES: usize = 128;
    /// Maximum anchor context Unicode scalar count per side.
    pub const ANCHOR_CONTEXT_SCALARS: usize = 32;
    /// Default PDF password byte ceiling.
    pub const MAX_PASSWORD_BYTES: usize = 1_024;
    /// Maximum XMP packet size (1 MiB).
    pub const MAX_XMP_BYTES: usize = 1024 * 1024;
    /// Maximum page ID or label length.
    pub const MAX_PAGE_STRING_BYTES: usize = 65_536;
    /// Maximum fixed page directory string bytes (8 MiB).
    pub const MAX_DIRECTORY_STRING_BYTES: usize = 8 * 1024 * 1024;
    /// Default chunk size for cached random-access byte sources (64 KiB).
    pub const DEFAULT_SOURCE_CHUNK_SIZE: usize = 64 * 1024;
    /// Default cache budget for cached random-access byte sources (4 MiB).
    pub const DEFAULT_SOURCE_CACHE_BUDGET: usize = 4 * 1024 * 1024;
}

/// Synchronous cancellation and progress callbacks (`exr_control`).
#[derive(Default)]
pub struct Control<'a> {
    /// Returns `true` when the caller wants to abort the current operation.
    pub cancelled: Option<&'a dyn Fn() -> bool>,
    /// Receives progress updates (`stage`, `completed`, `total`; `total == 0` means unknown).
    pub progress: Option<&'a dyn Fn(Stage, u64, u64)>,
}

impl<'a> Control<'a> {
    /// Create a control handle with only a cancellation callback.
    pub fn with_cancel(cancelled: &'a dyn Fn() -> bool) -> Self {
        Self {
            cancelled: Some(cancelled),
            progress: None,
        }
    }

    /// Check whether cancellation has been requested.
    pub fn check_cancelled(&self) -> Result<()> {
        if let Some(cb) = self.cancelled
            && cb()
        {
            return Err(Error::cancelled());
        }
        Ok(())
    }

    /// Poll cancellation, invoke progress callback if present, then re-check cancellation.
    pub fn poll(&self, stage: Stage, completed: u64, total: u64) -> Result<()> {
        self.check_cancelled()?;
        if let Some(progress) = self.progress {
            progress(stage, completed, total);
        }
        self.check_cancelled()
    }
}

/// Check optional cancellation callback.
pub fn check_cancelled(control: Option<&Control<'_>>) -> Result<()> {
    if let Some(ctrl) = control {
        ctrl.check_cancelled()?;
    }
    Ok(())
}

/// Poll optional cancellation and progress callbacks.
pub fn poll_control(
    control: Option<&Control<'_>>,
    stage: Stage,
    completed: u64,
    total: u64,
) -> Result<()> {
    if let Some(ctrl) = control {
        ctrl.poll(stage, completed, total)?;
    }
    Ok(())
}
