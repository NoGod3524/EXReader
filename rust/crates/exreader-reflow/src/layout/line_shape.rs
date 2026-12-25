// SPDX-License-Identifier: MIT
//! Shaping at a line boundary. Pair positioning, cursive attachments and
//! contextual forms on either side of an emergency break are independent.
use super::{Control, Direction, FlowBuilder, PlacedGlyphItem, Result, ShapeOptions};
use crate::text::{GLYPH_BOLD, GLYPH_GENERATED, GLYPH_ITALIC};

/// Default horizontal advances are grid fitted. Synthetic emboldening
/// adds one twenty-fourth of an em, truncated to a 26.6 pixel unit.
pub(super) fn measured_advance(raw: f32, size: f32, flags: u32) -> f32 {
    fitted_advance(raw.round(), size, flags)
}

/// Apply synthetic weight after the nominal width was fitted. OpenType
/// positioning may still contribute a fractional adjustment.
pub(super) fn fitted_advance(raw: f32, size: f32, flags: u32) -> f32 {
    let base = raw.max(0.);
    if base > 0. && flags & GLYPH_BOLD != 0 {
        base + crate::text::embolden_strength(size)
    } else {
        base
    }
}

/// Shape a single layout run. The second vector is empty or contains a
/// horizontal pixel adjustment to apply before each glyph for legacy kerning.
/// Ignore this adjustment on the first glyph of a new line.
pub fn shape_run(
    font: &crate::text::FontSet,
    face: usize,
    text: &str,
    options: &ShapeOptions<'_>,
    vertical: bool,
) -> Result<(Vec<crate::text::ShapedGlyph>, Vec<f32>)> {
    let rtl = options.direction == Direction::Rtl;
    let mut shaped = if rtl
        && !vertical
        && text.contains('\u{200d}')
        && text.chars().any(|c| matches!(c, '\u{600}'..='\u{6ff}'))
    {
        // Arabic joiners are transparent to ligature lookup. Keep the
        // removed bytes in the preceding cluster's logical source range.
        let mut filtered = String::new();
        let mut offsets = Vec::new();
        for (i, c) in text.char_indices() {
            if c != '\u{200d}' {
                offsets.extend(i..i + c.len_utf8());
                filtered.push(c);
            }
        }
        offsets.push(text.len());
        offsets[0] = 0;
        let mut glyphs = font.shape_for_layout(face, &filtered, options, false)?;
        for g in &mut glyphs {
            g.start = offsets[g.start];
            g.end = offsets[g.end];
        }
        glyphs
    } else {
        font.shape_for_layout(face, text, options, vertical)?
    };
    // For simple fonts the SDK measures each unsupported scalar using
    // the .notdef advance. Keep the enclosing grapheme as a shared hit
    // target, but retain individual source scalars for dictionary lookup.
    if !vertical
        && shaped.windows(2).any(|pair| pair[0].start == pair[1].start)
        && let Some(missing) = font.unshaped_missing_advance(face, options.font_size)
    {
        for group in shaped.chunk_by_mut(|a, b| a.start == b.start && a.end == b.end) {
            let start = group[0].start;
            let raw = &text[start..group[0].end];
            if group.len() == raw.chars().count()
                && group
                    .iter()
                    .any(|g| g.glyph == 0 || g.flags & crate::text::GLYPH_HIDDEN != 0)
            {
                for (g, (offset, c)) in group.iter_mut().zip(raw.char_indices()) {
                    g.start = start + offset;
                    g.end = g.start + c.len_utf8();
                    if g.glyph == 0 && g.flags & crate::text::GLYPH_HIDDEN == 0 {
                        g.advance_x = missing;
                    }
                }
            }
        }
    }
    // Malformed cursive anchors can collapse a chain of independent
    // letters into zero or negative advances. Use unconnected advances for
    // line fitting in that case, preserving mark attachment and ligatures.
    if rtl
        && !vertical
        && shaped.iter().any(|g| {
            g.advance_x <= 0.
                && g.offset_x < 0.
                && text[g.start..].chars().next().is_some_and(|c| {
                    c.is_alphabetic()
                        && unicode_normalization::char::canonical_combining_class(c) == 0
                })
        })
    {
        let mut plain = options.clone();
        let features = [crate::text::ShapeFeature {
            tag: u32::from_be_bytes(*b"curs"),
            value: 0,
        }];
        plain.features = &features;
        shaped = font.shape_for_layout(face, text, &plain, false)?;
    }
    // The shaper distributes legacy kern adjustments over both advances.
    // The layout API instead exposes nominal advances and moves the pen.
    let mut kern = Vec::new();
    if !vertical && !rtl && shaped.len() > 1 && font.legacy_kerning(face) {
        use skrifa::raw::TableProvider as _;
        let input = font.source(face)?;
        let hmtx = skrifa::FontRef::from_index(&input.data, input.collection_index())
            .ok()
            .and_then(|f| f.hmtx().ok())
            .filter(|_| font.normalized_coords(face).is_some_and(<[i16]>::is_empty));
        let scale = options.font_size / font.metrics(face)?.units_per_em;
        for i in 1..shaped.len() {
            let shift = shaped[i].offset_x;
            if shaped[i].advance_x > 0. && shaped[i].offset_y == 0. {
                // HarfRust puts floor(k/2) on the left advance and the
                // remainder on the right advance and offset. At an odd
                // design-unit pair the two halves differ by one, even for
                // k = -1 where there is no right offset at all.
                let left = &shaped[i - 1];
                let odd = left.advance_x > 0.
                    && left.offset_y == 0.
                    && hmtx
                        .as_ref()
                        .and_then(|m| m.advance(skrifa::GlyphId::new(left.glyph)))
                        .is_some_and(|advance| {
                            let delta = (left.advance_x - shift) / scale - f32::from(advance);
                            delta.round() as i32 == -1
                        });
                if shift == 0. && !odd {
                    continue;
                }
                let left_shift = if odd { shift - scale } else { shift };
                kern.resize(shaped.len(), 0.);
                // Legacy kerning uses 26.6 pixel values. The default
                // grid-fitted mode attenuates small sizes below 25 ppem,
                // then rounds ties toward the positive pixel boundary.
                let ppem = options.font_size.round().clamp(1., 25.);
                let pair = ((left_shift + shift) * 64.).round();
                let scaled = (pair * ppem / 25.).round();
                kern[i] = ((scaled + 32.) / 64.).floor();
                shaped[i - 1].advance_x -= left_shift;
                shaped[i].advance_x -= shift;
                shaped[i].offset_x = 0.;
            }
        }
    }
    if !font.uses_layout_tables(face) {
        for g in &mut shaped {
            g.flags &= !crate::text::GLYPH_SHAPED;
            if !vertical && g.glyph == 0 && g.flags & crate::text::GLYPH_MISSING != 0 {
                // A missing combining mark is an ordinary .notdef in the
                // unshaped path. Synthetic mark anchors must not displace it.
                g.offset_x = 0.;
                g.offset_y = 0.;
            }
            // HarfBuzz can synthesize separator widths from SPACE. The
            // simple cmap path uses .notdef when that separator is absent.
            if !vertical
                && let Some(ch) = text[g.start..].chars().next()
                && matches!(
                    ch,
                    '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
                )
                && !font.has_glyph(face, ch as u32)
                && let Some(advance) = font.unshaped_missing_advance(face, options.font_size)
            {
                g.glyph = 0;
                g.advance_x = advance;
                g.flags |= crate::text::GLYPH_MISSING;
            }
        }
    }
    Ok((shaped, kern))
}

