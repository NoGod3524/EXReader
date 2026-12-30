// SPDX-License-Identifier: MIT

//! Reuse font preparation across edits even when the run text is new.

use harfrust::{
    Feature, FontRef, GlyphBuffer, ShapePlan, ShapePlanKey, Shaper, ShaperData, ShaperInstance,
    UnicodeBuffer,
};
use std::sync::{Arc, Mutex};

// Allow a few alternating scripts and the two vertical kerning passes without
// retaining arbitrary combinations of user-supplied OpenType features.
const MAX_PLANS: usize = 4;

pub(super) struct FaceShaper {
    data: ShaperData,
    instance: ShaperInstance,
    plans: Mutex<Vec<Arc<ShapePlan>>>,
}

impl FaceShaper {
    pub(super) fn new(font: &FontRef<'_>, coords: &[i16]) -> Self {
        let coords = coords
            .iter()
            .copied()
            .map(harfrust::NormalizedCoord::from_bits);
        Self {
            data: ShaperData::new(font),
            instance: ShaperInstance::from_coords(font, coords),
            plans: Mutex::default(),
        }
    }

    pub(super) fn shaper<'a>(&'a self, font: &FontRef<'a>) -> Shaper<'a> {
        self.data
            .shaper(font)
            .instance(Some(&self.instance))
            .build()
    }

    pub(super) fn shape(
        &self,
        shaper: &Shaper<'_>,
        buffer: UnicodeBuffer,
        features: &[Feature],
    ) -> GlyphBuffer {
        // The public accessor maps both an unset script and explicit Zzzz to
        // UNKNOWN. Let HarfRust preserve the distinction for these buffers.
        let script = buffer.script();
        if script == harfrust::script::UNKNOWN {
            return shaper.shape(buffer, features);
        }
        let language = buffer.language();
        let direction = buffer.direction();
        let key = ShapePlanKey::new(Some(script), direction)
            .language(language.as_ref())
            .instance(Some(&self.instance))
            .features(features);
        let plan = {
            let mut plans = self
                .plans
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let plan = if let Some(i) = plans.iter().position(|p| key.matches(p)) {
                plans.remove(i)
            } else {
                if plans.len() == MAX_PLANS {
                    plans.remove(0);
                }
                Arc::new(ShapePlan::new(
                    shaper,
                    direction,
                    Some(script),
                    language.as_ref(),
                    features,
                ))
            };
            plans.push(Arc::clone(&plan));
            plan
        };
        shaper.shape_with_plan(&plan, buffer, features)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EditDoc, EditPager, FontSet, LayoutConfig, ShapeFeature, ShapeOptions};
    use std::path::Path;

    // Use a script outside the SDK's ordering models. Even a missing
    // character needs the correct shaper plan when the text is edited.
    fn font() -> FontSet {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../bindings/assets/NotoSans-Regular.ttf");
        FontSet::open(path).unwrap()
    }

    fn newest_plan(font: &FontSet) -> Arc<ShapePlan> {
        let prepared = font.faces[0].shaper.get().unwrap();
        let plans = prepared.plans.lock().unwrap();
        assert!(plans.len() <= MAX_PLANS);
        Arc::clone(plans.last().unwrap())
    }

    #[test]
    fn edits_reuse_a_plan_across_run_cache_misses() {
        let face = Arc::new(font());
        let mut doc = EditDoc::new("Draft", &["⠁⠃", "⠉⠙"]);
        let id = doc.blocks()[0].id;
        let config = LayoutConfig::default();
        let mut pager = EditPager::create(&doc, Some(Arc::clone(&face)), &config).unwrap();
        let first = newest_plan(&face);
        for text in ["⠁⠃⠉", "⠁⠃⠉⠙", "⠁⠃ ⠉⠙"] {
            let before = face.cache_stats().shaping_misses;
            doc.update_block(id, text).unwrap();
            pager.layout_after(&doc, id).unwrap();
            assert_eq!(pager.work_statistics().paragraphs_shaped, 1);
            assert!(face.cache_stats().shaping_misses > before);
            assert!(Arc::ptr_eq(&first, &newest_plan(&face)));
            let fresh = EditPager::create(&doc, Some(Arc::new(font())), &config).unwrap();
            assert_eq!(pager.layout().glyphs(), fresh.layout().glyphs());
            assert_eq!(pager.layout().lines(), fresh.layout().lines());
        }
    }

