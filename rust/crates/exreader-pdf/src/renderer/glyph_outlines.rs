// SPDX-License-Identifier: MIT
//! Program outlines scoped to one PDF font and one resolver binding.

use super::{BezPath, HashMap, ObjectIdentifier};
use hayro_interpret::font::{GlyphIdentifier, OutlineGlyph};

const MAX_GLYPHS: usize = 256;
const MAX_ELEMENTS: usize = 16_384;

/// At most one indirect PDF font and one resolver binding are retained.
/// The identifier also distinguishes the font program, face and glyph.
/// Storing the identifier itself avoids relying on a path digest.
#[derive(Default)]
pub(super) struct Outlines {
    binding: Option<(ObjectIdentifier, bool)>,
    paths: HashMap<GlyphIdentifier, BezPath>,
    fitted: HashMap<(GlyphIdentifier, [u64; 3]), (BezPath, bool)>,
    elements: usize,
}

impl Outlines {
    pub(super) fn select(&mut self, id: Option<ObjectIdentifier>, bound: bool) {
        let binding = id.map(|id| (id, bound));
        if self.binding != binding {
            self.paths.clear();
            self.fitted.clear();
            self.elements = 0;
            self.binding = binding;
        }
    }

    fn eligible(&self, glyph: u32) -> bool {
        self.binding.is_some() && glyph != 0
    }

    pub(super) fn path(&mut self, glyph: &OutlineGlyph) -> BezPath {
        // .notdef may be hidden by one mapping and shown by another.
        if !self.eligible(glyph.glyph_id().to_u32()) {
            return glyph.outline();
        }
        let id = glyph.identifier();
        if let Some(path) = self.paths.get(&id) {
            return path.clone();
        }
        let path = glyph.outline();
        let count = path.elements().len();
        if fits(self.paths.len() + self.fitted.len(), self.elements, count) {
            self.elements += count;
            self.paths.insert(id, path.clone());
        }
        path
    }

    pub(super) fn embedded(
        &mut self,
        glyph: &OutlineGlyph,
        width: Option<f64>,
        mask: Option<[f64; 2]>,
    ) -> (BezPath, bool) {
        if glyph.glyph_id().to_u32() == 0 {
            return (glyph.outline(), false);
        }
        // Only the scale and declared width affect design points. Keep
        // the pen separate so each placement has its own subpixel phase.
        let [x, y] = mask.unwrap_or_default();
        let key = (
            glyph.identifier(),
            [width.unwrap_or_default(), x, y].map(f64::to_bits),
        );
        if let Some(path) = self.fitted.get(&key) {
            return path.clone();
        }
        let Some(path) = super::glyph_metrics::embedded_path(glyph, width, mask) else {
            return (self.path(glyph), false);
        };
        let count = path.0.elements().len();
        if self.binding.is_some()
            && fits(self.paths.len() + self.fitted.len(), self.elements, count)
        {
            self.elements += count;
            self.fitted.insert(key, path.clone());
        }
        path
    }
}

fn fits(entries: usize, used: usize, additional: usize) -> bool {
    entries < MAX_GLYPHS && additional <= MAX_ELEMENTS - used
}

#[cfg(test)]
mod tests {
    use super::{MAX_ELEMENTS, MAX_GLYPHS, ObjectIdentifier, Outlines, fits};

    #[test]
    fn hidden_notdef_and_inline_fonts_are_never_memoized() {
        let mut cache = Outlines::default();
        let mut id = ObjectIdentifier {
            obj_number: 17,
            gen_number: 2,
        };
        assert!(!cache.eligible(1));
        cache.select(Some(id), false);
        assert!(!cache.eligible(0));
        assert!(cache.eligible(1));
        cache.elements = 8;
        cache.select(Some(id), false);
        assert_eq!(cache.elements, 8);
        cache.select(Some(id), true);
        assert_eq!(cache.elements, 0);
        cache.elements = 4;
        id.gen_number += 1;
        cache.select(Some(id), true);
        assert_eq!(cache.elements, 0);
        cache.select(None, false);
        assert!(!cache.eligible(1));
    }

    #[test]
    fn entry_and_geometry_limits_apply_independently() {
        assert!(fits(MAX_GLYPHS - 1, MAX_ELEMENTS - 1, 1));
        assert!(!fits(MAX_GLYPHS, 0, 1));
        assert!(!fits(0, MAX_ELEMENTS, 1));
        assert!(!fits(0, 0, usize::MAX));
    }
}
