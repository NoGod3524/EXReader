// SPDX-License-Identifier: MIT

//! Ruby. Every base with its annotations is one indivisible inline item. Its
//! rows are shaped on their own and stay independently selectable lines, each
//! retaining the source text and its font metrics.

use super::*;

/// Marks an inline item which stands for a whole ruby group. The flag is never
/// set on placed glyphs.
pub(super) const GLYPH_RUBY: u32 = 1024;

const MAX_PARTS: usize = 256;
const MAX_ROWS: usize = 16;
const MAX_SCALARS: usize = 8192;

/// Sibling nodes from the first one up to an exclusive end.
#[derive(Clone, Copy)]
struct Siblings {
    first: usize,
    stop: Option<usize>,
}

struct Base {
    nodes: Siblings,
    range: (usize, usize),
}

struct Annotation {
    node: usize,
    column: usize,
    span: usize,
    /// Even rows are above their bases, and odd ones below.
    row: usize,
}

/// Columns of bases and the annotations which span them.
#[derive(Default)]
struct Model {
    bases: Vec<Base>,
    annotations: Vec<Annotation>,
    rows: usize,
    /// Explicit bases or containers keep all columns in one item.
    complex: bool,
}

/// One shaped base or annotation, relative to its own start and top.
#[derive(Default)]
struct RubyText {
    glyphs: Vec<Glyph>,
    range: (usize, usize),
    width: f32,
    ascent: f32,
    descent: f32,
    height: f32,
}

impl RubyText {
    fn baseline(&self) -> f32 {
        self.ascent + (self.height - self.ascent - self.descent) / 2.
    }
}

/// One selectable line. Glyphs are placed on the inline and block axes.
#[derive(Clone)]
struct Row {
    glyphs: Vec<Glyph>,
    range: (usize, usize),
    at: [f32; 2],
    size: [f32; 2],
}

struct Group {
    rows: Vec<Row>,
    width: f32,
    height: f32,
    baseline: f32,
}

/// Shaped groups by ruby element and column.
#[derive(Default)]
pub(super) struct Groups(HashMap<(usize, u32), Group>);

impl Groups {
    pub(super) fn bytes(&self) -> usize {
        self.0.capacity() * size_of::<((usize, u32), Group)>()
            + self
                .0
                .values()
                .flat_map(|g| &g.rows)
                .map(|row| size_of::<Row>() + row.glyphs.capacity() * size_of::<Glyph>())
                .sum::<usize>()
    }
}

/// A line without its ruby groups expanded.
pub(super) struct RubyLine<'a> {
    pub(super) items: &'a [PlacedGlyphItem],
    /// Items in visual order.
    pub(super) order: &'a [usize],
    pub(super) start: f32,
    pub(super) baseline: f32,
    pub(super) clip: [f32; 2],
}