    #[test]
    fn plans_follow_resolved_properties_and_are_bounded() {
        let face = font();
        let no_pref = [ShapeFeature {
            tag: u32::from_be_bytes(*b"pref"),
            value: 0,
        }];
        let mut opts = ShapeOptions::default();
        let mut previous = Vec::new();
        let mut check = |text, options: &ShapeOptions<'_>, vertical| {
            let actual = face.shape_for_layout(0, text, options, vertical).unwrap();
            let expected = font().shape_for_layout(0, text, options, vertical).unwrap();
            assert_eq!(actual, expected);
            let plan = newest_plan(&face);
            assert!(previous.iter().all(|p| !Arc::ptr_eq(p, &plan)));
            previous.push(plan);
        };
        check("⠁⠃⠉", &opts, false);
        check("⠁⠃⠉", &opts, true);
        check("ᎠᎡ", &opts, false);
        opts.language = u32::from_be_bytes(*b"ENG ");
        check("⠁⠃⠉", &opts, false);
        opts.features = &no_pref;
        check("⠁⠃⠉", &opts, false);
    }

    #[test]
    fn edits_of_reordered_syllables_match_a_fresh_pager() {
        for (file, blocks, updates) in [
            (
                "indic/dev2.ttf",
                ["कत", "नम"],
                ["कतन", "क्ष", "क्\u{200d}ष", "क्\u{200c}ष", "कत नम"],
            ),
            (
                "wp7/fonts/khmr-real.ttf",
                ["កខ", "គង"],
                ["កខគ", "កខគង", "កខ គង", "ក្រេ", "កើ"],
            ),
            (
                "wp7/fonts/mymr-real.ttf",
                ["ကတ", "ခင"],
                ["ကတခ", "ကြ", "ကြေ", "င်္က", "င်္ကြေ"],
            ),
        ] {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests/fixtures")
                .join(file);
            let open = || Arc::new(FontSet::open(&path).unwrap());
            let font = open();
            let cfg = LayoutConfig::default();
            let mut doc = EditDoc::new("Draft", &blocks);
            let id = doc.blocks()[0].id;
            let mut pager = EditPager::create(&doc, Some(Arc::clone(&font)), &cfg).unwrap();
            for text in updates {
                doc.update_block(id, text).unwrap();
                pager.layout_after(&doc, id).unwrap();
                assert_eq!(pager.work_statistics().paragraphs_shaped, 1);
                let fresh = EditPager::create(&doc, Some(open()), &cfg).unwrap();
                assert_eq!(pager.layout().glyphs(), fresh.layout().glyphs(), "{text}");
                assert_eq!(pager.layout().lines(), fresh.layout().lines(), "{text}");
            }
            assert!(font.faces[0].shaper.get().is_none());
        }
    }

    #[test]
    fn concurrent_runs_keep_variation_instances_separate() {
        use crate::{FontCoordinate, FontInput};
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/fonts/variable.ttf");
        let named = FontInput::from_vec(std::fs::read(path).unwrap(), 1 << 16);
        let wide = FontCoordinate {
            font_index: 1,
            tag: u32::from_be_bytes(*b"wdth"),
            value: 150.,
        };
        let faces = FontSet::create_variable(&[named.clone(), named.clone()], &[wide]).unwrap();
        std::thread::scope(|scope| {
            for text in ["AV", "AVA", "AVAV"] {
                let faces = &faces;
                let input = std::slice::from_ref(&named);
                scope.spawn(move || {
                    let opts = ShapeOptions::new(100.);
                    let normal = faces.shape(0, text, &opts).unwrap();
                    let expanded = faces.shape(1, text, &opts).unwrap();
                    assert_ne!(normal, expanded);
                    let plain = FontSet::create(input).unwrap();
                    let coord = FontCoordinate {
                        font_index: 0,
                        ..wide
                    };
                    let varied = FontSet::create_variable(input, &[coord]).unwrap();
                    assert_eq!(normal, plain.shape(0, text, &opts).unwrap());
                    assert_eq!(expanded, varied.shape(0, text, &opts).unwrap());
                });
            }
        });
    }
}
