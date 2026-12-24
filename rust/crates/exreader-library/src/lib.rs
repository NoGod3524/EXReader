// SPDX-License-Identifier: MIT

//! Native EXReader SQLite bookshelf and FTS5 full-text index.
//!
//! The crate implements the `exr_library_*` surface from `include/exr/library.h`
//! and the `exr_text_index_*` surface from `include/exr/textindex.h` as safe Rust
//! APIs backed by bundled SQLite (including FTS5). It never calls the C engine.

#![forbid(unsafe_code)]

mod error;
pub mod library;
mod schema;
pub mod textindex;
pub mod types;

pub use library::{Library, StoredFixed, StoredSource};
pub use textindex::{TextHit, TextIndex, TextQuery};
pub use types::{
    AudioBookmark, AudioCheckpoint, Book, EpubInfo, EpubLocation, EpubNote, FixedNote,
    LibraryRelocation, Note, NoteRelocation,
};
