// SPDX-License-Identifier: MIT

//! Discretionary line breaks. Replacement glyphs retain their original
//! source ranges, including when a spelling change crosses a page.

use super::{
    Arc, BidiAnalysis, ComputedStyle, Control, FlowBuilder, HyphensMode, InlineRun,
    PlacedGlyphItem, Result, text_analyze,
};
use crate::text::{GLYPH_GENERATED, GLYPH_HIDDEN};

fn is_word(item: &PlacedGlyphItem) -> bool {
    !item.mandatory_break
        && !item.is_space
        && item.image_box.is_none()
        && char::from_u32(item.glyph.codepoint)
            .is_some_and(|ch| ch.is_alphabetic() || matches!(ch, '·' | '\u{300}'..='\u{36f}'))
}

impl FlowBuilder<'_> {
    fn replacement(
        &self,
        template: &PlacedGlyphItem,
        text: &str,
        start: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PlacedGlyphItem>> {
        if text.is_empty() {
            if start == end {
                return Ok(Vec::new());
            }
            let mut hidden = template.clone();
            hidden.glyph.flags |= GLYPH_HIDDEN | GLYPH_GENERATED;
            hidden.glyph.advance = 0.;
            hidden.glyph.start = start;
            hidden.glyph.end = end;
            hidden.glyph.cluster_start = start;
            hidden.glyph.cluster_end = end;
            hidden.glyph.codepoint = 0;
            hidden.break_ok = false;
            return Ok(vec![hidden]);
        }
        let style = self.source.style(template.glyph.node).clone();
        let boundaries = text_analyze(text)?;
        let bidi = BidiAnalysis::analyze(text, style.direction)?;
        let run = InlineRun {
            text: text.to_owned(),
            source_start: 0,
            source_end: text.len(),
            node: template.glyph.node,
            style,
        };
        let mut out = Vec::new();
        self.shape_inline_run(
            &run,
            0,
            &boundaries,
            &bidi,
            0,
            self.writing_mode.is_vertical(),
            &mut out,
            control,
        )?;
        for item in &mut out {
            let g = &mut item.glyph;
            g.flags |= GLYPH_GENERATED;
            g.start = start;
            g.end = end;
            g.cluster_start = start;
            g.cluster_end = end;
            if g.bidi_level == 0 {
                g.bidi_level = template.glyph.bidi_level;
            }
            item.break_ok = false;
        }
        Ok(out)
    }

    pub(super) fn try_hyphenate_break(
        &self,
        items: &mut Arc<Vec<PlacedGlyphItem>>,
        cursor: usize,
        overflow: usize,
        max_width: f32,
        block: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<Option<usize>> {
        let Some(dictionary) = self.config.hyphenator.as_deref() else {
            return Ok(None);
        };
        let at = &items[overflow];
        if !is_word(at) {
            return Ok(None);
        }
        let style = self.source.style(at.glyph.node);
        let lang = &at.style_lang;
        let automatic = at.style_hyphens == HyphensMode::Auto
            || (!style.hyphens_specified
                && at.style_hyphens == HyphensMode::Manual
                && dictionary.auto_default()
                && dictionary.supports_language(&block.lang));
        if !automatic || !dictionary.supports_language(lang) {
            return Ok(None);
        }
        let same_word = |it: &PlacedGlyphItem| {
            is_word(it) && it.style_lang == *lang && it.style_hyphens == at.style_hyphens
        };
        let mut first = overflow;
        while first > cursor && same_word(&items[first - 1]) {
            first -= 1;
        }
        if first == overflow {
            return Ok(None);
        }
        let mut word = String::new();
        let mut offsets = Vec::new();
        let mut last = first;
        for item in items.iter().skip(first).take_while(|it| same_word(it)) {
            if offsets.len() == 256 {
                return Ok(None);
            }
            offsets.push(word.len());
            word.push(char::from_u32(item.glyph.codepoint).expect("checked word character"));
            last += 1;
        }
        offsets.push(word.len());
        let index = |byte| offsets.binary_search(&byte).ok().map(|i| i + first);
        let source = |i: usize| {
            if i == last {
                items[i - 1].glyph.cluster_end
            } else {
                items[i].glyph.cluster_start
            }
        };
        let mut opportunities = dictionary.query(lang, &word, control)?;
        opportunities.sort_by_key(|b| b.point);
        for choice in opportunities.into_iter().rev() {
            let (Some(left), Some(mid), Some(right)) =
                (index(choice.start), index(choice.point), index(choice.end))
            else {
                continue;
            };
            if mid <= first || mid >= last || left > mid || right < mid || left > overflow {
                continue;
            }
            let (start, point, end) = (source(left), source(mid), source(right));
            if start > point || point > end || point <= source(cursor) {
                continue;
            }
            let template = &items[mid - 1];
            let mut before = self.replacement(template, &choice.before, start, point, control)?;
            if choice.before.is_empty() {
                before.clear();
            }
            let mut hyphen = self.replacement(
                template,
                "‐",
                if before.is_empty() { start } else { point },
                point,
                control,
            )?;
            if let Some(last) = hyphen.last_mut() {
                last.mandatory_break = true;
            } else {
                continue;
            }
            let width = items[cursor..left]
                .iter()
                .chain(&before)
                .chain(&hyphen)
                .map(|it| it.glyph.advance)
                .sum::<f32>();
            if width > max_width + 0.01 {
                continue;
            }
            before.append(&mut hyphen);
            let split = left + before.len();
            before.extend(self.replacement(&items[mid], &choice.after, point, end, control)?);
            Arc::make_mut(items).splice(left..right, before);
            return Ok(Some(split));
        }
        Ok(None)
    }
}
