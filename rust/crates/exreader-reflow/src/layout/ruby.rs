// SPDX-License-Identifier: MIT

//! Ruby groups are indivisible inline boxes. Their rows remain independently
//! selectable lines, each retaining the source text and its font metrics.

use super::*;
use crate::text::{BOUNDARY_GLUE, GLYPH_GENERATED};

#[derive(Default)]
pub(super) struct Groups(HashMap<usize, Group>);

struct Group {
    base: Vec<Glyph>,
    over: Vec<Glyph>,
    under: Vec<Glyph>,
    width: f32,
    height: f32,
    gap: f32,
    above: f32,
    below: f32,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Metrics {
    above: f32,
    below: f32,
}
impl Metrics {
    pub(super) fn height(self) -> f32 {
        self.above + self.below
    }
}

#[derive(Default)]
struct Row {
    width: f32,
    height: f32,
    ascent: f32,
    descent: f32,
}
impl Row {
    fn baseline(&self) -> f32 {
        self.ascent + (self.height - self.ascent - self.descent) * 0.5
    }
}

impl Groups {
    pub(super) fn bytes(&self) -> usize {
        self.0.capacity() * size_of::<(usize, Group)>()
            + self
                .0
                .values()
                .map(|g| {
                    (g.base.capacity() + g.over.capacity() + g.under.capacity())
                        * size_of::<Glyph>()
                })
                .sum::<usize>()
    }

    fn get(&self, it: &PlacedGlyphItem) -> Option<&Group> {
        (it.glyph.codepoint == 0xfffc && it.image_box.is_none() && !it.mandatory_break)
            .then(|| self.0.get(&it.glyph.start))
            .flatten()
    }

    pub(super) fn has(&self, items: &[PlacedGlyphItem]) -> bool {
        !self.0.is_empty() && items.iter().any(|it| self.get(it).is_some())
    }
}

fn omitted(it: &PlacedGlyphItem) -> bool {
    it.image_box.is_some()
        || (it.mandatory_break
            && it.glyph.start == it.glyph.end
            && it.glyph.flags & GLYPH_HIDDEN != 0)
}

impl FlowBuilder<'_> {
    fn row_metrics(&self, glyphs: impl Iterator<Item = Glyph>) -> Row {
        let mut row = Row::default();
        for g in glyphs {
            let (asc, desc) = self
                .font
                .as_ref()
                .and_then(|f| f.metrics(g.font_index).ok())
                .map_or((g.size * 0.8, g.size * 0.2), |m| {
                    let fit = |em: f32| {
                        if self.honor_absolute {
                            em * g.size
                        } else {
                            (em * g.size).ceil()
                        }
                    };
                    (fit(m.ascent_em), fit(m.descent_em.abs()))
                });
            row.ascent = row.ascent.max(asc);
            row.descent = row.descent.max(desc);
            row.width += g.advance;
            row.height = row.height.max(g.line_height);
        }
        row.height = row.height.max(row.ascent + row.descent);
        row
    }

    pub(super) fn ruby_metrics(
        &self,
        groups: &Groups,
        items: &[PlacedGlyphItem],
    ) -> Option<Metrics> {
        if !groups.has(items) {
            return None;
        }
        let mut metrics = Metrics::default();
        let ordinary = self.row_metrics(items.iter().filter_map(|it| {
            if let Some(group) = groups.get(it) {
                metrics.above = metrics.above.max(group.above);
                metrics.below = metrics.below.max(group.below);
                None
            } else {
                (!omitted(it)).then_some(it.glyph)
            }
        }));
        metrics.above = metrics.above.max(ordinary.baseline());
        metrics.below = metrics.below.max(ordinary.height - ordinary.baseline());
        Some(metrics)
    }

    pub(super) fn ruby_groups(
        &self,
        items: &mut Vec<PlacedGlyphItem>,
        width: f32,
    ) -> Result<Groups> {
        let mut groups = Groups::default();
        let mut i = 0;
        let mut write = 0;
        while i < items.len() {
            let key = items[i].glyph.node;
            let Some(root) = self.source.style(key).ruby_root else {
                let start = i;
                while i < items.len() && items[i].glyph.node == key {
                    i += 1;
                }
                for pos in start..i {
                    items.swap(write, pos);
                    write += 1;
                }
                continue;
            };
            let mut base = Vec::new();
            let mut over = Vec::new();
            let mut under = Vec::new();
            let start = i;
            while i < items.len() {
                let glyph = items[i].glyph;
                let st = self.source.style(glyph.node);
                if st.ruby_root != Some(root) {
                    break;
                }
                if st.ruby_note {
                    if st.ruby_under {
                        under.push(glyph);
                    } else {
                        over.push(glyph);
                    }
                } else if over.is_empty() && under.is_empty() {
                    base.push(glyph);
                } else {
                    break;
                }
                i += 1;
            }
            if base.is_empty() || (over.is_empty() && under.is_empty()) {
                for pos in start..i {
                    items.swap(write, pos);
                    write += 1;
                }
                continue;
            }
            let base_row = self.row_metrics(base.iter().copied());
            let note = self.row_metrics(over.iter().copied());
            let lower = self.row_metrics(under.iter().copied());
            let gap = (self.source.style(root).font_size * 0.1).max(1.);
            let span = |row: &Row| {
                if row.height > 0. {
                    row.height + gap
                } else {
                    0.
                }
            };
            let above = base_row.baseline() + span(&note);
            let below = base_row.height - base_row.baseline() + span(&lower);
            let group = Group {
                base,
                over,
                under,
                width: base_row.width.max(note.width).max(lower.width),
                height: above + below,
                above,
                below,
                gap,
            };
            if group.width > width + 0.01 {
                return Err(Error::limit("Ruby group exceeds available inline space"));
            }
            let end = items[i - 1].glyph.cluster_end;
            items.swap(start, write);
            let it = &mut items[write];
            it.glyph.codepoint = 0xfffc;
            it.glyph.end = end;
            it.glyph.cluster_end = end;
            it.glyph.advance = group.width;
            it.glyph.line_height = group.height;
            it.glyph.flags &= !(GLYPH_COMBINED | GLYPH_HIDDEN | GLYPH_GENERATED);
            it.glyph.boundaries = (it.glyph.boundaries & u32::from(BOUNDARY_GLUE))
                | u32::from(BOUNDARY_GRAPHEME | BOUNDARY_LINE);
            it.break_ok = it.glyph.boundaries & u32::from(BOUNDARY_GLUE) == 0;
            it.mandatory_break = false;
            it.is_space = false;
            it.no_start = false;
            it.no_end = false;
            it.provider_break = None;
            it.changed_spelling = false;
            it.style_hyphens = HyphensMode::None;
            it.image_box = None;
            it.kern = 0.;
            groups.0.insert(it.glyph.start, group);
            write += 1;
        }
        items.truncate(write);
        Ok(groups)
    }

