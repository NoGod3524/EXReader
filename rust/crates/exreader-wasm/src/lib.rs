// SPDX-License-Identifier: MIT
//! Safe bindings for EXReader's Rust PDF engine. Each handle owns an immutable
//! document and its rendering state. The JS facade commits a new handle only
//! after opening or editing has succeeded.

mod snapshots;
mod source;

use exreader_core::{
    error::{Error, Result as EngineResult},
    fixed::{FixedDocument, RenderOptions, TileRect},
};
use exreader_pdf::{
    PdfDocument, PdfFormChange, PdfFormFont, PdfFormWriteOptions, PdfOpenOptions,
    PdfSourceDocument, PdfSourceOptions, PdfTrustOptions,
};
use source::Ranges;
use std::sync::Arc;
use wasm_bindgen::prelude::*;

type JsResult<T> = Result<T, JsError>;

/// Return the SDK release embedded in this module.
#[wasm_bindgen]
pub fn version() -> String {
    exreader_core::version::SDK_VERSION.to_owned()
}

/// Check the initial dictionary and require a matching logical size.
#[wasm_bindgen]
pub fn linearized(bytes: &[u8], length: u32) -> bool {
    exreader_pdf::inspect_linearized(bytes)
        .is_ok_and(|info| info.linearized && info.file_length == u64::from(length))
}

enum Document {
    Memory(Box<PdfDocument>),
    Stream(Box<PdfSourceDocument<'static>>),
}

impl Document {
    fn fixed(&self) -> &dyn FixedDocument {
        match self {
            Self::Memory(doc) => &**doc,
            Self::Stream(doc) => &**doc,
        }
    }
}

/// Fonts are validated once, before any operation touches the current document.
#[derive(Default)]
#[wasm_bindgen]
pub struct FontChain {
    fonts: Vec<PdfFormFont>,
    settings: PdfOpenOptions,
}
#[wasm_bindgen]
impl FontChain {
    /// Start with standard PDF fonts and no additional fallback.
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a Unicode OpenType face to the ordered list.
    pub fn add(&mut self, bytes: Vec<u8>, index: u32) -> JsResult<()> {
        if index > 65535 {
            return Err(JsError::new("Invalid font collection face index"));
        }
        let mut fonts = self.fonts.clone();
        fonts.push(PdfFormFont::from_bytes(bytes, index));
        self.settings = PdfOpenOptions::default().with_fallback_fonts(&fonts)?;
        self.fonts = fonts;
        Ok(())
    }

    /// Create an independent session with no open document.
    pub fn session(&self) -> Session {
        Session {
            settings: self.settings.clone(),
            fonts: self.fonts.clone(),
            document: None,
            ranges: None,
            dimensions: [0; 2],
        }
    }
}

/// A single PDF session. No borrowed wasm pointers escape these methods.
#[wasm_bindgen]
pub struct Session {
    settings: PdfOpenOptions,
    fonts: Vec<PdfFormFont>,
    document: Option<Document>,
    ranges: Option<Arc<Ranges>>,
    dimensions: [u32; 2],
}

fn changes(json: &str) -> EngineResult<Vec<PdfFormChange>> {
    let pairs: Vec<(String, Vec<String>)> =
        serde_json::from_str(json).map_err(|_| Error::argument("Invalid PDF field changes"))?;
    if pairs.is_empty() || pairs.len() > 4096 {
        return Err(Error::argument("Invalid PDF field count"));
    }
    Ok(pairs
        .into_iter()
        .map(|(name, values)| PdfFormChange { name, values })
        .collect())
}
impl Session {
    fn document(&self) -> EngineResult<&Document> {
        self.document
            .as_ref()
            .ok_or_else(|| Error::argument("No open PDF"))
    }
    fn source(&self) -> EngineResult<&Arc<Ranges>> {
        self.ranges
            .as_ref()
            .ok_or_else(|| Error::argument("No open HTTP source"))
    }
    fn settings(&self, password: &str) -> PdfOpenOptions {
        PdfOpenOptions {
            password: (!password.is_empty()).then(|| password.to_owned()),
            ..self.settings.clone()
        }
    }
    fn commit(&mut self, doc: Document) -> u32 {
        let count = doc.fixed().page_count() as u32;
        self.document = Some(doc);
        count
    }
}
#[wasm_bindgen]
impl Session {
    /// Open a contiguous byte buffer, consuming the binding's private copy.
    pub fn open(&mut self, bytes: Vec<u8>, password: &str) -> JsResult<u32> {
        let document = PdfDocument::open_bytes_with_title(
            bytes,
            String::new(),
            &self.settings(password),
            None,
        )?;
        self.ranges = None;
        Ok(self.commit(Document::Memory(Box::new(document))))
    }

    /// Prepare an initially empty, sparse HTTP source.
    pub fn source_init(&mut self, length: u32, chunk: u32) -> JsResult<()> {
        self.ranges = Some(Arc::new(Ranges::new(length as usize, chunk as usize)?));
        Ok(())
    }

    /// Supply an aligned range fetched by the asynchronous host.
    pub fn supply(&self, start: u32, bytes: Vec<u8>) -> JsResult<()> {
        self.source()?.supply(start as usize, bytes)?;
        Ok(())
    }

