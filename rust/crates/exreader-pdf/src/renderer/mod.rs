// SPDX-License-Identifier: MIT

//! Pure-Rust PDF graphics interpreter, color/function engine, shading evaluator,
//! strict CCITT decoder, and ISO 32000 transparency compositing surface.

mod bands;
pub(crate) mod ccitt;
pub(crate) mod color;
pub(crate) mod function;
pub(crate) mod image;
pub(crate) mod inline;
pub(crate) mod interpreter;
pub(crate) mod profile;
pub(crate) mod raster;
pub(crate) mod shading;
pub mod surface;

pub use surface::{
    ALPHA_CONSTANT_SHAPE, ALPHA_IMAGE_SHAPE, DRAW_FILL, DRAW_STROKE, GROUP_CMYK, GROUP_GRAY,
    GROUP_ISOLATED, GROUP_KNOCKOUT, GROUP_RGB, MASK_ALPHA, MASK_GRAY, PdfBlendMode, PdfCanvas,
    PdfCanvasConfig, PdfDevice, PdfDrawState, PdfFillRule, PdfImageLayer, PdfLineCap, PdfLineJoin,
    PdfPaintSample, PdfPaintSource, PdfPathStroke, PdfPathStyle,
};