    pub(super) fn place_ruby_line(
        &mut self,
        groups: &Groups,
        items: &[PlacedGlyphItem],
        order: &[usize],
        origin: (f32, f32),
        line: (f32, Metrics),
        gap: f32,
    ) {
        let vertical = self.writing_mode.is_vertical();
        let (mut pen, block) = if vertical {
            (origin.1, origin.0)
        } else {
            origin
        };
        // All adjacent ordinary text shares one selectable row and the
        // same baseline as the ruby bases, including in upright columns.
        let (height, metrics) = line;
        let baseline = block
            + (height - metrics.height()) * 0.5
            + if vertical {
                metrics.below
            } else {
                metrics.above
            };
        let mut rest = order;
        while let Some((&index, tail)) = rest.split_first() {
            let it = &items[index];
            rest = tail;
            if let Some(group) = groups.get(it) {
                let base = self.row_metrics(group.base.iter().copied());
                let base_pos = baseline
                    - if vertical {
                        base.height - base.baseline()
                    } else {
                        base.baseline()
                    };
                self.place_ruby_row(group.base.iter().copied(), pen, base_pos, group.width, 0.);
                for (note, positive) in [(&group.over, vertical), (&group.under, !vertical)] {
                    if !note.is_empty() {
                        let at = if positive {
                            base_pos + base.height + group.gap
                        } else {
                            base_pos - group.gap - self.row_metrics(note.iter().copied()).height
                        };
                        self.place_ruby_row(note.iter().copied(), pen, at, group.width, 0.);
                    }
                }
                pen += group.width + gap;
            } else if !omitted(it) {
                let count = tail
                    .iter()
                    .take_while(|&&i| {
                        let next = &items[i];
                        !omitted(next) && groups.get(next).is_none()
                    })
                    .count();
                let run =
                    std::iter::once(it.glyph).chain(tail[..count].iter().map(|&i| items[i].glyph));
                rest = &tail[count..];
                let row = self.row_metrics(run.clone());
                let width = row.width + gap * count as f32;
                let top = baseline
                    - if vertical {
                        row.height - row.baseline()
                    } else {
                        row.baseline()
                    };
                self.place_ruby_row(run, pen, top, width, gap);
                pen += width + gap;
            }
        }
    }

    fn place_ruby_row(
        &mut self,
        row: impl Iterator<Item = Glyph> + Clone,
        start: f32,
        block: f32,
        width: f32,
        gap: f32,
    ) {
        let vertical = self.writing_mode.is_vertical();
        let metrics = self.row_metrics(row.clone());
        let w = if gap > 0. { width } else { metrics.width };
        let h = metrics.height;
        let inline = start + (width - w) * 0.5;
        let (x, y, width, height) = if vertical {
            (block, inline, h, w)
        } else {
            (inline, block, w, h)
        };
        let mut pen = inline;
        let mut line = Line {
            start: usize::MAX,
            end: 0,
            glyph_start: self.glyphs.len(),
            glyph_count: 0,
            x,
            y,
            width,
            height,
            page: self.page,
        };
        for mut g in row {
            line.glyph_count += 1;
            g.page = self.page;
            if vertical {
                g.x = if g.flags & GLYPH_SIDEWAYS != 0 {
                    x + width - metrics.baseline()
                } else {
                    x + width * 0.5
                };
                g.baseline = pen;
            } else {
                g.x = pen;
                g.baseline = y + metrics.baseline();
            }
            g.clip_left = inline;
            g.clip_right = inline + w;
            line.start = line.start.min(g.cluster_start);
            line.end = line.end.max(g.cluster_end);
            self.last_offset = self.last_offset.max(g.cluster_end);
            pen += g.advance + gap;
            self.glyphs.push(g);
        }
        let idx = self.current_page_index();
        let page = &mut self.pages[idx];
        page.start = page.start.min(line.start);
        page.end = page.end.max(line.end);
        page.line_count += 1;
        self.lines.push(line);
    }
}
