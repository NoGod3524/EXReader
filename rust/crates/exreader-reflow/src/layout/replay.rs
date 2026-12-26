// SPDX-License-Identifier: MIT

//! Compact immutable replay snapshots. A glyph template holds shaping,
//! style and relative cluster information once. Each occurrence records
//! just its template, source byte and node. Active layout and error
//! rollback retain the normal copy-on-write representation.

use super::{Arc, FlowCheckpoint, PlacedGlyphItem};
use std::collections::HashMap;

struct Occurrence {
    template: u32,
    byte: u32,
    node: u32,
}

pub(super) struct PackedLine {
    templates: Vec<PlacedGlyphItem>,
    sequence: Vec<Occurrence>,
}

impl PackedLine {
    fn encode(items: &[PlacedGlyphItem]) -> Option<Self> {
        let mut templates: Vec<PlacedGlyphItem> = Vec::new();
        let mut sequence = Vec::with_capacity(items.len());
        let mut groups = HashMap::new();
        for it in items {
            let mut g = it.glyph;
            let byte = u32::try_from(g.start).ok()?;
            let node = u32::try_from(g.node).ok()?;
            // Relative cluster origins can precede their glyph. Wrapping
            // arithmetic preserves both positive and negative distances.
            g.end = g.end.wrapping_sub(g.start);
            g.cluster_start = g.cluster_start.wrapping_sub(g.start);
            g.cluster_end = g.cluster_end.wrapping_sub(g.start);
            g.start = 0;
            g.node = 0;
            let indices = groups
                .entry((
                    g.glyph,
                    g.flags,
                    g.boundaries,
                    g.codepoint,
                    g.size.to_bits(),
                    g.font_index,
                    g.color,
                ))
                .or_insert_with(Vec::<usize>::new);
            let id = if let Some(&index) = indices.iter().find(|&&index| {
                let other = &templates[index];
                other.glyph == g
                    && other.provider_break == it.provider_break
                    && other.changed_spelling == it.changed_spelling
                    && other.rtl == it.rtl
                    && other.kern.to_bits() == it.kern.to_bits()
                    && other.break_ok == it.break_ok
                    && other.mandatory_break == it.mandatory_break
                    && other.is_space == it.is_space
                    && other.no_start == it.no_start
                    && other.no_end == it.no_end
                    && other.style_lang == it.style_lang
                    && other.style_hyphens == it.style_hyphens
                    && other.image_box == it.image_box
            }) {
                index
            } else {
                // Avoid quadratic lookup on uncompressible source material.
                if indices.len() >= 32 || templates.len() >= items.len() / 2 {
                    return None;
                }
                let index = templates.len();
                let mut template = it.clone();
                template.glyph = g;
                templates.push(template);
                indices.push(index);
                index
            };
            sequence.push(Occurrence {
                template: u32::try_from(id).ok()?,
                byte,
                node,
            });
        }
        templates.shrink_to_fit();
        Some(Self {
            templates,
            sequence,
        })
    }

    pub(super) fn decode(&self) -> Vec<PlacedGlyphItem> {
        self.sequence
            .iter()
            .map(|record| {
                let mut item = self.templates[record.template as usize].clone();
                let g = &mut item.glyph;
                g.node = record.node as usize;
                g.start = record.byte as usize;
                g.end = g.end.wrapping_add(g.start);
                g.cluster_start = g.cluster_start.wrapping_add(g.start);
                g.cluster_end = g.cluster_end.wrapping_add(g.start);
                item
            })
            .collect()
    }

    pub(super) fn memory_size(&self) -> usize {
        size_of::<Self>()
            + 2 * size_of::<usize>()
            + self.sequence.capacity() * size_of::<Occurrence>()
            + self.templates.capacity() * size_of::<PlacedGlyphItem>()
            + self
                .templates
                .iter()
                .map(|it| it.style_lang.capacity())
                .sum::<usize>()
    }
}

impl FlowCheckpoint {
    pub(crate) fn compact(&mut self) {
        if let Some(local) = &mut self.local_resume {
            Arc::make_mut(&mut local.checkpoint).compact();
        }
        for pending in &mut self.pending_floats {
            Arc::make_mut(&mut pending.cursor).compact();
        }
        if let Some(table) = &mut self.table_resume {
            table.compact();
        }
        if let Some(cursor) = self.beside.as_mut().and_then(|t| t.cursor.as_mut()) {
            Arc::make_mut(cursor).compact();
        }
        if let Some(line) = &mut self.resume
            && line.items.len() >= 256
            && let Some(packed) = PackedLine::encode(&line.items)
            && packed.memory_size() < line.items.capacity() * size_of::<PlacedGlyphItem>()
        {
            self.packed = Some(Arc::new(packed));
            line.items = Arc::default();
        }
    }
}
