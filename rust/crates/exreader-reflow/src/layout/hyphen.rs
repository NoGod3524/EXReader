// SPDX-License-Identifier: MIT

//! Discretionary line breaks. Replacement glyphs retain their original
//! source ranges, including when a spelling change crosses a page.

use super::{
    Arc, BidiAnalysis, ComputedStyle, Control, FlowBuilder, HyphensMode, InlineRun,
    PlacedGlyphItem, Result, cjk, ligatures::Cut, ligatures::Sides, line_shape, text_analyze,
};
use crate::text::{GLYPH_GENERATED, GLYPH_HIDDEN};
use std::ops::Range;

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
pub(super) fn required_width(
    font: Option<&crate::text::FontSet>,
    items: &[PlacedGlyphItem],
    at: usize,
) -> f32 {
    let mut width = items[at].glyph.advance;
    for i in at + 1..items.len() {
        if items[i].mandatory_break
            || (separate(&items[i - 1], &items[i])
                && items[i].glyph.boundaries & u32::from(crate::text::BOUNDARY_GLUE) == 0)
        {
            break;
        }
        width += items[i].glyph.advance + line_shape::kerning(font, items, i);
    }
    width
}

/// Resolve the controls of a paragraph whose line shows another spelling. They
/// have no place among its characters any more. The line ends in front of
/// `end`, and the paragraph at the source offset `until` or a markup break.
pub(super) fn settle_display(
    items: &mut [PlacedGlyphItem],
    end: usize,
    start: usize,
    until: Option<usize>,
    dash: &str,
) -> Result<()> {
    let first = start.max(end.saturating_sub(64));
    let last = items[end - 1].glyph.codepoint;
    if last == 0xad && end < items.len() {
        // The dash is part of the context behind it.
        let char_at = |it: &PlacedGlyphItem| char::from_u32(it.glyph.codepoint).unwrap_or_default();
        let mut text: String = items[first..end - 1].iter().map(char_at).collect();
        text.push_str(dash);
        let at = text.len();
        text.extend(items[end..].iter().take(8).map(char_at));
        let next = &mut items[end].glyph;
        if next.boundaries & u32::from(crate::text::BOUNDARY_GRAPHEME) != 0 {
            next.boundaries = u32::from(text_analyze(&text)?[at]);
        }
    }
    for (at, it) in items.iter_mut().enumerate().skip(start) {
        if it.markup_break() || until.is_some_and(|until| it.glyph.cluster_start >= until) {
            break;
        }
        // The placeholder of a deleted spelling keeps its place.
        if it.glyph.flags & GLYPH_HIDDEN != 0
            && it.glyph.codepoint != 0
            && crate::text::removed_control(it.glyph.codepoint)
        {
            if at >= end && it.glyph.bidi_level == u32::MAX {
                break;
            }
            it.glyph.bidi_level = u32::MAX;
        }
    }
    Ok(())
}

pub(super) fn inserted_hyphen(item: &PlacedGlyphItem) -> bool {
    item.mandatory_break
        && item.glyph.flags & GLYPH_GENERATED != 0
        && item.glyph.start == item.glyph.end
        && matches!(item.glyph.codepoint, 0x2010 | 0x2d)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Other,
    Letter,
    Mark,
    Number,
}

fn kind(ch: char) -> Kind {
    use icu_properties::props::{GeneralCategory, GeneralCategoryGroup as Group};
    let category = icu_properties::CodePointMapData::<GeneralCategory>::new().get(ch);
    // Joining controls stay inside the word.
    if matches!(ch, '\u{200c}' | '\u{200d}') || Group::Mark.contains(category) {
        Kind::Mark
    } else if Group::Letter.contains(category) {
        Kind::Letter
    } else if Group::Number.contains(category) {
        Kind::Number
    } else {
        Kind::Other
    }
}

fn joiner(ch: char) -> bool {
    matches!(ch, '\'' | '\u{2019}' | '-' | '\u{2013}' | '\u{b7}')
}