impl FlowBuilder<'_> {
    fn ruby_tag(&self, node: usize, tags: &[&str]) -> bool {
        self.source.name(node).is_some_and(|name| {
            tags.iter()
                .any(|tag| local_name(&name).eq_ignore_ascii_case(tag))
        })
    }

    pub(super) fn is_ruby(&self, node: usize) -> bool {
        self.source.style(node).ruby_root == Some(node)
    }

    fn ruby_present(&self, node: usize) -> bool {
        self.source.style(node).display != CssDisplay::None && self.source.start(node).is_some()
    }

    fn siblings(&self, nodes: Siblings) -> impl Iterator<Item = usize> {
        std::iter::successors(Some(nodes.first), |&at| self.source.next_sibling(at))
            .take_while(move |&at| Some(at) != nodes.stop)
    }

    fn ruby_children(&self, node: usize) -> impl Iterator<Item = usize> {
        std::iter::successors(self.source.first_child(node), |&at| {
            self.source.next_sibling(at)
        })
    }

    fn ruby_span(&self, node: usize) -> usize {
        let span = self.source.attr(node, "rbspan");
        let span = span.and_then(|v| v.trim().parse().ok());
        span.filter(|&n| n > 0).unwrap_or(1).min(MAX_PARTS)
    }

    fn add_annotation(
        &self,
        model: &mut Model,
        node: usize,
        column: usize,
        span: usize,
        level: usize,
    ) -> Result<()> {
        if column >= model.bases.len() {
            return Ok(());
        }
        let row = 2 * level + usize::from(self.source.style(node).ruby_under);
        if row >= MAX_ROWS || model.annotations.len() == MAX_PARTS {
            return Err(Error::limit(
                "Ruby exceeds 8 annotation levels or 256 annotation segments",
            ));
        }
        model.annotations.push(Annotation {
            node,
            column,
            span: span.min(model.bases.len() - column),
            row,
        });
        model.rows = model.rows.max(row + 1);
        Ok(())
    }

    fn ruby_model(&self, root: usize, control: Option<&Control<'_>>) -> Result<Model> {
        let mut model = Model::default();
        let mut explicit = false;
        // Count even hidden nodes and fallback punctuation before filtering.
        for (i, child) in self.ruby_children(root).enumerate() {
            if i % 256 == 0 {
                check_cancelled(control)?;
            }
            if i == MAX_SCALARS {
                return Err(Error::limit("Ruby direct-child work limit exceeded"));
            }
            explicit = explicit || self.ruby_tag(child, &["rb"]);
            model.complex = model.complex || explicit || self.ruby_tag(child, &["rtc"]);
        }
        // The nodes in front of an annotation or an explicit base form one.
        let close = |model: &mut Model, first: &mut Option<usize>, stop: Option<usize>| {
            let Some(first) = first.take() else {
                return Ok(());
            };
            if model.bases.len() == MAX_PARTS {
                return Err(Error::limit("Ruby exceeds 256 base segments"));
            }
            let start = self.source.start(first).unwrap_or_default();
            model.bases.push(Base {
                nodes: Siblings { first, stop },
                range: (start, start),
            });
            Ok(())
        };
        let mut open = None;
        let (mut column, mut containers, mut direct) = (0, 0, false);
        for (i, child) in self.ruby_children(root).enumerate() {
            if i % 256 == 0 {
                check_cancelled(control)?;
            }
            if !self.ruby_present(child) || self.ruby_tag(child, &["rp"]) {
                continue;
            }
            if self.ruby_tag(child, &["rb"]) {
                close(&mut model, &mut open, Some(child))?;
                close(
                    &mut model,
                    &mut Some(child),
                    self.source.next_sibling(child),
                )?;
            } else if self.ruby_tag(child, &["rt"]) {
                close(&mut model, &mut open, Some(child))?;
                let target = if explicit {
                    column += 1;
                    column - 1
                } else {
                    model.bases.len().wrapping_sub(1)
                };
                self.add_annotation(&mut model, child, target, self.ruby_span(child), 0)?;
                direct = true;
            } else if self.ruby_tag(child, &["rtc"]) {
                close(&mut model, &mut open, Some(child))?;
                let level = containers + usize::from(direct);
                containers += 1;
                let (mut at, mut found) = (0, false);
                for (i, text) in self.ruby_children(child).enumerate() {
                    if i % 256 == 0 {
                        check_cancelled(control)?;
                    }
                    if self.ruby_present(text) && self.ruby_tag(text, &["rt"]) {
                        let span = self.ruby_span(text);
                        self.add_annotation(&mut model, text, at, span, level)?;
                        at += span;
                        found = true;
                    }
                }
                if !found {
                    let span = model.bases.len();
                    self.add_annotation(&mut model, child, 0, span, level)?;
                }
            } else {
                open.get_or_insert(child);
            }
        }
        close(&mut model, &mut open, None)?;
        let mut end = self.source.end(root).unwrap_or_default();
        for base in model.bases.iter_mut().rev() {
            base.range.1 = end;
            end = base.range.0;
        }
        Ok(model)
    }

    /// Defer content errors until shaping. Cancellation must stop collection.
    pub(super) fn ruby_atoms(
        &self,
        root: usize,
        out: &mut Vec<InlineAtom>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let whole = (
            self.source.start(root).unwrap_or(self.last_offset),
            self.source.end(root).unwrap_or(self.last_offset),
        );
        let atom = |part: u32, (source_start, source_end): (usize, usize)| InlineAtom::Ruby {
            node: root,
            part,
            source_start,
            source_end,
        };
        match self.ruby_model(root, control) {
            Err(error) if error.status == exreader_core::error::Status::Cancelled => {
                return Err(error);
            }
            Ok(model) if !model.complex => {
                out.extend((0..).zip(&model.bases).map(|(i, b)| atom(i, b.range)));
            }
            Ok(model) if model.bases.is_empty() => {}
            _ => out.push(atom(u32::MAX, whole)),
        }
        Ok(())
    }

    fn ruby_runs(
        &self,
        root: usize,
        base: bool,
        out: &mut Vec<InlineRun>,
        scalars: &mut usize,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        self.walk_inline(root, control, |node| {
            if !self.ruby_present(node)
                || self.ruby_tag(node, &["rp"])
                || (base && self.ruby_tag(node, &["rt", "rtc"]))
            {
                return Ok(None);
            }
            if self.is_ruby(node) {
                return Err(Error::limit(
                    "Nested ruby exceeds the supported group model",
                ));
            }
            if self.source.kind(node) != NodeKind::Text {
                return Ok(self.source.first_child(node));
            }
            let start = self.source.start(node).unwrap_or_default();
            let end = self.source.end(node).unwrap_or(start);
            // Even four-byte UTF-8 scalars cannot fit a longer run. Reject it
            // before copying the text, then enforce the exact cumulative count.
            if end.saturating_sub(start) > 4 * (MAX_SCALARS - *scalars) {
                return Err(Error::limit("Ruby text exceeds 8192 scalars"));
            }
            let text = self.source.text_slice_controlled(node, start, end, control);
            if !text.is_empty() {
                *scalars += text.chars().count();
                if *scalars > MAX_SCALARS {
                    return Err(Error::limit("Ruby text exceeds 8192 scalars"));
                }
                out.push(InlineRun {
                    text,
                    node,
                    source_start: start,
                    source_end: end,
                    style: self.source.style(node).clone(),
                });
            }
            Ok(None)
        })
    }

    /// Shape the text of one base or annotation as a line of its own.
    fn ruby_text(
        &self,
        nodes: Siblings,
        base: bool,
        control: Option<&Control<'_>>,
    ) -> Result<RubyText> {
        let mut runs = Vec::new();
        let mut scalars = 0;
        for node in self.siblings(nodes) {
            self.ruby_runs(node, base, &mut runs, &mut scalars, control)?;
        }
        let mut line = RubyText::default();
        if scalars == 0 {
            return Ok(line);
        }
        let text: String = runs.iter().map(|run| run.text.as_str()).collect();
        let boundaries = text_analyze(&text)?;
        let bidi = BidiAnalysis::analyze(&text, self.source.style(nodes.first).direction)?;
        let vertical = self.writing_mode.is_vertical();
        let mut items = Vec::with_capacity(scalars);
        let (mut at, mut scalar) = (0, 0);
        for run in &runs {
            self.shape_inline_run(
                run,
                at,
                &text,
                &boundaries,
                &bidi,
                scalar,
                vertical,
                RunPurpose::Final,
                &[],
                &mut items,
                control,
            )?;
            at += run.text.len();
            scalar += run.text.chars().count();
        }
        let levels = cluster_levels(&items, |i| items[i].glyph.bidi_level);
        let order = visual_order(&items, &levels);
        line.range = (usize::MAX, 0);
        for index in order {
            let it = &items[index];
            let mut g = it.glyph;
            hide(&mut g);
            let (_, ascent, descent) = self.item_height(&g);
            line.ascent = line.ascent.max(ascent);
            line.descent = line.descent.max(descent);
            line.height = line.height.max(g.line_height);
            if let (Some(font), Some(left)) = (&self.font, line.glyphs.last()) {
                line.width += font.line_kerning(left, &g);
            }
            g.x = line.width;
            line.width += g.advance;
            line.range.0 = line.range.0.min(g.start);
            line.range.1 = line.range.1.max(g.end);
            line.glyphs.push(g);
        }
        line.height = line.height.max(line.ascent + line.descent);
        Ok(line)
    }

    /// Align a shaped text in its columns and append it as one row.
    fn ruby_row(
        &self,
        rows: &mut Vec<Row>,
        text: &RubyText,
        at: [f32; 2],
        width: f32,
        node: usize,
    ) {
        if text.glyphs.is_empty() {
            return;
        }
        let same = |a: &Glyph, b: &Glyph| a.cluster_start == b.cluster_start;
        let clusters = text.glyphs.chunk_by(same).count() as f32;
        let extra = (width - text.width).max(0.);
        let (start, gap) = match self.source.style(node).ruby_align {
            RubyAlign::Start => (0., 0.),
            RubyAlign::SpaceBetween if clusters > 1. => (0., extra / (clusters - 1.)),
            RubyAlign::SpaceAround => (extra / clusters / 2., extra / clusters),
            RubyAlign::Center | RubyAlign::SpaceBetween => (extra / 2., 0.),
        };
        let mut glyphs = Vec::with_capacity(text.glyphs.len());
        for (index, cluster) in text.glyphs.chunk_by(same).enumerate() {
            glyphs.extend(cluster.iter().map(|&g| Glyph {
                x: g.x + (at[0] + start + gap * index as f32),
                baseline: text.baseline() + at[1],
                clip_left: at[0],
                clip_right: at[0] + width,
                ..g
            }));
        }
        let inline = if gap > 0. { width - start } else { text.width };
        rows.push(Row {
            glyphs,
            range: text.range,
            at: [at[0] + start, at[1]],
            size: [inline, text.height],
        });
    }

    fn ruby_group(&self, root: usize, part: u32, control: Option<&Control<'_>>) -> Result<Group> {
        let model = self.ruby_model(root, control)?;
        let columns = if model.complex {
            0..model.bases.len()
        } else {
            part as usize..part as usize + 1
        };
        let mut widths = vec![0_f32; model.bases.len()];
        let mut bases = Vec::with_capacity(columns.len());
        let (mut ascent, mut descent, mut height) = (0_f32, 0_f32, 0_f32);
        let mut scalars = 0;
        let mut count = |text: &RubyText| {
            scalars += text.glyphs.len();
            if scalars > MAX_SCALARS {
                return Err(Error::limit("Ruby group exceeds 8192 shaped glyphs"));
            }
            Ok(())
        };
        for column in columns.clone() {
            let text = self.ruby_text(model.bases[column].nodes, true, control)?;
            count(&text)?;
            widths[column] = text.width;
            ascent = ascent.max(text.ascent);
            descent = descent.max(text.descent);
            height = height.max(text.height);
            bases.push(text);
        }
        height = height.max(ascent + descent);
        // Height, ascent and descent of every annotation level.
        let mut levels = vec![[0_f32; 3]; model.rows];
        let mut notes = Vec::new();
        for note in &model.annotations {
            if !columns.contains(&note.column) {
                continue;
            }
            let stop = self.source.next_sibling(note.node);
            let first = note.node;
            let text = self.ruby_text(Siblings { first, stop }, false, control)?;
            count(&text)?;
            let covered = &mut widths[note.column..note.column + note.span];
            let width: f32 = covered.iter().sum();
            if text.width > width {
                for column in covered {
                    *column += (text.width - width) / note.span as f32;
                }
            }
            let level = &mut levels[note.row];
            for (most, value) in level
                .iter_mut()
                .zip([text.height, text.ascent, text.descent])
            {
                *most = most.max(value);
            }
            notes.push((note, text));
        }
        let gap = (self.source.style(root).font_size * 0.1).max(1.);
        // Rows on the left of a column come first with `vertical-lr`.
        let flipped = self.writing_mode == WritingMode::VerticalLr;
        let leading = |row: usize| (row % 2 == 1) == flipped;
        let used = |lead: bool| {
            levels
                .iter()
                .enumerate()
                .filter(|(row, level)| level[0] > 0. && leading(*row) == lead)
                .fold(0., |sum, (_, level)| sum + (level[0] + gap))
        };
        let (before, after) = (used(true), used(false));
        let mut tops = vec![0.; model.rows];
        let (mut prior, mut next) = (before, before + height);
        for (row, level) in levels.iter().enumerate().filter(|(_, level)| level[0] > 0.) {
            if leading(row) {
                prior -= gap + level[0];
                tops[row] = prior;
            } else {
                next += gap;
                tops[row] = next;
                next += level[0];
            }
        }
        let baseline = before + ascent + (height - ascent - descent) / 2.;
        let offset = |column: usize| widths[columns.start..column].iter().sum::<f32>();
        let mut rows = Vec::new();
        for (column, text) in columns.clone().zip(&bases) {
            let at = [offset(column), baseline - text.baseline()];
            self.ruby_row(&mut rows, text, at, widths[column], root);
        }
        for (note, text) in &notes {
            let [height, ascent, descent] = levels[note.row];
            let line = tops[note.row] + ascent + (height - ascent - descent) / 2.;
            let at = [offset(note.column), line - text.baseline()];
            let width = widths[note.column..note.column + note.span].iter().sum();
            self.ruby_row(&mut rows, text, at, width, note.node);
        }
        Ok(Group {
            rows,
            width: offset(columns.end),
            height: before + height + after,
            baseline,
        })
    }

    /// Shape one group and append the item which stands for it in its line.
    pub(super) fn push_ruby(
        &self,
        groups: &mut Groups,
        items: &mut Vec<PlacedGlyphItem>,
        atom: &InlineAtom,
        boundaries: u8,
        bidi_level: u32,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let &InlineAtom::Ruby {
            node,
            part,
            source_start,
            source_end,
        } = atom
        else {
            return Ok(());
        };
        let group = self.ruby_group(node, part, control)?;
        let style = self.source.style(node);
        items.push(PlacedGlyphItem {
            provider_break: None,
            rtl: false,
            changed_spelling: false,
            glyph: Glyph {
                start: source_start,
                end: source_end,
                codepoint: 0xfffc,
                glyph: part,
                x: 0.,
                baseline: 0.,
                advance: group.width,
                size: style.font_size,
                page: self.page,
                node,
                color: style.color,
                flags: GLYPH_RUBY,
                clip_left: 0.,
                clip_right: 0.,
                line_height: group.height,
                cluster_start: source_start,
                cluster_end: source_end,
                boundaries: u32::from(boundaries),
                font_index: 0,
                // Extents above and below the baseline shared with the line.
                offset_x: group.baseline,
                offset_y: group.height - group.baseline,
                bidi_level: if bidi_level == u32::MAX {
                    0
                } else {
                    bidi_level
                },
            },
            break_ok: boundaries & BOUNDARY_LINE != 0,
            mandatory_break: false,
            is_space: false,
            style_lang: String::new(),
            style_hyphens: HyphensMode::None,
            image_box: None,
        });
        groups.0.insert((node, part), group);
        Ok(())
    }

    /// Place a line with ruby. Every group row and each stretch of ordinary
    /// text between groups is a selectable line on the shared baseline.
    pub(super) fn place_ruby_line(
        &mut self,
        groups: &Groups,
        line: &RubyLine<'_>,
        level: impl Fn(usize) -> u32,
        extra: impl Fn(usize) -> f32,
    ) {
        let mut pen = line.start;
        let mut plain = Vec::new();
        for &index in line.order {
            let it = &line.items[index];
            if it.glyph.flags & GLYPH_RUBY != 0 {
                self.place_plain_run(std::mem::take(&mut plain), line);
                if let Some(group) = groups.0.get(&(it.glyph.node, it.glyph.glyph)) {
                    let top = line.baseline - it.glyph.offset_x;
                    for row in &group.rows {
                        self.place_row(row.clone(), [pen, top]);
                    }
                }
                pen += it.glyph.advance;
                continue;
            }
            if it.markup_break() {
                continue;
            }
            let mut g = it.glyph;
            if let (Some(font), Some(left)) = (&self.font, plain.last()) {
                pen += font.line_kerning(left, &g);
            }
            hide(&mut g);
            g.bidi_level = level(index);
            g.x = pen;
            pen += g.advance;
            pen += extra(index);
            plain.push(g);
        }
        self.place_plain_run(plain, line);
    }

    fn place_plain_run(&mut self, mut glyphs: Vec<Glyph>, line: &RubyLine<'_>) {
        let (Some(first), Some(last)) = (glyphs.first(), glyphs.last()) else {
            return;
        };
        let start = first.x;
        let width = last.x + last.advance - start;
        let mut range = (usize::MAX, 0);
        let (mut ascent, mut descent, mut height) = (0_f32, 0_f32, 0_f32);
        for g in &mut glyphs {
            let (_, above, below) = self.item_height(g);
            ascent = ascent.max(above);
            descent = descent.max(below);
            height = height.max(g.line_height);
            range.0 = range.0.min(g.cluster_start);
            range.1 = range.1.max(g.cluster_end);
            g.baseline = line.baseline;
            [g.clip_left, g.clip_right] = line.clip;
        }
        height = height.max(ascent + descent);
        let top = line.baseline - ascent - (height - ascent - descent) / 2.;
        let row = Row {
            glyphs,
            range,
            at: [start, top],
            size: [width, height],
        };
        self.place_row(row, [0.; 2]);
    }

    fn place_row(&mut self, row: Row, [dx, dy]: [f32; 2]) {
        let at = [row.at[0] + dx, row.at[1] + dy];
        self.note_inline(at[0] + row.size[0]);
        let [x, y, width, height] = self.physical(at, row.size);
        let line = Line {
            start: row.range.0,
            end: row.range.1,
            glyph_start: self.glyphs.len(),
            glyph_count: row.glyphs.len(),
            x,
            y,
            width,
            height,
            page: self.page,
        };
        let vertical = self.writing_mode.is_vertical();
        let rl = self.writing_mode == WritingMode::VerticalRl;
        for mut g in row.glyphs {
            g.page = self.page;
            g.clip_left += dx;
            g.clip_right += dx;
            let (inline, baseline) = (g.x + dx, g.baseline + dy);
            (g.x, g.baseline) = if !vertical {
                (inline, baseline)
            } else if g.flags & GLYPH_SIDEWAYS != 0 {
                let across = if rl {
                    self.origin_x - baseline
                } else {
                    2. * at[1] + row.size[1] - baseline
                };
                (across, inline)
            } else if rl {
                (self.origin_x - at[1] - row.size[1] / 2., inline)
            } else {
                (at[1] + row.size[1] / 2., inline)
            };
            self.last_offset = self.last_offset.max(g.cluster_end);
            self.glyphs.push(g);
        }
        let index = self.current_page_index();
        self.pages[index].line_count += 1;
        self.lines.push(line);
    }
}

/// Invisible controls keep their source range, but no drawable glyph.
pub(super) fn hide(g: &mut Glyph) {
    if g.codepoint == 0 {
        // A deleted spelling is reported as a zero width space, with the
        // glyph in front of it.
        g.codepoint = 0x200b;
        return;
    }
    // Fonts with layout tables still map them.
    if g.flags & (GLYPH_HIDDEN | GLYPH_SHAPED) == GLYPH_HIDDEN {
        g.glyph = 0;
        g.font_index = 0;
    }
}
