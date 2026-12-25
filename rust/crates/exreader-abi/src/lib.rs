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
mod native;
mod pdf;
mod pdf_draw;
mod pdf_edit;
pub mod raw;
mod selectors;
mod support;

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
pub use native::*;
pub use pdf::*;
pub use pdf_edit::*;
pub use selectors::*;
