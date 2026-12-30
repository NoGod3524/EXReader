// SPDX-License-Identifier: MIT

//! Inline spacing for East Asian text. Provisional line measurements never
//! mutate the paragraph, so a new page can lay out the same text afresh.

use super::{
    FontSet, GLYPH_COMBINED, GLYPH_HIDDEN, GLYPH_SIDEWAYS, GLYPH_VERTICAL, Glyph, InlineAtom,
    PlacedGlyphItem, hyphen, line_shape,
};
use crate::text::script_of;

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

fn cjk(cp: u32) -> bool {
    matches!(cp, 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x2ee5f |
      0x2f800..=0x2fa1f | 0x30000..=0x3347f | 0x3001..=0x303f | 0xfe10..=0xfe1f |
      0xfe30..=0xfe4f | 0xff00..=0xffef | 0x2018..=0x201d | 0x2026 | 0x2014 | 0x2015 | 0xb7)
}

fn han(cp: u32) -> bool {
    matches!(cp, 0x3400..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x3347f)
}

/// Han text selects East Asian spacing for all text around it, up to the next
/// picture or markup break and behind the source offset `from`. Text in front
/// of the items or behind them counts as well, as told by `around`. Returns the
/// source range it applies to.
pub(super) fn paragraph(
    items: &[PlacedGlyphItem],
    at: usize,
    from: usize,
    around: [bool; 2],
) -> (std::ops::Range<usize>, bool) {
    let edge = |it: &PlacedGlyphItem| it.image_box.is_some() || it.markup_break();
    if edge(&items[at]) {
        return (0..0, false);
    }
    let start = items[..at].iter().rposition(edge).map_or(0, |i| i + 1);
    let end = items[at..].iter().position(edge).map(|i| at + i);
    let text = &items[start..end.unwrap_or(items.len())];
    (
        items[at].glyph.cluster_start..end.map_or(usize::MAX, |i| items[i].glyph.cluster_start),
        (start == 0 && around[0])
            || (end.is_none() && around[1])
            || (text.iter()).any(|it| it.glyph.start >= from && han(it.glyph.codepoint)),
    )
}

/// Whether the text up to the first picture or markup break contains Han.
/// Breaks in front of all text do not end a line.
pub(super) fn opens_paragraph(atoms: &[InlineAtom], around: [bool; 2]) -> bool {
    let mut atoms = atoms.iter();
    let leading = |atom: &&InlineAtom| matches!(atom, InlineAtom::Break { .. });
    let first = atoms.by_ref().find(|atom| !leading(atom));
    around[0] || reaches_han(first.into_iter().chain(atoms), around[1])
}

/// Whether the text behind the last picture or markup break contains Han, or
/// `before` if there is none of them.
pub(super) fn ends_in_han(atoms: &[InlineAtom], before: bool) -> bool {
    reaches_han(atoms.iter().rev(), before)
}

fn reaches_han<'a>(atoms: impl Iterator<Item = &'a InlineAtom>, beyond: bool) -> bool {
    for atom in atoms {
        match atom {
            InlineAtom::Text(run) if has_han(&run.text) => return true,
            InlineAtom::Combined { text, .. } if has_han(text) => return true,
            InlineAtom::Image { .. } | InlineAtom::Break { .. } => return false,
            _ => {}
        }
    }
    beyond
}

pub(super) fn has_han(text: &str) -> bool {
    text.chars().any(|c| han(u32::from(c)))
}

pub(super) fn gap(left: &PlacedGlyphItem, right: &PlacedGlyphItem) -> bool {
    let (a, b) = (&left.glyph, &right.glyph);
    (a.flags | b.flags) & (GLYPH_COMBINED | GLYPH_HIDDEN) == 0
        && cjk(a.codepoint)
        && cjk(b.codepoint)
        && a.bidi_level == b.bidi_level
        // Neighbours in a right-to-left line are in reverse order.
        && (hyphen::separate(left, right) || hyphen::separate(right, left))
        && !(punctuation(a.codepoint) && punctuation(b.codepoint))
}

