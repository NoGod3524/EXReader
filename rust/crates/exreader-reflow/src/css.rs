// SPDX-License-Identifier: MIT

//! CSS parsing, selector matching, cascade, inheritance, `@font-face` discovery,
//! and computed node styles mirroring `src/style.c`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use exreader_core::document::{Document, NodeKind, local_name};
use exreader_core::error::{Control, Result, check_cancelled};
use exreader_core::text::{Direction, resolve_path};

use crate::text::{FontInput, TextOrientation, WritingMode};

/// CSS `display` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CssDisplay {
    /// Inline flow element.
    #[default]
    Inline,
    /// Block container.
    Block,
    /// Inline-level block container.
    InlineBlock,
    /// Hidden element producing no layout boxes or glyphs.
    None,
    /// List item (`li`).
    ListItem,
    /// Table container (`table`).
    Table,
    /// Table row (`tr`).
    TableRow,
    /// Table cell (`td`/`th`).
    TableCell,
    /// Table header group (`thead`).
    TableHeaderGroup,
    /// Table body/footer group (`tbody`/`tfoot`).
    TableRowGroup,
    /// Table column (`col`).
    TableColumn,
    /// Table column group (`colgroup`).
    TableColumnGroup,
}

/// CSS `text-align` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextAlign {
    /// Logical start (left in LTR, right in RTL).
    #[default]
    Start,
    /// Logical end (right in LTR, left in RTL).
    End,
    /// Physical left.
    Left,
    /// Physical right.
    Right,
    /// Centered.
    Center,
    /// Justified.
    Justify,
}

/// CSS `border-style` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BorderStyle {
    /// No border.
    #[default]
    None,
    /// Hidden border (wins collapse ties).
    Hidden,
    /// Solid rectangle border.
    Solid,
    /// Dashed border.
    Dashed,
    /// Dotted border.
    Dotted,
    /// Double parallel-line border.
    Double,
}

/// One physical side border (`top`, `right`, `bottom`, `left`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BorderSide {
    /// Width in pixels.
    pub width: f32,
    /// Color as straight `0xRRGGBBAA`.
    pub color: u32,
    /// Line style.
    pub style: BorderStyle,
}

const BLACK: u32 = 0x0000_00ff;

// Only needed while applying declarations, before the text color is final.
#[derive(Clone, Copy)]
enum BorderColor {
    Omitted,
    Fixed(u32),
    CurrentColor,
}

/// CSS `float` side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FloatSide {
    /// In normal flow.
    #[default]
    None,
    /// Float left (or inline-start).
    Left,
    /// Float right (or inline-end).
    Right,
}

/// CSS `clear` side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ClearSide {
    /// No clear.
    #[default]
    None,
    /// Clear left floats.
    Left,
    /// Clear right floats.
    Right,
    /// Clear both sides.
    Both,
}

/// CSS `ruby-align` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RubyAlign {
    /// Text keeps its spacing in the middle.
    #[default]
    Center,
    /// Text keeps its spacing at the start.
    Start,
    /// Spare room goes between clusters.
    SpaceBetween,
    /// Spare room goes around every cluster.
    SpaceAround,
}

/// CSS `vertical-align` values for table cells and inline boxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum VerticalAlign {
    /// Baseline alignment.
    #[default]
    Baseline,
    /// Top alignment.
    Top,
    /// Middle alignment.
    Middle,
    /// Bottom alignment.
    Bottom,
    /// Subscript shift.
    Sub,
    /// Superscript shift.
    Super,
}

/// CSS `table-layout` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TableLayout {
    /// Intrinsic content-based auto column sizing.
    #[default]
    Auto,
    /// Fixed equal or declared column sizing.
    Fixed,
}

/// CSS `border-collapse` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BorderCollapse {
    /// Separate cell borders with `border-spacing`.
    #[default]
    Separate,
    /// Collapsed shared grid borders.
    Collapse,
}

/// CSS `position` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PositionMode {
    /// Normal flow.
    #[default]
    Static,
    /// Relative offset.
    Relative,
    /// Absolute positioning (honored on pre-paginated fixed pages).
    Absolute,
}

/// CSS `hyphens` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HyphensMode {
    /// Break only at soft hyphens / explicit hyphens.
    #[default]
    Manual,
    /// Never break inside words.
    None,
    /// Allow automatic dictionary hyphenation.
    Auto,
}

/// CSS `text-combine-upright` mode (tate-chu-yoko).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CombineUpright {
    /// No combining.
    #[default]
    None,
    /// Combine all characters of the element horizontally in one em.
    All,
    /// Combine short ASCII digit runs.
    Digits,
}

/// Length value used for dimensions and offsets.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum CssLength {
    /// Automatic / unspecified.
    #[default]
    Auto,
    /// Absolute pixel length.
    Px(f32),
    /// Percentage of containing block.
    Percent(f32),
}

/// Discovered `@font-face` rule referencing a local document resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFaceRule {
    /// Declared font family name.
    pub family: String,
    /// Local relative URLs inside `src:`.
    pub sources: Vec<String>,
    /// URL base of an external stylesheet. Inline rules use the chapter path.
    pub stylesheet: Option<String>,
    /// Chapter index owning the stylesheet (`None` for user CSS).
    pub chapter: Option<usize>,
    /// Bold weight requested.
    pub bold: bool,
    /// Italic style requested.
    pub italic: bool,
}

/// Computed CSS style for one DOM node.
#[derive(Debug, Clone, PartialEq)]
pub struct ComputedStyle {
    /// Font size in pixels.
    pub font_size: f32,
    /// Bold flag (`font-weight >= 600` or `bold`).
    pub bold: bool,
    /// Italic/oblique flag.
    pub italic: bool,
    /// Foreground color (`0xRRGGBBAA`).
    pub color: u32,
    /// Background color (`0xRRGGBBAA`, 0 = transparent).
    pub background: u32,
    /// Unitless line-height multiplier.
    pub line_height: f32,
    /// Inherited computed absolute CSS length, before dividing by the local font size.
    pub absolute_leading: Option<f32>,
    /// Horizontal text alignment.
    pub text_align: TextAlign,
    /// First-line indent in pixels.
    pub text_indent: f32,
    /// A declared or inherited indent, including an explicit zero.
    pub text_indent_declared: bool,
    /// Letter spacing in pixels.
    pub letter_spacing: f32,
    /// Underline decoration.
    pub underline: bool,
    /// Strikethrough decoration.
    pub strike: bool,
    /// Box display mode.
    pub display: CssDisplay,
    /// Explicit width.
    pub width: CssLength,
    /// Explicit height.
    pub height: CssLength,
    /// Optional maximum width.
    pub max_width: CssLength,
    /// Optional maximum height.
    pub max_height: CssLength,
    /// Margins `[top, right, bottom, left]` in pixels.
    pub margin: [f32; 4],
    /// Percentage margins, resolved against the containing inline size at layout.
    pub margin_pct: [f32; 4],
    /// True when the corresponding margin side is `auto`.
    pub margin_auto: [bool; 4],
    /// Padding `[top, right, bottom, left]` in pixels.
    pub padding: [f32; 4],
    /// Optional percentage padding `[top, right, bottom, left]`.
    pub padding_pct: [Option<f32>; 4],
    /// Borders `[top, right, bottom, left]`.
    pub borders: [BorderSide; 4],
    /// True when the corresponding border color was explicitly specified,
    /// including `currentColor`. An omitted color defaults to black.
    pub border_color_set: [bool; 4],
    /// Table border collapse mode.
    pub border_collapse: BorderCollapse,
    /// Table horizontal border spacing in pixels.
    pub border_spacing: f32,
    /// Table vertical border spacing in pixels.
    pub border_spacing_v: f32,
    /// Table layout algorithm.
    pub table_layout: TableLayout,
    /// Vertical alignment.
    pub vertical_align: VerticalAlign,
    /// Inherited HTML `valign` hint from table section/row ancestors.
    pub valign_inherited: Option<VerticalAlign>,
    /// Float side.
    pub float_side: FloatSide,
    /// Clear side.
    pub clear_side: ClearSide,
    /// Inline base direction.
    pub direction: Direction,
    /// Block/inline writing mode.
    pub writing_mode: WritingMode,
    /// This element explicitly establishes its own writing mode.
    pub writing_mode_declared: bool,
    /// Vertical text orientation.
    pub text_orientation: TextOrientation,
    /// Tate-chu-yoko combining mode.
    pub combine_upright: CombineUpright,
    /// Maximum length of a combined digit run.
    pub combine_digits: u8,
    /// Enclosing ruby container, if any.
    pub ruby_root: Option<usize>,
    /// The current element belongs to a ruby annotation.
    pub ruby_note: bool,
    /// Ruby annotations are placed below or to the left of their base.
    pub ruby_under: bool,
    /// Distribution of ruby text over its columns.
    pub ruby_align: RubyAlign,
    /// Positioning scheme.
    pub position: PositionMode,
    /// Inset `[top, right, bottom, left]` for positioned elements.
    pub inset: [CssLength; 4],
    /// Hyphenation mode.
    pub hyphens: HyphensMode,
    /// An authored or user rule explicitly chose the inherited hyphenation mode.
    pub hyphens_specified: bool,
    /// Comma-separated `font-family` list.
    pub family: String,
    /// True when `list-style: none`.
    pub list_style_none: bool,
    /// True when `break-before: page` / `page-break-before: always`.
    pub page_break_before: bool,
    /// True when `break-after: page` / `page-break-after: always`.
    pub page_break_after: bool,
    /// Inherited BCP 47 language tag (from `lang`/`xml:lang`).
    pub lang: String,
}

impl ComputedStyle {
    /// Used line height in pixels.
    pub fn leading(&self) -> f32 {
        self.absolute_leading
            .unwrap_or(self.line_height * self.font_size)
    }

    /// Root default style matching `exr_layout_options`.
    pub fn root(font_size: f32, line_height: f32, direction: Direction) -> Self {
        Self {
            font_size,
            bold: false,
            italic: false,
            color: 0x0000_00ff,
            background: 0,
            line_height,
            absolute_leading: None,
            text_align: TextAlign::Start,
            text_indent: 0.0,
            text_indent_declared: false,
            letter_spacing: 0.0,
            underline: false,
            strike: false,
            display: CssDisplay::Block,
            width: CssLength::Auto,
            height: CssLength::Auto,
            max_width: CssLength::Auto,
            max_height: CssLength::Auto,
            margin: [0.0; 4],
            margin_auto: [false; 4],
            margin_pct: [0.; 4],
            padding: [0.0; 4],
            padding_pct: [None; 4],
            borders: [BorderSide {
                color: BLACK,
                ..BorderSide::default()
            }; 4],
            border_color_set: [false; 4],
            border_collapse: BorderCollapse::Separate,
            border_spacing: 0.0,
            border_spacing_v: 0.0,
            table_layout: TableLayout::Auto,
            vertical_align: VerticalAlign::Baseline,
            valign_inherited: None,
            float_side: FloatSide::None,
            clear_side: ClearSide::None,
            direction,
            writing_mode: WritingMode::HorizontalTb,
            writing_mode_declared: false,
            text_orientation: TextOrientation::Mixed,
            combine_upright: CombineUpright::None,
            combine_digits: 2,
            ruby_root: None,
            ruby_note: false,
            ruby_under: false,
            ruby_align: RubyAlign::Center,
            position: PositionMode::Static,
            inset: [CssLength::Auto; 4],
            hyphens: HyphensMode::Manual,
            hyphens_specified: false,
            family: String::new(),
            list_style_none: false,
            page_break_before: false,
            page_break_after: false,
            lang: String::new(),
        }
    }

