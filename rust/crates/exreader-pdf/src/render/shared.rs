// SPDX-License-Identifier: MIT

//! Font work shared by the pages of one document. Every entry is a pure
//! function of its key, so a hit cannot change a page. Never hold a lock
//! during interpretation.

use super::Result;
use crate::renderer::raster::GlyphMasks;
use hayro_syntax::object::ObjectIdentifier;
use std::collections::HashMap;
use std::sync::Mutex;

/// More fonts than any reader keeps in use. Later ones are checked per page.
const MAX_CHECKS: usize = 4096;

/// Validation results of indirect font dictionaries. Object numbers belong
/// to one file, so a view with its own cross-reference table has no access.
#[derive(Default)]
pub(crate) struct FontChecks(Mutex<HashMap<ObjectIdentifier, Result<()>>>);

impl FontChecks {
    pub(crate) fn get(&self, id: ObjectIdentifier) -> Option<Result<()>> {
        self.0.lock().ok()?.get(&id).cloned()
    }

    pub(crate) fn insert(&self, id: ObjectIdentifier, check: Result<()>) {
        if let Ok(mut known) = self.0.lock()
            && known.len() < MAX_CHECKS
        {
            known.insert(id, check);
        }
    }
}

#[derive(Default)]
pub(crate) struct SharedFonts {
    glyphs: Mutex<GlyphMasks>,
    pub(crate) checks: FontChecks,
}

impl SharedFonts {
    /// A page borrows the whole set. A concurrent page starts without one.
    pub(super) fn take_glyphs(&self) -> GlyphMasks {
        self.glyphs
            .lock()
            .map(|mut held| std::mem::take(&mut *held))
            .unwrap_or_default()
    }

    /// Of two concurrent pages, keep the larger set.
    pub(super) fn put_glyphs(&self, masks: GlyphMasks) {
        if let Ok(mut held) = self.glyphs.lock()
            && held.bytes() < masks.bytes()
        {
            *held = masks;
        }
    }

    pub(crate) fn memory_size(&self) -> usize {
        self.glyphs.lock().map_or(0, |held| held.bytes())
            + self.checks.0.lock().map_or(0, |known| {
                known.capacity() * size_of::<(ObjectIdentifier, Result<()>)>()
            })
    }
}

#[cfg(test)]
mod tests {
    use crate::{PdfDocument, PdfOpenOptions};
    use exreader_core::fixed::{FixedDocument, RenderOptions};

    #[test]
    fn page_order_and_concurrency_do_not_change_pixels() {
        let data = include_bytes!("../../../../../tests/fixtures/pdf-ppt/deck.pdf");
        let open = || PdfDocument::open_reader_memory(data, &PdfOpenOptions::default(), None);
        let options = RenderOptions::default();
        let pages = [0, 3, 7];
        let alone = pages.map(|page| {
            let doc = open().unwrap();
            doc.render(page, 1., &options, None).unwrap().pixels
        });
        let shared = open().unwrap();
        assert_eq!(shared.fonts.memory_size(), 0);
        for _ in 0..2 {
            for (page, expected) in pages.iter().zip(&alone).rev() {
                let bitmap = shared.render(*page, 1., &options, None).unwrap();
                assert!(bitmap.pixels == *expected, "page {page}");
            }
        }
        assert_ne!(shared.fonts.memory_size(), 0);
        std::thread::scope(|scope| {
            for (page, expected) in pages.iter().zip(&alone) {
                let doc = &shared;
                scope.spawn(move || {
                    let bitmap = doc.render(*page, 1., &options, None).unwrap();
                    assert!(bitmap.pixels == *expected, "page {page}");
                });
            }
        });
    }
}