fn opening(cp: u32) -> bool {
    matches!(
        cp,
        0x2018
            | 0x201c
            | 0x3008
            | 0x300a
            | 0x300c
            | 0x300e
            | 0x3010
            | 0x3014
            | 0x3016
            | 0x3018
            | 0x301a
            | 0xff08
            | 0xff3b
            | 0xff5b
            | 0xff5f
    )
}

// Space above half an em which a mark can still give up. Curly quotes and
// dashes also occur in Latin text and require a face with CJK punctuation.
// Upright marks in a column only give up blank space, on the side of the
// `leading` edge or behind their ink. Mark by mark, `alone` ignores a vertical form
// which the font only has for the script of other text.
fn room(g: &Glyph, advance: f32, font: Option<&FontSet>, leading: bool, alone: bool) -> f32 {
    if g.flags & (GLYPH_COMBINED | GLYPH_HIDDEN) != 0
        || !punctuation(g.codepoint)
        || g.size <= 0.
        || advance > g.size + 0.01
        || advance < g.size * 0.5 - 0.01
        || (g.codepoint < 0x3000 && !font.is_some_and(|f| f.has_glyph(g.font_index, 0x3002)))
    {
        return 0.;
    }
    let room = (advance - g.size * 0.5).max(0.);
    if g.flags & (GLYPH_VERTICAL | GLYPH_SIDEWAYS) != GLYPH_VERTICAL {
        return room;
    }
    let ink = font.and_then(|f| {
        let mut g = *g;
        if alone {
            g.glyph = line_shape::lone_glyph(f, &g);
        }
        f.vertical_ink(&g)
    });
    ink.map_or(0., |[top, bottom]| {
        room.min(if leading { top } else { advance - bottom }.max(0.))
    })
}

/// A punctuation mark which stands upright in a column.
pub(super) fn upright_mark(item: &PlacedGlyphItem) -> bool {
    let glyph = &item.glyph;
    glyph.flags & (GLYPH_VERTICAL | GLYPH_SIDEWAYS) == GLYPH_VERTICAL
        && punctuation(glyph.codepoint)
}

/// Lines are fitted to text which is shaped between two break opportunities.
/// Whether nothing there gives a script to the mark at `at`.
fn alone(items: &[PlacedGlyphItem], at: usize) -> bool {
    const ORIENTATION: u32 = GLYPH_VERTICAL | GLYPH_SIDEWAYS;
    let own = &items[at].glyph;
    if own.flags & ORIENTATION != GLYPH_VERTICAL || !punctuation(own.codepoint) {
        return false;
    }
    let joined = |it: &&PlacedGlyphItem| {
        let g = &it.glyph;
        g.font_index == own.font_index
            && g.size.to_bits() == own.size.to_bits()
            && g.flags & ORIENTATION == GLYPH_VERTICAL
            && g.color == own.color
            && g.bidi_level == own.bidi_level
    };
    let mut open = !items[at].break_ok;
    let before = items[..at].iter().rev().take_while(joined);
    let before = before.take_while(|it| std::mem::replace(&mut open, !it.break_ok));
    let after = items[at + 1..].iter().take_while(|it| !it.break_ok);
    let scripted = |it: &PlacedGlyphItem| script_of(it.glyph.codepoint).is_some();
    !before.chain(after.take_while(joined)).any(scripted)
}

fn adjacent(left: &PlacedGlyphItem, right: &PlacedGlyphItem, font: Option<&FontSet>) -> bool {
    eligible(&left.glyph, font)
        && eligible(&right.glyph, font)
        && !right.mandatory_break
        && left.glyph.bidi_level == right.glyph.bidi_level
        && hyphen::separate(left, right)
}

