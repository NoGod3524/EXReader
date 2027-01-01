// SPDX-License-Identifier: MIT
//! Program outlines of the fonts on one page.

use super::{BezPath, HashMap, ObjectIdentifier};
use hayro_interpret::font::{GlyphIdentifier, OutlineGlyph};

const MAX_GLYPHS: usize = 4096;
const MAX_ELEMENTS: usize = 65_536;

/// An indirect PDF font, and whether a resolver binding supplied its face.
type Binding = (ObjectIdentifier, bool);

/// Lines of a paper alternate between text and math fonts, so keep all fonts
/// of the page. Every entry belongs to an indirect PDF font. The identifier
/// also distinguishes the font program, face and glyph. Storing the identifier
/// itself avoids relying on a path digest.
#[derive(Default)]
pub(super) struct Outlines {
    binding: Option<Binding>,
    paths: HashMap<(Binding, GlyphIdentifier), BezPath>,
    fitted: HashMap<(Binding, GlyphIdentifier, [u64; 3]), (BezPath, bool)>,
    elements: usize,
}

impl Outlines {
    pub(super) fn select(&mut self, id: Option<ObjectIdentifier>, bound: bool) {
        self.binding = id.map(|id| (id, bound));
    }

    /// Forget everything before another host face takes over a binding.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    fn eligible(&self, glyph: u32) -> Option<Binding> {
        self.binding.filter(|_| glyph != 0)
    }

    pub(super) fn path(&mut self, glyph: &OutlineGlyph) -> BezPath {
        // .notdef may be hidden by one mapping and shown by another.
        let Some(binding) = self.eligible(glyph.glyph_id().to_u32()) else {
            return glyph.outline();
        };
        let id = (binding, glyph.identifier());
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
        let key = self.binding.map(|binding| {
            let scale = [width.unwrap_or_default(), x, y].map(f64::to_bits);
            (binding, glyph.identifier(), scale)
        });
        if let Some(path) = key.as_ref().and_then(|key| self.fitted.get(key)) {
            return path.clone();
        }
        let Some(path) = super::glyph_metrics::embedded_path(glyph, width, mask) else {
            return (self.path(glyph), false);
        };
        let count = path.0.elements().len();
        if let Some(key) = key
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
        assert_eq!(cache.eligible(1), None);
        cache.select(Some(id), false);
        assert_eq!(cache.eligible(0), None);
        assert_eq!(cache.eligible(1), Some((id, false)));
        // Another font or a bound face has entries of its own.
        cache.elements = 8;
        cache.select(Some(id), true);
        assert_eq!(cache.eligible(1), Some((id, true)));
        id.gen_number += 1;
        cache.select(Some(id), true);
        assert_eq!(cache.eligible(1), Some((id, true)));
        assert_eq!(cache.elements, 8);
        cache.select(None, false);
        assert_eq!(cache.eligible(1), None);
        cache.clear();
        assert_eq!(cache.elements, 0);
    }

    #[test]
    fn entry_and_geometry_limits_apply_independently() {
        assert!(fits(MAX_GLYPHS - 1, MAX_ELEMENTS - 1, 1));
        assert!(!fits(MAX_GLYPHS, 0, 1));
        assert!(!fits(0, MAX_ELEMENTS, 1));
        assert!(!fits(0, 0, usize::MAX));
    }
}