    fn inherit_from(parent: &Self) -> Self {
        Self {
            font_size: parent.font_size,
            bold: parent.bold,
            italic: parent.italic,
            color: parent.color,
            background: 0,
            line_height: parent.line_height,
            absolute_leading: parent.absolute_leading,
            text_align: parent.text_align,
            text_indent: parent.text_indent,
            text_indent_declared: parent.text_indent_declared,
            letter_spacing: parent.letter_spacing,
            underline: parent.underline,
            strike: parent.strike,
            display: CssDisplay::Inline,
            width: CssLength::Auto,
            height: CssLength::Auto,
            max_width: CssLength::Auto,
            max_height: CssLength::Auto,
            margin: [0.0; 4],
            margin_auto: [false; 4],
            margin_pct: [0.; 4],
            padding: [0.0; 4],
            padding_pct: [None; 4],
            borders: [BorderSide {
                color: BLACK,
                ..BorderSide::default()
            }; 4],
            border_color_set: [false; 4],
            border_collapse: parent.border_collapse,
            border_spacing: parent.border_spacing,
            border_spacing_v: parent.border_spacing_v,
            table_layout: TableLayout::Auto,
            vertical_align: VerticalAlign::Baseline,
            valign_inherited: parent.valign_inherited,
            float_side: FloatSide::None,
            clear_side: ClearSide::None,
            direction: parent.direction,
            writing_mode: parent.writing_mode,
            writing_mode_declared: false,
            text_orientation: parent.text_orientation,
            combine_upright: parent.combine_upright,
            combine_digits: parent.combine_digits,
            ruby_root: parent.ruby_root,
            ruby_note: parent.ruby_note,
            ruby_under: parent.ruby_under,
            ruby_align: parent.ruby_align,
            position: PositionMode::Static,
            inset: [CssLength::Auto; 4],
            hyphens: parent.hyphens,
            hyphens_specified: parent.hyphens_specified,
            family: parent.family.clone(),
            list_style_none: parent.list_style_none,
            page_break_before: false,
            page_break_after: false,
            lang: parent.lang.clone(),
        }
    }
}

/// Complete computed style table + discovered `@font-face` rules for a [`Document`].
#[derive(Debug, Clone)]
pub struct StyleSheet {
    /// One computed style per DOM node index.
    pub styles: Vec<ComputedStyle>,
    /// Discovered local `@font-face` rules.
    pub font_rules: Vec<FontFaceRule>,
}

#[derive(Clone)]
struct Decl {
    prop: String,
    value: String,
    important: bool,
}

#[derive(Clone)]
struct SimpleSelector {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<(String, Option<String>)>,
}

#[derive(Clone)]
struct Selector {
    /// Pairs of `(combinator_is_child, compound)` from left to right.
    parts: Vec<(bool, SimpleSelector)>,
    specificity: u32,
}

#[derive(Clone)]
struct Rule {
    selector: Selector,
    decls: Arc<[Decl]>,
    chapter: Option<usize>,
    user: bool,
    order: usize,
}

/// A name which the subject of a selector requires.
#[derive(PartialEq, Eq, Hash)]
enum RuleKey<'a> {
    Any,
    Tag(Cow<'a, str>),
    Class(&'a str),
    Id(&'a str),
}

/// Rules by chapter and subject, so that a node is not tested against the
/// rules which cannot match it. Every chapter repeats its linked stylesheets.
struct RuleIndex<'a>(HashMap<(Option<usize>, RuleKey<'a>), Vec<usize>>);
impl<'a> RuleIndex<'a> {
    fn new(rules: &'a [Rule]) -> Self {
        let mut index: HashMap<_, Vec<usize>> = HashMap::new();
        for (at, rule) in rules.iter().enumerate() {
            let Some((_, subject)) = rule.selector.parts.last() else {
                continue;
            };
            let key = if let Some(id) = &subject.id {
                RuleKey::Id(id)
            } else if let Some(class) = subject.classes.first() {
                RuleKey::Class(class)
            } else if let Some(tag) = &subject.tag {
                RuleKey::Tag(Cow::Owned(tag.to_ascii_lowercase()))
            } else {
                RuleKey::Any
            };
            index.entry((rule.chapter, key)).or_default().push(at);
        }
        Self(index)
    }

    /// Positions of the rules which may match a node, in cascade order.
    fn candidates(&self, doc: &'a Document, node: usize, out: &mut Vec<usize>) {
        out.clear();
        let node = &doc.nodes()[node];
        let tag = node.name.as_deref().map_or("", local_name);
        let tag = if tag.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(tag.to_ascii_lowercase())
        } else {
            Cow::Borrowed(tag)
        };
        let id = node
            .attribute("id")
            .or_else(|| node.attribute("http://www.w3.org/XML/1998/namespace|id"));
        let classes = node.attribute("class").unwrap_or("");
        // Rules without a chapter apply everywhere.
        for chapter in [None, node.chapter] {
            let mut add = |key| out.extend(self.0.get(&(chapter, key)).into_iter().flatten());
            add(RuleKey::Any);
            add(RuleKey::Tag(tag.clone()));
            if let Some(id) = id {
                add(RuleKey::Id(id));
            }
            for class in classes.split_ascii_whitespace() {
                add(RuleKey::Class(class));
            }
            if node.chapter.is_none() {
                break;
            }
        }
        // A repeated class name finds its rules twice.
        out.sort_unstable();
        out.dedup();
    }
}

/// Scratch space for the cascade, excluding the returned style table.
pub(crate) struct CssWorkspace {
    limit: usize,
    used: usize,
    pub(crate) peak: usize,
    standalone_css: bool,
}
impl CssWorkspace {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            used: 0,
            peak: 0,
            standalone_css: false,
        }
    }
    fn scratch(&mut self, n: usize) -> Result<()> {
        let required = self
            .used
            .checked_add(n)
            .filter(|&x| x <= self.limit)
            .ok_or_else(|| exreader_core::error::Error::limit("CSS exceeds chapter workspace"))?;
        self.peak = self.peak.max(required);
        Ok(())
    }
    fn charge(&mut self, n: usize) -> Result<()> {
        self.scratch(n)?;
        self.used += n;
        Ok(())
    }
    fn linked(&self, doc: &Document, index: usize) -> Result<Option<Vec<u8>>> {
        use exreader_core::error::{Error, Status};
        let resource = &doc.resources()[index];
        let cap = ((self.limit - self.used) / 5).min(exreader_core::document::MAX_RESOURCE_BYTES);
        let result = if let Some(data) = &resource.data {
            if data.len() > cap {
                Err(Error::limit("Stylesheet exceeds chapter workspace"))
            } else {
                Ok(data.clone())
            }
        } else if let Some(loader) = doc.resource_loader() {
            loader.load_resource(&resource.path, cap)
        } else {
            return Ok(None);
        };
        match result {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error)
                if self.limit != usize::MAX
                    && matches!(error.status, Status::Limit | Status::Io | Status::Cancelled) =>
            {
                Err(error)
            }
            Err(_) => Ok(None),
        }
    }
}

/// Part of `basis` given in percent, rounded like the native length.
pub(crate) fn share(percent: f32, basis: f32) -> f32 {
    percent / 100. * basis
}

