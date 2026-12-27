// SPDX-License-Identifier: MIT

//! A dictionary operates on logical scalars, even when the current line
//! already contains a shaped ligature. Rebuild both sides with their new
//! contexts and map each output cluster back to the original word.

use super::{
    BOUNDARY_GRAPHEME, BOUNDARY_LINE, Control, FlowBuilder, PlacedGlyphItem, Result, ShapeOptions,
    is_kinsoku_no_end, is_kinsoku_no_start, line_shape,
};
use crate::text::{
    GLYPH_BOLD, GLYPH_GENERATED, GLYPH_HIDDEN, GLYPH_ITALIC, GLYPH_MISSING, GLYPH_SHAPED,
    GLYPH_SIDEWAYS, GLYPH_VERTICAL, HyphenBreak,
};
use std::ops::Range;

#[derive(Clone, Copy)]
struct Origin {
    start: usize,
    end: usize,
    generated: bool,
}
#[derive(Default)]
pub(super) struct Display {
    text: String,
    bytes: Vec<Origin>,
}
impl Display {
    pub(super) fn original(&mut self, s: &str, offset: usize) {
        self.text.push_str(s);
        for (byte, ch) in s.char_indices() {
            let start = offset + byte;
            self.bytes.extend(std::iter::repeat_n(
                Origin {
                    start,
                    end: start + ch.len_utf8(),
                    generated: false,
                },
                ch.len_utf8(),
            ));
        }
    }

    fn generated(&mut self, s: &str, start: usize, end: usize) {
        self.insert(s, start, end, true);
    }

    /// Another spelling of a source range.
    pub(super) fn replaced(&mut self, s: &str, start: usize, end: usize) {
        self.insert(s, start, end, false);
    }

    fn insert(&mut self, s: &str, start: usize, end: usize, generated: bool) {
        self.text.push_str(s);
        self.bytes.extend(std::iter::repeat_n(
            Origin {
                start,
                end,
                generated,
            },
            s.len(),
        ));
    }

    /// Shape the text like the run it replaces. Source clusters keep the
    /// properties of their item, and generated ones follow the `anchor`. The
    /// `context` holds the scalars which join to either end.
    pub(super) fn shape(
        &self,
        builder: &FlowBuilder<'_>,
        run: &[PlacedGlyphItem],
        anchor: &PlacedGlyphItem,
        context: [u32; 2],
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PlacedGlyphItem>> {
        let mut out: Vec<PlacedGlyphItem> = Vec::new();
        let Some(font) = builder.font.as_ref().filter(|_| !self.text.is_empty()) else {
            return Ok(out);
        };
        let g = anchor.glyph;
        let mut opts = ShapeOptions::new(g.size);
        opts.direction = if g.bidi_level & 1 == 0 {
            super::Direction::Ltr
        } else {
            super::Direction::Rtl
        };
        opts.style_flags = g.flags & (GLYPH_BOLD | GLYPH_ITALIC);
        if g.bidi_level & 1 == 1 {
            [opts.context_before, opts.context_after] = context;
        }
        opts.control = control;
        let upright = g.flags & (GLYPH_VERTICAL | GLYPH_SIDEWAYS) == GLYPH_VERTICAL;
        let shaped = line_shape::shape_for_line(font, g.font_index, &self.text, &opts, upright)?;
        let spacing = builder.source.style(g.node).letter_spacing;
        let map = super::text_analyze(&self.text)?;
        let whole = |at: &usize| map.get(*at).is_none_or(|b| b & BOUNDARY_GRAPHEME != 0);
        for (i, sg) in shaped.iter().enumerate() {
            let Some(origin) = (self.bytes.get(sg.start..sg.end)).filter(|bytes| !bytes.is_empty())
            else {
                continue;
            };
            let start = origin[0].start;
            let generated = origin.iter().any(|b| b.generated);
            let base = if generated {
                anchor
            } else {
                // The first of several glyphs carries the boundaries.
                let at = run.partition_point(|it| it.glyph.start < start);
                let exact = run.get(at).filter(|it| it.glyph.start == start);
                exact.unwrap_or_else(|| &run[at.saturating_sub(1)])
            };
            let mut item = base.clone();
            let continued = i > 0 && shaped[i - 1].start == sg.start;
            let ch = self.text[sg.start..].chars().next().unwrap_or_default();
            let target = &mut item.glyph;
            target.boundaries = if continued {
                0
            } else if !generated && base.glyph.start == start {
                base.glyph.boundaries
            } else {
                u32::from(map[sg.start])
            };
            target.start = start;
            target.end = origin[origin.len() - 1].end;
            let first = (0..=sg.start).rev().find(whole).unwrap_or(0);
            let last = (sg.end..=self.text.len()).find(whole);
            let last = last.unwrap_or(self.text.len());
            target.cluster_start = self.bytes[first].start;
            target.cluster_end = self.bytes[last - 1].end;
            target.flags = (base.glyph.flags
                & !(GLYPH_MISSING | GLYPH_HIDDEN | GLYPH_SHAPED | GLYPH_GENERATED))
                | sg.flags
                | if generated { GLYPH_GENERATED } else { 0 };
            target.codepoint = u32::from(ch);
            target.glyph = line_shape::painted(font, g.font_index, &self.text, &shaped, i);
            target.offset_x = sg.offset_x;
            target.offset_y = sg.offset_y;
            target.advance = if upright { -sg.advance_y } else { sg.advance_x }.max(0.);
            if upright && let Some(metrics) = font.column_glyph(g.font_index, target.glyph, g.size)
            {
                target.offset_x += metrics.origin[0];
                target.offset_y += metrics.origin[1];
            }
            item.break_ok = target.boundaries & u32::from(BOUNDARY_LINE) != 0;
            item.is_space = ch == ' ';
            item.no_start = is_kinsoku_no_start(ch);
            item.no_end = is_kinsoku_no_end(ch);
            out.push(item);
        }
        line_shape::track(&mut out, spacing);
        builder.protect_spaces(&mut out, "");
        Ok(out)
    }
}

/// A break with its places in the items. The source offsets are those of the
/// replaced range and of the point.
pub(super) struct Cut<'a> {
    pub choice: &'a HyphenBreak,
    /// Last item in front of the point, or the one which contains it.
    pub anchor: usize,
    pub items: Range<usize>,
    pub source: [usize; 3],
}