// The final run of marks shares a single em.
fn terminal_run(items: &[PlacedGlyphItem], end: usize, font: Option<&FontSet>) -> usize {
    let mut tail = end;
    // A shared em would stack the ink of marks in a column.
    let vertical = |it: &PlacedGlyphItem| it.glyph.flags & GLYPH_VERTICAL != 0;
    while tail > 0
        && !vertical(&items[tail - 1])
        && eligible(&items[tail - 1].glyph, font)
        && (tail == end
            || (adjacent(&items[tail - 1], &items[tail], font)
                && items[tail].glyph.size.to_bits() == items[tail - 1].glyph.size.to_bits()))
    {
        tail -= 1;
    }
    tail
}

#[derive(Clone, Copy)]
enum Measure {
    Provisional,
    Line,
    FirstCluster,
}

// Trim adjacent and edge marks, then take any remaining excess over `limit`
// from the marks in reading order. Returns the width of the line.
fn arrange(
    items: &[PlacedGlyphItem],
    font: Option<&FontSet>,
    limit: Option<f32>,
    mut output: Option<&mut [PlacedGlyphItem]>,
    measure: Measure,
) -> f32 {
    let visible = |it: &PlacedGlyphItem| it.glyph.flags & GLYPH_HIDDEN == 0;
    let first = items.iter().position(visible).unwrap_or(items.len());
    let end = items.iter().rposition(visible).map_or(first, |i| i + 1);
    let tail = terminal_run(items, end, font).max(first);
    let mut width = 0.;
    let mut spare = 0.;
    // A float slot needs only the first cluster, but a neighbouring mark
    // or a terminal punctuation run can change that cluster's advance.
    let count = match (measure, items.first()) {
        (Measure::FirstCluster, Some(head)) => items
            .iter()
            .take_while(|it| it.glyph.cluster_start == head.glyph.cluster_start)
            .count(),
        _ => items.len(),
    };
    for (i, it) in items[..count].iter().enumerate() {
        let g = &it.glyph;
        let alone = matches!(measure, Measure::Provisional) && alone(items, i);
        let mut advance = g.advance;
        if items
            .get(i + 1)
            .is_some_and(|next| adjacent(it, next, font))
        {
            advance -= room(g, advance, font, false, alone);
        }
        if i == first && opening(g.codepoint) {
            let take = room(g, advance, font, true, alone);
            advance -= take;
            if let Some(out) = output.as_deref_mut() {
                if g.flags & (GLYPH_VERTICAL | GLYPH_SIDEWAYS) == GLYPH_VERTICAL {
                    out[i].glyph.offset_y += take;
                } else {
                    out[i].glyph.offset_x -= take;
                }
            }
        }
        if i >= tail && i < end && end - tail > 1 {
            advance = g.size / (end - tail) as f32;
        }
        width += advance + line_shape::kerning(font, items, i);
        if i > first && i < tail {
            spare += room(g, advance, font, false, alone);
        }
        if let Some(out) = output.as_deref_mut() {
            out[i].glyph.advance = advance;
        }
    }
    if let Some(limit) = limit
        && width > limit
    {
        let mut shrink = spare.min(width - limit);
        width -= shrink;
        if let Some(out) = output
            && first < tail
        {
            for it in &mut out[first + 1..tail] {
                let take = shrink.min(room(&it.glyph, it.glyph.advance, font, false, false));
                it.glyph.advance -= take;
                shrink -= take;
            }
        }
    }
    width
}

/// Preferred width of text without line breaks. A pair at its start gives up
/// the space of the opening mark twice, as in the measurement of the SDK.
pub(super) fn unwrapped_width(items: &[PlacedGlyphItem], font: Option<&FontSet>) -> f64 {
    let (mut width, mut trailing) = (0_f64, 0_f64);
    // Closing marks at the end share a single em.
    let (mut marks, mut marked, mut em) = (0, 0_f64, 0_f64);
    for (i, it) in items.iter().enumerate() {
        let g = &it.glyph;
        let left = i.checked_sub(1).map(|left| &items[left]);
        let joined = left
            .filter(|left| adjacent(left, it, font))
            .map_or(0., |left| {
                room(
                    &left.glyph,
                    left.glyph.advance,
                    font,
                    false,
                    alone(items, i - 1),
                )
            });
        let mut advance = g.advance + line_shape::kerning(font, items, i) - joined;
        let alone = alone(items, i);
        if i == 0 && opening(g.codepoint) {
            advance -= room(g, g.advance, font, true, alone);
        }
        let advance = f64::from(advance);
        let visible = g.flags & GLYPH_HIDDEN == 0;
        if room(g, g.advance, font, false, alone) > 0. {
            if joined == 0. {
                (marks, marked) = (0, 0.);
            }
            marks += 1;
            marked += advance;
            em = f64::from(g.size);
        } else if visible && !it.is_space {
            (marks, marked) = (0, 0.);
        }
        width += advance;
        if it.is_space {
            trailing += advance;
        } else if visible {
            trailing = 0.;
        }
    }
    width - trailing - if marks > 1 { marked - em } else { 0. }
}

