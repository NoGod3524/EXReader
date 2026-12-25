// SPDX-License-Identifier: MIT

//! Discretionary line breaks. Replacement glyphs retain their original
//! source ranges, including when a spelling change crosses a page.

use super::{
    Arc, BidiAnalysis, ComputedStyle, Control, FlowBuilder, HyphensMode, InlineRun,
    PlacedGlyphItem, Result, text_analyze,
};
use crate::text::{GLYPH_GENERATED, GLYPH_HIDDEN};

/// Rebuild grapheme and break flags across the splice. Insertions can
/// absorb the previous base, prepend to the next syllable or change RI parity.
fn rescan_join(items: &mut [PlacedGlyphItem], join: usize) -> Result<()> {
    use crate::text::{BOUNDARY_GRAPHEME, BOUNDARY_LINE};
    if join == 0 || join >= items.len() {
        return Ok(());
    }
    let mut start = join - 1;
    while start > 0
        && (items[start].glyph.cluster_start == items[start - 1].glyph.cluster_start
            || matches!(items[start - 1].glyph.codepoint, 0x1f1e6..=0x1f1ff))
    {
        start -= 1;
    }
    let mut end = join + 1;
    while end < items.len()
        && (items[end].glyph.cluster_start == items[end - 1].glyph.cluster_start
            || matches!(items[end].glyph.codepoint, 0x1f1e6..=0x1f1ff))
    {
        end += 1;
    }
    let region = &mut items[start..end];
    let text: String = region
        .iter()
        .map(|it| char::from_u32(it.glyph.codepoint).unwrap_or_default())
        .collect();
    let map = text_analyze(&text)?;
    for (idx, (it, (byte, _))) in region.iter_mut().zip(text.char_indices()).enumerate() {
        if idx > 0 {
            it.glyph.boundaries = u32::from(map[byte]);
            it.break_ok = map[byte] & BOUNDARY_LINE != 0;
        }
    }
    for group in region.chunk_by_mut(|_, b| b.glyph.boundaries & u32::from(BOUNDARY_GRAPHEME) == 0)
    {
        let first = group.iter().map(|it| it.glyph.start).min().unwrap();
        let last = group.iter().map(|it| it.glyph.end).max().unwrap();
        for it in group {
            if first < last {
                it.glyph.cluster_start = first;
                it.glyph.cluster_end = last;
            }
        }
    }
    Ok(())
}

pub(super) fn separate(left: &PlacedGlyphItem, right: &PlacedGlyphItem) -> bool {
    if (left.glyph.flags | right.glyph.flags) & GLYPH_GENERATED != 0 {
        return right.glyph.boundaries & u32::from(crate::text::BOUNDARY_GRAPHEME) != 0;
    }
    right.glyph.cluster_start >= left.glyph.cluster_end
}

/// Width needed to start this unit. Unicode glue protects both sides
/// from emergency wrapping, including the space attached to a word.
pub(super) fn required_width(items: &[PlacedGlyphItem], at: usize) -> f32 {
    let mut width = items[at].glyph.advance + items[at].kern;
    for i in at + 1..items.len() {
        if items[i].mandatory_break
            || (separate(&items[i - 1], &items[i])
                && items[i].glyph.boundaries & u32::from(crate::text::BOUNDARY_GLUE) == 0)
        {
            break;
        }
        width += items[i].glyph.advance + items[i].kern;
    }
    width
}

fn inserted_hyphen(item: &PlacedGlyphItem) -> bool {
    item.mandatory_break
        && item.glyph.flags & GLYPH_GENERATED != 0
        && item.glyph.start == item.glyph.end
        && matches!(item.glyph.codepoint, 0x2010 | 0x2d)
}

fn is_word(item: &PlacedGlyphItem) -> bool {
    !item.mandatory_break
        && !item.is_space
        && item.image_box.is_none()
        && char::from_u32(item.glyph.codepoint).is_some_and(|ch| {
            ch.is_alphanumeric()
                || matches!(
                    ch,
                    '·' | '-' | '\u{2013}' | '\'' | '\u{2019}' | '\u{200c}' | '\u{200d}' | '\u{300}'
                        ..='\u{36f}'
                )
        })
}

