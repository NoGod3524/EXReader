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
    let rtl = options.direction == Direction::Rtl;
    let mirrored = crate::text::FontSet::mirrored(text, options, vertical);
    let text = mirrored.as_deref().unwrap_or(text);
    let mut shaped = font.shape_with_metrics(face, text, options, vertical, fitted)?;
    keep_pen(&mut shaped);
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
        keep_pen(&mut shaped);
    }
    let kern = if vertical {
        Vec::new()
    } else {
        font.run_kerning(face, text, options, &shaped, fitted)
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

/// Preserve signed movements within a positive-width cluster. Layered
/// color glyphs may back up before painting, and a fitted vowel can have
/// a small negative residual. Only undo advances that collapse the cluster.
fn keep_pen(glyphs: &mut [crate::text::ShapedGlyph]) {
    for cluster in glyphs.chunk_by_mut(|a, b| a.start == b.start) {
        if !cluster.iter().any(|g| g.advance_x < 0.)
            || cluster.iter().map(|g| g.advance_x).sum::<f32>() > 0.
        {
            continue;
        }
        cluster[0].advance_x = cluster[0].advance_x.max(0.);
        let mut moved = 0.;
        for glyph in cluster.iter_mut().skip(1) {
            if glyph.advance_x > 0. {
                moved = 0.;
                continue;
            }
            if glyph.offset_x != 0. {
                glyph.offset_x += moved;
            }
            moved += std::mem::take(&mut glyph.advance_x);
        }
    }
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

/// The glyph of a mark which is shaped on its own in a column. It has no script
/// without text around it, and a font may offer vertical forms for one only.
pub(super) fn lone_glyph(font: &crate::text::FontSet, g: &crate::text::Glyph) -> u32 {
    let mut options = ShapeOptions::new(g.size);
    options.direction = if g.bidi_level & 1 == 1 {
        Direction::Rtl
    } else {
        Direction::Ltr
    };
    let text = char::from_u32(g.codepoint).map(String::from);
    let shaped = shape_for_line(
        font,
        g.font_index,
        &text.unwrap_or_default(),
        &options,
        true,
    );
    match shaped.as_deref() {
        Ok([lone]) => lone.glyph,
        _ => g.glyph,
    }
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

/// Whether a column first looks for a vertical form of a scalar.
fn alternates(codepoint: u32) -> bool {
    use icu_properties::{CodePointMapData, props::VerticalOrientation};
    CodePointMapData::<VerticalOrientation>::new().get32(codepoint)
        == VerticalOrientation::TransformedRotated
}

fn upright(item: &PlacedGlyphItem) -> bool {
    item.glyph.flags & (GLYPH_VERTICAL | GLYPH_SIDEWAYS) == GLYPH_VERTICAL
}

pub(super) fn adjacent(
    font: &crate::text::FontSet,
    a: &PlacedGlyphItem,
    b: &PlacedGlyphItem,
    mixed: impl Fn(&PlacedGlyphItem) -> bool,
) -> bool {
    let style = GLYPH_BOLD | GLYPH_ITALIC | GLYPH_UNDERLINE | GLYPH_STRIKE;
    let alone = GLYPH_GENERATED | crate::text::GLYPH_COMBINED | super::ruby::GLYPH_RUBY;
    // Upright text is shaped across its line-breaking opportunities.
    !(font.uses_layout_tables(a.glyph.font_index)
        && !upright(a)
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
            || a.glyph.cluster_start == b.glyph.cluster_start
            || ![a, b].iter().any(|&it| alternates(it.glyph.codepoint) && mixed(it)))
        && a.glyph.bidi_level == b.glyph.bidi_level
        && a.glyph.size.to_bits() == b.glyph.size.to_bits()
        && (a.glyph.flags | b.glyph.flags) & alone == 0
        && !a.mandatory_break
        && !b.mandatory_break
        && a.image_box.is_none()
        && b.image_box.is_none()
}

/// Items which are shaped together have one script as well.
pub(super) fn runs<'a>(
    font: &'a crate::text::FontSet,
    items: &'a [PlacedGlyphItem],
    mixed: impl Fn(&PlacedGlyphItem) -> bool + 'a,
) -> impl Iterator<Item = &'a [PlacedGlyphItem]> {
    let mut script = None;
    items.chunk_by(move |a, b| {
        let mut joined = adjacent(font, a, b, &mixed);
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

    /// Whether a mark is Chinese opening or closing punctuation for the space
    /// rules.
    fn spaced_mark(&self, codepoint: u32, face: usize) -> (bool, bool) {
        let chinese_quote = matches!(codepoint, 0x201c | 0x201d)
            && self.font.as_ref().is_some_and(|font| {
                font.has_glyph(face, codepoint) && font.has_glyph(face, 0x3002)
            });
        let opens =
            matches!(codepoint, 0xff08 | 0x300c | 0x300e) || (chinese_quote && codepoint == 0x201c);
        let closes = matches!(
            codepoint,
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
        ) || (chinese_quote && codepoint == 0x201d);
        (opens, closes)
    }

    /// Whether `protect_spaces` removes the line opportunity in front of the
    /// character at `at`, so that shaping does not end there either.
    pub(super) fn keeps_space(&self, text: &str, at: usize, face: usize) -> bool {
        let (before, rest) = text.split_at(at);
        let Some(next) = rest.chars().next().filter(|_| before.ends_with(' ')) else {
            return false;
        };
        let (opens, closes) = self.spaced_mark(u32::from(next), face);
        let last = before.trim_end_matches(' ').chars().next_back();
        opens || closes || last.is_some_and(|c| self.spaced_mark(u32::from(c), face).0)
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
            let (opens, closes) = self.spaced_mark(g.codepoint, g.font_index);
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
        let mixed = |it: &PlacedGlyphItem| self.mixed_orientation(it);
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
            g.glyph = sg.glyph;
            g.end = source_end;
            g.offset_x = sg.offset_x;
            g.offset_y = sg.offset_y;
            if upright && let Some(metrics) = font.column_glyph(g.font_index, g.glyph, g.size) {
                g.offset_x += metrics.origin[0];
                g.offset_y += metrics.origin[1];
            }
            g.flags =
                (g.flags & !(crate::text::GLYPH_MISSING | crate::text::GLYPH_HIDDEN)) | sg.flags;
            g.advance = if upright {
                (-sg.advance_y).max(0.)
            } else {
                sg.advance_x
            };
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
        let mixed = |it: &PlacedGlyphItem| self.mixed_orientation(it);
        let cuts = |at: usize| {
            at > 0
                && at < items.len()
                // An upright space ends a line inside a shaped run, whose
                // script the text behind it can decide.
                && (((!items[at - 1].is_space || upright(&items[at - 1]))
                    && adjacent(font, &items[at - 1], &items[at], mixed))
                    || (joining(scalars(&items[..at]).rev()) != 0
                        && joining(scalars(&items[at..])) != 0))
        };
        let (left, right) = (cuts(start), cuts(end));
        let dash = self.shown_hyphen(items, start..end, wrapped, control)?;
        // Measurement split upright text at every possible line break.
        // Only the breaks inside the final line can take part in vertical
        // kerning, ligatures and script-specific punctuation forms.
        let rejoins = |run: &[PlacedGlyphItem]| {
            run.windows(2).any(|pair| {
                let (left, right) = (&pair[0], &pair[1]);
                right.break_ok
                    && upright(left)
                    && (left.glyph.codepoint == 0xad
                        || (upright(right) && font.uses_layout_tables(left.glyph.font_index)))
            })
        };
        let rejoin = self.writing_mode.is_vertical() && rejoins(&items[start..end]);
        if !left && !right && dash.is_none() && !rejoin {
            return Ok(None);
        }
        let shown = dash.is_some();
        let mut line = items[start..end].to_vec();
        if let (Some(dash), Some(last)) = (dash, line.last_mut()) {
            *last = dash;
        }
        if rejoin {
            // X9 removes the soft hyphen from bidi resolution. Let it join
            // the preceding run, just as it would without a potential break.
            for i in 1..line.len() - 1 {
                if line[i].glyph.codepoint == 0xad
                    && upright(&line[i])
                    && line[i].glyph.bidi_level == u32::MAX
                {
                    line[i].glyph.bidi_level = line[i - 1].glyph.bidi_level;
                }
            }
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
                || (rejoin && rejoins(run))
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

#[cfg(test)]
mod tests {
    use super::keep_pen;
    use crate::text::ShapedGlyph;

    #[test]
    fn a_mark_which_takes_back_its_width_leaves_the_pen_in_place() {
        // A letter with two marks, and a second letter in the same ligature.
        let glyph = |advance_x, offset_x| ShapedGlyph {
            start: 0,
            end: 8,
            glyph: 1,
            advance_x,
            advance_y: 0.,
            offset_x,
            offset_y: 0.,
            flags: 0,
        };
        let mut layers = [glyph(-0.25, 0.), glyph(-0.25, 0.), glyph(12., 0.)];
        keep_pen(&mut layers);
        assert_eq!(layers.map(|g| g.advance_x), [-0.25, -0.25, 12.]);
        let mut vowel = [glyph(12., 0.), glyph(-0.5, -6.)];
        keep_pen(&mut vowel);
        assert_eq!(vowel.map(|g| g.advance_x), [12., -0.5]);
        let mut run = [
            glyph(12., 0.),
            glyph(-12., -10.),
            glyph(-12., 2.),
            glyph(12., 0.),
            glyph(-12., -11.),
        ];
        keep_pen(&mut run);
        let found = run.map(|g| (g.advance_x, g.offset_x));
        assert_eq!(
            found,
            [(12., 0.), (0., -10.), (0., -10.), (12., 0.), (0., -11.)]
        );
    }
}
