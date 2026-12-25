// SPDX-License-Identifier: MIT
//! Horizontal layout metrics for TrueType outlines.
use super::{FontSet, MAX_SHAPE_CACHE_ENTRIES, Result, ShapedGlyph};
use skrifa::{
    FontRef, GlyphId, MetadataProvider, Tag,
    instance::{LocationRef, Size},
    outline::{DrawSettings, Engine, HintingInstance, OutlinePen},
};
use std::collections::HashMap;

// Faces (including their collection index and variation instance) are
// immutable for the lifetime of this font set. Keep just one active scaler.
#[derive(Default)]
pub(super) struct Widths {
    instance: Option<(usize, u32, Option<HintingInstance>)>,
    widths: HashMap<(usize, u32, u32), f32>,
}

struct DiscardPath;
impl OutlinePen for DiscardPath {
    fn move_to(&mut self, _: f32, _: f32) {}
    fn line_to(&mut self, _: f32, _: f32) {}
    fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {}
    fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
    fn close(&mut self) {}
}

impl FontSet {
    pub(crate) fn fit_line_advances(
        &self,
        index: usize,
        size: f32,
        glyphs: &mut [ShapedGlyph],
    ) -> Result<()> {
        let fallback = |glyphs: &mut [ShapedGlyph]| {
            if self.uses_layout_tables(index) {
                self.fit_horizontal_advances_26_6(index, size, glyphs)
            } else {
                for glyph in glyphs {
                    glyph.advance_x = glyph.advance_x.round();
                }
                Ok(())
            }
        };
        let source = self.source(index)?;
        let Ok(font) = FontRef::from_index(&source.data, source.collection_index()) else {
            return fallback(glyphs);
        };
        let len = |tag| {
            font.table_data(Tag::new(tag))
                .map_or(0, |t| t.as_bytes().len())
        };
        if len(b"glyf") == 0 || len(b"loca") == 0 || len(b"fvar") != 0 {
            return fallback(glyphs);
        }
        // Character size first enters the scaler in 26.6 format. Only
        // native TrueType hinting honours head.flags bit 3. Leave the
        // shaped positioning deltas at the original user-requested scale.
        let ppem = (size * 64.).round() / 64.;
        if len(b"fpgm") != 0 || len(b"prep") > 7 {
            let integer = font
                .table_data(Tag::new(b"head"))
                .and_then(|head| super::read_be_u16(head.as_bytes(), 16))
                .is_some_and(|flags| flags & 8 != 0);
            if integer {
                let ratio = ppem.round() / size;
                return self.fit_advances(index, size, glyphs, false, |_, nominal| {
                    ((nominal * ratio * 64.).round() / 64.).round()
                });
            }
            return fallback(glyphs);
        }
        // A short prep table alone (up to seven bytes) does not
        // select the native interpreter.
        if !self.uses_layout_tables(index) {
            return fallback(glyphs);
        }
        let Ok(mut cache) = self.caches.lock() else {
            return self.fit_horizontal_advances_26_6(index, size, glyphs);
        };
        let cache = &mut cache.line_widths;
        let mut outlines = None;
        let scale = size.to_bits();
        self.fit_advances(index, size, glyphs, false, |gid, nominal| {
            let key = (index, scale, gid);
            if let Some(width) = cache.widths.get(&key) {
                return *width;
            }
            let glyphs = outlines.get_or_insert_with(|| font.outline_glyphs());
            if !matches!(cache.instance, Some((i, s, _)) if i == index && s == scale) {
                let hint = if glyphs.require_interpreter() {
                    None
                } else {
                    HintingInstance::new(
                        glyphs,
                        Size::new(ppem),
                        LocationRef::default(),
                        Engine::Auto(None),
                    )
                    .ok()
                };
                cache.instance = Some((index, scale, hint));
            }
            let width = cache
                .instance
                .as_ref()
                .and_then(|(_, _, instance)| {
                    glyphs
                        .get(GlyphId::new(gid))?
                        .draw(
                            DrawSettings::hinted(instance.as_ref()?, false),
                            &mut DiscardPath,
                        )
                        .ok()?
                        .advance_width
                })
                .filter(|v| v.is_finite() && *v >= 0.)
                .unwrap_or_else(|| ((nominal * 64.).round() / 64.).round());
            if cache.widths.len() >= MAX_SHAPE_CACHE_ENTRIES {
                cache.widths.clear();
            }
            cache.widths.insert(key, width);
            width
        })
    }
}
