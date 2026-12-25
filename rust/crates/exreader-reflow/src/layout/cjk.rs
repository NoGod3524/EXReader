// SPDX-License-Identifier: MIT

//! Inline spacing for East Asian text. Provisional line measurements never
//! mutate the paragraph, so a new page can lay out the same text afresh.

use super::{
    FontSet, GLYPH_COMBINED, GLYPH_HIDDEN, GLYPH_VERTICAL, Glyph, PlacedGlyphItem, hyphen,
};

fn punctuation(cp: u32) -> bool {
    matches!(cp,0x2014..=0x2015 | 0x2018..=0x2019 | 0x201c..=0x201d | 0x2025..=0x2026 |
      0x3001..=0x3002 | 0x3008..=0x3011 | 0x3014..=0x301b |
      0xff01|0xff08|0xff09|0xff0c|0xff0e|0xff1a|0xff1b|0xff1f|0xff3b|0xff3d|0xff5b|0xff5d|0xff5f|0xff60)
}

fn eligible(g: &Glyph, font: Option<&FontSet>) -> bool {
    g.flags & (GLYPH_COMBINED | GLYPH_HIDDEN) == 0
        && punctuation(g.codepoint)
        && (g.advance - g.size).abs() < 0.01
        && g.size > 0.
        && (g.codepoint >= 0x3000 || font.is_some_and(|f| f.has_glyph(g.font_index, 0x3002)))
}

// The vertical pen advances downward. Clamp each trim independently to
// blank space on the appropriate side of the glyph. Terminal runs cannot
// share a horizontal em without risking overlapping upright outlines.
fn vertical_trim(items: &[PlacedGlyphItem], i: usize, font: Option<&FontSet>) -> (f32, f32) {
    let item = &items[i];
    let g = &item.glyph;
    if !eligible(g, font) || g.flags & super::GLYPH_SIDEWAYS != 0 {
        return (0., 0.);
    }
    let opens = i == 0 && item.no_end;
    let pair = items.get(i + 1).is_some_and(|right| {
        eligible(&right.glyph, font)
            && right.glyph.bidi_level == g.bidi_level
            && hyphen::separate(item, right)
    });
    if !(opens || pair) {
        return (0., 0.);
    }
    let Some((top, bottom)) = font.and_then(|f| f.vertical_ink(g)) else {
        return (0., 0.);
    };
    let budget = g.size * 0.5;
    let trailing = if pair {
        (g.advance - bottom).clamp(0., budget)
    } else {
        0.
    };
    let leading = if opens {
        top.clamp(0., budget - trailing)
    } else {
        0.
    };
    (leading + trailing, leading)
}

pub(super) fn gap(left: &PlacedGlyphItem, right: &PlacedGlyphItem) -> bool {
    let cjk = |g: &Glyph| {
        g.flags & (GLYPH_COMBINED | GLYPH_HIDDEN) == 0
            && (matches!(g.codepoint,0x3040..=0x30ff | 0x3400..=0x9fff|0xac00..=0xd7af|0xf900..=0xfaff|0x20000..=0x323af)
                || punctuation(g.codepoint))
    };
    let (a, b) = (&left.glyph, &right.glyph);
    cjk(a)
        && cjk(b)
        && a.bidi_level == b.bidi_level
        && hyphen::separate(left, right)
        && !(punctuation(a.codepoint) && punctuation(b.codepoint))
}

/// Accumulate the least possible width of the candidate line. A final
/// punctuation run shares one em, but an internal run keeps half an em
/// per mark. This also bounds the work for very long punctuation runs.
#[derive(Default)]
pub(super) struct Measure {
    room: f32,
    tail: usize,
}
impl Measure {
    pub(super) fn push(&mut self, items: &[PlacedGlyphItem], font: Option<&FontSet>) -> f32 {
        let i = items.len() - 1;
        let item = &items[i];
        let g = &item.glyph;
        if g.flags & GLYPH_VERTICAL != 0 {
            if i <= 1 {
                self.room = vertical_trim(items, 0, font).0;
            } else {
                self.room += vertical_trim(items, i - 1, font).0;
            }
            return self.room;
        }
        if !eligible(g, font) {
            self.tail = 0;
            return self.room;
        }
        let join = i > 0
            && self.tail > 0
            && items[i - 1].glyph.bidi_level == g.bidi_level
            && hyphen::separate(&items[i - 1], item);
        if join {
            if i == 1 && !items[0].no_end {
                self.room += items[0].glyph.size * 0.5;
            }
            self.tail += 1;
        } else {
            self.tail = 1;
        }
        if i > 0 || item.no_end {
            self.room += g.size * 0.5;
        }
        if self.tail < 2 && i > 0 {
            self.room - g.size * 0.5
        } else {
            self.room + self.tail.saturating_sub(2) as f32 * g.size * 0.5
        }
    }
}

pub(super) fn finish(
    items: &[PlacedGlyphItem],
    font: Option<&FontSet>,
    limit: f32,
) -> Option<Vec<PlacedGlyphItem>> {
    if !items.iter().any(|it| eligible(&it.glyph, font)) {
        return None;
    }
    let mut result = items.to_vec();
    if items[0].glyph.flags & GLYPH_VERTICAL != 0 {
        for (i, it) in result.iter_mut().enumerate() {
            let (trim, leading) = vertical_trim(items, i, font);
            it.glyph.advance -= trim;
            it.glyph.offset_y += leading;
        }
        return Some(result);
    }
    let end = items
        .iter()
        .rposition(|it| it.glyph.flags & GLYPH_HIDDEN == 0)?
        + 1;
    let mut tail = end;
    while tail > 0 {
        let g = &items[tail - 1].glyph;
        if !eligible(g, font)
            || (tail < end
                && (items[tail].glyph.bidi_level != g.bidi_level
                    || !hyphen::separate(&items[tail - 1], &items[tail])
                    || items[tail].glyph.size.to_bits() != g.size.to_bits()))
        {
            break;
        }
        tail -= 1;
    }
    let mut room = 0.;
    let mut width = 0.;
    for (i, it) in result.iter_mut().enumerate() {
        let g = &mut it.glyph;
        if eligible(g, font) {
            let adjacent = items.get(i + 1).is_some_and(|next| {
                eligible(&next.glyph, font)
                    && g.bidi_level == next.glyph.bidi_level
                    && hyphen::separate(&items[i], next)
            });
            if i >= tail && end - tail > 1 {
                g.advance = g.size / (end - tail) as f32;
            } else if adjacent || (i == 0 && it.no_end) {
                g.advance = g.size * 0.5;
                if !adjacent {
                    g.offset_x -= g.advance;
                }
            } else if i > 0 && i < tail {
                room += g.advance * 0.5;
            }
        }
        width += g.advance + it.kern;
    }
    if room > 0. && width > limit {
        let fraction = ((width - limit) / room).min(1.);
        for it in result.iter_mut().take(tail).skip(1) {
            if eligible(&it.glyph, font) {
                it.glyph.advance *= 1. - fraction * 0.5;
            }
        }
    }
    Some(result)
}
