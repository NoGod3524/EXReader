// SPDX-License-Identifier: MIT
//! Shaping at a line boundary. Pair positioning, cursive attachments and
//! contextual forms on either side of an emergency break are independent.
use super::{Control, Direction, FlowBuilder, PlacedGlyphItem, Result, ShapeOptions};
use crate::text::{
    GLYPH_BOLD, GLYPH_GENERATED, GLYPH_ITALIC, GLYPH_SIDEWAYS, GLYPH_STRIKE, GLYPH_UNDERLINE,
    GLYPH_VERTICAL, script_of,
};

/// Shape a single layout run. The second vector is empty or contains the
/// horizontal movement before each glyph for pairs of a `kern` table.
pub fn shape_run(
    font: &crate::text::FontSet,
    face: usize,
    text: &str,
    options: &ShapeOptions<'_>,
    vertical: bool,
) -> Result<(Vec<crate::text::ShapedGlyph>, Vec<f32>)> {
    shape_run_with_metrics(font, face, text, options, vertical, false)
}

fn shape_run_with_metrics(
    font: &crate::text::FontSet,
    face: usize,
    text: &str,
    options: &ShapeOptions<'_>,
    vertical: bool,
    fitted: bool,
) -> Result<(Vec<crate::text::ShapedGlyph>, Vec<f32>)> {
    let arabic = |c: char| matches!(c, '\u{600}'..='\u{6ff}');
    let rtl = options.direction == Direction::Rtl;
    let mut shaped = if rtl && !vertical && text.contains('\u{200d}') && text.chars().any(arabic) {
        // Joiners between Arabic letters are transparent to ligature lookup.
        // Put them back behind the glyphs of their cluster.
        let between = |at: usize| {
            text[..at].chars().next_back().is_some_and(arabic)
                && text[at..].chars().nth(1).is_some_and(arabic)
        };
        let mut filtered = String::new();
        let mut offsets = Vec::new();
        for (i, c) in text.char_indices() {
            if c != '\u{200d}' || !between(i) {
                offsets.extend(i..i + c.len_utf8());
                filtered.push(c);
            }
        }
        offsets.push(text.len());
        offsets[0] = 0;
        let mut glyphs = font.shape_with_metrics(face, &filtered, options, false, fitted)?;
        for g in &mut glyphs {
            g.start = offsets[g.start];
            g.end = offsets[g.end];
        }
        for (at, _) in text
            .match_indices('\u{200d}')
            .filter(|(at, _)| between(*at))
        {
            let end = glyphs.partition_point(|g| g.start <= at);
            if let Some(left) = end.checked_sub(1).map(|left| glyphs[left]) {
                glyphs.insert(
                    end,
                    crate::text::ShapedGlyph {
                        glyph: 0,
                        advance_x: 0.,
                        advance_y: 0.,
                        offset_x: 0.,
                        offset_y: 0.,
                        flags: (left.flags & !crate::text::GLYPH_MISSING)
                            | crate::text::GLYPH_HIDDEN,
                        ..left
                    },
                );
            }
        }
        glyphs
    } else {
        font.shape_with_metrics(face, text, options, vertical, fitted)?
    };
    // Simple fonts measure each unsupported scalar separately. A cmap format
    // 14 alone enables shaping, so even an unmapped selector in such a font
    // shares the source range of the base.
    let layout = font.uses_layout_tables(face);
    if !vertical
        && !layout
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
        && shaped.iter().enumerate().any(|(i, g)| {
            (i == 0 || shaped[i - 1].start != g.start)
                && g.advance_x <= 0.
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
        shaped = font.shape_with_metrics(face, text, &plain, false, fitted)?;
    }
    let kern = if vertical {
        Vec::new()
    } else {
        font.run_kerning(face, text, options, &shaped)
    };
    if !layout {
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
/// Kerning is part of the advances of a font with layout tables. Pairs of
/// other fonts are looked up where their glyphs meet in a line.
pub(super) fn shape_for_line(
    font: &crate::text::FontSet,
    face: usize,
    text: &str,
    options: &ShapeOptions<'_>,
    vertical: bool,
) -> Result<Vec<crate::text::ShapedGlyph>> {
    let layout = font.uses_layout_tables(face);
    // Shapers do not mirror the text of a column.
    let mirrored = (vertical && options.direction == Direction::Rtl)
        .then(|| {
            let mirror = |c| char::from_u32(crate::text::bidi_mirror(u32::from(c))).unwrap_or(c);
            text.chars().map(mirror).collect::<String>()
        })
        .filter(|mirrored| mirrored.len() == text.len());
    let text = mirrored.as_deref().unwrap_or(text);
    let (mut shaped, kern) = if layout {
        shape_run_with_metrics(font, face, text, options, vertical, true)?
    } else {
        (
            font.unshaped_run(face, text, options, vertical)?,
            Vec::new(),
        )
    };
    if !vertical {
        if !layout {
            let bold = options.style_flags & GLYPH_BOLD != 0;
            font.fit_painted_advances(face, options.font_size, bold, false, &mut shaped)?;
        }
        for (glyph, shift) in shaped.iter_mut().zip(kern.into_iter().skip(1)) {
            glyph.advance_x += shift;
        }
    }
    Ok(shaped)
}

/// The nearest scalar which decides on the joining form of a neighbour.
pub(super) fn joining(mut scalars: impl Iterator<Item = u32>) -> u32 {
    use icu_properties::{CodePointMapData, props::JoiningType};
    let types = CodePointMapData::<JoiningType>::new();
    scalars
        .find(|cp| types.get32(*cp) != JoiningType::Transparent)
        .filter(|cp| matches!(cp, 0x600..=0x8ff | 0x200d))
        .unwrap_or(0)
}

pub(super) fn scalars(items: &[PlacedGlyphItem]) -> impl DoubleEndedIterator<Item = u32> {
    items.iter().map(|it| it.glyph.codepoint)
}

/// The shaper paints invisible controls as spaces. Layout keeps the glyphs
/// which the font maps them to.
pub(super) fn painted(
    font: &crate::text::FontSet,
    face: usize,
    text: &str,
    shaped: &[crate::text::ShapedGlyph],
    at: usize,
) -> u32 {
    let glyph = &shaped[at];
    let hidden = |g: &crate::text::ShapedGlyph| g.flags & crate::text::GLYPH_HIDDEN != 0;
    if !hidden(glyph) || !font.uses_layout_tables(face) {
        return glyph.glyph;
    }
    let before = shaped[..at].iter().rev();
    let before = before.take_while(|g| g.start == glyph.start);
    let nth = before.filter(|g| hidden(g)).count();
    let cluster = &text[glyph.start..glyph.end];
    let mut controls = cluster.chars().filter(|c| crate::text::hidden(*c));
    let control = controls.nth(nth).or_else(|| cluster.chars().next());
    font.nominal_glyph(face, control.map_or(0x20, u32::from))
}

/// Whether a column first looks for a vertical form of a scalar.
fn alternates(codepoint: u32) -> bool {
    use icu_properties::{CodePointMapData, props::VerticalOrientation};
    CodePointMapData::<VerticalOrientation>::new().get32(codepoint)
        == VerticalOrientation::TransformedRotated
}

pub(super) fn adjacent(
    font: &crate::text::FontSet,
    a: &PlacedGlyphItem,
    b: &PlacedGlyphItem,
    mixed: bool,
) -> bool {
    let style = GLYPH_BOLD | GLYPH_ITALIC | GLYPH_UNDERLINE | GLYPH_STRIKE;
    // Upright text is shaped across its line-breaking opportunities.
    let upright = a.glyph.flags & (GLYPH_VERTICAL | GLYPH_SIDEWAYS) == GLYPH_VERTICAL;
    !(font.uses_layout_tables(a.glyph.font_index)
        && !upright
        && b.glyph.boundaries & u32::from(crate::text::BOUNDARY_LINE) != 0)
        && a.glyph.codepoint != 9
        && b.glyph.codepoint != 9
        && (a.glyph.node == b.glyph.node
            || (a.glyph.end == b.glyph.start
                && a.glyph.color == b.glyph.color
                && (a.glyph.flags ^ b.glyph.flags) & style == 0))
        && a.glyph.font_index == b.glyph.font_index
        && (a.glyph.flags ^ b.glyph.flags) & GLYPH_SIDEWAYS == 0
        // Clusters which may rotate are shaped one by one.
        && (a.glyph.flags & GLYPH_VERTICAL == 0
            || !mixed
            || a.glyph.cluster_start == b.glyph.cluster_start
            || !(alternates(a.glyph.codepoint) || alternates(b.glyph.codepoint)))
        && a.glyph.bidi_level == b.glyph.bidi_level
        && a.glyph.size.to_bits() == b.glyph.size.to_bits()
        && (a.glyph.flags | b.glyph.flags) & (GLYPH_GENERATED | super::ruby::GLYPH_RUBY) == 0
        && !a.mandatory_break
        && !b.mandatory_break
        && a.image_box.is_none()
        && b.image_box.is_none()
}

/// Items which are shaped together have one script as well.
pub(super) fn runs<'a>(
    font: &'a crate::text::FontSet,
    items: &'a [PlacedGlyphItem],
    mixed: bool,
) -> impl Iterator<Item = &'a [PlacedGlyphItem]> {
    let mut script = None;
    items.chunk_by(move |a, b| {
        let mut joined = adjacent(font, a, b, mixed);
        if joined && font.uses_layout_tables(a.glyph.font_index) {
            script = script_of(a.glyph.codepoint).or(script);
            let next = script_of(b.glyph.codepoint);
            joined = script.is_none() || next.is_none() || script == next;
        }
        if !joined {
            script = None;
        }
        joined
    })
}

/// Removed controls at the start of a styled run belong to the shaping run in
/// front of them.
pub(super) fn adopt_controls(
    font: &crate::text::FontSet,
    items: &mut [PlacedGlyphItem],
    first: usize,
) {
    let style = GLYPH_BOLD | GLYPH_ITALIC | GLYPH_SIDEWAYS | GLYPH_VERTICAL;
    let ends_run =
        |glyph: &crate::text::Glyph| glyph.boundaries & u32::from(crate::text::BOUNDARY_LINE) != 0;
    for at in first.max(1)..items.len() {
        if items[at].glyph.bidi_level != u32::MAX || ends_run(&items[at].glyph) {
            continue;
        }
        let adopted =
            |it: &PlacedGlyphItem| it.glyph.bidi_level == u32::MAX && !ends_run(&it.glyph);
        let base = items[..at].iter().rposition(|it| !adopted(it));
        let left = &items[base.unwrap_or(0)];
        let source = left.glyph;
        let apart = left.mandatory_break
            || left.image_box.is_some()
            || source.codepoint == 9
            || source.flags & (super::ruby::GLYPH_RUBY | crate::text::GLYPH_COMBINED) != 0
            || !font.uses_layout_tables(source.font_index);
        if apart {
            continue;
        }
        let glyph = &mut items[at].glyph;
        glyph.flags = (glyph.flags & !style) | (source.flags & style) | crate::text::GLYPH_SHAPED;
        glyph.glyph = font.nominal_glyph(source.font_index, glyph.codepoint);
    }
}

/// Letter spacing follows the last glyph of every visible cluster.
pub(super) fn track(items: &mut [PlacedGlyphItem], spacing: f32) {
    if spacing == 0. {
        return;
    }
    for at in 0..items.len() {
        let ends = (items.get(at + 1)).is_none_or(|next| super::hyphen::separate(&items[at], next));
        let glyph = &mut items[at].glyph;
        if ends && glyph.flags & crate::text::GLYPH_HIDDEN == 0 {
            glyph.advance = (glyph.advance + spacing).max(0.);
        }
    }
}

/// Kerning in front of the item `at` if it follows its neighbour in a line.
pub(super) fn kerning(
    font: Option<&crate::text::FontSet>,
    items: &[PlacedGlyphItem],
    at: usize,
) -> f32 {
    let (Some(font), Some(left)) = (font, at.checked_sub(1)) else {
        return 0.;
    };
    let (left, right) = (&items[left].glyph, &items[at].glyph);
    if (left.flags | right.flags) & super::ruby::GLYPH_RUBY != 0 {
        return 0.;
    }
    font.line_kerning(left, right)
}

impl FlowBuilder<'_> {
    pub(super) fn mixed_orientation(&self, item: &PlacedGlyphItem) -> bool {
        let style = self.source.style(item.glyph.node);
        style.text_orientation == super::TextOrientation::Mixed
    }

    /// Layout-only Chinese punctuation rules. Do not change the Unicode
    /// boundary map exposed by the standalone analyzer.
    pub(super) fn protect_spaces(&self, items: &mut [PlacedGlyphItem], head: &str) {
        use crate::text::{BOUNDARY_GLUE, BOUNDARY_LINE, BOUNDARY_MANDATORY};
        let mut spaced = head.ends_with(' ');
        let mut opening = match head.trim_end_matches(' ').chars().next_back() {
            Some('\u{201c}') => {
                let index = items.first().map(|it| it.glyph.font_index);
                (self.font.as_ref().zip(index)).is_some_and(|(f, i)| f.has_glyph(i, 0x3002))
            }
            last => matches!(last, Some('（' | '「' | '『')),
        };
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

    /// A style boundary can bisect a single grapheme. Shape its controls with
    /// the base, keeping a separately sized visible mark in its own run.
    pub(super) fn join_inline_cluster(
        &self,
        items: &mut Vec<PlacedGlyphItem>,
        split: usize,
        text: &str,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let previous = items[split - 1].glyph;
        let next = items[split].glyph;
        let start =
            items[..split].partition_point(|it| it.glyph.cluster_start < previous.cluster_start);
        let end = split
            + items[split..]
                .iter()
                .take_while(|it| it.glyph.cluster_start == next.cluster_start)
                .count();
        // A hidden inline element can leave a gap in the source offsets.
        // The shaping text omits it, but selection spans the entire grapheme.
        if previous.end < next.start {
            for item in &mut items[start..split] {
                item.glyph.cluster_end = next.cluster_end;
            }
            for item in &mut items[split..end] {
                item.glyph.cluster_start = previous.cluster_start;
            }
        } else if previous.cluster_start != next.cluster_start
            || previous.cluster_end != next.cluster_end
        {
            return Ok(());
        }
        let base = items[start].glyph;
        let Some(font) = self
            .font
            .as_ref()
            .filter(|f| f.uses_layout_tables(base.font_index))
        else {
            return Ok(());
        };
        if items[end - 1].glyph.end != base.cluster_end {
            return Ok(());
        }
        // Only controls in the first cluster can cross a change in style.
        // Later clusters continue the run that started before their base.
        let mixed = self.mixed_orientation(&items[start]);
        if start > 0
            && next.bidi_level != u32::MAX
            && !adjacent(font, &items[start], &items[split], mixed)
            && runs(font, &items[start - 1..=start], mixed)
                .next()
                .is_some_and(|run| run.len() == 2)
        {
            return Ok(());
        }
        let end = start
            + items[start..end]
                .iter()
                .take_while(|item| {
                    let g = item.glyph;
                    g.flags & crate::text::GLYPH_HIDDEN != 0
                        || (g.font_index == base.font_index
                            && g.size.to_bits() == base.size.to_bits())
                })
                .count();
        let source_end = items[end - 1].glyph.end;
        if source_end <= base.end {
            return Ok(());
        }
        let remaining = base.cluster_end.saturating_sub(source_end);
        let Some(text) = text.get(..text.len().saturating_sub(remaining)) else {
            return Ok(());
        };
        let mut opts = ShapeOptions::new(base.size);
        opts.direction = if base.bidi_level != u32::MAX && base.bidi_level & 1 == 1 {
            Direction::Rtl
        } else {
            Direction::Ltr
        };
        opts.style_flags = base.flags & (GLYPH_BOLD | GLYPH_ITALIC);
        opts.control = control;
        let upright = base.flags & (GLYPH_VERTICAL | GLYPH_SIDEWAYS) == GLYPH_VERTICAL;
        let glyphs = shape_for_line(font, base.font_index, text, &opts, upright)?;
        let mut replacement = Vec::new();
        for (at, sg) in glyphs.iter().enumerate() {
            let mut item = items[start].clone();
            let g = &mut item.glyph;
            g.glyph = painted(font, base.font_index, text, &glyphs, at);
            g.end = source_end;
            g.offset_x = sg.offset_x;
            g.offset_y = sg.offset_y;
            if upright && let Some(metrics) = font.column_glyph(g.font_index, g.glyph, g.size) {
                g.offset_x += metrics.origin[0];
                g.offset_y += metrics.origin[1];
            }
            g.flags =
                (g.flags & !(crate::text::GLYPH_MISSING | crate::text::GLYPH_HIDDEN)) | sg.flags;
            g.advance = if upright { -sg.advance_y } else { sg.advance_x }.max(0.);
            if at > 0 {
                item.break_ok = false;
                if sg.flags & crate::text::GLYPH_SHAPED != 0 {
                    item.glyph.boundaries = 0;
                }
            }
            replacement.push(item);
        }
        if source_end == base.cluster_end {
            track(
                &mut replacement,
                self.source.style(base.node).letter_spacing,
            );
        }
        items.splice(start..end, replacement);
        Ok(())
    }

    /// Shape the edges of a line without the text beyond them. A soft hyphen
    /// at the end of a `wrapped` line becomes visible. There is no result if
    /// the line needs no change.
    pub(super) fn finish_line(
        &self,
        items: &[PlacedGlyphItem],
        start: usize,
        end: usize,
        wrapped: bool,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Vec<PlacedGlyphItem>>> {
        let Some(font) = self.font.as_ref() else {
            return Ok(None);
        };
        if end <= start {
            return Ok(None);
        }
        let mixed = self.mixed_orientation(&items[start]);
        let cuts = |at: usize| {
            at > 0
                && at < items.len()
                && ((!items[at - 1].is_space && adjacent(font, &items[at - 1], &items[at], mixed))
                    || (joining(scalars(&items[..at]).rev()) != 0
                        && joining(scalars(&items[at..])) != 0))
        };
        let (left, right) = (cuts(start), cuts(end));
        let last = &items[end - 1];
        let dash = if wrapped
            && end < items.len()
            && last.glyph.codepoint == 0xad
            && last.style_hyphens != super::HyphensMode::None
        {
            self.soft_hyphen(&items[start..end], control)?
        } else {
            None
        };
        if !left && !right && dash.is_none() {
            return Ok(None);
        }
        let shown = dash.is_some();
        let mut line = items[start..end].to_vec();
        if let (Some(dash), Some(last)) = (dash, line.last_mut()) {
            *last = dash;
        }
        let mut result = Vec::with_capacity(line.len());
        let mut high = 0;
        for run in runs(font, &line, mixed) {
            let low = high;
            high += run.len();
            let first = run[0].glyph;
            let last = run[run.len() - 1].glyph;
            let shown = shown && high == line.len();
            let context = [
                joining(scalars(&line[..low]).rev()),
                joining(scalars(&line[high..])),
            ];
            let original = [
                joining(scalars(&items[..start + low]).rev()),
                joining(scalars(&items[start + high..])),
            ];
            let changed = shown
                || (left && low == 0)
                || (right && high == line.len())
                || (first.bidi_level & 1 == 1 && context != original);
            let source_end = if shown { last.start } else { last.end };
            if !changed
                || first.cluster_start < first.start
                || last.cluster_end > last.end
                || first.start >= last.end
            {
                result.extend_from_slice(run);
                continue;
            }
            let raw =
                self.source
                    .text_slice_controlled(first.node, first.start, source_end, control);
            if raw.len() != source_end - first.start {
                result.extend_from_slice(run);
                continue;
            }
            let mut text = super::ligatures::Display::default();
            text.original(&raw, first.start);
            if shown && let Some(dash) = char::from_u32(last.codepoint) {
                text.replaced(dash.encode_utf8(&mut [0; 4]), last.start, last.end);
            }
            result.extend(text.shape(self, run, &run[0], context, control)?);
        }
        if shown && let Some(last) = result.last_mut() {
            last.glyph.codepoint = 0xad;
        }
        Ok(Some(result))
    }
}