impl StyleSheet {
    /// Resolve styles across all nodes in `doc`.
    ///
    /// When `document_css` is enabled, linked `<link>` stylesheets are loaded only
    /// when the `rel` attribute contains the exact ASCII-whitespace-separated
    /// lowercase token `"stylesheet"` (matching the native C reader's `word_in`
    /// check). Mixed-case or uppercase tokens (such as `"styleSheet"` or
    /// `"STYLESHEET"`) and substring/punctuated values (such as `"notstylesheet"`
    /// or `"alternate,stylesheet"`) are ignored, whereas whitespace-delimited token
    /// lists such as `"alternate stylesheet"` match. This preserves native engine
    /// parity on publications whose mixed-case stylesheet links are intentionally
    /// not applied, while leaving `user_css`, inline `<style>`, and `@font-face`
    /// processing unchanged.
    #[allow(clippy::too_many_arguments)]
    pub fn compute(
        doc: &Document,
        font_size: f32,
        line_height: f32,
        paragraph_spacing: f32,
        direction: Direction,
        document_css: bool,
        user_css: Option<&str>,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let mut work = CssWorkspace::new(usize::MAX);
        work.standalone_css = true;
        Self::compute_limited(
            doc,
            font_size,
            line_height,
            paragraph_spacing,
            direction,
            document_css,
            user_css,
            control,
            &mut work,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compute_layout(
        doc: &Document,
        font_size: f32,
        line_height: f32,
        paragraph_spacing: f32,
        direction: Direction,
        document_css: bool,
        user_css: Option<&str>,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Self::compute_limited(
            doc,
            font_size,
            line_height,
            paragraph_spacing,
            direction,
            document_css,
            user_css,
            control,
            &mut CssWorkspace::new(usize::MAX),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compute_limited(
        doc: &Document,
        font_size: f32,
        line_height: f32,
        paragraph_spacing: f32,
        direction: Direction,
        document_css: bool,
        user_css: Option<&str>,
        control: Option<&Control<'_>>,
        work: &mut CssWorkspace,
    ) -> Result<Self> {
        let mut rules = Vec::new();
        let mut font_rules = Vec::new();
        let mut order = 0usize;

        if document_css {
            // Collect linked stylesheets and inline <style> elements per chapter.
            for (idx, node) in doc.nodes().iter().enumerate() {
                if idx.trailing_zeros() >= 8 {
                    check_cancelled(control)?;
                }
                let tag = node.html_tag(doc.format());
                if tag.eq_ignore_ascii_case("style") {
                    let mut css = String::new();
                    let mut child = node.first_child;
                    while let Some(c) = child {
                        if let Some(t) = doc.nodes()[c].text.as_deref() {
                            css.push_str(t);
                        }
                        child = doc.nodes()[c].next_sibling;
                    }
                    parse_stylesheet(
                        &css,
                        node.chapter,
                        false,
                        &mut rules,
                        &mut font_rules,
                        &mut order,
                        work,
                        0,
                    )?;
                } else if tag.eq_ignore_ascii_case("link")
                    && node.attribute("rel").is_some_and(rel_has_stylesheet)
                    && let Some(href) = node.attribute("href")
                {
                    let base_ch = node.chapter.unwrap_or(0);
                    let base_path = doc.chapters().get(base_ch).map_or("", |c| c.path.as_str());
                    if let Some(resolved) = resolve_path(base_path, href)
                        && let Some(res_idx) =
                            doc.resources().iter().position(|r| r.path == resolved)
                        && let Some(bytes) = work.linked(doc, res_idx)?
                        && let Ok(css_text) = exreader_core::text::decode_text(&bytes)
                    {
                        let start = font_rules.len();
                        parse_stylesheet(
                            &css_text,
                            node.chapter,
                            false,
                            &mut rules,
                            &mut font_rules,
                            &mut order,
                            work,
                            0,
                        )?;
                        for face in &mut font_rules[start..] {
                            face.stylesheet = Some(resolved.clone());
                        }
                    }
                }
            }
        }

        if let Some(ucss) = user_css
            && !ucss.trim().is_empty()
        {
            parse_stylesheet(
                ucss,
                None,
                true,
                &mut rules,
                &mut font_rules,
                &mut order,
                work,
                0,
            )?;
        }

        let root_dir = direction;
        let mut root_style = ComputedStyle::root(font_size, line_height, root_dir);
        if let Some(lang) = doc.language() {
            lang.clone_into(&mut root_style.lang);
        }
        let mut styles = vec![root_style.clone(); doc.nodes().len()];

        let total_nodes = doc.nodes().len() as u64;
        if let Some(ctrl) = control {
            ctrl.poll(exreader_core::error::Stage::Style, 0, total_nodes)?;
        }
        let mut dynamic = 0;
        work.scratch(rules.len() * 4 * size_of::<usize>())?;
        let index = RuleIndex::new(&rules);
        let mut candidates = Vec::new();
        for i in 0..doc.nodes().len() {
            if i.trailing_zeros() >= 8
                && let Some(ctrl) = control
            {
                ctrl.poll(exreader_core::error::Stage::Style, i as u64, total_nodes)?;
            }
            let parent_style = doc.nodes()[i].parent.map_or(&root_style, |p| &styles[p]);
            let mut st = ComputedStyle::inherit_from(parent_style);
            if !work.standalone_css {
                // The SDK starts with a 3px width and no border style.
                for border in &mut st.borders {
                    border.width = 3.;
                }
            }
            apply_ua_defaults(doc, i, paragraph_spacing, work.standalone_css, &mut st);
            if !work.standalone_css {
                // Explicit row groups default to middle. A direct child
                // row inherits from the table without an implied tbody.
                // Apply the HTML hint before the author/user cascade.
                let node = &doc.nodes()[i];
                st.vertical_align = node
                    .attribute("valign")
                    .and_then(parse_html_valign)
                    .unwrap_or_else(|| match node.html_tag(doc.format()) {
                        "thead" | "tbody" | "tfoot" => VerticalAlign::Middle,
                        "tr" | "td" | "th" => parent_style.vertical_align,
                        _ => st.vertical_align,
                    });
            }

            // Apply HTML dir/lang attributes before CSS cascade.
            if let Some(dir_attr) = doc.nodes()[i].attribute("dir") {
                match dir_attr.trim().to_ascii_lowercase().as_str() {
                    "rtl" => st.direction = Direction::Rtl,
                    "ltr" => st.direction = Direction::Ltr,
                    "auto" => st.direction = Direction::Auto,
                    _ => {}
                }
            }
            if let Some(lang_attr) = doc.nodes()[i]
                .attribute("http://www.w3.org/XML/1998/namespace|lang")
                .or_else(|| doc.nodes()[i].attribute("lang"))
            {
                lang_attr.trim().clone_into(&mut st.lang);
            }

            // Collect matching author + user declarations sorted by cascade rank.
            let mut matched: Vec<(u64, &Decl)> = Vec::new();
            index.candidates(doc, i, &mut candidates);
            for rule in candidates.iter().map(|&at| &rules[at]) {
                if selector_matches(doc, i, &rule.selector) {
                    for decl in rule.decls.iter() {
                        let rank = cascade_rank(
                            rule.user,
                            decl.important,
                            false,
                            rule.selector.specificity,
                            rule.order,
                        );
                        work.scratch((matched.len() + 1) * 3 * size_of::<(u64, &Decl)>())?;
                        matched.push((rank, decl));
                    }
                }
            }

            // Inline style attribute (author origin, highest specificity).
            let inline_decls =
                if document_css && let Some(raw_inline) = doc.nodes()[i].attribute("style") {
                    parse_declarations(raw_inline, !work.standalone_css)
                } else {
                    Vec::new()
                };
            for (di, decl) in inline_decls.iter().enumerate() {
                let rank = cascade_rank(false, decl.important, true, 0, order + di);
                work.scratch((matched.len() + 1) * 3 * size_of::<(u64, &Decl)>())?;
                matched.push((rank, decl));
            }
            matched.sort_by_key(|&(rank, _)| rank);
            let root_fs = font_size;
            let parent_fs = parent_style.font_size;
            let mut border_colors = [BorderColor::Omitted; 4];
            if !work.standalone_css {
                // Tracking is a host preference. The SDK cascade does not
                // take it from publications.
                matched.retain(|(rank, decl)| rank >> 61 != 0 || decl.prop != "letter-spacing");
            }
            for (_, decl) in &matched {
                if decl.prop == "font-size"
                    && (work.standalone_css || sdk_value(decl, parent_fs, parent_fs, root_fs))
                {
                    apply_declaration(
                        &mut st,
                        parent_style,
                        &decl.prop,
                        &decl.value,
                        &mut border_colors,
                        root_fs,
                        work.standalone_css,
                    );
                }
            }
            for (_, decl) in &matched {
                if decl.prop != "font-size"
                    && (work.standalone_css || sdk_value(decl, st.font_size, parent_fs, root_fs))
                {
                    apply_declaration(
                        &mut st,
                        parent_style,
                        &decl.prop,
                        &decl.value,
                        &mut border_colors,
                        root_fs,
                        work.standalone_css,
                    );
                }
            }
            // Default paragraph spacing and list insets follow the direction
            // of block progression. Author values stay on physical sides.
            if !work.standalone_css && st.writing_mode.is_vertical() {
                let kind = doc.nodes()[i].kind;
                let em = st.font_size;
                let declared = |property: &str| {
                    let shorthand = property.split('-').next();
                    matched.iter().any(|(_, decl)| {
                        (decl.prop == property || shorthand == Some(decl.prop.as_str()))
                            && sdk_value(decl, em, parent_fs, root_fs)
                    })
                };
                if kind == NodeKind::List && !declared("padding-left") {
                    st.padding[3] = 0.;
                    if !declared("padding-top") {
                        st.padding[0] = em;
                    }
                }
                if matches!(kind, NodeKind::Paragraph | NodeKind::Heading)
                    && !declared("margin-bottom")
                {
                    let (side, prop) = if st.writing_mode == WritingMode::VerticalRl {
                        (3, "margin-left")
                    } else {
                        (1, "margin-right")
                    };
                    st.margin[2] = 0.;
                    if !declared(prop) {
                        st.margin[side] = paragraph_spacing;
                    }
                }
            }
            // A title is a block whatever its element or author display.
            // Table parts keep their place in the grid.
            if !work.standalone_css
                && st.display != CssDisplay::None
                && !matches!(doc.nodes()[i].kind, NodeKind::Row | NodeKind::Cell)
                && title_element(
                    doc.nodes()[i].kind,
                    doc.nodes()[i].attribute("role"),
                    doc.nodes()[i].attribute("class"),
                )
            {
                st.display = CssDisplay::Block;
            }
            if let Some(length) = st.absolute_leading {
                st.line_height = length / st.font_size.max(1.);
            }
            // Decorations are painted by the ancestor that establishes
            // them. Descendant "none" removes only local decorations.
            st.underline |= parent_style.underline;
            st.strike |= parent_style.strike;
            for (side, color) in border_colors.into_iter().enumerate() {
                if !work.standalone_css && st.borders[side].style == BorderStyle::None {
                    st.borders[side].width = 0.;
                }
                st.border_color_set[side] = !matches!(color, BorderColor::Omitted);
                st.borders[side].color = match color {
                    BorderColor::Omitted => BLACK,
                    BorderColor::Fixed(value) => value,
                    BorderColor::CurrentColor => st.color,
                };
            }
            let n = st.family.capacity() + st.lang.capacity();
            work.charge(n)?;
            dynamic += n;
            styles[i] = st;
        }

        // Propagate document writing-mode from <html>/<body> when set on either.
        // Keep dynamic style storage in the result's own memory estimate.
        work.peak = work.peak.saturating_sub(dynamic).max(work.used - dynamic);
        work.used -= dynamic;
        Ok(Self { styles, font_rules })
    }

    /// Borrow computed style for DOM node `node`.
    pub fn get(&self, node: usize) -> &ComputedStyle {
        &self.styles[node]
    }

    /// Approximate retained bytes for computed styles and font-face rules.
    pub fn memory_size(&self) -> usize {
        let mut bytes = self.styles.capacity() * std::mem::size_of::<ComputedStyle>()
            + self.font_rules.capacity() * std::mem::size_of::<FontFaceRule>();
        for style in &self.styles {
            bytes += style.family.capacity() + style.lang.capacity();
        }
        for rule in &self.font_rules {
            bytes += rule.family.capacity()
                + rule.stylesheet.as_ref().map_or(0, String::capacity)
                + rule.sources.capacity() * size_of::<String>();
            for src in &rule.sources {
                bytes += src.capacity();
            }
        }
        bytes
    }

    /// Load used local `@font-face` fonts referenced by computed styles.
    pub fn load_embedded_fonts(&self, doc: &Document) -> Vec<FontInput> {
        self.load_embedded_fonts_with_styles(doc).0
    }

    /// Load each usable font face alongside its stylesheet family, weight and style.
    pub fn load_embedded_fonts_with_styles(
        &self,
        doc: &Document,
    ) -> (Vec<FontInput>, Vec<EmbeddedFaceStyle>) {
        let (fonts, styles) = self.scoped_fonts(doc);
        (fonts, styles.into_iter().map(|(style, _)| style).collect())
    }

    pub(crate) fn scoped_fonts(&self, doc: &Document) -> (Vec<FontInput>, Vec<ScopedFaceStyle>) {
        let mut out = Vec::new();
        let mut remaining = crate::text::MAX_MANAGED_FONT_BYTES;
        let mut styles = Vec::new();
        // The palette of a chapter window has no style for each node.
        let by_node = self.styles.len() == doc.nodes().len();
        for rule in &self.font_rules {
            if out.len() >= crate::text::MAX_FONT_FACES {
                break;
            }
            let used = self.styles.iter().enumerate().any(|(node, st)| {
                // A sheet which many chapters link declares its faces once for
                // each, and only the chapters which use one load it.
                st.display != CssDisplay::None
                    && (!by_node
                        || rule.chapter.is_none()
                        || doc.nodes()[node].chapter == rule.chapter)
                    && st.family.split(',').any(|f| {
                        f.trim()
                            .trim_matches(['\'', '"'])
                            .eq_ignore_ascii_case(&rule.family)
                    })
            });
            if !used {
                continue;
            }
            let base_path = rule
                .chapter
                .and_then(|ci| doc.chapters().get(ci))
                .map_or("", |c| c.path.as_str());
            let base_path = rule.stylesheet.as_deref().unwrap_or(base_path);
            for src in &rule.sources {
                if let Some(resolved) = resolve_path(base_path, src)
                    && let Some(idx) = doc.resources().iter().position(|r| r.path == resolved)
                    && let Ok(bytes) = doc.resource_bytes(idx)
                    && let Some(input) = FontInput::embedded(bytes, remaining)
                {
                    remaining -= input.data.len();
                    styles.push(((rule.family.clone(), rule.bold, rule.italic), rule.chapter));
                    out.push(input);
                    break;
                }
            }
        }
        (out, styles)
    }
}

/// CSS family, bold and italic attributes of an embedded font.
pub type EmbeddedFaceStyle = (String, bool, bool);
pub(crate) type ScopedFaceStyle = (EmbeddedFaceStyle, Option<usize>);

/// Returns true when a `<link rel="...">` attribute contains the exact
/// ASCII-whitespace-separated lowercase token `"stylesheet"`, mirroring
/// `word_in(..., "stylesheet", 10)` in `src/style.c`.
fn rel_has_stylesheet(rel: &str) -> bool {
    rel.split_ascii_whitespace()
        .any(|token| token == "stylesheet")
}

fn cascade_rank(user: bool, important: bool, inline: bool, specificity: u32, order: usize) -> u64 {
    let origin_band: u64 = match (user, important) {
        (false, false) => 0,
        (false, true) => 1,
        (true, false) => 2,
        (true, true) => 3,
    };
    let inline_bit = u64::from(inline) << 59;
    (origin_band << 60)
        | inline_bit
        | (u64::from(specificity.min(0x00ff_ffff)) << 32)
        | (order as u64 & 0xffff_ffff)
}

/// Headings, `role="heading"` and conventional title classes open a chapter.
pub(crate) fn title_element(kind: NodeKind, role: Option<&str>, class: Option<&str>) -> bool {
    let has = |value: Option<&str>, names: &[&str]| {
        value.is_some_and(|v| v.split_ascii_whitespace().any(|t| names.contains(&t)))
    };
    kind == NodeKind::Heading
        || has(role, &["heading"])
        || has(
            class,
            &["title", "chapter-title", "chapter_title", "chaptertitle"],
        )
}

// The SDK layout path has a deliberately small set of element defaults. The
// standalone cascade adds conventional browser presentation for its callers.
fn apply_ua_defaults(
    doc: &Document,
    idx: usize,
    paragraph_spacing: f32,
    standalone: bool,
    st: &mut ComputedStyle,
) {
    let node = &doc.nodes()[idx];
    let tag = node.html_tag(doc.format());
    if node.attribute("hidden").is_some()
        || matches!(
            tag,
            "head" | "script" | "style" | "template" | "title" | "meta" | "link"
        )
    {
        st.display = CssDisplay::None;
        return;
    }
    match node.kind {
        NodeKind::Document | NodeKind::Chapter | NodeKind::Section | NodeKind::Note => {
            if tag.eq_ignore_ascii_case("thead") {
                st.display = CssDisplay::TableHeaderGroup;
            } else if tag.eq_ignore_ascii_case("tbody") || tag.eq_ignore_ascii_case("tfoot") {
                st.display = CssDisplay::TableRowGroup;
            } else {
                st.display = CssDisplay::Block;
            }
        }
        NodeKind::Paragraph => {
            st.display = CssDisplay::Block;
            st.margin[2] = paragraph_spacing;
        }
        NodeKind::Heading => {
            st.display = CssDisplay::Block;
            st.bold = true;
            st.font_size = (st.font_size * 1.35).min(256.);
            st.margin[2] = paragraph_spacing;
        }
        NodeKind::List => {
            st.display = CssDisplay::Block;
            if standalone {
                st.padding[3] = st.font_size * 1.5;
                st.margin[2] = paragraph_spacing * 0.5;
            } else {
                st.padding[3] = st.font_size;
            }
        }
        NodeKind::ListItem => {
            st.display = CssDisplay::ListItem;
            if standalone {
                st.margin[2] = paragraph_spacing * 0.25;
            }
        }
        NodeKind::Table => {
            st.display = CssDisplay::Table;
            if standalone {
                st.margin[2] = paragraph_spacing * 0.5;
            }
            st.valign_inherited = None;
        }
        NodeKind::Row => st.display = CssDisplay::TableRow,
        NodeKind::Cell => {
            st.display = CssDisplay::TableCell;
            // The standalone HTML reader preserves table structure and
            // its browser-like cell insets. Constructed and publication
            // tables take their insets exclusively from the cascade.
            if doc.format() == exreader_core::error::Format::Html
                && node
                    .chapter
                    .and_then(|i| doc.chapters().get(i))
                    .is_some_and(|ch| ch.resource.is_none())
            {
                st.padding = [3., 4., 3., 4.];
            }
            if tag == "th" {
                st.bold = true;
                if standalone {
                    st.text_align = TextAlign::Center;
                }
            }
            if let Some(va) = st.valign_inherited {
                st.vertical_align = va;
            }
        }
        NodeKind::Link => {
            st.display = CssDisplay::Inline;
            st.underline |= standalone;
        }
        NodeKind::Image => st.display = CssDisplay::InlineBlock,
        NodeKind::Break | NodeKind::Text => st.display = CssDisplay::Inline,
        NodeKind::Element => match tag {
            "div" | "body" | "html" | "blockquote" | "pre" | "figure" | "figcaption" => {
                st.display = CssDisplay::Block;
                if standalone && tag == "blockquote" {
                    st.margin[3] = st.font_size * 1.25;
                    st.margin[2] = paragraph_spacing;
                }
            }
            "header" | "footer" | "main" | "hr" | "nav" if standalone => {
                st.display = CssDisplay::Block;
            }
            "thead" => st.display = CssDisplay::TableHeaderGroup,
            "tbody" | "tfoot" => st.display = CssDisplay::TableRowGroup,
            "col" => st.display = CssDisplay::TableColumn,
            "colgroup" => st.display = CssDisplay::TableColumnGroup,
            "b" | "strong" => st.bold = true,
            "i" | "em" => st.italic = true,
            "cite" | "dfn" if standalone => st.italic = true,
            "u" => st.underline = true,
            "ins" if standalone => st.underline = true,
            "s" | "del" | "strike" => st.strike = true,
            "sup" if standalone => {
                st.font_size *= 0.72;
                st.vertical_align = VerticalAlign::Super;
            }
            "sub" if standalone => {
                st.font_size *= 0.72;
                st.vertical_align = VerticalAlign::Sub;
            }
            "rp" => st.display = CssDisplay::None,
            "ruby" => {
                st.ruby_root = Some(idx);
                st.ruby_note = false;
            }
            "rtc" | "rt" => {
                if !st.ruby_note {
                    st.font_size = (st.font_size * 0.5).max(4.);
                }
                st.ruby_note = true;
            }
            "center" if standalone => {
                st.display = CssDisplay::Block;
                st.text_align = TextAlign::Center;
            }
            _ => {}
        },
    }
    if matches!(
        st.display,
        CssDisplay::Table
            | CssDisplay::TableCell
            | CssDisplay::TableColumn
            | CssDisplay::TableColumnGroup
    ) || node.kind == NodeKind::Image
    {
        if let Some(w) = node.attribute("width") {
            let parsed = parse_html_length(w, st.font_size);
            if parsed != CssLength::Auto {
                st.width = parsed;
            }
        }
        if let Some(h) = node.attribute("height") {
            let parsed = parse_html_length(h, st.font_size);
            if parsed != CssLength::Auto {
                st.height = parsed;
            }
        }
    }
    if standalone && let Some(va) = node.attribute("valign").and_then(parse_html_valign) {
        if matches!(
            st.display,
            CssDisplay::TableHeaderGroup | CssDisplay::TableRowGroup | CssDisplay::TableRow
        ) {
            st.valign_inherited = Some(va);
        } else if st.display == CssDisplay::TableCell || node.kind == NodeKind::Cell {
            st.vertical_align = va;
        }
    }
    if !standalone {
        return;
    }
    if node
        .attribute("align")
        .is_some_and(|a| a.eq_ignore_ascii_case("center"))
    {
        st.text_align = TextAlign::Center;
    } else if node
        .attribute("align")
        .is_some_and(|a| a.eq_ignore_ascii_case("right"))
    {
        st.text_align = TextAlign::Right;
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_stylesheet(
    css: &str,
    chapter: Option<usize>,
    user: bool,
    rules: &mut Vec<Rule>,
    font_rules: &mut Vec<FontFaceRule>,
    order: &mut usize,
    work: &mut CssWorkspace,
    depth: usize,
) -> Result<()> {
    if depth >= 32 {
        return Err(exreader_core::error::Error::limit(
            "CSS nesting exceeds limit",
        ));
    }
    // Original bytes, decoded text, stripped text and active brace block.
    let buffers = css.len().saturating_mul(5);
    work.charge(buffers)?;
    let clean = strip_css_comments(css);
    let mut i = 0usize;
    let bytes = clean.as_bytes();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'@' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'{' && bytes[i] != b';' {
                i += 1;
            }
            let prelude = clean[start..i].trim();
            if i < bytes.len() && bytes[i] == b';' {
                i += 1;
                continue;
            }
            if i >= bytes.len() {
                break;
            }
            let block = read_brace_block(&clean, &mut i);
            if prelude.to_ascii_lowercase().starts_with("@font-face") {
                if let Some(ff) = parse_font_face(&block, chapter) {
                    font_rules.push(ff);
                }
            } else if prelude.to_ascii_lowercase().starts_with("@media")
                && (prelude.to_ascii_lowercase().contains("all")
                    || prelude.to_ascii_lowercase().contains("screen")
                    || prelude.to_ascii_lowercase().contains("print"))
            {
                // Traverse conditional rules even when layout has no media
                // target. Their depth and workspace charges still apply.
                let prior = (rules.len(), font_rules.len(), *order);
                parse_stylesheet(
                    &block,
                    chapter,
                    user,
                    rules,
                    font_rules,
                    order,
                    work,
                    depth + 1,
                )?;
                if !work.standalone_css {
                    rules.truncate(prior.0);
                    font_rules.truncate(prior.1);
                    *order = prior.2;
                }
            }
            continue;
        }
        let sel_start = i;
        while i < bytes.len() && bytes[i] != b'{' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let sel_text = clean[sel_start..i].trim();
        let body = read_brace_block(&clean, &mut i);
        let declarations = body.bytes().filter(|&b| b == b';').count() + 1;
        work.scratch(declarations * 2 * (size_of::<Decl>() + size_of::<&str>()))?;
        let decls: Arc<[Decl]> = parse_declarations(&body, !work.standalone_css).into();
        if decls.is_empty() {
            continue;
        }
        work.charge(decls.len() * size_of::<Decl>() + body.len() + 2 * size_of::<usize>())?;
        let spans = (1 + sel_text.bytes().filter(|&b| b == b',').count()) * 2 * size_of::<&str>();
        work.charge(spans)?;
        for raw_sel in split_top_level(sel_text, b',') {
            if let Some(selector) = parse_selector(raw_sel.trim()) {
                let mut size = 2 * size_of::<Rule>()
                    + selector.parts.capacity() * size_of::<(bool, SimpleSelector)>()
                    + raw_sel.len();
                for (_, part) in &selector.parts {
                    size += part.classes.capacity() * size_of::<String>()
                        + part.attrs.capacity() * size_of::<(String, Option<String>)>();
                }
                work.charge(size)?;
                rules.push(Rule {
                    selector,
                    decls: Arc::clone(&decls),
                    chapter,
                    user,
                    order: *order,
                });
                *order += 1;
            }
        }
        work.used -= spans;
    }
    work.used -= buffers;
    Ok(())
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let bytes = css.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            let ch = css[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn read_brace_block(s: &str, i: &mut usize) -> String {
    let bytes = s.as_bytes();
    if *i >= bytes.len() || bytes[*i] != b'{' {
        return String::new();
    }
    *i += 1;
    let start = *i;
    let mut depth = 1usize;
    while *i < bytes.len() && depth > 0 {
        match bytes[*i] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b'"' | b'\'' => {
                let q = bytes[*i];
                *i += 1;
                while *i < bytes.len() && bytes[*i] != q {
                    if bytes[*i] == b'\\' {
                        *i += 1;
                    }
                    *i = (*i + 1).min(bytes.len());
                }
            }
            _ => {}
        }
        *i = (*i + 1).min(bytes.len());
    }
    let end = if depth == 0 { *i - 1 } else { *i };
    s[start..end].to_owned()
}

fn split_top_level(s: &str, delim: u8) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut quote = 0u8;
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = b,
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            _ if b == delim && paren == 0 && bracket == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn parse_declarations(body: &str, sdk_rule: bool) -> Vec<Decl> {
    let mut out = Vec::new();
    for chunk in split_top_level(body, b';') {
        let Some((prop, raw_val)) = chunk.split_once(':') else {
            continue;
        };
        let trim = |c: char| {
            if sdk_rule {
                c.is_ascii_whitespace()
            } else {
                c.is_whitespace()
            }
        };
        let prop = prop.trim_matches(trim).to_ascii_lowercase();
        let mut val = raw_val.trim_matches(trim);
        let mut important = false;
        if let Some((head, suffix)) = val.rsplit_once('!')
            && (if sdk_rule {
                suffix.trim_ascii_start()
            } else {
                suffix
            })
            .eq_ignore_ascii_case("important")
        {
            important = true;
            val = head.trim_end_matches(trim);
        }
        // SDK style slots include a terminating byte. Skip the entire
        // oversized value before expanding shorthands. Font-face descriptors
        // and the standalone CSS API do not use these slots.
        if sdk_rule && val.len() >= 128 {
            continue;
        }
        if !prop.is_empty() && !val.is_empty() {
            out.push(Decl {
                prop,
                value: val.to_owned(),
                important,
            });
        }
    }
    out
}

// Decode escaped scalars before matching against SFNT family names.
// An invalid declaration must not displace a preceding valid family.
fn font_families(value: &str) -> Option<String> {
    let mut names = Vec::new();
    for item in split_top_level(value, b',') {
        let item = item.trim();
        let mut name = String::new();
        let mut chars = item.chars().peekable();
        let quote = chars.next_if(|c| matches!(c, '\'' | '"'));
        let mut closed = false;
        while let Some(c) = chars.next() {
            if c == '\\' {
                let mut hex = String::new();
                for _ in 0..6 {
                    if let Some(digit) = chars.next_if(char::is_ascii_hexdigit) {
                        hex.push(digit);
                    } else {
                        break;
                    }
                }
                if hex.is_empty() {
                    name.push(chars.next()?);
                } else {
                    chars.next_if(char::is_ascii_whitespace);
                    name.push(
                        char::from_u32(u32::from_str_radix(&hex, 16).ok()?)
                            .filter(|c| *c != '\0')
                            .unwrap_or(char::REPLACEMENT_CHARACTER),
                    );
                }
            } else if Some(c) == quote {
                if chars.next().is_some() {
                    return None;
                }
                closed = true;
                break;
            } else if quote.is_some() || c.is_alphanumeric() || matches!(c, '-' | '_') {
                name.push(c);
            } else if c.is_ascii_whitespace() {
                if !name.ends_with(' ') {
                    name.push(' ');
                }
            } else {
                return None;
            }
        }
        if name.is_empty() || quote.is_some() && !closed {
            return None;
        }
        names.push(name);
    }
    (!names.is_empty()).then(|| names.join(","))
}

fn parse_font_face(block: &str, chapter: Option<usize>) -> Option<FontFaceRule> {
    let mut family = String::new();
    let mut sources = Vec::new();
    let mut bold = false;
    let mut italic = false;
    for d in parse_declarations(block, false) {
        match d.prop.as_str() {
            "font-family" => {
                if let Some(name) = font_families(&d.value) {
                    family = name;
                }
            }
            "font-weight" => bold = is_bold_weight(&d.value),
            "font-style" => italic = d.value.to_ascii_lowercase().contains("italic"),
            "src" => {
                let mut rest = d.value.as_str();
                while let Some(pos) = rest.to_ascii_lowercase().find("url(") {
                    let after = &rest[pos + 4..];
                    if let Some(end) = after.find(')') {
                        let url = after[..end].trim().trim_matches(['\'', '"']);
                        if !url.is_empty() {
                            sources.push(url.to_owned());
                        }
                        rest = &after[end + 1..];
                    } else {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    (!family.is_empty() && !sources.is_empty()).then_some(FontFaceRule {
        family,
        sources,
        stylesheet: None,
        chapter,
        bold,
        italic,
    })
}

fn parse_selector(raw: &str) -> Option<Selector> {
    let mut parts = Vec::new();
    let mut next_child = false;
    let mut i = 0usize;
    let bytes = raw.as_bytes();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'>' {
            next_child = true;
            i += 1;
            continue;
        }
        if bytes[i] == b'+' || bytes[i] == b'~' {
            // Skip unsupported sibling combinators cleanly rather than mis-matching.
            return None;
        }
        let start = i;
        let mut bracket = false;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'[' {
                bracket = true;
            } else if b == b']' {
                bracket = false;
            } else if !bracket && (b.is_ascii_whitespace() || b == b'>') {
                break;
            }
            i += 1;
        }
        let compound = parse_simple_selector(&raw[start..i])?;
        parts.push((next_child, compound));
        next_child = false;
    }
    if parts.is_empty() {
        return None;
    }
    let mut ids = 0u32;
    let mut classes = 0u32;
    let mut tags = 0u32;
    for (_, s) in &parts {
        if s.id.is_some() {
            ids += 1;
        }
        classes += s.classes.len() as u32 + s.attrs.len() as u32;
        if s.tag.is_some() {
            tags += 1;
        }
    }
    Some(Selector {
        parts,
        specificity: (ids << 16) | (classes << 8) | tags,
    })
}

fn parse_simple_selector(raw: &str) -> Option<SimpleSelector> {
    let mut s = SimpleSelector {
        tag: None,
        id: None,
        classes: Vec::new(),
        attrs: Vec::new(),
    };
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'*' => {
                i += 1;
            }
            b'#' => {
                i += 1;
                let st = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') {
                    i += 1;
                }
                s.id = Some(raw[st..i].to_owned());
            }
            b'.' => {
                i += 1;
                let st = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') {
                    i += 1;
                }
                s.classes.push(raw[st..i].to_owned());
            }
            b'[' => {
                i += 1;
                let st = i;
                while i < bytes.len() && bytes[i] != b']' {
                    i += 1;
                }
                let inner = &raw[st..i];
                if i < bytes.len() {
                    i += 1;
                }
                if let Some((k, v)) = inner.split_once('=') {
                    s.attrs.push((
                        k.trim().to_ascii_lowercase(),
                        Some(v.trim().trim_matches(['\'', '"']).to_owned()),
                    ));
                } else {
                    s.attrs.push((inner.trim().to_ascii_lowercase(), None));
                }
            }
            // A pseudo-element is distinct from its originating element.
            // An unsupported pseudo-class cannot be assumed to match either.
            // Reject this selector but retain its siblings in the selector list.
            b':' => return None,
            _ => {
                let st = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') {
                    i += 1;
                }
                s.tag = Some(raw[st..i].to_ascii_lowercase());
            }
        }
    }
    Some(s)
}

fn simple_matches(doc: &Document, node_idx: usize, s: &SimpleSelector) -> bool {
    let node = &doc.nodes()[node_idx];
    // Host-defined chapters may themselves be named XHTML elements.
    if matches!(node.kind, NodeKind::Text | NodeKind::Document)
        || (node.kind == NodeKind::Chapter && node.name.is_none())
    {
        return false;
    }
    if let Some(ref want_tag) = s.tag {
        // Type selectors also address unqualified host node names.
        // XHTML-only defaults and stylesheet discovery use html_tag separately.
        let got = node.name.as_deref().map_or("", local_name);
        if !got.eq_ignore_ascii_case(want_tag) {
            return false;
        }
    }
    if let Some(ref want_id) = s.id {
        let got = node
            .attribute("id")
            .or_else(|| node.attribute("http://www.w3.org/XML/1998/namespace|id"));
        if got != Some(want_id.as_str()) {
            return false;
        }
    }
    if !s.classes.is_empty() {
        let cls = node.attribute("class").unwrap_or("");
        for want in &s.classes {
            if !cls.split_ascii_whitespace().any(|c| c == want) {
                return false;
            }
        }
    }
    for (k, v) in &s.attrs {
        let got = node.attribute(k);
        match (got, v) {
            (None, _) => return false,
            (Some(actual), Some(expected)) if actual != expected => return false,
            _ => {}
        }
    }
    true
}

fn selector_matches(doc: &Document, node_idx: usize, sel: &Selector) -> bool {
    let mut part_i = sel.parts.len();
    if part_i == 0 {
        return false;
    }
    part_i -= 1;
    if !simple_matches(doc, node_idx, &sel.parts[part_i].1) {
        return false;
    }
    let mut cur = doc.nodes()[node_idx].parent;
    while part_i > 0 {
        let is_child = sel.parts[part_i].0;
        part_i -= 1;
        let target = &sel.parts[part_i].1;
        if is_child {
            let Some(p) = cur else {
                return false;
            };
            if !simple_matches(doc, p, target) {
                return false;
            }
            cur = doc.nodes()[p].parent;
        } else {
            let mut found = None;
            let mut walk = cur;
            while let Some(p) = walk {
                if simple_matches(doc, p, target) {
                    found = Some(p);
                    break;
                }
                walk = doc.nodes()[p].parent;
            }
            let Some(p) = found else {
                return false;
            };
            cur = doc.nodes()[p].parent;
        }
    }
    true
}

// Length grammar of the SDK cascade: finite, non-negative, at most 10000,
// and unitless only for zero. Percentages are returned as fractions.
fn sdk_length(value: &str, em: f32, rem: f32) -> Option<(f32, bool)> {
    let (number, scale, percent) = if let Some(n) = value.strip_suffix("rem") {
        (n, rem, false)
    } else if let Some(n) = value.strip_suffix("em") {
        (n, em, false)
    } else if let Some(n) = value.strip_suffix("pt") {
        (n, 96. / 72., false)
    } else if let Some(n) = value.strip_suffix("px") {
        (n, 1., false)
    } else if let Some(n) = value.strip_suffix('%') {
        (n, 0.01, true)
    } else {
        (value, 0., false)
    };
    let raw = number.parse::<f32>().ok()?;
    let used = raw * scale;
    ((0. ..=10000.).contains(&raw) && used <= 10000. && (scale != 0. || raw == 0.))
        .then_some((used, percent))
}

// An unsupported value invalidates its declaration and leaves the preceding
// winner, or the element default, in place.
fn sdk_value(decl: &Decl, em: f32, parent_em: f32, root: f32) -> bool {
    let value = decl.value.trim().to_ascii_lowercase();
    let length = |v: &str| sdk_length(v, em, root);
    let quad = |auto: bool| {
        let mut count = 0;
        value.split_ascii_whitespace().all(|token| {
            count += 1;
            count <= 4 && ((auto && token == "auto") || length(token).is_some())
        })
    };
    match decl.prop.as_str() {
        "margin" => quad(true),
        "padding" => quad(false),
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" | "width" | "height"
        | "max-width" | "max-height" => value == "auto" || length(&value).is_some(),
        "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
            length(&value).is_some()
        }
        "text-indent" => {
            value == "inherit" || length(&value).is_some_and(|(v, pct)| !pct && v <= 1024.)
        }
        "font-size" => {
            value == "inherit"
                || sdk_length(&value, parent_em, root).is_some_and(|(v, pct)| {
                    (4. ..=256.).contains(&if pct { v * parent_em } else { v })
                })
        }
        "line-height" => {
            matches!(value.as_str(), "inherit" | "normal")
                || value.parse::<f32>().is_ok_and(|v| (0.8..=10.).contains(&v))
                || length(&value).is_some()
        }
        "font-weight" => {
            matches!(
                value.as_str(),
                "inherit" | "normal" | "lighter" | "bold" | "bolder"
            ) || value
                .parse::<f32>()
                .is_ok_and(|v| (100. ..=900.).contains(&v))
        }
        "font-style" => matches!(value.as_str(), "inherit" | "normal" | "italic" | "oblique"),
        "display" => matches!(
            value.as_str(),
            "none" | "block" | "inline" | "table" | "table-row" | "table-cell"
        ),
        "page-break-before" | "break-before" | "page-break-after" | "break-after" => {
            matches!(value.as_str(), "auto" | "always" | "page")
        }
        _ => true,
    }
}

fn apply_declaration(
    st: &mut ComputedStyle,
    parent: &ComputedStyle,
    prop: &str,
    val: &str,
    border_colors: &mut [BorderColor; 4],
    root_fs: f32,
    standalone_css: bool,
) {
    let low = val.trim().to_ascii_lowercase();
    // The SDK accepts lengths for border widths. An unsupported keyword
    // invalidates the entire declaration, leaving earlier winners in place.
    if !standalone_css
        && prop.starts_with("border")
        && low
            .split_ascii_whitespace()
            .any(|t| matches!(t, "thin" | "medium" | "thick"))
    {
        return;
    }
    match prop {
        // A quoted "inherit" is a literal family name. Resolve the bare
        // keyword before parsing names or evaluating element defaults.
        "font-family" if low == "inherit" => st.family.clone_from(&parent.family),
        "font-weight" if low == "inherit" => st.bold = parent.bold,
        "font-style" if low == "inherit" => st.italic = parent.italic,
        "font-size" if low == "inherit" => st.font_size = parent.font_size,
        "text-align" if low == "inherit" => st.text_align = parent.text_align,
        "text-indent" if low == "inherit" => {
            st.text_indent = parent.text_indent;
            st.text_indent_declared = parent.text_indent_declared;
        }
        "line-height" if low == "inherit" => {
            st.line_height = parent.line_height;
            st.absolute_leading = parent.absolute_leading;
        }
        "font-size" => {
            if let Some(px) = parse_font_size(&low, parent.font_size, root_fs) {
                st.font_size = px.clamp(4.0, 512.0);
            }
        }
        "font-weight" => st.bold = is_bold_weight(&low),
        "font-style" => st.italic = low.contains("italic") || low.contains("oblique"),
        "font-family" => {
            if let Some(names) = font_families(val) {
                st.family = names;
            }
        }
        "color" => {
            if let Some(c) = parse_color(&low) {
                st.color = c;
            }
        }
        "background" | "background-color" => {
            for tok in low.split_ascii_whitespace() {
                if let Some(c) = parse_color(tok) {
                    st.background = c;
                    break;
                }
            }
        }
        "line-height" => {
            // Keep absolute lengths intact so pagination can reject a line
            // that cannot fit even on an empty page.
            let (leading, absolute) = if low == "normal" {
                (Some(1.2), None)
            } else if let Ok(unitless) = low.parse::<f32>() {
                let valid = unitless == 0. || (0.8..=10.0).contains(&unitless);
                (valid.then_some(unitless), None)
            } else {
                let length = low.strip_suffix('%').map_or_else(
                    || parse_px(&low, st.font_size, root_fs),
                    |pct| pct.parse().ok().map(|v| share(v, st.font_size)),
                );
                (length.map(|px| px / st.font_size.max(1.0)), length)
            };
            if let Some(value) = leading.filter(|v| v.is_finite() && *v >= 0.0) {
                st.line_height = value;
                st.absolute_leading = absolute;
            }
        }
        "text-align" => match low.as_str() {
            "left" => st.text_align = TextAlign::Left,
            "right" => st.text_align = TextAlign::Right,
            "center" => st.text_align = TextAlign::Center,
            "justify" => st.text_align = TextAlign::Justify,
            "start" => st.text_align = TextAlign::Start,
            "end" => st.text_align = TextAlign::End,
            _ => {}
        },
        "text-indent" => {
            if let Some(px) = parse_px(&low, st.font_size, root_fs) {
                st.text_indent = px;
                st.text_indent_declared = true;
            }
        }
        "letter-spacing" => {
            if low == "normal" {
                st.letter_spacing = 0.0;
            } else if let Some(px) = parse_px(&low, st.font_size, root_fs) {
                st.letter_spacing = px.clamp(-16.0, 64.0);
            }
        }
        "text-decoration" | "text-decoration-line" if !standalone_css => {
            // Both names set the same local flags. Validate the entire value
            // before replacing the previous declaration or element default.
            let (mut underline, mut strike) = (false, false);
            match low.as_str() {
                "none" => {}
                "inherit" => {
                    underline = parent.underline;
                    strike = parent.strike;
                }
                _ => {
                    for token in low.split_ascii_whitespace() {
                        match token {
                            "underline" => underline = true,
                            "line-through" => strike = true,
                            _ => return,
                        }
                    }
                    if !underline && !strike {
                        return;
                    }
                }
            }
            st.underline = underline;
            st.strike = strike;
        }
        "text-decoration" | "text-decoration-line" => {
            if low.contains("none") {
                st.underline = false;
                st.strike = false;
            }
            if low.contains("underline") {
                st.underline = true;
            }
            if low.contains("line-through") {
                st.strike = true;
            }
        }
        "display" => match low.as_str() {
            "none" => st.display = CssDisplay::None,
            "block" | "flex" | "grid" => st.display = CssDisplay::Block,
            "inline" => st.display = CssDisplay::Inline,
            "inline-block" => st.display = CssDisplay::InlineBlock,
            "list-item" => st.display = CssDisplay::ListItem,
            "table" => st.display = CssDisplay::Table,
            "table-row" => st.display = CssDisplay::TableRow,
            "table-cell" => st.display = CssDisplay::TableCell,
            "table-header-group" => st.display = CssDisplay::TableHeaderGroup,
            "table-row-group" | "table-footer-group" => st.display = CssDisplay::TableRowGroup,
            "table-column" => st.display = CssDisplay::TableColumn,
            "table-column-group" => st.display = CssDisplay::TableColumnGroup,
            _ => {}
        },
        "width" => st.width = parse_css_length(&low, st.font_size, root_fs),
        "height" => st.height = parse_css_length(&low, st.font_size, root_fs),
        "max-width" => st.max_width = parse_css_length(&low, st.font_size, root_fs),
        "max-height" => st.max_height = parse_css_length(&low, st.font_size, root_fs),
        "margin" => apply_quad_margin(st, &low, root_fs),
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
            let side = match prop {
                "margin-top" => 0,
                "margin-right" => 1,
                "margin-bottom" => 2,
                _ => 3,
            };
            if let Some(value) = margin_value(&low, st.font_size, root_fs) {
                set_margin_side(st, side, value);
            }
        }
        "padding" => apply_quad_padding(
            &mut st.padding,
            &mut st.padding_pct,
            &low,
            st.font_size,
            root_fs,
        ),
        "padding-top" => set_padding_side(
            &mut st.padding[0],
            &mut st.padding_pct[0],
            &low,
            st.font_size,
            root_fs,
        ),
        "padding-right" => set_padding_side(
            &mut st.padding[1],
            &mut st.padding_pct[1],
            &low,
            st.font_size,
            root_fs,
        ),
        "padding-bottom" => set_padding_side(
            &mut st.padding[2],
            &mut st.padding_pct[2],
            &low,
            st.font_size,
            root_fs,
        ),
        "padding-left" => set_padding_side(
            &mut st.padding[3],
            &mut st.padding_pct[3],
            &low,
            st.font_size,
            root_fs,
        ),
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let Some((border, color)) =
                parse_border_shorthand(&low, st.font_size, root_fs, standalone_css)
            else {
                return;
            };
            let sides = match prop {
                "border-top" => 0..1,
                "border-right" => 1..2,
                "border-bottom" => 2..3,
                "border-left" => 3..4,
                _ => 0..4,
            };
            st.borders[sides.clone()].fill(border);
            border_colors[sides].fill(color);
        }
        "border-width" => {
            let toks: Vec<&str> = low.split_ascii_whitespace().collect();
            if !toks.is_empty() && toks.len() <= 4 {
                let mut parsed = Vec::with_capacity(toks.len());
                let mut ok = true;
                for t in toks {
                    if let Some(w) = parse_border_width_token(t, st.font_size, root_fs) {
                        parsed.push(w);
                    } else {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    let vals = expand_quad(&parsed);
                    for (border, width) in st.borders.iter_mut().zip(vals) {
                        border.width = width;
                    }
                }
            }
        }
        "border-top-width" => set_border_w(&mut st.borders[0], &low, st.font_size, root_fs),
        "border-right-width" => set_border_w(&mut st.borders[1], &low, st.font_size, root_fs),
        "border-bottom-width" => set_border_w(&mut st.borders[2], &low, st.font_size, root_fs),
        "border-left-width" => set_border_w(&mut st.borders[3], &low, st.font_size, root_fs),
        "border-color" => {
            let toks = split_css_tokens(&low);
            if !(1..=4).contains(&toks.len()) {
                return;
            }
            let mut parsed = [BorderColor::Omitted; 4];
            for (slot, tok) in parsed.iter_mut().zip(&toks) {
                let Some(color) = parse_border_color(tok) else {
                    return;
                };
                *slot = color;
            }
            *border_colors = expand_quad(&parsed[..toks.len()]);
        }
        "border-top-color" => set_border_color(&mut border_colors[0], &low),
        "border-right-color" => set_border_color(&mut border_colors[1], &low),
        "border-bottom-color" => set_border_color(&mut border_colors[2], &low),
        "border-left-color" => set_border_color(&mut border_colors[3], &low),
        "border-style" => {
            let toks: Vec<&str> = low.split_ascii_whitespace().collect();
            if !toks.is_empty() && toks.len() <= 4 {
                let mut parsed = Vec::with_capacity(toks.len());
                let mut ok = true;
                for t in toks {
                    if let Some(bs) = try_parse_border_style(t) {
                        parsed.push(bs);
                    } else {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    let vals = expand_quad(&parsed);
                    for (b, bs) in st.borders.iter_mut().zip(vals) {
                        b.style = bs;
                    }
                }
            }
        }
        "border-top-style" => {
            if let Some(bs) = try_parse_border_style(&low) {
                st.borders[0].style = bs;
            }
        }
        "border-right-style" => {
            if let Some(bs) = try_parse_border_style(&low) {
                st.borders[1].style = bs;
            }
        }
        "border-bottom-style" => {
            if let Some(bs) = try_parse_border_style(&low) {
                st.borders[2].style = bs;
            }
        }
        "border-left-style" => {
            if let Some(bs) = try_parse_border_style(&low) {
                st.borders[3].style = bs;
            }
        }
        "border-collapse" => match low.as_str() {
            "collapse" => st.border_collapse = BorderCollapse::Collapse,
            "separate" | "initial" => st.border_collapse = BorderCollapse::Separate,
            "inherit" | "unset" => st.border_collapse = parent.border_collapse,
            _ => {}
        },
        "border-spacing" => match low.as_str() {
            "inherit" | "unset" => {
                st.border_spacing = parent.border_spacing;
                st.border_spacing_v = parent.border_spacing_v;
            }
            "initial" => {
                st.border_spacing = 0.0;
                st.border_spacing_v = 0.0;
            }
            _ => {
                let toks: Vec<&str> = low.split_ascii_whitespace().collect();
                if toks.len() == 1 {
                    if let Some(h) = parse_nonneg_css_length_px(toks[0], st.font_size, root_fs) {
                        st.border_spacing = h;
                        st.border_spacing_v = h;
                    }
                } else if toks.len() == 2
                    && let (Some(h), Some(v)) = (
                        parse_nonneg_css_length_px(toks[0], st.font_size, root_fs),
                        parse_nonneg_css_length_px(toks[1], st.font_size, root_fs),
                    )
                {
                    st.border_spacing = h;
                    st.border_spacing_v = v;
                }
            }
        },
        "table-layout" => match low.as_str() {
            "fixed" => st.table_layout = TableLayout::Fixed,
            "auto" | "initial" => st.table_layout = TableLayout::Auto,
            "inherit" => st.table_layout = parent.table_layout,
            _ => {}
        },
        "vertical-align" => match low.as_str() {
            "top" => st.vertical_align = VerticalAlign::Top,
            "middle" => st.vertical_align = VerticalAlign::Middle,
            "bottom" => st.vertical_align = VerticalAlign::Bottom,
            "baseline" | "initial" | "text-top" | "text-bottom" => {
                st.vertical_align = VerticalAlign::Baseline;
            }
            "sub" => st.vertical_align = VerticalAlign::Sub,
            "super" => st.vertical_align = VerticalAlign::Super,
            "inherit" => st.vertical_align = parent.vertical_align,
            _ => {
                if low
                    .strip_suffix('%')
                    .is_some_and(|s| s.parse::<f32>().is_ok())
                    || parse_strict_length_px(&low, st.font_size, root_fs).is_some()
                {
                    st.vertical_align = VerticalAlign::Baseline;
                }
            }
        },
        "float" => match low.as_str() {
            "left" | "inline-start" => st.float_side = FloatSide::Left,
            "right" | "inline-end" => st.float_side = FloatSide::Right,
            _ => st.float_side = FloatSide::None,
        },
        "clear" => match low.as_str() {
            "left" | "inline-start" => st.clear_side = ClearSide::Left,
            "right" | "inline-end" => st.clear_side = ClearSide::Right,
            "both" => st.clear_side = ClearSide::Both,
            _ => st.clear_side = ClearSide::None,
        },
        "direction" => match low.as_str() {
            "rtl" => st.direction = Direction::Rtl,
            "ltr" => st.direction = Direction::Ltr,
            _ => {}
        },
        "writing-mode" | "-epub-writing-mode" | "-webkit-writing-mode" => {
            let mode = match low.as_str() {
                "vertical-rl" | "tb-rl" => Some(WritingMode::VerticalRl),
                "vertical-lr" | "tb-lr" => Some(WritingMode::VerticalLr),
                "horizontal-tb" | "lr-tb" => Some(WritingMode::HorizontalTb),
                _ => None,
            };
            if let Some(mode) = mode {
                st.writing_mode = mode;
                st.writing_mode_declared = true;
            }
        }
        "text-orientation" | "-epub-text-orientation" | "-webkit-text-orientation" => {
            match low.as_str() {
                "upright" => st.text_orientation = TextOrientation::Upright,
                "sideways" | "sideways-right" => st.text_orientation = TextOrientation::Sideways,
                _ => st.text_orientation = TextOrientation::Mixed,
            }
        }
        "ruby-position" => match low.as_str() {
            "over" => st.ruby_under = false,
            "under" => st.ruby_under = true,
            _ => {}
        },
        "ruby-align" => match low.as_str() {
            "center" => st.ruby_align = RubyAlign::Center,
            "start" => st.ruby_align = RubyAlign::Start,
            "space-between" => st.ruby_align = RubyAlign::SpaceBetween,
            "space-around" => st.ruby_align = RubyAlign::SpaceAround,
            _ => {}
        },
        "text-combine-upright" | "-webkit-text-combine" | "-epub-text-combine" => {
            let mut parts = low.split_ascii_whitespace();
            match (parts.next(), parts.next(), parts.next()) {
                (Some("all" | "horizontal"), None, None) => {
                    st.combine_upright = CombineUpright::All;
                }
                (Some("digits"), None | Some("2" | "3" | "4"), None) => {
                    st.combine_upright = CombineUpright::Digits;
                    st.combine_digits = low
                        .split_ascii_whitespace()
                        .nth(1)
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(2);
                }
                (Some("none"), None, None) => st.combine_upright = CombineUpright::None,
                _ => {}
            }
        }
        "position" => match low.as_str() {
            "absolute" => st.position = PositionMode::Absolute,
            "relative" => st.position = PositionMode::Relative,
            _ => st.position = PositionMode::Static,
        },
        "top" => st.inset[0] = parse_css_length(&low, st.font_size, root_fs),
        "right" => st.inset[1] = parse_css_length(&low, st.font_size, root_fs),
        "bottom" => st.inset[2] = parse_css_length(&low, st.font_size, root_fs),
        "left" => st.inset[3] = parse_css_length(&low, st.font_size, root_fs),
        "hyphens" | "-webkit-hyphens" | "-epub-hyphens" => {
            if let Some(mode) = match low.as_str() {
                "auto" => Some(HyphensMode::Auto),
                "none" => Some(HyphensMode::None),
                "manual" => Some(HyphensMode::Manual),
                _ => None,
            } {
                st.hyphens = mode;
                st.hyphens_specified = true;
            }
        }
        "list-style" | "list-style-type" => {
            st.list_style_none = low.contains("none");
        }
        "page-break-before" | "break-before" => {
            st.page_break_before = low.contains("always") || low.contains("page");
        }
        "page-break-after" | "break-after" => {
            st.page_break_after = low.contains("always") || low.contains("page");
        }
        _ => {}
    }
}

fn is_bold_weight(val: &str) -> bool {
    let low = val.trim().to_ascii_lowercase();
    match low.as_str() {
        "bold" | "bolder" => true,
        "normal" | "lighter" => false,
        _ => low.parse::<f32>().is_ok_and(|w| w >= 600.0),
    }
}

fn parse_font_size(val: &str, parent_fs: f32, root_fs: f32) -> Option<f32> {
    // Only numeric sizes participate in the SDK cascade. An unsupported
    // keyword leaves an earlier declaration or the element default intact.
    // In particular, "medium" must not be parsed as a border thickness.
    if let Some(p) = val.strip_suffix('%') {
        p.parse::<f32>().ok().map(|v| share(v, parent_fs))
    } else if matches!(val, "thin" | "medium" | "thick") {
        None
    } else {
        parse_px(val, parent_fs, root_fs)
    }
}

fn parse_px(val: &str, em: f32, rem: f32) -> Option<f32> {
    let s = val.trim();
    if s == "0" {
        return Some(0.0);
    }
    if let Some(n) = s.strip_suffix("px") {
        n.parse::<f32>().ok()
    } else if let Some(n) = s.strip_suffix("pt") {
        n.parse::<f32>().ok().map(|v| v * (96.0 / 72.0))
    } else if let Some(n) = s.strip_suffix("rem") {
        n.parse::<f32>().ok().map(|v| v * rem)
    } else if let Some(n) = s.strip_suffix("em") {
        n.parse::<f32>().ok().map(|v| v * em)
    } else if let Some(n) = s.strip_suffix("in") {
        n.parse::<f32>().ok().map(|v| v * 96.0)
    } else if let Some(n) = s.strip_suffix("cm") {
        n.parse::<f32>().ok().map(|v| v * (96.0 / 2.54))
    } else if let Some(n) = s.strip_suffix("mm") {
        n.parse::<f32>().ok().map(|v| v * (96.0 / 25.4))
    } else if s == "thin" {
        Some(1.0)
    } else if s == "medium" {
        Some(2.0)
    } else if s == "thick" {
        Some(4.0)
    } else {
        s.parse::<f32>().ok()
    }
}

fn parse_css_length(val: &str, em: f32, rem: f32) -> CssLength {
    if val == "auto" || val == "none" {
        CssLength::Auto
    } else if let Some(pct) = val.strip_suffix('%').and_then(|s| s.parse::<f32>().ok()) {
        CssLength::Percent(pct)
    } else if let Some(px) = parse_px(val, em, rem) {
        CssLength::Px(px)
    } else {
        CssLength::Auto
    }
}

fn parse_strict_length_px(val: &str, em: f32, rem: f32) -> Option<f32> {
    let s = val.trim();
    if s == "0" || s == "+0" || s == "-0" || s == "0.0" {
        return Some(0.0);
    }
    if let Some(n) = s.strip_suffix("px") {
        n.parse::<f32>().ok().filter(|v| v.is_finite())
    } else if let Some(n) = s.strip_suffix("pt") {
        n.parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v * (96.0 / 72.0))
    } else if let Some(n) = s.strip_suffix("rem") {
        n.parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v * rem)
    } else if let Some(n) = s.strip_suffix("em") {
        n.parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v * em)
    } else if let Some(n) = s.strip_suffix("in") {
        n.parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v * 96.0)
    } else if let Some(n) = s.strip_suffix("cm") {
        n.parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v * (96.0 / 2.54))
    } else if let Some(n) = s.strip_suffix("mm") {
        n.parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v * (96.0 / 25.4))
    } else {
        None
    }
}

