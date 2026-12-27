// SPDX-License-Identifier: MIT

//! Vertical composition and horizontal groups inside a single ideographic cell.

use super::*;
use crate::graphics::PathVerb;

/// Split off the parts of a text which share a cell of a column. Texts of
/// other elements never do.
pub(super) fn combine(run: InlineRun, out: &mut Vec<InlineAtom>) {
    match run.style.combine_upright {
        CombineUpright::Digits => return digit_runs(&run, out),
        CombineUpright::All => {
            let blank = |c: char| c <= ' ' || matches!(c, '\u{7f}' | '\u{a0}' | '\u{3000}');
            if run.text.chars().nth(4).is_none() && !run.text.contains(blank) {
                out.push(InlineAtom::Combined {
                    text: run.text,
                    node: run.node,
                    source_start: run.source_start,
                    source_end: run.source_end,
                    style: run.style,
                });
                return;
            }
        }
        CombineUpright::None => {}
    }
    out.push(InlineAtom::Text(run));
}

fn digit_runs(run: &InlineRun, out: &mut Vec<InlineAtom>) {
    let mut rest = run.text.as_str();
    let mut cursor = run.source_start;
    while !rest.is_empty() {
        let digits = rest.as_bytes()[0].is_ascii_digit();
        let len = rest
            .bytes()
            .take_while(|c| c.is_ascii_digit() == digits)
            .count();
        let (part, tail) = rest.split_at(len);
        if digits && (2..=usize::from(run.style.combine_digits)).contains(&len) {
            out.push(InlineAtom::Combined {
                text: part.to_owned(),
                node: run.node,
                source_start: cursor,
                source_end: cursor + len,
                style: run.style.clone(),
            });
        } else {
            out.push(InlineAtom::Text(InlineRun {
                text: part.to_owned(),
                node: run.node,
                source_start: cursor,
                source_end: cursor + len,
                style: run.style.clone(),
            }));
        }
        cursor += len;
        rest = tail;
    }
}