/// A range of items, and what replaces it on either line.
pub(super) type Sides = (Range<usize>, Vec<PlacedGlyphItem>, Vec<PlacedGlyphItem>);

impl FlowBuilder<'_> {
    /// Shape both sides of a break again, from the start of the run in the
    /// line to its next line-breaking opportunity. The result names the items
    /// which both sides replace. Runs of simple fonts have no context,
    /// and neither has a replacement in another script or face.
    pub(super) fn reshape_break(
        &self,
        items: &[PlacedGlyphItem],
        cursor: usize,
        cut: &Cut<'_>,
        dash: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Sides>> {
        let anchor = &items[cut.anchor];
        let index = anchor.glyph.font_index;
        let Some(font) = (self.font.as_ref()).filter(|font| {
            font.uses_layout_tables(index)
                && (!self.writing_mode.is_vertical() || anchor.glyph.flags & GLYPH_SIDEWAYS != 0)
                && anchor.glyph.flags & GLYPH_GENERATED == 0
        }) else {
            return Ok(None);
        };
        let mixed = self.mixed_orientation(anchor);
        let joined = |i: usize| line_shape::adjacent(font, &items[i - 1], &items[i], mixed);
        let (mut low, mut high) = (cut.anchor, cut.anchor + 1);
        while low > cursor && joined(low) {
            low -= 1;
        }
        while high < items.len() && joined(high) {
            high += 1;
        }
        for run in line_shape::runs(font, &items[low..high], mixed) {
            high = low + run.len();
            if high > cut.anchor {
                break;
            }
            low = high;
        }
        let run = &items[low..high];
        let base = run[0].glyph.start;
        let end = run[run.len() - 1].glyph.end;
        let [start, point, finish] = cut.source;
        let script = crate::text::script_of;
        let own = line_shape::scalars(run).find_map(script);
        let foreign = |ch: char| {
            script(u32::from(ch)).is_some_and(|s| Some(s) != own)
                || !font.has_glyph(index, u32::from(ch))
        };
        let mut inserted = cut.choice.before.chars().chain(cut.choice.after.chars());
        if inserted.any(foreign) {
            return Ok(None);
        }
        if cut.items.start < low
            || cut.items.end > high
            || base > start
            || finish > end
            || end - base > 4096
        {
            return Ok(None);
        }
        let node = anchor.glyph.node;
        let text = self.source.text_slice_controlled(node, base, end, control);
        if text.len() != end - base {
            return Ok(None);
        }
        let mut left = Display::default();
        left.original(&text[..start - base], base);
        left.generated(&cut.choice.before, start, point);
        let from = if cut.choice.before.is_empty() {
            start
        } else {
            point
        };
        let shared = dash
            .chars()
            .all(|dash| font.has_glyph(index, u32::from(dash)));
        if shared {
            left.generated(dash, from, point);
        }
        let context = line_shape::joining(line_shape::scalars(&items[cursor..low]).rev());
        let mut before = left.shape(self, run, anchor, [context, 0], control)?;
        if !shared {
            before.extend(self.replacement(anchor, dash, from, point, control)?);
        }
        let mut right = Display::default();
        right.generated(&cut.choice.after, point, finish);
        right.original(&text[finish - base..], finish);
        let context = line_shape::joining(line_shape::scalars(&items[high..]));
        let mut after = Vec::new();
        if cut.choice.after.is_empty() {
            // Deleted text still belongs to its line.
            after = self.replacement(anchor, "", point, finish, control)?;
        }
        after.extend(right.shape(self, run, anchor, [0, context], control)?);
        if point == finish {
            // An insertion shares the source cluster of the text behind it.
            let inserted = |it: &&mut PlacedGlyphItem| it.glyph.cluster_start == point;
            let ends = after.iter_mut().filter(inserted);
            let end = ends.map(|it| it.glyph.cluster_end).max();
            for it in after.iter_mut().filter(inserted) {
                it.glyph.cluster_end = end.unwrap_or(point);
            }
        }
        Ok(Some((low..high, before, after)))
    }
}