fn parse_nonneg_css_length_px(val: &str, em: f32, rem: f32) -> Option<f32> {
    parse_strict_length_px(val, em, rem).filter(|&v| v >= 0.0)
}

fn parse_border_width_token(val: &str, em: f32, rem: f32) -> Option<f32> {
    match val.trim() {
        "thin" => Some(1.0),
        "medium" => Some(2.0),
        "thick" => Some(4.0),
        other => parse_nonneg_css_length_px(other, em, rem),
    }
}

fn parse_html_length(val: &str, em: f32) -> CssLength {
    let s = val.trim().to_ascii_lowercase();
    if let Some(pct) = s
        .strip_suffix('%')
        .and_then(|v| v.trim().parse::<f32>().ok())
    {
        if pct.is_finite() && pct >= 0.0 {
            return CssLength::Percent(pct);
        }
    } else if let Some(px) = parse_px(&s, em, em)
        && px.is_finite()
        && px >= 0.0
    {
        return CssLength::Px(px);
    }
    CssLength::Auto
}

fn parse_html_valign(val: &str) -> Option<VerticalAlign> {
    match val.trim().to_ascii_lowercase().as_str() {
        "top" => Some(VerticalAlign::Top),
        "middle" => Some(VerticalAlign::Middle),
        "bottom" => Some(VerticalAlign::Bottom),
        "baseline" => Some(VerticalAlign::Baseline),
        _ => None,
    }
}

