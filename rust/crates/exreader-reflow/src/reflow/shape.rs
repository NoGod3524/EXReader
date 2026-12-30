// SPDX-License-Identifier: MIT

//! A paragraph-only source for the normal inline layout engine. Each run is a
//! text node in model byte space. No DOM whitespace normalization is involved.

use super::*;
use crate::css::{ComputedStyle, CssDisplay, TextAlign};
use crate::layout::{FlowBuilder, FlowSource};

struct RunSource<'a> {
    model: &'a docx::EditBlock,
    styles: &'a [ComputedStyle],
    offsets: &'a [usize],
}

fn leading(props: &docx::EditParaProps, size: f32, default: f32) -> f32 {
    if props.present & docx::EDIT_SPACING == 0 || props.line == 0 {
        return default;
    }
    let line = props.line as f32;
    match props.line_rule {
        docx::EditLineRule::Auto => line / 240.0,
        docx::EditLineRule::Exact => line / 15.0 / size,
        docx::EditLineRule::AtLeast => default.max(line / 15.0 / size),
    }
}

fn run_style(
    base: &ComputedStyle,
    para: &docx::EditParaProps,
    run: &docx::EditRun,
    default_line_height: f32,
) -> ComputedStyle {
    let r = &run.props;
    let mut st = base.clone();
    st.display = CssDisplay::Inline;
    st.margin = [0.0; 4];
    st.text_indent = 0.0;
    if r.present & docx::EDIT_SIZE != 0 {
        st.font_size = r.size_half_points as f32 * (2.0 / 3.0);
        st.line_height = leading(para, st.font_size, default_line_height);
    }
    if r.present & docx::EDIT_FONT != 0 {
        st.family.clone_from(&r.font);
    }
    if r.present & docx::EDIT_COLOR != 0 {
        st.color = (r.color_rgb << 8) | 255;
    }
    st.bold = r.present & docx::EDIT_BOLD != 0 && r.bold;
    st.italic = r.present & docx::EDIT_ITALIC != 0 && r.italic;
    st
}

fn with_runs<T>(
    model: &docx::EditBlock,
    config: &LayoutConfig,
    shape: impl FnOnce(RunSource<'_>) -> T,
) -> T {
    let p = &model.props;
    let page = &config.page;
    let mut style = ComputedStyle::root(
        page.font_size,
        leading(p, page.font_size, page.line_height),
        config.direction,
    );
    if p.present & docx::EDIT_ALIGN != 0 {
        style.text_align = match p.alignment {
            docx::EditAlignment::Left => TextAlign::Left,
            docx::EditAlignment::Center => TextAlign::Center,
            docx::EditAlignment::Right => TextAlign::Right,
            docx::EditAlignment::Justify => TextAlign::Justify,
        };
    }
    if p.present & docx::EDIT_INDENT != 0 {
        style.margin[3] = p.indent_left as f32 / 15.0;
        style.margin[1] = p.indent_right as f32 / 15.0;
        style.text_indent = p.indent_first_line as f32 / 15.0;
    }
    // Keep single-run metrics on the stack for the duration of shaping.
    if let [run] = model.runs.as_slice() {
        let st = run_style(&style, p, run, page.line_height);
        return shape(RunSource {
            model,
            styles: &[style, st],
            offsets: &[0, run.text.len()],
        });
    }
    let mut styles = Vec::with_capacity(model.runs.len() + 1);
    let mut offsets = Vec::with_capacity(model.runs.len() + 1);
    styles.push(style);
    offsets.push(0);
    let mut end = 0;
    for run in &model.runs {
        let st = run_style(&styles[0], p, run, page.line_height);
        end += run.text.len();
        offsets.push(end);
        styles.push(st);
    }
    shape(RunSource {
        model,
        styles: &styles,
        offsets: &offsets,
    })
}

impl FlowSource for RunSource<'_> {
    fn node_count(&self) -> usize {
        self.styles.len()
    }
    fn text_len(&self) -> usize {
        self.offsets[self.model.runs.len()]
    }
    fn kind(&self, node: usize) -> NodeKind {
        if node == 0 {
            NodeKind::Paragraph
        } else {
            NodeKind::Text
        }
    }
    fn parent(&self, node: usize) -> Option<usize> {
        (node > 0).then_some(0)
    }
    fn first_child(&self, node: usize) -> Option<usize> {
        (node == 0 && !self.model.runs.is_empty()).then_some(1)
    }
    fn next_sibling(&self, node: usize) -> Option<usize> {
        (node > 0 && node < self.model.runs.len()).then_some(node + 1)
    }
    fn chapter_of(&self, _: usize) -> Option<usize> {
        None
    }
    fn start(&self, node: usize) -> Option<usize> {
        self.offsets.get(node.saturating_sub(1)).copied()
    }
    fn end(&self, node: usize) -> Option<usize> {
        if node == 0 {
            Some(self.text_len())
        } else {
            self.offsets.get(node).copied()
        }
    }
    fn name(&self, node: usize) -> Option<String> {
        (node == 0).then(|| "p".to_owned())
    }
    fn attr(&self, _: usize, _: &str) -> Option<String> {
        None
    }
    fn raw_text(&self, node: usize) -> Option<std::borrow::Cow<'_, str>> {
        let run = self.model.runs.get(node.checked_sub(1)?)?;
        Some(std::borrow::Cow::Borrowed(&run.text))
    }
    fn text_slice_controlled(
        &self,
        node: usize,
        start: usize,
        end: usize,
        _: Option<&Control<'_>>,
    ) -> String {
        let base = self.offsets[node - 1];
        self.model.runs[node - 1].text[start - base..end - base].to_owned()
    }
    fn style(&self, node: usize) -> &ComputedStyle {
        &self.styles[node]
    }
    fn spine_chapters(&self) -> Vec<(usize, usize)> {
        Vec::new()
    }
    fn chapter_path(&self, _: usize) -> Option<String> {
        None
    }
    fn resource_by_path(&self, _: &str) -> Option<usize> {
        None
    }
}

#[derive(Default)]
pub(super) struct Shape {
    pub lines: Vec<Line>,
    pub glyphs: Vec<Glyph>,
    pub height: f32,
}

impl Shape {
    pub(super) fn new(
        model: &docx::EditBlock,
        config: &LayoutConfig,
        font: Option<Arc<FontSet>>,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let (lines, glyphs) = with_runs(model, config, |source| {
            FlowBuilder::shape_edit_paragraph(Box::new(source), font, config, control)
        })?;
        let height = lines.iter().map(|line| line.height).sum();
        Ok(Self {
            lines,
            glyphs,
            height,
        })
    }
    pub(super) fn glyphs_for(&self, line: Line) -> &[Glyph] {
        &self.glyphs[line.glyph_start..line.glyph_start + line.glyph_count]
    }
    pub(super) fn shared_lines(&self, other: &Self) -> usize {
        self.lines
            .iter()
            .zip(&other.lines)
            .take_while(|&(&a, &b)| a == b && self.glyphs_for(a) == other.glyphs_for(b))
            .count()
    }
}