impl FlowBuilder<'_> {
    /// Lay a short horizontal text into one em of a column. It is shaped like
    /// a line, shrunk to the em and centered by its ink. The `context` holds
    /// the boundary flags and the bidi level of each scalar.
    pub(super) fn compose_upright(
        &self,
        atom: &InlineAtom,
        context: &[(u8, u32)],
        items: &mut Vec<PlacedGlyphItem>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let InlineAtom::Combined {
            text,
            node,
            source_start,
            source_end,
            style,
        } = atom
        else {
            return Ok(());
        };
        let em = style.font_size;
        let Some(font) = self.font.as_ref() else {
            return Ok(());
        };
        let families: Vec<_> = (style.family.split(','))
            .map(|name| name.trim().trim_matches(['\'', '"']))
            .filter(|name| !name.is_empty())
            .collect();
        let chapter = self.source.chapter_of(*node);
        let pick =
            |part: &str| font.pick_scoped_face(part, &families, style.bold, style.italic, chapter);
        // One face for the whole cell comes first.
        let shared = pick(text);
        let faces: Vec<_> = (text.char_indices())
            .map(|(at, ch)| {
                let face = shared.or_else(|| pick(&text[at..at + ch.len_utf8()]));
                (at, face.unwrap_or(0))
            })
            .collect();
        let own = (u32::from(style.bold) * GLYPH_BOLD) | (u32::from(style.italic) * GLYPH_ITALIC);
        let decoration = (u32::from(style.underline) * GLYPH_UNDERLINE)
            | (u32::from(style.strike) * GLYPH_STRIKE);
        let mut parts = Vec::new();
        for run in faces.chunk_by(|a, b| a.1 == b.1) {
            let (start, face) = run[0];
            let end = run[run.len() - 1].0;
            let end = text[end..]
                .chars()
                .next()
                .map_or(end, |c| end + c.len_utf8());
            let mut options = ShapeOptions::new(em);
            options.control = control;
            options.direction = Direction::Ltr;
            let synthetic = font.synthetic_style(face, own);
            options.style_flags = synthetic;
            let shaped =
                line_shape::shape_for_line(font, face, &text[start..end], &options, false)?;
            parts.extend(shaped.into_iter().map(|mut glyph| {
                glyph.start += start;
                glyph.end += start;
                glyph.flags |= synthetic | decoration;
                (face, glyph)
            }));
        }
        if let Some((_, last)) = parts.last_mut() {
            last.advance_x = (last.advance_x + style.letter_spacing).max(0.);
        }
        let width: f32 = parts.iter().map(|(_, glyph)| glyph.advance_x).sum();
        let scale = if width > em { em / width } else { 1. };
        let size = em * scale;
        let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
        for (face, glyph) in &parts {
            if glyph.flags & GLYPH_HIDDEN != 0 {
                continue;
            }
            let mut ink = [f32::INFINITY, f32::NEG_INFINITY];
            for segment in font.glyph_outline_with_control(*face, glyph.glyph, control)? {
                let points = match segment.verb {
                    PathVerb::Move | PathVerb::Line => 1,
                    PathVerb::Quad => 2,
                    PathVerb::Cubic => 3,
                    PathVerb::Close => 0,
                };
                for point in &segment.points[..points] {
                    let y = point.y as f32 * size / 1000.;
                    ink = [ink[0].min(y), ink[1].max(y)];
                }
            }
            // A blank glyph has an empty box on the baseline.
            let [bottom, top] = if ink[0] <= ink[1] { ink } else { [0.; 2] };
            (low, high) = (low.min(bottom), high.max(top));
        }
        if high < low {
            (low, high) = (0., 0.8 * size);
        }
        let center = -(em + low + high) / 2.;
        let mut pen = 0.;
        let count = parts.len();
        let scalars = text.char_indices();
        let starts: Vec<_> = scalars.map(|(at, _)| at).collect();
        for (i, (face, glyph)) in parts.into_iter().enumerate() {
            let ch = text[glyph.start..].chars().next().unwrap_or_default();
            let scalar = starts.partition_point(|&at| at < glyph.start);
            let (mut boundary, level) = context.get(scalar).copied().unwrap_or_default();
            if i > 0 {
                boundary &= !(BOUNDARY_GRAPHEME | BOUNDARY_LINE);
            }
            items.push(PlacedGlyphItem {
                provider_break: None,
                rtl: false,
                changed_spelling: false,
                glyph: Glyph {
                    start: *source_start + glyph.start,
                    end: *source_start + glyph.end,
                    codepoint: u32::from(ch),
                    glyph: glyph.glyph,
                    x: 0.,
                    baseline: 0.,
                    advance: if i + 1 == count { em } else { 0. },
                    size,
                    page: self.page,
                    node: *node,
                    color: style.color,
                    flags: glyph.flags | GLYPH_VERTICAL | GLYPH_COMBINED,
                    clip_left: 0.,
                    clip_right: 0.,
                    line_height: style.leading(),
                    cluster_start: *source_start,
                    cluster_end: *source_end,
                    boundaries: u32::from(boundary),
                    font_index: face,
                    offset_x: scale * (pen + glyph.offset_x - width / 2.),
                    offset_y: center + scale * glyph.offset_y,
                    bidi_level: level,
                },
                break_ok: boundary & BOUNDARY_LINE != 0,
                mandatory_break: false,
                is_space: false,
                // Keep the original edge prohibitions when several
                // scalars become a single upright typographic unit.
                no_start: i == 0
                    && (super::is_kinsoku_no_start(ch) || matches!(ch, '\u{2025}' | '\u{2026}')),
                no_end: i + 1 == count && super::is_kinsoku_no_end(ch),
                style_lang: style.lang.clone(),
                style_hyphens: HyphensMode::None,
                image_box: None,
            });
            pen += glyph.advance_x;
        }
        Ok(())
    }
}
