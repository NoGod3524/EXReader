// SPDX-License-Identifier: MIT

//! Vertical composition and horizontal groups inside a single ideographic cell.

use super::*;
use crate::graphics::PathVerb;

pub(super) fn digit_runs(run: &InlineRun, out: &mut Vec<InlineAtom>) {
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
    pub(super) fn compose_upright(
        &self,
        atom: &InlineAtom,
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
        let mut width = 0.0_f32;
        let mut ymin = f32::INFINITY;
        let mut ymax = f32::NEG_INFINITY;
        let mut parts = Vec::new();
        let mut options = ShapeOptions::new(em);
        options.control = control;
        options.direction = Direction::Ltr;
        for (byte, ch) in text.char_indices() {
            let (fi, gid) = self
                .font
                .as_ref()
                .and_then(|font| font.map_fallback(ch as u32))
                .unwrap_or((0, 0));
            let mut advance = em;
            if let Some(font) = self.font.as_ref() {
                let shaped =
                    font.shape_for_layout(fi, &text[byte..byte + ch.len_utf8()], &options, false)?;
                advance = shaped.iter().map(|g| g.advance_x).sum::<f32>().max(0.);
                for seg in font.glyph_outline_with_control(fi, gid, control)? {
                    let n = match seg.verb {
                        PathVerb::Move | PathVerb::Line => 1,
                        PathVerb::Quad => 2,
                        PathVerb::Cubic => 3,
                        PathVerb::Close => 0,
                    };
                    for point in &seg.points[..n] {
                        ymin = ymin.min(point.y as f32);
                        ymax = ymax.max(point.y as f32);
                    }
                }
            }
            parts.push((byte, ch, fi, gid, width));
            width += advance;
        }
        let scale = (em / width.max(em)).min(1.);
        let size = em * scale;
        let ink_center = if ymin <= ymax {
            (ymin + ymax) * size / 2000.0
        } else {
            0.0
        };
        for (byte, ch, fi, gid, offset) in parts {
            let first = byte == 0;
            let last = byte + ch.len_utf8() == text.len();
            items.push(PlacedGlyphItem {
                provider_break: None,
                rtl: false,
                changed_spelling: false,
                kern: 0.0,
                glyph: Glyph {
                    start: *source_start + byte,
                    end: *source_start + byte + ch.len_utf8(),
                    codepoint: ch as u32,
                    glyph: gid,
                    x: 0.,
                    baseline: 0.,
                    advance: if last { em } else { 0. },
                    size,
                    page: self.page,
                    node: *node,
                    color: style.color,
                    flags: GLYPH_VERTICAL | GLYPH_COMBINED | GLYPH_SHAPED,
                    clip_left: 0.,
                    clip_right: 0.,
                    line_height: style.leading(),
                    cluster_start: *source_start,
                    cluster_end: *source_end,
                    boundaries: if first {
                        u32::from(BOUNDARY_GRAPHEME | BOUNDARY_LINE)
                    } else {
                        0
                    },
                    font_index: fi,
                    offset_x: (offset - width * 0.5) * scale,
                    offset_y: -em * 0.5 - ink_center,
                    bidi_level: 0,
                },
                break_ok: first,
                mandatory_break: false,
                is_space: false,
                // Keep the original edge prohibitions when several
                // scalars become a single upright typographic unit.
                no_start: first
                    && (super::is_kinsoku_no_start(ch) || matches!(ch, '\u{2025}' | '\u{2026}')),
                no_end: last && super::is_kinsoku_no_end(ch),
                style_lang: style.lang.clone(),
                style_hyphens: HyphensMode::None,
                image_box: None,
            });
        }
        Ok(())
    }
}
