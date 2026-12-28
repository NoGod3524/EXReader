// SPDX-License-Identifier: MIT
//! Pair adjustments of a `kern` table, in whole pixels like the painted
//! advances. A run uses them if its script selects no `kern` positioning.
use std::collections::HashMap;

use skrifa::{GlyphId16, raw::TableProvider as _};

use super::{
    FontSet, GLYPH_BOLD, GLYPH_HIDDEN, GLYPH_ITALIC, GLYPH_SHAPED, GLYPH_SIDEWAYS, GLYPH_VERTICAL,
    Glyph, ShapeOptions, ShapedGlyph, SkrifaFontRef, Tag, ot_tag, pixel_metrics::quantized,
    read_be_u16, script,
};

/// Glyph pairs and their adjustments in design units.
pub(super) type Pairs = HashMap<[u32; 2], i32>;

/// Collect the horizontal pairs of a table.
fn read(table: &[u8]) -> Option<Pairs> {
    let word = |at| read_be_u16(table, at);
    let mut pairs = Pairs::new();
    let mut at = 4;
    for _ in 0..word(2)?.min(32) {
        let (length, coverage) = (usize::from(word(at + 2)?), word(at + 4)?);
        let end = table.len().min(at + length);
        // Pairs in one direction, which can replace those of earlier tables.
        if coverage & !8 == 1 && length > 14 {
            let mut own = Pairs::new();
            let (records, _) = table.get(at + 14..end)?.as_chunks::<6>();
            for record in records.iter().take(usize::from(word(at + 6)?)) {
                let value = |i| i32::from(u16::from_be_bytes([record[i], record[i + 1]]));
                let pair = [value(0) as u32, value(2) as u32];
                own.entry(pair).or_insert(i32::from(value(4) as i16));
            }
            for (pair, value) in own {
                let sum = pairs.entry(pair).or_default();
                *sum = value + if coverage & 8 == 0 { *sum } else { 0 };
            }
        }
        at = end;
    }
    Some(pairs)
}

impl FontSet {
    fn pairs(&self, index: usize) -> Option<&Pairs> {
        let face = self.faces.get(index)?;
        let pairs = face.pairs.get_or_init(|| {
            let data = &face.input.data;
            let font = SkrifaFontRef::from_index(data, face.input.collection_index()).ok();
            let table = font.and_then(|font| font.table_data(Tag::new(b"kern")));
            table.and_then(|t| read(t.as_bytes())).unwrap_or_default()
        });
        (!pairs.is_empty()).then_some(pairs)
    }

    pub(super) fn pair_kerning(&self, index: usize, size: f32, pair: [u32; 2]) -> f32 {
        let Some(&units) = self.pairs(index).and_then(|pairs| pairs.get(&pair)) else {
            return 0.;
        };
        if pair.contains(&0) {
            return 0.;
        }
        let face = &self.faces[index];
        let bitmap = face.decorations.bitmap_only;
        let size = if bitmap { size } else { quantized(size) };
        let kern = units as f32 * size / face.metrics.units_per_em.max(1.);
        if bitmap {
            return kern;
        }
        // The 26.6 value is attenuated below 25 pixels per em. Ties round
        // toward the positive pixel boundary.
        let ppem = size.round().clamp(1., 25.);
        let scaled = ((kern * 64.).round() * ppem / 25.).round();
        ((scaled + 32.) / 64.).floor()
    }

    /// Kerning between neighbours of a line in a font without layout tables.
    pub(crate) fn line_kerning(&self, left: &Glyph, right: &Glyph) -> f32 {
        let ignored = GLYPH_HIDDEN | GLYPH_SHAPED;
        if (left.flags | right.flags) & ignored != 0
            || left.font_index != right.font_index
            || left.size.to_bits() != right.size.to_bits()
            || (left.flags ^ right.flags) & (GLYPH_BOLD | GLYPH_ITALIC) != 0
            || right.flags & (GLYPH_VERTICAL | GLYPH_SIDEWAYS) == GLYPH_VERTICAL
        {
            return 0.;
        }
        self.pair_kerning(right.font_index, right.size, [left.glyph, right.glyph])
    }

    /// The movement of the pen before each glyph of a horizontal run in
    /// logical order, or nothing if there are no pairs. Fitted
    /// runs of the lookup engine contain them already.
    pub(crate) fn run_kerning(
        &self,
        index: usize,
        text: &str,
        options: &ShapeOptions<'_>,
        shaped: &[ShapedGlyph],
        fitted: bool,
    ) -> Vec<f32> {
        let tag = ot_tag(b'k', b'e', b'r', b'n');
        let mut requested = options.features.iter().rev().filter(|f| f.tag == tag);
        let run = script::requested(options.script, text);
        if shaped.len() < 2
            || (fitted && super::opentype::supports(run, text))
            || self.pairs(index).is_none()
            || requested.next().is_some_and(|f| f.value == 0)
        {
            return Vec::new();
        }
        let input = &self.faces[index].input;
        let Ok(font) = SkrifaFontRef::from_index(&input.data, input.collection_index()) else {
            return Vec::new();
        };
        if (script::Features::positioning(&font, run, options.language).selected)
            .contains(&Tag::new(b"kern"))
        {
            return Vec::new();
        }
        // Marks do not separate a pair, unless the font has no layout tables.
        let layout = self.uses_layout_tables(index);
        let classes = (font.gdef().ok()).and_then(|t| t.glyph_class_def().transpose().ok()?);
        let mark = |g: &ShapedGlyph| {
            let id = GlyphId16::new(u16::try_from(g.glyph).unwrap_or(0));
            let class = classes.as_ref().map_or(0, |c| c.get(id));
            layout && (class == 3 || (class == 0 && g.advance_x == 0.))
        };
        let mut kern = vec![0.; shaped.len()];
        let mut left: Option<usize> = None;
        for (i, glyph) in shaped.iter().enumerate() {
            if glyph.flags & GLYPH_HIDDEN != 0 {
                left = left.filter(|_| layout);
                continue;
            }
            if mark(glyph) {
                continue;
            }
            if let Some(left) = left.replace(i) {
                let pair = [shaped[left].glyph, glyph.glyph];
                kern[left + 1] = self.pair_kerning(index, options.font_size, pair);
            }
        }
        kern
    }
}
