// SPDX-License-Identifier: MIT

//! Horizontal Arabic and Hebrew attachment in the SDK's logical glyph order.
//! Cursive anchors connect the visual neighbours. A mark moves with its
//! actual parent, which may itself be an unattached mark.

use skrifa::GlyphId16;
use skrifa::raw::tables::gpos::{
    AnchorTable, CursivePosFormat1, MarkArray, MarkBasePosFormat1, MarkMarkPosFormat1,
    PositionSubtables,
};
use skrifa::raw::tables::layout::LookupFlag;

use super::{GLYPH_HIDDEN, ShapedGlyph, gpos_y::ActiveGpos, gpos_y::is_ignored};

fn id(glyph: &ShapedGlyph) -> GlyphId16 {
    GlyphId16::new(glyph.glyph as u16)
}

fn anchors(
    table: &CursivePosFormat1<'_>,
    right: GlyphId16,
    left: GlyphId16,
) -> Option<([i16; 2], [i16; 2])> {
    let coverage = table.coverage().ok()?;
    let records = table.entry_exit_record();
    let entry = records
        .get(usize::from(coverage.get(right)?))?
        .entry_anchor(table.offset_data())?
        .ok()?;
    let exit = records
        .get(usize::from(coverage.get(left)?))?
        .exit_anchor(table.offset_data())?
        .ok()?;
    Some((
        [entry.x_coordinate(), entry.y_coordinate()],
        [exit.x_coordinate(), exit.y_coordinate()],
    ))
}

fn connect(
    gpos: &ActiveGpos<'_>,
    tables: &PositionSubtables<'_>,
    flag: LookupFlag,
    filter: Option<u16>,
    text: &str,
    glyphs: &mut [ShapedGlyph],
    scale: f32,
) {
    let PositionSubtables::Cursive(subs) = tables else {
        return;
    };
    let mut previous = None;
    let mut links = Vec::new();
    for left in 0..glyphs.len() {
        let current = glyphs[left];
        if current.flags & GLYPH_HIDDEN != 0
            && !text[current.start..current.end].contains('\u{200c}')
            || is_ignored(gpos.gdef.as_ref(), id(&current), flag, filter)
        {
            continue;
        }
        let Some(right) = previous.replace(left) else {
            continue;
        };
        let Some((entry, exit)) = subs
            .iter()
            .flatten()
            .find_map(|table| anchors(&table, id(&glyphs[right]), id(&current)))
        else {
            continue;
        };
        let entry_x = f32::from(entry[0]) * scale;
        glyphs[left].advance_x = f32::from(exit[0]) * scale + glyphs[left].offset_x;
        glyphs[right].advance_x -= entry_x + glyphs[right].offset_x;
        glyphs[right].offset_x = -entry_x;
        let advance_y = glyphs[right..left].iter().map(|g| g.advance_y).sum::<f32>();
        let dy = (f32::from(exit[1]) - f32::from(entry[1])) * scale + advance_y;
        if flag.contains(LookupFlag::RIGHT_TO_LEFT) {
            glyphs[left].offset_y = glyphs[right].offset_y - dy;
        } else {
            links.push((right, left, dy));
        }
    }
    // In a forward attachment the parent is later in logical order.
    for (right, left, dy) in links.into_iter().rev() {
        glyphs[right].offset_y = glyphs[left].offset_y + dy;
    }
}

fn mark_anchor<'a>(array: &MarkArray<'a>, index: u16) -> Option<(usize, AnchorTable<'a>)> {
    let record = array.mark_records().get(usize::from(index))?;
    Some((
        usize::from(record.mark_class()),
        record.mark_anchor(array.offset_data()).ok()?,
    ))
}

fn mark_to_base(
    table: &MarkBasePosFormat1<'_>,
    base: GlyphId16,
    mark: GlyphId16,
) -> Option<[f32; 2]> {
    let index = table.mark_coverage().ok()?.get(mark)?;
    let (class, mark) = mark_anchor(&table.mark_array().ok()?, index)?;
    let index = table.base_coverage().ok()?.get(base)?;
    let array = table.base_array().ok()?;
    let record = array.base_records().get(usize::from(index)).ok()?;
    let anchor = record.base_anchors(array.offset_data()).get(class)?.ok()?;
    Some(delta(&anchor, &mark))
}