fn expand_quad<T: Copy>(vals: &[T]) -> [T; 4] {
    match vals.len() {
        1 => [vals[0]; 4],
        2 => [vals[0], vals[1], vals[0], vals[1]],
        3 => [vals[0], vals[1], vals[2], vals[1]],
        _ => [vals[0], vals[1], vals[2], vals[3]],
    }
}

fn split_css_tokens(val: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = val.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        let mut depth = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                b if b.is_ascii_whitespace() && depth == 0 => break,
                _ => {}
            }
            i += 1;
        }
        out.push(&val[start..i]);
    }
    out
}

fn margin_value(val: &str, em: f32, rem: f32) -> Option<CssLength> {
    if val == "auto" {
        Some(CssLength::Auto)
    } else if let Some(percent) = val.strip_suffix('%') {
        percent
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(CssLength::Percent)
    } else {
        parse_px(val, em, rem)
            .filter(|v| v.is_finite())
            .map(CssLength::Px)
    }
}

fn set_margin_side(style: &mut ComputedStyle, side: usize, value: CssLength) {
    let (px, percent, auto) = match value {
        CssLength::Auto => (0., 0., true),
        CssLength::Percent(p) => (0., p, false),
        CssLength::Px(x) => (x, 0., false),
    };
    style.margin[side] = px;
    style.margin_pct[side] = percent;
    style.margin_auto[side] = auto;
}

