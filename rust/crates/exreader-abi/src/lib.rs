// SPDX-License-Identifier: MIT
//! Native C entry points. Public layout and callback declarations come from the
//! published headers. The implementation uses Rust SDK types behind opaque handles.
//!
//! # Safety
//! Callers must supply live, suitably aligned pointers of the indicated types,
//! valid lengths, NUL-terminated C strings and non-overlapping writable outputs.
//! Handle operations are serialized. Callbacks are synchronous and must not
//! unwind, destroy or reenter an active handle. Only release owned results with
//! the corresponding SDK function. See the published headers for view lifetimes.

mod audio;
mod audio_decode;
mod audio_output;
mod base;
mod catalog;
mod contracts;
mod document;
mod draw;
mod edit;
mod fixed;
mod fixed_text;
mod fonts;
mod formats;
mod hyphen;
mod layout;
mod layout_book;
mod layout_session;
mod library;
mod native;
mod pager;
mod pdf;
mod pdf_draw;
mod pdf_edit;
pub mod raw;
mod reflow;
mod render;
mod selectors;
mod support;
mod textindex;

pub use audio::*;
pub use audio_decode::*;
pub use audio_output::*;
pub use base::*;
pub use catalog::*;
pub use document::*;
pub use draw::*;
pub use edit::*;
pub use fixed::*;
pub use fixed_text::*;
pub use fonts::*;
pub use formats::*;
pub use hyphen::*;
pub use layout::*;
pub use layout_book::*;
pub use layout_session::*;
pub use library::*;
pub use native::*;
pub use pager::*;
pub use pdf::*;
pub use pdf_edit::*;
pub use reflow::*;
pub use render::*;
pub use selectors::*;
pub use textindex::*;