/// Fit both the original paragraph and reshaped line fragments on the
/// same grid. Keep raw run shaping available to callers with their own scaler.
pub(super) fn shape_for_line(
    font: &crate::text::FontSet,
    face: usize,
    text: &str,
    options: &ShapeOptions<'_>,
    vertical: bool,
) -> Result<(Vec<crate::text::ShapedGlyph>, Vec<f32>)> {
    let (mut shaped, kern) = shape_run(font, face, text, options, vertical)?;
    if !vertical {
        if (font.uses_layout_tables(face) || options.font_size.fract() != 0.)
            && !font.is_color_face(face)
            && font.normalized_coords(face).is_some_and(<[i16]>::is_empty)
        {
            font.fit_line_advances(face, options.font_size, &mut shaped)?;
        } else {
            for glyph in &mut shaped {
                glyph.advance_x = glyph.advance_x.round();
            }
        }
    }
    Ok((shaped, kern))
}

fn adjacent(a: &PlacedGlyphItem, b: &PlacedGlyphItem) -> bool {
    a.glyph.node == b.glyph.node
        && a.glyph.font_index == b.glyph.font_index
        && a.glyph.bidi_level == b.glyph.bidi_level
        && a.glyph.size.to_bits() == b.glyph.size.to_bits()
        && (a.glyph.flags | b.glyph.flags) & GLYPH_GENERATED == 0
        && !a.mandatory_break
        && !b.mandatory_break
        && a.image_box.is_none()
        && b.image_box.is_none()
}