fn apply_quad_margin(style: &mut ComputedStyle, val: &str, rem: f32) {
    let mut parsed = [CssLength::Auto; 4];
    let mut count = 0;
    for token in val.split_ascii_whitespace() {
        let Some(slot) = parsed.get_mut(count) else {
            return;
        };
        let Some(value) = margin_value(token, style.font_size, rem) else {
            return;
        };
        *slot = value;
        count += 1;
    }
    if count != 0 {
        for (side, value) in expand_quad(&parsed[..count]).into_iter().enumerate() {
            set_margin_side(style, side, value);
        }
    }
}

fn set_padding_side(dst: &mut f32, pct: &mut Option<f32>, val: &str, em: f32, rem: f32) {
    if let Some(p) = val.strip_suffix('%').and_then(|s| s.parse::<f32>().ok()) {
        if p.is_finite() && p >= 0.0 {
            *dst = 0.0;
            *pct = Some(p);
        }
    } else if let Some(px) = parse_px(val, em, rem)
        && px.is_finite()
        && px >= 0.0
    {
        *dst = px;
        *pct = None;
    }
}

fn apply_quad_padding(
    dst: &mut [f32; 4],
    pct: &mut [Option<f32>; 4],
    val: &str,
    em: f32,
    rem: f32,
) {
    let toks: Vec<&str> = val.split_ascii_whitespace().collect();
    if toks.is_empty() || toks.len() > 4 {
        return;
    }
    let mut parsed = Vec::with_capacity(toks.len());
    for t in toks {
        if let Some(p) = t.strip_suffix('%').and_then(|s| s.parse::<f32>().ok()) {
            if p.is_finite() && p >= 0.0 {
                parsed.push((0.0, Some(p)));
            } else {
                return;
            }
        } else if let Some(px) = parse_px(t, em, rem) {
            if px.is_finite() && px >= 0.0 {
                parsed.push((px, None));
            } else {
                return;
            }
        } else {
            return;
        }
    }
    for (i, (px, p)) in expand_quad(&parsed).into_iter().enumerate() {
        dst[i] = px;
        pct[i] = p;
    }
}