/// Words consist of letters, marks and digits, and of joiners between them.
fn in_word(items: &[PlacedGlyphItem], at: usize) -> bool {
    let ch = |i: usize| {
        let item: Option<&PlacedGlyphItem> = items.get(i).filter(|it| !it.mandatory_break);
        item.and_then(|it| char::from_u32(it.glyph.codepoint))
    };
    let inner = |i: usize| ch(i).is_some_and(|ch| kind(ch) != Kind::Other);
    inner(at) || (at > 0 && ch(at).is_some_and(joiner) && inner(at - 1) && inner(at + 1))
}

/// One logical character of a word.
#[derive(Clone, Copy)]
struct Scalar {
    ch: char,
    item: usize,
    source: usize,
    /// Behind the first character of its glyph.
    inside: bool,
}

/// A line which became too wide.
pub(super) struct Overflow {
    pub start: usize,
    /// Its last ordinary opportunity, or its start.
    pub floor: usize,
    /// The first item which does not fit.
    pub at: usize,
    pub width: f32,
    pub east_asian: bool,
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
            || !dict.rewrites()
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
            let font = self.font.as_deref();
            while end < items.len() {
                let item = &items[end];
                let kern = if end > cursor {
                    line_shape::kerning(font, items, end)
                } else {
                    0.
                };
                if item.mandatory_break {
                    end += 1;
                    break;
                }
                if end > cursor && item.break_ok {
                    soft = Some(end);
                }
                if end > cursor
                    && separate(&items[end - 1], item)
                    && item.glyph.boundaries & u32::from(crate::text::BOUNDARY_GLUE) == 0
                    && used + kern + required_width(font, items, end) > limit + 0.01
                {
                    let line = Overflow {
                        start: cursor,
                        floor: soft.unwrap_or(cursor),
                        at: end,
                        width: limit,
                        east_asian: false,
                    };
                    if let Some(split) = self.try_hyphenate_break(items, &line, style, control)? {
                        end = split;
                        changed = true;
                    } else if let Some(at) = soft {
                        end = at;
                    }
                    break;
                }
                used += item.glyph.advance + kern;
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
            .map(|it| char::from_u32(it.glyph.codepoint).unwrap_or_default())
            .collect();
        let resolved = BidiAnalysis::analyze(&display, style.direction)?;
        for (g, s) in Arc::make_mut(items).iter_mut().zip(resolved.scalars()) {
            // The placeholder of a deletion follows the text around it.
            if g.glyph.codepoint != 0 {
                g.glyph.bidi_level = s.level;
            }
        }
        Ok(Some(if resolved.base_level(0) == 1 {
            super::Direction::Rtl
        } else {
            super::Direction::Ltr
        }))
    }

    /// A soft hyphen is invisible until its break is selected. Map the
    /// displayed dash to the original scalar, not an inserted character.
    fn soft_hyphen(
        &self,
        line: &[PlacedGlyphItem],
        control: Option<&Control<'_>>,
    ) -> Result<Option<PlacedGlyphItem>> {
        let Some((last, previous)) = line.split_last() else {
            return Ok(None);
        };
        let g = last.glyph;
        let shown = self.replacement(last, self.dash(), g.start, g.end, control)?;
        let Some(shown) = shown.first() else {
            return Ok(None);
        };
        let mut dash = last.clone();
        dash.glyph = shown.glyph;
        dash.glyph.flags &= !GLYPH_GENERATED;
        dash.glyph.boundaries = g.boundaries;
        let mut visible = previous.iter().rev();
        if let Some(prior) = visible.find(|it| it.glyph.flags & GLYPH_HIDDEN == 0) {
            dash.glyph.bidi_level = prior.glyph.bidi_level;
        }
        Ok(Some(dash))
    }

    /// The hyphen of a soft break at the end of a wrapped line.
    pub(super) fn shown_hyphen(
        &self,
        items: &[PlacedGlyphItem],
        line: Range<usize>,
        wrapped: bool,
        control: Option<&Control<'_>>,
    ) -> Result<Option<PlacedGlyphItem>> {
        if !wrapped || line.end > items.len() || line.is_empty() {
            return Ok(None);
        }
        let last = &items[line.end - 1];
        if last.glyph.codepoint != 0xad || last.style_hyphens == HyphensMode::None {
            return Ok(None);
        }
        self.soft_hyphen(&items[line], control)
    }