    /// Take the next missing range offset. Negative means no I/O is needed.
    pub fn pending(&self) -> i32 {
        self.ranges
            .as_ref()
            .and_then(|r| r.missing())
            .and_then(|offset| i32::try_from(offset).ok())
            .unwrap_or(-1)
    }

    /// Try to finish opening the sparse source.
    pub fn source_open(&mut self, password: &str) -> JsResult<u32> {
        let source = self.source()?;
        let config = PdfSourceOptions {
            chunk_size: source.chunk(),
            ..Default::default()
        };
        let doc = PdfSourceDocument::open(
            source.clone(),
            String::new(),
            &self.settings(password),
            config,
            None,
        )?;
        Ok(self.commit(Document::Stream(Box::new(doc))))
    }

    /// Full page or native viewport tile. Both variants use straight RGBA.
    pub fn raster(&mut self, page: u32, width: u32, tile: &str) -> JsResult<Vec<u8>> {
        let page = page as usize;
        let doc = self.document()?.fixed();
        let options = RenderOptions {
            channels: 4,
            ..RenderOptions::default()
        };
        let bitmap = if tile.is_empty() {
            if !(1..=4096).contains(&width) {
                return Err(JsError::new("Invalid PDF width"));
            }
            let geometry = doc.page_at(page)?.geometry;
            let scale = f64::from(width) / geometry.rotated_width();
            if (scale * geometry.rotated_height()).ceil() > 16384. {
                return Err(JsError::new("Page exceeds the SDK bitmap height limit"));
            }
            doc.render(page, scale, &options, None)?
        } else {
            let (x, y, width, height, scale): (u32, u32, u32, u32, f64) =
                serde_json::from_str(tile)?;
            if width > 4096 || height > 4096 {
                return Err(JsError::new("Tile exceeds 4096 pixels per edge"));
            }
            doc.render_tile(
                page,
                scale,
                TileRect {
                    x,
                    y,
                    width,
                    height,
                },
                &options,
                None,
            )?
        };
        bitmap.validate()?;
        if bitmap.channels != 4 || bitmap.stride != 4 * bitmap.width {
            return Err(JsError::new("Unexpected SDK bitmap format"));
        }
        self.dimensions = [bitmap.width, bitmap.height];
        Ok(bitmap.pixels)
    }

    /// Width of the last successfully rendered bitmap.
    pub fn width(&self) -> u32 {
        self.dimensions[0]
    }
    /// Height of the last successfully rendered bitmap.
    pub fn height(&self) -> u32 {
        self.dimensions[1]
    }

    /// Return the raw UTF-8 projection without any reading-order permutation.
    pub fn text(&self, page: u32) -> JsResult<String> {
        Ok(self
            .document()?
            .fixed()
            .load_text(page as usize, None)?
            .as_str()
            .to_owned())
    }

    /// Produce an owned semantic snapshot. Offsets always index the source UTF-8 text.
    pub fn inspect(
        &self,
        operation: &str,
        index: u32,
        flags: u32,
        payload: &str,
    ) -> JsResult<String> {
        Ok(
            snapshots::inspect(self.document()?, operation, index as usize, flags, payload)?
                .to_string(),
        )
    }

    /// Switch or reset an optional-content layer without modifying the original file.
    pub fn visibility(&self, object: u32, value: i32) -> JsResult<()> {
        match self.document()? {
            Document::Memory(doc) => doc.set_layer_visibility(object, value, None)?,
            Document::Stream(doc) => doc.set_layer_visibility(object, value, None)?,
        }
        Ok(())
    }

    /// Verify against the exact original bytes. Trust input is supplied by the host.
    pub fn verify(
        &self,
        index: u32,
        anchors: Vec<u8>,
        crls: Vec<u8>,
        time: String,
    ) -> JsResult<String> {
        let policy = (!time.is_empty()).then_some(PdfTrustOptions {
            anchors,
            crls,
            time_utc: time,
        });
        let report = match self.document()? {
            Document::Memory(doc) => doc.verify_signature(index as usize, policy.as_ref(), None)?,
            Document::Stream(doc) => doc.verify_signature(index as usize, policy.as_ref(), None)?,
        };
        Ok(snapshots::signature(&report, policy.is_some()).to_string())
    }

    /// Write a revision into a fresh byte vector. Reopening it is transactional
    /// in the JavaScript facade so errors cannot discard the previous document.
    pub fn edit(&self, method: &str, data: &[u8], payload: &str) -> JsResult<Vec<u8>> {
        self.document()?;
        let changes = changes(payload)?;
        let options = PdfFormWriteOptions {
            font: self.fonts.first().cloned(),
        };
        let writer = match method {
            "setFormField" => exreader_pdf::write_forms_extended,
            "setCalculatedFormFields" => exreader_pdf::write_forms_calculated,
            "setXfaFields" => exreader_pdf::write_xfa,
            "setCalculatedXfaFields" => exreader_pdf::write_xfa_calculated,
            _ => return Err(JsError::new("Unknown PDF edit operation")),
        };
        Ok(writer(data, &changes, Some(&options), None)?)
    }
}