fn set_border_w(dst: &mut BorderSide, val: &str, em: f32, rem: f32) {
    if let Some(px) = parse_border_width_token(val, em, rem) {
        dst.width = px;
    }
}

fn try_parse_border_style(val: &str) -> Option<BorderStyle> {
    match val.trim() {
        "none" => Some(BorderStyle::None),
        "hidden" => Some(BorderStyle::Hidden),
        "solid" | "groove" | "ridge" | "inset" | "outset" => Some(BorderStyle::Solid),
        "dashed" => Some(BorderStyle::Dashed),
        "dotted" => Some(BorderStyle::Dotted),
        "double" => Some(BorderStyle::Double),
        _ => None,
    }
}

fn parse_border_color(value: &str) -> Option<BorderColor> {
    if value == "currentcolor" {
        Some(BorderColor::CurrentColor)
    } else {
        parse_color(value).map(BorderColor::Fixed)
    }
}

fn set_border_color(dst: &mut BorderColor, value: &str) {
    if let Some(color) = parse_border_color(value) {
        *dst = color;
    }
}

fn parse_border_shorthand(
    val: &str,
    em: f32,
    rem: f32,
    standalone_css: bool,
) -> Option<(BorderSide, BorderColor)> {
    let mut out = BorderSide::default();
    let mut color = BorderColor::Omitted;
    let mut has_width = false;
    for tok in split_css_tokens(val) {
        if let Some(bs) = try_parse_border_style(tok) {
            out.style = bs;
        } else if let Some(c) = parse_border_color(tok) {
            color = c;
        } else {
            out.width = parse_border_width_token(tok, em, rem)?;
            has_width = true;
        }
    }
    if !has_width && !standalone_css {
        out.width = 3.;
    } else if !matches!(out.style, BorderStyle::None | BorderStyle::Hidden) && !has_width {
        out.width = 2.0;
    }
    Some((out, color))
}