impl FlowBuilder<'_> {
    /// Layout-only Chinese punctuation rules. Do not change the Unicode
    /// boundary map exposed by the standalone analyzer.
    pub(super) fn protect_spaces(&self, items: &mut [PlacedGlyphItem]) {
        use crate::text::{BOUNDARY_GLUE, BOUNDARY_LINE, BOUNDARY_MANDATORY};
        let mut opening = false;
        let mut spaced = false;
        for it in items {
            let g = &mut it.glyph;
            if g.codepoint == 0x20 {
                spaced = true;
                continue;
            }
            let chinese_quote = matches!(g.codepoint, 0x201c | 0x201d)
                && self.font.as_ref().is_some_and(|font| {
                    font.has_glyph(g.font_index, g.codepoint)
                        && font.has_glyph(g.font_index, 0x3002)
                });
            let opens = matches!(g.codepoint, 0xff08 | 0x300c | 0x300e)
                || (chinese_quote && g.codepoint == 0x201c);
            let closes = matches!(
                g.codepoint,
                0x3002
                    | 0x3001
                    | 0xff0c
                    | 0xff0e
                    | 0xff09
                    | 0x300d
                    | 0x300f
                    | 0xff01
                    | 0xff1f
                    | 0xff1a
                    | 0xff1b
            ) || (chinese_quote && g.codepoint == 0x201d);
            if spaced
                && (opens || closes || opening)
                && !it.mandatory_break
                && g.boundaries & u32::from(BOUNDARY_MANDATORY) == 0
            {
                g.boundaries =
                    (g.boundaries & !u32::from(BOUNDARY_LINE)) | u32::from(BOUNDARY_GLUE);
                it.break_ok = false;
            }
            spaced = false;
            opening = opens;
        }
    }

    /// A style boundary can bisect a single grapheme. Re-shape it as a
    /// unit once the last piece arrives. Keep distinct sizes on marks.
    pub(super) fn join_inline_cluster(
        &self,
        items: &mut Vec<PlacedGlyphItem>,
        split: usize,
        text: &str,
        vertical: bool,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let Some(font) = &self.font else {
            return Ok(());
        };
        let base = items[split - 1].glyph;
        let next = items[split].glyph;
        if base.cluster_start != next.cluster_start
            || base.cluster_end != next.cluster_end
            || base.font_index != next.font_index
            || (base.size.to_bits() != next.size.to_bits()
                && !matches!(next.codepoint,0xfe00..=0xfe0f|0xe0100..=0xe01ef))
        {
            return Ok(());
        }
        let start =
            items[..split].partition_point(|it| it.glyph.cluster_start < base.cluster_start);
        let end = split
            + items[split..]
                .iter()
                .take_while(|it| it.glyph.cluster_start == base.cluster_start)
                .count();
        if items[end - 1].glyph.end != base.cluster_end || start >= split {
            return Ok(());
        }
        let mut opts = ShapeOptions::new(base.size);
        opts.direction = if base.bidi_level & 1 == 1 {
            Direction::Rtl
        } else {
            Direction::Ltr
        };
        opts.style_flags = base.flags & (GLYPH_BOLD | GLYPH_ITALIC);
        opts.control = control;
        let (glyphs, _) = shape_run(font, base.font_index, text, &opts, vertical)?;
        let mut replacement = Vec::new();
        for sg in glyphs {
            let mut item = items[start].clone();
            let g = &mut item.glyph;
            g.glyph = sg.glyph;
            g.start = base.cluster_start + sg.start;
            g.end = base.cluster_start + sg.end;
            g.offset_x = sg.offset_x;
            g.offset_y = sg.offset_y;
            g.flags =
                (g.flags & !(crate::text::GLYPH_MISSING | crate::text::GLYPH_HIDDEN)) | sg.flags;
            g.advance = if vertical {
                -sg.advance_y
            } else {
                sg.advance_x
            }
            .round()
            .max(0.);
            if !replacement.is_empty() {
                item.break_ok = false;
                item.kern = 0.;
            }
            replacement.push(item);
        }
        items.splice(start..end, replacement);
        Ok(())
    }

    pub(super) fn shape_line_edges(
        &self,
        items: &[PlacedGlyphItem],
        start: usize,
        end: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Vec<PlacedGlyphItem>>> {
        let Some(font) = self.font.as_ref() else {
            return Ok(None);
        };
        if self.writing_mode.is_vertical() || end <= start {
            return Ok(None);
        }
        let left =
            start > 0 && !items[start - 1].is_space && adjacent(&items[start - 1], &items[start]);
        let right =
            end < items.len() && !items[end - 1].is_space && adjacent(&items[end - 1], &items[end]);
        if !left && !right {
            return Ok(None);
        }
        let mut result = Vec::new();
        for run in items[start..end].chunk_by(adjacent) {
            let first = run[0].glyph;
            let last = run[run.len() - 1].glyph;
            let touches_left = left && first.start == items[start].glyph.start;
            let touches_right = right && last.end == items[end - 1].glyph.end;
            if !(touches_left || touches_right)
                || first.cluster_start < first.start
                || last.cluster_end > last.end
                || first.start >= last.end
            {
                result.extend_from_slice(run);
                continue;
            }
            let raw = self
                .source
                .text_slice_controlled(first.node, first.start, last.end, control);
            if raw.len() != last.end - first.start {
                result.extend_from_slice(run);
                continue;
            }
            let mut opts = ShapeOptions::new(first.size);
            opts.direction = if first.bidi_level & 1 == 1 {
                Direction::Rtl
            } else {
                Direction::Ltr
            };
            opts.style_flags = first.flags & (GLYPH_BOLD | GLYPH_ITALIC);
            opts.control = control;
            let (shaped, kern) = shape_for_line(font, first.font_index, &raw, &opts, false)?;
            let spacing = self.source.style(first.node).letter_spacing;
            let mut i = 0;
            for (k, sg) in shaped.into_iter().enumerate() {
                let begin = first.start + sg.start;
                while i + 1 < run.len() && run[i].glyph.end <= begin {
                    i += 1;
                }
                let mut it = run[i].clone();
                it.kern = kern.get(k).copied().unwrap_or_default();
                let g = &mut it.glyph;
                g.glyph = sg.glyph;
                g.start = begin;
                g.end = first.start + sg.end;
                g.cluster_start = g.cluster_start.min(g.start);
                g.cluster_end = g.cluster_end.max(g.end);
                g.offset_x = sg.offset_x;
                g.offset_y = sg.offset_y;
                g.advance = (fitted_advance(sg.advance_x, g.size, g.flags) + spacing).max(0.);
                result.push(it);
            }
        }
        Ok(Some(result))
    }
}
