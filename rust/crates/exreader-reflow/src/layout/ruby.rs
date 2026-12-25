// SPDX-License-Identifier: MIT

//! Ruby groups are indivisible inline boxes. Their rows remain independently
//! selectable lines, each retaining the source text and its font metrics.

use super::*;

#[derive(Default)]
pub(super) struct Groups(HashMap<usize, Group>);

struct Group {
    base: Vec<Glyph>,
    over: Vec<Glyph>,
    under: Vec<Glyph>,
    width: f32,
    height: f32,
}

fn extent(row: &[Glyph]) -> (f32, f32) {
    row.iter()
        .fold((0., 0.), |(w, h), g| (w + g.advance, h.max(g.line_height)))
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

    pub(super) fn has(&self, items: &[PlacedGlyphItem]) -> bool {
        !self.0.is_empty() && items.iter().any(|it| self.0.contains_key(&it.glyph.start))
    }
}

impl FlowBuilder<'_> {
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
            let (bw, bh) = extent(&base);
            let (ow, oh) = extent(&over);
            let (uw, uh) = extent(&under);
            let group = Group {
                base,
                over,
                under,
                width: bw.max(ow).max(uw),
                height: bh + oh + uh,
            };
            if group.width > width + 0.01 {
                return Err(Error::limit("Ruby group exceeds available inline space"));
            }
            let end = items[i - 1].glyph.cluster_end;
            items.swap(start, write);
            let it = &mut items[write];
            it.glyph.end = end;
            it.glyph.cluster_end = end;
            it.glyph.advance = group.width;
            it.glyph.line_height = group.height;
            it.break_ok = true;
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
        height: f32,
        gap: f32,
    ) {
        let vertical = self.writing_mode.is_vertical();
        let (mut pen, block) = if vertical {
            (origin.1, origin.0)
        } else {
            origin
        };
        for &index in order {
            let it = &items[index];
            let glyph = it.glyph;
            if let Some(group) = groups.0.get(&glyph.start) {
                let over = extent(&group.over).1;
                let under = extent(&group.under).1;
                let base_h = extent(&group.base).1;
                let base_pos =
                    block + (height - group.height) * 0.5 + if vertical { under } else { over };
                self.place_ruby_row(&group.base, pen, base_pos, group.width);
                self.place_ruby_row(
                    &group.over,
                    pen,
                    if vertical {
                        base_pos + base_h
                    } else {
                        base_pos - over
                    },
                    group.width,
                );
                self.place_ruby_row(
                    &group.under,
                    pen,
                    if vertical {
                        base_pos - under
                    } else {
                        base_pos + base_h
                    },
                    group.width,
                );
            } else if !it.mandatory_break {
                self.place_ruby_row(
                    &[glyph],
                    pen,
                    block + (height - glyph.line_height) * 0.5,
                    glyph.advance,
                );
            }
            pen += glyph.advance + gap;
        }
    }

    fn place_ruby_row(&mut self, row: &[Glyph], start: f32, block: f32, width: f32) {
        if row.is_empty() {
            return;
        }
        let vertical = self.writing_mode.is_vertical();
        let (w, h) = extent(row);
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
            glyph_count: row.len(),
            x,
            y,
            width,
            height,
            page: self.page,
        };
        for mut g in row.iter().copied() {
            g.page = self.page;
            if vertical {
                g.x = x + width * 0.5;
                g.baseline = pen;
            } else {
                g.x = pen;
                let axis = self
                    .font
                    .as_ref()
                    .and_then(|f| f.metrics(g.font_index).ok())
                    .map_or(0.6, |m| m.ascent_em + m.descent_em);
                g.baseline = y + height.midpoint(g.size * axis);
            }
            g.clip_left = inline;
            g.clip_right = inline + w;
            line.start = line.start.min(g.cluster_start);
            line.end = line.end.max(g.cluster_end);
            self.last_offset = self.last_offset.max(g.cluster_end);
            pen += g.advance;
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