impl FlowBuilder<'_> {
    /// Resolve direction on display text before committing the first
    /// visible line. A later spelling change can determine the direction
    /// of leading digits or a sequence of neutrals several pages earlier.
    pub(super) fn plan_directional_breaks(
        &self,
        items: &mut Arc<Vec<PlacedGlyphItem>>,
        width: f32,
        style: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<Option<super::Direction>> {
        let Some(dict) = self.config.hyphenator.as_ref() else {
            return Ok(None);
        };
        if !self.floats.is_empty()
            || self.writing_mode.is_vertical()
            // Even an ASCII spelling change can introduce a neutral or
            // a digit into a paragraph containing right-to-left text.
            || (!dict.directional_rewrites(&style.lang)
                && style.direction != super::Direction::Rtl
                && !items.iter().any(|it| it.glyph.bidi_level != 0))
        {
            return Ok(None);
        }
        let mut cursor = 0;
        let mut changed = false;
        while cursor < items.len() {
            super::check_cancelled(control)?;
            let limit = if cursor == 0 {
                (width - style.text_indent).max(1.)
            } else {
                width
            };
            let mut used = 0.;
            let mut soft = None;
            let mut end = cursor;
            while end < items.len() {
                let item = &items[end];
                if item.mandatory_break {
                    end += 1;
                    break;
                }
                if end > cursor && item.break_ok && !item.no_start && !items[end - 1].no_end {
                    soft = Some(end);
                }
                if end > cursor
                    && separate(&items[end - 1], item)
                    && item.glyph.boundaries & u32::from(crate::text::BOUNDARY_GLUE) == 0
                    && used + required_width(items, end) > limit + 0.01
                {
                    if let Some(split) =
                        self.try_hyphenate_break(items, cursor, end, limit, style, control)?
                    {
                        end = split;
                        changed = true;
                    } else if let Some(at) = soft {
                        end = at;
                    }
                    break;
                }
                used += item.glyph.advance + item.kern;
                end += 1;
            }
            cursor = end;
            while cursor < items.len() && items[cursor].is_space {
                cursor += 1;
            }
        }
        if !changed {
            return Ok(None);
        }
        let display: String = items
            .iter()
            .map(|it| {
                if self.source.style(it.glyph.node).ruby_root.is_some() {
                    '\u{fffc}'
                } else {
                    char::from_u32(it.glyph.codepoint).unwrap_or_default()
                }
            })
            .collect();
        let resolved = BidiAnalysis::analyze(&display, style.direction)?;
        // X9 controls survive for source mapping, but may not interrupt a
        // run of adjacent resolved levels when lines are reordered by L2.
        let mut level = resolved.base_level(0);
        for (g, s) in Arc::make_mut(items).iter_mut().zip(resolved.scalars()) {
            if s.level != u32::MAX {
                level = s.level;
            }
            g.glyph.bidi_level = level;
        }
        Ok(Some(if resolved.base_level(0) == 1 {
            super::Direction::Rtl
        } else {
            super::Direction::Ltr
        }))
    }

    /// A soft hyphen is invisible until its break is selected. Map the
    /// displayed dash to the original scalar, not an inserted character.
    pub(super) fn show_soft_hyphen(
        &self,
        line: &mut [PlacedGlyphItem],
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let Some((last, previous)) = line.split_last_mut() else {
            return Ok(());
        };
        let dash = if self
            .font
            .as_ref()
            .is_some_and(|f| f.map_fallback(0x2010).is_some())
        {
            "\u{2010}"
        } else {
            "-"
        };
        let g = last.glyph;
        if let Some(shown) = self
            .replacement(last, dash, g.start, g.end, control)?
            .first()
        {
            last.glyph = shown.glyph;
            last.glyph.flags &= !GLYPH_GENERATED;
            last.glyph.codepoint = 0xad;
            last.glyph.boundaries = g.boundaries;
            if let Some(prior) = previous
                .iter()
                .rev()
                .find(|it| it.glyph.flags & GLYPH_HIDDEN == 0)
            {
                last.glyph.bidi_level = prior.glyph.bidi_level;
            }
        }
        Ok(())
    }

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
            hidden.kern = 0.;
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
            text,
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
            item.break_ok = g.boundaries & u32::from(crate::text::BOUNDARY_LINE) != 0;
        }
        self.protect_spaces(&mut out);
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
        let same_word = |it: &PlacedGlyphItem| is_word(it) && it.style_lang == *lang;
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
        // One glyph may represent several letters. Resolve dictionary
        // offsets against the source before splicing the shaped buffers.
        if !self.writing_mode.is_vertical()
            && items[first..last].iter().any(|it| {
                let g = it.glyph;
                g.flags & crate::text::GLYPH_SHAPED != 0
                    && char::from_u32(g.codepoint)
                        .is_some_and(|ch| g.end.saturating_sub(g.start) > ch.len_utf8())
            })
            && items[first..last]
                .iter()
                .all(|it| it.glyph.flags & GLYPH_GENERATED == 0)
        {
            let used = items[cursor..first]
                .iter()
                .map(|it| it.glyph.advance + it.kern)
                .sum::<f32>();
            return self.break_ligatures(items, first..last, max_width - used, control);
        }
        offsets.push(word.len());
        let index = |byte| offsets.binary_search(&byte).ok().map(|i| i + first);
        // An emergency wrap or a hyphen without a spelling change does not
        // start a new dictionary word. Preserve conditional stem breaks
        // across earlier lines, but re-query the new spelling after edits.
        let mut prefix = Vec::new();
        if first == cursor && cursor > 0 {
            for item in items[..cursor].iter().rev() {
                if inserted_hyphen(item) {
                    if item.changed_spelling {
                        break;
                    }
                    continue;
                }
                if !same_word(item) {
                    break;
                }
                if prefix.len() + offsets.len() > 256 {
                    return Ok(None);
                }
                prefix.push(char::from_u32(item.glyph.codepoint).expect("word scalar"));
            }
        }
        let mut full: String = prefix.into_iter().rev().collect();
        let skipped = full.len();
        full.push_str(&word);
        if full.chars().any(char::is_numeric) || !full.starts_with(char::is_alphabetic) {
            return Ok(None);
        }
        // A provider bitmap describes the complete word. Cache mapped
        // points on the logical items, including negative answers, so a
        // continuation line never asks the host about the same word twice.
        let mut opportunities = if dictionary.bitmap_provider() {
            if items[first].provider_break.is_none() {
                let queried = dictionary.layout_breaks(lang, &full, control)?;
                let dst = &mut Arc::make_mut(items)[first..last];
                for (it, &offset) in dst.iter_mut().zip(&offsets) {
                    it.provider_break = Some(queried.iter().any(|op| op.point == offset + skipped));
                }
            }
            items[first..last]
                .iter()
                .zip(&offsets)
                .filter(|(it, _)| it.provider_break == Some(true))
                .map(|(_, &offset)| {
                    let point = offset + skipped;
                    crate::text::HyphenBreak {
                        start: point,
                        point,
                        end: point,
                        before: String::new(),
                        after: String::new(),
                    }
                })
                .collect()
        } else {
            dictionary.layout_breaks(lang, &full, control)?
        };
        let source = |i: usize| {
            if i == last {
                items[i - 1].glyph.cluster_end
            } else {
                items[i].glyph.cluster_start
            }
        };

        opportunities.retain_mut(|op| {
            if op.start < skipped || op.point <= skipped || op.end < skipped {
                return false;
            }
            op.start -= skipped;
            op.point -= skipped;
            op.end -= skipped;
            true
        });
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
            let joiner = |cp| matches!(cp, 0x27 | 0x2019 | 0x2d | 0x2013);
            if joiner(items[mid - 1].glyph.codepoint)
                || joiner(items[mid].glyph.codepoint)
                || items[mid].style_hyphens == HyphensMode::None
                || (items[mid].style_hyphens == HyphensMode::Manual
                    && self.source.style(items[mid].glyph.node).hyphens_specified)
            {
                continue;
            }
            let (start, point, end) = (source(left), source(mid), source(right));
            // A break inside an insertion can consume display graphemes
            // without advancing the source. Require the remaining generated
            // prefix to shrink so recursive rewrites cannot loop.
            let consumes_inserted = mid > cursor
                && items[mid - 1].glyph.flags & GLYPH_GENERATED != 0
                && choice.after.chars().count() < right - cursor;
            if start > point
                || point > end
                || point < source(cursor)
                || (point == source(cursor) && !consumes_inserted)
            {
                continue;
            }
            let template = &items[mid - 1];
            let mut before = self.replacement(template, &choice.before, start, point, control)?;
            if choice.before.is_empty() {
                before.clear();
            }
            let mut hyphen = self.replacement(
                template,
                if self
                    .font
                    .as_ref()
                    .is_some_and(|font| font.map_fallback(0x2010).is_some())
                {
                    "‐"
                } else {
                    "-"
                },
                if before.is_empty() { start } else { point },
                point,
                control,
            )?;
            if template.glyph.start == template.glyph.end
                && template.glyph.flags & GLYPH_GENERATED != 0
            {
                for item in before.iter_mut().chain(&mut hyphen) {
                    item.glyph.cluster_end = item.glyph.cluster_end.max(template.glyph.cluster_end);
                }
            }
            if let Some(last) = hyphen.last_mut() {
                last.mandatory_break = true;
                last.changed_spelling = choice.start != choice.end
                    || !choice.before.is_empty()
                    || !choice.after.is_empty();
            } else {
                continue;
            }
            let width = items[cursor..left]
                .iter()
                .chain(&before)
                .chain(&hyphen)
                .map(|it| it.glyph.advance + it.kern)
                .sum::<f32>();
            if width > max_width + 0.01 {
                continue;
            }
            let before_count = before.len();
            before.append(&mut hyphen);
            let split = left + before.len();
            let mut after = self.replacement(&items[mid], &choice.after, point, end, control)?;
            // A zero-cut insertion shares its source position with the
            // following original grapheme. Preserve that grapheme's far
            // edge for hit testing without changing the inserted byte span.
            if point == end && items[mid].glyph.cluster_start == point {
                for item in &mut after {
                    item.glyph.cluster_end = items[mid].glyph.cluster_end;
                }
            }
            let after_count = after.len();
            before.extend(after);
            let buffer = Arc::make_mut(items);
            buffer.splice(left..right, before);
            if before_count > 0 {
                rescan_join(&mut buffer[cursor..split - 1], left - cursor)?;
            }
            if after_count > 0 && point != end {
                rescan_join(&mut buffer[split..], after_count)?;
                self.protect_spaces(&mut buffer[split..split + after_count]);
            }
            return Ok(Some(split));
        }
        Ok(None)
    }
}
