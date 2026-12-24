// SPDX-License-Identifier: MIT

//! Data records mirroring `include/exr/library.h` and `include/exr/textindex.h`.

use exreader_core::anchor::Anchor;
use exreader_core::error::Format;
use exreader_core::fixed::{AnchorMatch, AnchorState, FixedAnchor};

/// Stored bookshelf entry (`exr_book`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Book {
    /// Database row ID.
    pub id: i64,
    /// Document format identifier (1..=11).
    pub format: Format,
    /// Display title.
    pub title: String,
    /// Author metadata.
    pub author: String,
    /// User tags.
    pub tags: String,
    /// Favorite flag (0 or 1).
    pub favorite: i32,
    /// Reading status (0..=2).
    pub status: i32,
    /// Whole-book UTF-8 byte offset for reflow books, or zero-based page for fixed books.
    pub position: usize,
}

/// Reflow annotation with its portable selector (`exr_note`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Note {
    /// Note row ID; zero on input creates a new note.
    pub id: i64,
    /// Owning book ID.
    pub book_id: i64,
    /// Start UTF-8 byte offset, or `usize::MAX` when the stored selector is unresolved.
    pub start: usize,
    /// Exclusive end UTF-8 byte offset, or `usize::MAX` when unresolved.
    pub end: usize,
    /// Comment text.
    pub text: String,
    /// Stored quote-and-context selector. Supply `anchor.exact = None` when updating only a comment.
    pub anchor: Anchor,
}

/// EPUB storage mode information (`exr_library_epub_info`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EpubInfo {
    /// True when the book was imported through the bounded streaming path.
    pub bounded_storage: bool,
    /// True for memory-imported EPUB books with a known whole-book extent.
    pub global_extent_known: bool,
}

/// Chapter-local EPUB location (`exr_epub_location`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EpubLocation {
    /// Zero-based chapter/part index inside the package spine.
    pub part: usize,
    /// Canonical package-relative chapter path.
    pub path: String,
    /// Chapter-local selector (a finite empty point for progress, non-empty quote for notes).
    pub selector: Anchor,
}

/// Single-part EPUB note (`exr_epub_note`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EpubNote {
    /// Note row ID; zero creates a new note.
    pub id: i64,
    /// Owning EPUB book ID.
    pub book_id: i64,
    /// Stored chapter-local location.
    pub location: EpubLocation,
    /// Comment text.
    pub text: String,
}

/// Fixed-page note (`exr_fixed_note`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedNote {
    /// Note row ID; zero creates a new note.
    pub id: i64,
    /// Owning fixed-layout book ID.
    pub book_id: i64,
    /// Zero-based page index.
    pub page: usize,
    /// Start UTF-8 byte offset inside the page snapshot.
    pub start: usize,
    /// Exclusive end UTF-8 byte offset inside the page snapshot.
    pub end: usize,
    /// Comment text.
    pub text: String,
    /// Stored page selector.
    pub anchor: FixedAnchor,
}

impl Default for FixedNote {
    fn default() -> Self {
        Self {
            id: 0,
            book_id: 0,
            page: 0,
            start: 0,
            end: 0,
            text: String::new(),
            anchor: FixedAnchor {
                start: 0,
                end: 0,
                page_id: String::new(),
                exact: String::new(),
                prefix: String::new(),
                suffix: String::new(),
            },
        }
    }
}

/// Audio resume checkpoint (`exr_audio_checkpoint`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioCheckpoint {
    /// Host-chosen track identifier.
    pub track_id: String,
    /// Playback offset in milliseconds.
    pub offset_ms: u64,
    /// Playback rate in `(0, 16]`.
    pub rate: f64,
}

/// Labeled audio bookmark (`exr_audio_bookmark`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioBookmark {
    /// Bookmark row ID; zero inserts.
    pub id: i64,
    /// Label text.
    pub label: String,
    /// Bookmark position.
    pub position: AudioCheckpoint,
}

/// Relocation outcome for one note (`exr_note_relocation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoteRelocation {
    /// Note row ID.
    pub note_id: i64,
    /// Stored start offset before relocation.
    pub previous_start: usize,
    /// Stored exclusive end offset before relocation.
    pub previous_end: usize,
    /// Anchor resolution result.
    pub anchor_match: AnchorMatch,
}

/// Whole-book reanchor report (`exr_library_relocation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRelocation {
    /// Previous stored text extent.
    pub previous_size: usize,
    /// New parsed text extent.
    pub text_size: usize,
    /// Previous stored numeric position.
    pub previous_position: usize,
    /// New numeric position.
    pub position: usize,
    /// Resolution result for the saved progress selector.
    pub progress: AnchorMatch,
    /// Per-note outcomes in ascending note ID order.
    pub notes: Vec<NoteRelocation>,
}

impl Default for LibraryRelocation {
    fn default() -> Self {
        Self {
            previous_size: 0,
            text_size: 0,
            previous_position: 0,
            position: 0,
            progress: missing_match(),
            notes: Vec::new(),
        }
    }
}

/// Convenience helper producing an unresolved match record.
pub(crate) fn missing_match() -> AnchorMatch {
    AnchorMatch {
        state: AnchorState::Missing,
        range: None,
    }
}