fn mark_to_mark(
    table: &MarkMarkPosFormat1<'_>,
    previous: GlyphId16,
    mark: GlyphId16,
) -> Option<[f32; 2]> {
    let index = table.mark1_coverage().ok()?.get(mark)?;
    let (class, mark) = mark_anchor(&table.mark1_array().ok()?, index)?;
    let index = table.mark2_coverage().ok()?.get(previous)?;
    let array = table.mark2_array().ok()?;
    let record = array.mark2_records().get(usize::from(index)).ok()?;
    let anchor = record.mark2_anchors(array.offset_data()).get(class)?.ok()?;
    Some(delta(&anchor, &mark))
}

fn delta(parent: &AnchorTable<'_>, mark: &AnchorTable<'_>) -> [f32; 2] {
    [
        f32::from(parent.x_coordinate()) - f32::from(mark.x_coordinate()),
        f32::from(parent.y_coordinate()) - f32::from(mark.y_coordinate()),
    ]
}

/// The original visual origin and the same origin relative to the logical
/// pen after the parent. For an unattached mark these coincide.
#[derive(Clone, Copy)]
struct Parent {
    id: GlyphId16,
    visual: [f32; 2],
    logical: [f32; 2],
}

impl Parent {
    fn new(glyph: &ShapedGlyph, visual: [f32; 2]) -> Self {
        Self {
            id: id(glyph),
            visual,
            logical: [
                glyph.offset_x - glyph.advance_x,
                glyph.offset_y - glyph.advance_y,
            ],
        }
    }
}

pub(super) fn position(
    gpos: &ActiveGpos<'_>,
    text: &str,
    glyphs: &mut [ShapedGlyph],
    scale: f32,
    cursive: bool,
    default_hebrew: bool,
) {
    // When an exit anchor moves a base, its marks must move by the same
    // amount. Preserve the visual origin only for runs with both operations.
    let mut origins = if cursive && glyphs.iter().any(|g| g.advance_x == 0.) {
        glyphs.iter().map(|g| [g.offset_x, g.offset_y]).collect()
    } else {
        Vec::new()
    }
    .into_iter();
    let mut marks = Vec::new();
    for lookup in gpos.lookups() {
        let Ok(tables) = lookup.subtables() else {
            continue;
        };
        let flag = lookup.lookup_flag();
        let filter = lookup.mark_filtering_set();
        match tables {
            PositionSubtables::Cursive(_) if cursive => {
                connect(gpos, &tables, flag, filter, text, glyphs, scale);
            }
            PositionSubtables::MarkToBase(_) | PositionSubtables::MarkToMark(_) => {
                marks.push((tables, flag, filter));
            }
            _ => {}
        }
    }
    for cluster in glyphs.chunk_by_mut(|a, b| a.start == b.start) {
        let mut base: Option<Parent> = None;
        let mut previous: Option<Parent> = None;
        for glyph in cluster {
            let visual = origins.next().unwrap_or([glyph.offset_x, glyph.offset_y]);
            if glyph.flags & GLYPH_HIDDEN != 0 {
                continue;
            }
            if glyph.advance_x != 0. {
                base = Some(Parent::new(glyph, visual));
                previous = base;
                continue;
            }
            let mut link = None;
            for (tables, flag, filter) in &marks {
                if is_ignored(gpos.gdef.as_ref(), id(glyph), *flag, *filter) {
                    continue;
                }
                match tables {
                    PositionSubtables::MarkToBase(subs) => {
                        if let Some(parent) = base
                            && let Some(delta) = subs
                                .iter()
                                .flatten()
                                .find_map(|s| mark_to_base(&s, parent.id, id(glyph)))
                        {
                            link = Some((parent, delta));
                        }
                    }
                    PositionSubtables::MarkToMark(subs) => {
                        if let Some(parent) = previous
                            && let Some(delta) = subs
                                .iter()
                                .flatten()
                                .find_map(|s| mark_to_mark(&s, parent.id, id(glyph)))
                        {
                            link = Some((parent, delta));
                        }
                    }
                    _ => {}
                }
            }
            if default_hebrew {
                // HarfRust skips the DFLT positioning table in Hebrew runs.
                if let Some((parent, delta)) = link {
                    glyph.offset_x = parent.logical[0] + delta[0] * scale;
                    glyph.offset_y = parent.logical[1] + delta[1] * scale;
                }
            } else {
                // Keep the shaper's geometry, including contextual positioning,
                // variation deltas and the selected component of a ligature.
                let parent = link
                    .map(|(parent, _)| parent)
                    .or_else(|| (visual != [0., 0.]).then_some(base).flatten());
                if let Some(parent) = parent {
                    glyph.offset_x += parent.logical[0] - parent.visual[0];
                    glyph.offset_y += parent.logical[1] - parent.visual[1];
                }
            }
            previous = Some(Parent::new(glyph, visual));
        }
    }
}