    /// The hyphen which the fonts can display.
    pub(super) fn dash(&self) -> &'static str {
        if (self.font.as_ref()).is_some_and(|f| f.map_fallback(0x2010).is_some()) {
            "\u{2010}"
        } else {
            "-"
        }
    }

    /// Whether a line shows another text than its source, so its paragraph is
    /// resolved again from the displayed spelling. Strong left-to-right
    /// letters cannot change the levels around them.
    pub(super) fn respells(
        &self,
        items: &[PlacedGlyphItem],
        line: Range<usize>,
        wrapped: bool,
        control: Option<&Control<'_>>,
    ) -> bool {
        use crate::text::left_to_right as ltr;
        let last = &items[line.end - 1];
        if !(self.config.hyphenator.as_ref()).is_some_and(|dict| dict.rewrites()) {
            return false;
        }
        if wrapped
            && line.end < items.len()
            && last.glyph.codepoint == 0xad
            && last.style_hyphens != HyphensMode::None
        {
            return true;
        }
        let generated = |it: &PlacedGlyphItem| it.glyph.flags & GLYPH_GENERATED != 0;
        // The spelling behind the hyphen of this line belongs to its break.
        let mut end = line.end;
        while last.changed_spelling && items.get(end).is_some_and(generated) {
            end += 1;
        }
        let neighbours = |at: usize| {
            let left = items[..at].iter().rfind(|it| !generated(it));
            let right = items[at..].iter().find(|it| !generated(it));
            [left, right]
                .into_iter()
                .all(|it| it.is_some_and(|it| ltr(it.glyph.codepoint)))
        };
        (line.start..end).any(|at| {
            let it = &items[at];
            let g = &it.glyph;
            if !generated(it) {
                return false;
            }
            let source = self
                .source
                .text_slice_controlled(g.node, g.start, g.end, control);
            let hyphen = inserted_hyphen(it) || at + 1 == line.end;
            !(hyphen || ltr(g.codepoint))
                || !source.chars().all(|ch| ltr(u32::from(ch)))
                || (g.start == g.end && !neighbours(at))
        })
    }

    pub(super) fn replacement(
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
            hidden.glyph.flags =
                (hidden.glyph.flags & !crate::text::GLYPH_MISSING) | GLYPH_HIDDEN | GLYPH_GENERATED;
            hidden.glyph.boundaries = u32::from(crate::text::BOUNDARY_GRAPHEME);
            let index = hidden.glyph.font_index;
            if let Some(font) = (self.font.as_ref()).filter(|font| font.uses_layout_tables(index)) {
                hidden.glyph.glyph = font.nominal_glyph(index, 0x200b);
                hidden.glyph.flags |= crate::text::GLYPH_SHAPED;
            }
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
            super::RunPurpose::Final,
            &[],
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
        self.protect_spaces(&mut out, "");
        Ok(out)
    }

    /// Find the widest line which ends in a word, after the last ordinary
    /// opportunity `floor` and in front of the `overflow`.
    pub(super) fn try_hyphenate_break(
        &self,
        items: &mut Arc<Vec<PlacedGlyphItem>>,
        line: &Overflow,
        block: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<Option<usize>> {
        if self.config.hyphenator.is_none() {
            return Ok(None);
        }
        // Compressed marks can make room behind the first item as well.
        let mut upper = (line.at + 2).min(items.len());
        while let Some(at) = (line.floor + 1..upper).rev().find(|&i| in_word(items, i)) {
            let mut first = at;
            while first > line.start && in_word(items, first - 1) {
                first -= 1;
            }
            let last = (at..items.len()).find(|&i| !in_word(items, i));
            let word = first..last.unwrap_or(items.len());
            if let Some(split) = self.break_word(items, line, word, block, control)? {
                return Ok(Some(split));
            }
            upper = first;
        }
        Ok(None)
    }

    /// Find the narrowest part of a line which a hyphen can end.
    pub(super) fn narrowest_break(
        &self,
        items: &mut Arc<Vec<PlacedGlyphItem>>,
        line: Range<usize>,
        block: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<Option<usize>> {
        if self.config.hyphenator.is_none() {
            return Ok(None);
        }
        let overflow = Overflow {
            start: line.start,
            floor: line.start,
            at: line.end - 1,
            width: f32::INFINITY,
            east_asian: false,
        };
        let mut at = line.start;
        while let Some(first) = (at..line.end).find(|&i| in_word(items, i)) {
            let last = (first..line.end).find(|&i| !in_word(items, i));
            at = last.unwrap_or(line.end);
            if let Some(split) = self.break_word(items, &overflow, first..at, block, control)? {
                return Ok(Some(split));
            }
        }
        Ok(None)
    }

    /// Scalars of a word. One glyph may represent several letters.
    fn scalars(
        &self,
        items: &[PlacedGlyphItem],
        word: Range<usize>,
        control: Option<&Control<'_>>,
    ) -> Vec<Scalar> {
        let mut out: Vec<Scalar> = Vec::new();
        let mut covered = None;
        for item in word {
            let g = &items[item].glyph;
            let ch = char::from_u32(g.codepoint).unwrap_or_default();
            if g.flags & GLYPH_GENERATED != 0 {
                covered = None;
            } else if covered.replace(g.end).is_some_and(|end| g.start < end) {
                // Another glyph of the same scalar.
                continue;
            } else if g.end.saturating_sub(g.start) > ch.len_utf8() {
                let text = self
                    .source
                    .text_slice_controlled(g.node, g.start, g.end, control);
                out.extend(text.char_indices().map(|(byte, ch)| Scalar {
                    ch,
                    item,
                    source: g.start + byte,
                    inside: byte > 0,
                }));
                continue;
            }
            out.push(Scalar {
                ch,
                item,
                source: g.cluster_start,
                inside: false,
            });
        }
        out
    }

    fn break_word(
        &self,
        items: &mut Arc<Vec<PlacedGlyphItem>>,
        line: &Overflow,
        word: Range<usize>,
        block: &ComputedStyle,
        control: Option<&Control<'_>>,
    ) -> Result<Option<usize>> {
        let Some(dictionary) = self.config.hyphenator.as_deref() else {
            return Ok(None);
        };
        let cursor = line.start;
        let (first, last) = (word.start, word.end);
        if !dictionary.supports_language(&items[last - 1].style_lang) {
            return Ok(None);
        }
        let mut letters = self.scalars(items, word, control);
        // An emergency wrap or a hyphen without a spelling change does not
        // start a new dictionary word. Preserve conditional stem breaks
        // across earlier lines, but re-query the new spelling after edits.
        let mut begin = first;
        if first == cursor {
            for i in (0..cursor).rev() {
                if inserted_hyphen(&items[i]) {
                    if items[i].changed_spelling {
                        break;
                    }
                } else if !in_word(items, i) {
                    break;
                } else {
                    begin = i;
                }
                if cursor - i > 256 {
                    return Ok(None);
                }
            }
        }
        let mut prefix = String::new();
        while begin < first {
            let hyphen = (begin..first).find(|&i| inserted_hyphen(&items[i]));
            let stop = hyphen.unwrap_or(first);
            let part = self.scalars(items, begin..stop, control);
            prefix.extend(part.iter().map(|s| s.ch));
            begin = stop + 1;
        }
        let skipped = prefix.len();
        let mut offsets = Vec::with_capacity(letters.len() + 1);
        let mut full = prefix;
        for scalar in &letters {
            offsets.push(full.len());
            full.push(scalar.ch);
        }
        offsets.push(full.len());
        if full.chars().count() > 256
            || full.chars().any(|ch| kind(ch) == Kind::Number)
            || full.chars().next().map(kind) != Some(Kind::Letter)
        {
            return Ok(None);
        }
        letters.push(Scalar {
            ch: ' ',
            item: last,
            source: items[last - 1].glyph.cluster_end,
            inside: false,
        });
        let lang = items[last - 1].style_lang.clone();
        // A provider bitmap describes the complete word. Cache mapped
        // points on the logical items, including negative answers, so a
        // continuation line never asks the host about the same word twice.
        let cached = dictionary.bitmap_provider() && letters.iter().all(|s| !s.inside);
        let mut opportunities = if cached {
            if items[first].provider_break.is_none() {
                let queried = dictionary.layout_breaks(&lang, &full, control)?;
                let dst = Arc::make_mut(items);
                for (scalar, offset) in letters.iter().zip(&offsets).take(offsets.len() - 1) {
                    dst[scalar.item].provider_break =
                        Some(queried.iter().any(|op| op.point == *offset));
                }
            }
            letters
                .iter()
                .zip(&offsets)
                .filter(|(s, _)| s.item < last && items[s.item].provider_break == Some(true))
                .map(|(_, &point)| crate::text::HyphenBreak {
                    start: point,
                    point,
                    end: point,
                    before: String::new(),
                    after: String::new(),
                })
                .collect()
        } else {
            dictionary.layout_breaks(&lang, &full, control)?
        };
        opportunities.retain(|op| op.start >= skipped && op.point > skipped && op.end >= skipped);
        opportunities.sort_by_key(|b| b.point);
        if line.width.is_finite() {
            opportunities.reverse();
        }
        let dash = self.dash();
        let place = |byte| offsets.binary_search(&byte).ok();
        for choice in opportunities {
            let (Some(left), Some(point), Some(right)) =
                (place(choice.start), place(choice.point), place(choice.end))
            else {
                continue;
            };
            if point == 0 || point + 1 >= letters.len() || left > point || right < point {
                continue;
            }
            let (left, mid, right) = (letters[left], letters[point], letters[right]);
            let place = 2 * mid.item + usize::from(mid.inside);
            if place <= 2 * line.floor || mid.item > line.at + 1 || left.item > line.at {
                continue;
            }
            // A Catalan middle dot keeps the point behind it.
            let it = &items[mid.item];
            let joins = |ch| joiner(ch) && ch != '\u{b7}';
            let bound = u32::from(crate::text::BOUNDARY_GRAPHEME | crate::text::BOUNDARY_GLUE);
            let whole = mid.inside
                || it.glyph.flags & GLYPH_GENERATED != 0
                || it.glyph.boundaries & bound == u32::from(crate::text::BOUNDARY_GRAPHEME);
            if !whole || joins(letters[point - 1].ch) || joins(mid.ch) || it.style_lang != lang {
                continue;
            }
            let automatic = it.style_hyphens == HyphensMode::Auto
                || (it.style_hyphens == HyphensMode::Manual
                    && dictionary.auto_default()
                    && !self.source.style(it.glyph.node).hyphens_specified
                    && dictionary.supports_language(&block.lang));
            if !automatic {
                continue;
            }
            let anchor = mid.item - usize::from(!mid.inside);
            // A break inside an insertion can consume display graphemes
            // without advancing the source. Require the remaining generated
            // prefix to shrink so recursive rewrites cannot loop.
            let consumes_inserted = mid.item > cursor
                && items[anchor].glyph.flags & GLYPH_GENERATED != 0
                && choice.after.chars().count() < right.item - cursor;
            let origin = items[cursor].glyph.cluster_start;
            if left.source > mid.source
                || mid.source > right.source
                || mid.source < origin
                || (mid.source == origin && !consumes_inserted)
            {
                continue;
            }
            let cut = Cut {
                choice: &choice,
                anchor,
                items: left.item..right.item + usize::from(right.inside),
                source: [left.source, mid.source, right.source],
            };
            let reshaped = self.reshape_break(items, cursor, &cut, dash, control)?;
            let spliced = reshaped.is_none();
            let (range, mut before, mut after) = match reshaped {
                Some(sides) => sides,
                None if left.inside || mid.inside || right.inside => continue,
                None => self.splice_break(items, &cut, dash, control)?,
            };
            let rtl = items[anchor].rtl;
            for item in before.iter_mut().chain(&mut after) {
                item.rtl = rtl;
            }
            let Some(hyphen) = before.last_mut() else {
                continue;
            };
            hyphen.mandatory_break = true;
            hyphen.break_ok = false;
            hyphen.glyph.bidi_level = items[anchor].glyph.bidi_level;
            hyphen.changed_spelling =
                choice.start != choice.end || !choice.before.is_empty() || !choice.after.is_empty();
            if !hyphen.changed_spelling {
                hyphen.glyph.boundaries = u32::from(crate::text::BOUNDARY_GRAPHEME);
            }
            let mut fitted = items[cursor..range.start].to_vec();
            fitted.extend_from_slice(&before);
            let font = self.font.as_deref();
            if cjk::line_width(&fitted, font, line.width, line.east_asian) > line.width + 0.001 {
                continue;
            }
            let split = range.start + before.len();
            if range.start == cursor {
                // The line still starts at the same opportunity.
                before[0].glyph.boundaries = items[cursor].glyph.boundaries;
            }
            before.extend(after);
            let start = range.start;
            let items = Arc::make_mut(items);
            items.splice(range, before);
            if spliced && !choice.before.is_empty() {
                rescan_join(&mut items[cursor..split - 1], start - cursor)?;
            }
            let inserted = choice.after.chars().count();
            if spliced && inserted > 0 && mid.source != right.source {
                rescan_join(&mut items[split..], inserted)?;
                self.protect_spaces(&mut items[split..split + inserted], "");
            }
            if dictionary.rewrites() {
                let first = split - usize::from(items[split - 1].changed_spelling);
                let deleted = items.get(split).is_some_and(|it| it.glyph.codepoint == 0);
                let last = (split + 1 + usize::from(deleted)).min(items.len());
                self.rescan_hyphen(items, cursor, first..last, control)?;
            }
            return Ok(Some(split));
        }
        Ok(None)
    }

    /// Text with replacements has the boundaries of its displayed spelling.
    fn rescan_hyphen(
        &self,
        items: &mut [PlacedGlyphItem],
        cursor: usize,
        range: Range<usize>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let end = (range.end + 8).min(items.len());
        let mut line = self.scalars(items, cursor..end, control);
        // Deleted text has no part in the displayed spelling.
        line.retain(|scalar| scalar.ch != '\0');
        let text: String = line.iter().map(|s| s.ch).collect();
        let map = text_analyze(&text)?;
        let mut head = text.len();
        for (scalar, (byte, _)) in line.iter().zip(text.char_indices()) {
            if range.contains(&scalar.item) && !scalar.inside {
                let item = &mut items[scalar.item];
                item.glyph.boundaries = u32::from(map[byte]);
                item.break_ok = map[byte] & crate::text::BOUNDARY_LINE != 0;
                head = head.min(byte);
            }
        }
        self.protect_spaces(&mut items[range], &text[..head]);
        Ok(())
    }

    /// Insert the sides of a break between items which need no new shaping.
    fn splice_break(
        &self,
        items: &[PlacedGlyphItem],
        cut: &Cut<'_>,
        dash: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Sides> {
        let choice = cut.choice;
        let [start, point, end] = cut.source;
        let template = &items[cut.anchor];
        let mut before = Vec::new();
        if !choice.before.is_empty() {
            before = self.replacement(template, &choice.before, start, point, control)?;
        }
        let from = if before.is_empty() { start } else { point };
        let mut hyphen = self.replacement(template, dash, from, point, control)?;
        if template.glyph.start == template.glyph.end && template.glyph.flags & GLYPH_GENERATED != 0
        {
            for item in before.iter_mut().chain(&mut hyphen) {
                item.glyph.cluster_end = item.glyph.cluster_end.max(template.glyph.cluster_end);
            }
        }
        before.extend(hyphen);
        let next = &items[cut.anchor + 1];
        let mut after = self.replacement(next, &choice.after, point, end, control)?;
        // A zero-cut insertion shares its source position with the
        // following original grapheme. Preserve that grapheme's far
        // edge for hit testing without changing the inserted byte span.
        if point == end && next.glyph.cluster_start == point {
            for item in &mut after {
                item.glyph.cluster_end = next.glyph.cluster_end;
            }
        }
        Ok((cut.items.clone(), before, after))
    }
}