/// Decides whether a horizontal candidate line may hold its last item.
#[derive(Default)]
pub(super) struct Fit {
    /// The candidate ends in a pooled run, so another mark adds no width.
    pooled: bool,
}
impl Fit {
    pub(super) fn accepts(
        &mut self,
        items: &[PlacedGlyphItem],
        font: Option<&FontSet>,
        available: f32,
        east_asian: bool,
    ) -> bool {
        let n = items.len();
        // Only distinguish zero, one, two or more than two trailing marks.
        // Keep hidden items in this suffix because they interrupt a run.
        let suffix = &items[n.saturating_sub(3)..];
        let run = suffix.len() - terminal_run(suffix, suffix.len(), font);
        if self.pooled && run > 2 {
            return true;
        }
        self.pooled = false;
        if arrange(items, font, None, None, Measure::Provisional) <= available + 0.001 {
            self.pooled = run > 1;
            return true;
        }
        if n < 2 || !east_asian {
            return false;
        }
        // Keep the existing line if its gaps can absorb the remaining space
        // without exceeding 8% of an em each. Otherwise compress the marks.
        let previous = &items[..n - 1];
        let mut gaps = 0;
        let mut cap = f32::INFINITY;
        for pair in previous.windows(2).filter(|w| gap(&w[0], &w[1])) {
            cap = cap.min(0.08 * pair[0].glyph.size.min(pair[1].glyph.size));
            gaps += 1;
        }
        if gaps > 0
            && available - arrange(previous, font, None, None, Measure::Provisional)
                <= cap * gaps as f32 + 0.001
        {
            return false;
        }
        arrange(items, font, Some(available), None, Measure::Provisional) <= available + 0.001
    }
}

/// The compression of a segment between two break opportunities, where marks
/// can give up only what they can give up alone.
pub(super) fn segment(
    items: &[PlacedGlyphItem],
    font: Option<&FontSet>,
) -> Option<Vec<PlacedGlyphItem>> {
    if !items.iter().any(|it| punctuation(it.glyph.codepoint)) {
        return None;
    }
    let mut result = items.to_vec();
    arrange(items, font, None, Some(&mut result), Measure::Provisional);
    Some(result)
}

pub(super) fn first_cluster_width(items: &[PlacedGlyphItem], font: Option<&FontSet>) -> f32 {
    arrange(items, font, None, None, Measure::FirstCluster)
}

/// Width of a finished line whose marks may be compressed to `limit`.
pub(super) fn line_width(
    items: &[PlacedGlyphItem],
    font: Option<&FontSet>,
    limit: f32,
    east_asian: bool,
) -> f32 {
    arrange(
        items,
        font,
        east_asian.then_some(limit),
        None,
        Measure::Line,
    )
}

pub(super) fn finish(
    items: &[PlacedGlyphItem],
    font: Option<&FontSet>,
    limit: f32,
    east_asian: bool,
) -> Option<Vec<PlacedGlyphItem>> {
    if !items.iter().any(|it| punctuation(it.glyph.codepoint)) {
        return None;
    }
    let mut result = items.to_vec();
    arrange(
        items,
        font,
        east_asian.then_some(limit),
        Some(&mut result),
        Measure::Line,
    );
    Some(result)
}
