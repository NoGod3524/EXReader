// SPDX-License-Identifier: MIT

//! Core data types, resource limits, byte sources, UTF decoding, search,
//! anchors, viewport transforms, bitmaps/PNG/BMP, and fixed-page abstractions.

pub mod anchor;
pub mod bitmap;
pub mod cfi;
pub mod document;
pub mod error;
pub mod fixed;
#[cfg(feature = "icc")]
pub mod icc;
#[cfg(feature = "icc-data")]
pub mod icc_profile;
#[doc(hidden)]
pub mod scanlines;
pub mod source;
pub mod stroke;
pub mod text;
pub mod version;
pub mod viewport;