/// Parse a CSS color (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`, named colors).
pub fn parse_color(val: &str) -> Option<u32> {
    let low = val.trim().to_ascii_lowercase();
    if let Some(hex) = low.strip_prefix('#') {
        if !hex.is_ascii() {
            return None;
        }
        return match hex.len() {
            3 => {
                let red = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let green = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let blue = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some(u32::from_be_bytes([red, green, blue, 255]))
            }
            4 => {
                let red = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let green = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let blue = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                let alpha = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
                Some(u32::from_be_bytes([red, green, blue, alpha]))
            }
            6 => {
                let rgb = u32::from_str_radix(hex, 16).ok()?;
                Some((rgb << 8) | 0xff)
            }
            8 => u32::from_str_radix(hex, 16).ok(),
            _ => None,
        };
    }
    if let Some(inner) = low.strip_prefix("rgb(").and_then(|x| x.strip_suffix(')')) {
        let parts: Vec<&str> = inner
            .split([',', ' ', '/'])
            .filter(|t| !t.is_empty())
            .collect();
        if parts.len() >= 3 {
            let red = parse_rgb_chan(parts[0])?;
            let green = parse_rgb_chan(parts[1])?;
            let blue = parse_rgb_chan(parts[2])?;
            let alpha = parts.get(3).and_then(|t| parse_alpha(t)).unwrap_or(255);
            return Some(u32::from_be_bytes([red, green, blue, alpha]));
        }
    }
    if let Some(inner) = low.strip_prefix("rgba(").and_then(|x| x.strip_suffix(')')) {
        let parts: Vec<&str> = inner
            .split([',', ' ', '/'])
            .filter(|t| !t.is_empty())
            .collect();
        if parts.len() >= 4 {
            let red = parse_rgb_chan(parts[0])?;
            let green = parse_rgb_chan(parts[1])?;
            let blue = parse_rgb_chan(parts[2])?;
            let alpha = parse_alpha(parts[3])?;
            return Some(u32::from_be_bytes([red, green, blue, alpha]));
        }
    }
    match low.as_str() {
        "transparent" => Some(0x0000_0000),
        "black" => Some(0x0000_00ff),
        "white" => Some(0xffff_ffff),
        "red" => Some(0xff00_00ff),
        "green" => Some(0x0080_00ff),
        "lime" => Some(0x00ff_00ff),
        "blue" => Some(0x0000_ffff),
        "yellow" => Some(0xffff_00ff),
        "cyan" | "aqua" => Some(0x00ff_ffff),
        "magenta" | "fuchsia" => Some(0xff00_ffff),
        "gray" | "grey" => Some(0x8080_80ff),
        "silver" => Some(0xc0c0_c0ff),
        "darkgray" | "darkgrey" => Some(0xa9a9_a9ff),
        "lightgray" | "lightgrey" => Some(0xd3d3_d3ff),
        "maroon" => Some(0x8000_00ff),
        "olive" => Some(0x8080_00ff),
        "purple" => Some(0x8000_80ff),
        "teal" => Some(0x0080_80ff),
        "navy" => Some(0x0000_80ff),
        "orange" => Some(0xffa5_00ff),
        "brown" => Some(0xa52a_2aff),
        "pink" => Some(0xffc0_cbff),
        "gold" => Some(0xffd7_00ff),
        "indigo" => Some(0x4b00_82ff),
        _ => None,
    }
}

fn parse_rgb_chan(tok: &str) -> Option<u8> {
    if let Some(p) = tok.strip_suffix('%') {
        let v = p.parse::<f32>().ok()?;
        Some((v.clamp(0.0, 100.0) * 2.55).round() as u8)
    } else {
        let v = tok.parse::<f32>().ok()?;
        Some(v.clamp(0.0, 255.0).round() as u8)
    }
}

fn parse_alpha(tok: &str) -> Option<u8> {
    if let Some(p) = tok.strip_suffix('%') {
        let v = p.parse::<f32>().ok()?;
        Some((v.clamp(0.0, 100.0) * 2.55).round() as u8)
    } else {
        let v = tok.parse::<f32>().ok()?;
        Some((v.clamp(0.0, 1.0) * 255.0).round() as u8)
    }
}
