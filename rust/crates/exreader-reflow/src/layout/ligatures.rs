// SPDX-License-Identifier: MIT

//! A dictionary operates on logical scalars, even when the current line
//! already contains a shaped ligature. Rebuild both sides with their new
//! contexts and map each output cluster back to the original word.

use super::{Arc, Control, FlowBuilder, PlacedGlyphItem, Result, ShapeOptions};
use crate::text::{GLYPH_GENERATED, GLYPH_HIDDEN, GLYPH_MISSING};

#[derive(Clone, Copy)]
struct Origin {
    start: usize,
    end: usize,
    generated: bool,
}
#[derive(Default)]
struct Display {
    text: String,
    bytes: Vec<Origin>,
}
impl Display {
    fn original(&mut self, s: &str, offset: usize) {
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
        self.text.push_str(s);
        self.bytes.extend(std::iter::repeat_n(
            Origin {
                start,
                end,
                generated: true,
            },
            s.len(),
        ));
    }
    fn shape(
        &self,
        builder: &FlowBuilder<'_>,
        template: &PlacedGlyphItem,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<PlacedGlyphItem>> {
        let mut out = Vec::new();
        if self.text.is_empty() {
            return Ok(out);
        }
        let Some(font) = builder.font.as_ref() else {
            return Ok(out);
        };
        let g = template.glyph;
        let mut opts = ShapeOptions::new(g.size);
        opts.direction = if g.bidi_level & 1 == 0 {
            super::Direction::Ltr
        } else {
            super::Direction::Rtl
        };
        opts.control = control;
        let (run, kern) =
            super::line_shape::shape_run(font, g.font_index, &self.text, &opts, false)?;
        let map = super::text_analyze(&self.text)?;
        for (i, sg) in run.into_iter().enumerate() {
            let Some(origin) = self
                .bytes
                .get(sg.start..sg.end)
                .filter(|slice| !slice.is_empty())
            else {
                continue;
            };
            let mut item = template.clone();
            let target = &mut item.glyph;
            target.start = origin[0].start;
            target.end = origin[origin.len() - 1].end;
            target.cluster_start = target.start;
            target.cluster_end = target.end;
            target.flags = (g.flags & !(GLYPH_MISSING | GLYPH_HIDDEN)) | sg.flags;
            if origin.iter().any(|b| b.generated) {
                target.flags |= GLYPH_GENERATED;
            }
            target.boundaries = u32::from(map[sg.start]);
            let cluster = &self.text[sg.start..sg.end];
            target.codepoint = cluster.chars().next().unwrap_or_default() as u32;
            target.glyph = sg.glyph;
            target.offset_x = sg.offset_x;
            target.offset_y = sg.offset_y;
            // Grid fit nominal advances, preserving fractional GPOS deltas.
            let single = font.shape_for_layout(g.font_index, cluster, &opts, false)?;
            let nominal = single
                .first()
                .filter(|v| single.len() == 1 && v.glyph == sg.glyph)
                .map_or(sg.advance_x, |v| v.advance_x);
            target.advance = (super::line_shape::measured_advance(nominal, g.size, target.flags)
                + (sg.advance_x - nominal)
                + builder.source.style(g.node).letter_spacing)
                .max(0.);
            item.break_ok = map[sg.start] & super::BOUNDARY_LINE != 0;
            item.kern = kern.get(i).copied().unwrap_or_default();
            out.push(item);
        }
        Ok(out)
    }
}

impl FlowBuilder<'_> {
    pub(super) fn break_ligatures(
        &self,
        items: &mut Arc<Vec<PlacedGlyphItem>>,
        range: std::ops::Range<usize>,
        available: f32,
        control: Option<&Control<'_>>,
    ) -> Result<Option<usize>> {
        let slice = &items[range.clone()];
        let first = &slice[0];
        let start = first.glyph.start;
        let end = slice[slice.len() - 1].glyph.end;
        if end <= start
            || end - start > 1024
            || self.writing_mode.is_vertical()
            || slice.iter().any(|it| {
                it.glyph.node != first.glyph.node
                    || it.glyph.font_index != first.glyph.font_index
                    || it.glyph.flags & GLYPH_GENERATED != 0
            })
        {
            return Ok(None);
        }
        let word = self
            .source
            .text_slice_controlled(first.glyph.node, start, end, control);
        let Some(dict) = self.config.hyphenator.as_deref() else {
            return Ok(None);
        };
        if word.len() != end - start || word.chars().count() > 256 {
            return Ok(None);
        }
        let mut choices = dict.layout_breaks(&first.style_lang, &word, control)?;
        choices.sort_by_key(|b| b.point);
        for op in choices.into_iter().rev() {
            let mut left = Display::default();
            left.original(&word[..op.start], start);
            let point = start + op.point;
            left.generated(&op.before, start + op.start, point);
            let dash = if self
                .font
                .as_ref()
                .is_some_and(|f| f.has_glyph(first.glyph.font_index, 0x2010))
            {
                "\u{2010}"
            } else {
                "-"
            };
            left.generated(
                dash,
                if op.before.is_empty() {
                    start + op.start
                } else {
                    point
                },
                point,
            );
            let mut glyphs = left.shape(self, first, control)?;
            if glyphs
                .iter()
                .map(|it| it.glyph.advance + it.kern)
                .sum::<f32>()
                > available + 0.01
            {
                continue;
            }
            let Some(last) = glyphs.last_mut() else {
                continue;
            };
            last.mandatory_break = true;
            last.changed_spelling =
                op.start != op.end || !op.before.is_empty() || !op.after.is_empty();
            let split = range.start + glyphs.len();
            let mut right = Display::default();
            right.generated(&op.after, point, start + op.end);
            right.original(&word[op.end..], start + op.end);
            glyphs.extend(right.shape(self, first, control)?);
            Arc::make_mut(items).splice(range, glyphs);
            return Ok(Some(split));
        }
        Ok(None)
    }
}
