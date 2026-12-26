// SPDX-License-Identifier: MIT

//! Shared point-based text layout and outline rendering for PPT and PPTX.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use exreader_core::error::{Error, Result, Status};
use exreader_core::viewport::multiply_matrix;
use exreader_reflow::graphics::{LineCap, LineJoin, PathPoint};
use exreader_reflow::{
    DRAW_FILL, DRAW_STROKE, DrawStyle, FONT_MANAGER_PLATFORM_DIRECTORIES, FillRule, FontChainLink,
    FontInput, FontManager, FontManagerOptions, FontSet, FontStep, GLYPH_BOLD, GLYPH_ITALIC,
    GLYPH_UNDERLINE, Glyph, PathSegment, PathStroke, ShapeOptions, glyph_matrix,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScriptMode {
    Two,
    Three,
}

#[derive(Clone, Debug)]
pub(crate) struct TextStyle {
    pub language: u32,
    pub size: f64,
    pub color: u32,
    pub flags: u32,
    pub latin: String,
    pub ea: String,
    pub cs: String,
    pub tracking: f64,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            language: 0,
            size: 18.0,
            color: 0x0000_00ff,
            flags: 0,
            latin: "sans-serif".to_owned(),
            ea: "sans-serif".to_owned(),
            cs: "sans-serif".to_owned(),
            tracking: 0.0,
        }
    }
}

impl TextStyle {
    pub(crate) fn family_for(&self, script: ScriptKind) -> &str {
        match script {
            ScriptKind::Ea => {
                if self.ea.is_empty() {
                    &self.latin
                } else {
                    &self.ea
                }
            }
            ScriptKind::Cs => {
                if self.cs.is_empty() {
                    &self.latin
                } else {
                    &self.cs
                }
            }
            ScriptKind::Latin => &self.latin,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ScriptKind {
    Latin,
    Ea,
    Cs,
}

pub(crate) fn script_of(cp: u32, mode: ScriptMode) -> ScriptKind {
    let cjk = (0x2e80..=0x9fff).contains(&cp)
        || (0xac00..=0xd7af).contains(&cp)
        || (0xf900..=0xfaff).contains(&cp)
        || (0xff00..=0xffef).contains(&cp)
        || cp >= 0x20000;
    if cjk {
        return ScriptKind::Ea;
    }
    if mode == ScriptMode::Three && (0x590..=0x8ff).contains(&cp) {
        return ScriptKind::Cs;
    }
    ScriptKind::Latin
}

#[derive(Clone, Debug)]
pub(crate) struct TextRunSpec {
    pub text: String,
    pub style: TextStyle,
    pub is_break: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum BulletSize {
    Points(f64),
    Ratio(f64),
}

#[derive(Clone, Debug)]
pub(crate) struct ParagraphStyle {
    pub align: u8,
    pub margin: f64,
    pub indent: f64,
    pub line: f64,
    pub line_pct: bool,
    pub before: f64,
    pub before_pct: bool,
    pub after: f64,
    pub after_pct: bool,
    pub bullet: Option<String>,
    pub bullet_color: Option<u32>,
    pub bullet_family: Option<String>,
    pub bullet_size: Option<BulletSize>,
}

impl Default for ParagraphStyle {
    fn default() -> Self {
        Self {
            align: 0,
            margin: 0.0,
            indent: 0.0,
            line: 1.0,
            line_pct: true,
            before: 0.0,
            before_pct: false,
            after: 0.0,
            after_pct: false,
            bullet: None,
            bullet_color: None,
            bullet_family: None,
            bullet_size: None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TextParagraphSpec {
    pub base: TextStyle,
    pub style: ParagraphStyle,
    pub runs: Vec<TextRunSpec>,
}

#[derive(Clone, Debug)]
pub(crate) struct TextBodySpec {
    pub paragraphs: Vec<TextParagraphSpec>,
    pub insets: [f64; 4],
    pub anchor: u8,
    pub wrap: bool,
    pub scale: f64,
    pub line_reduction: f64,
}

impl Default for TextBodySpec {
    fn default() -> Self {
        Self {
            paragraphs: Vec::new(),
            insets: [3.6, 7.2, 3.6, 7.2],
            anchor: 0,
            wrap: true,
            scale: 1.0,
            line_reduction: 0.0,
        }
    }
}

#[derive(Default)]
pub(crate) struct Diagnostics {
    pub font_fallbacks: Vec<String>,
    font_fallback_set: HashSet<String>,
    pub glyph_warnings: Vec<String>,
    glyph_warning_set: HashSet<String>,
    pub invalid_utf8: usize,
    pub missing_off_ext: usize,
    pub zero_extent: usize,
    pub rotation: usize,
    pub depth: usize,
    pub invalid_color: usize,
    pub theme_warning: usize,
    pub invalid_alpha: usize,
    pub image_warning: usize,
    pub gradient_warning: usize,
    pub tile_warning: usize,
    pub unsupported: usize,
    pub skipped_slides: usize,
    pub fallback_shapes: Vec<String>,
    fallback_shape_set: HashSet<String>,
    pub text_scale_warning: usize,
    pub text_level_warning: usize,
    pub table_grid_warning: usize,
    pub table_span_warning: usize,
    pub table_row_warning: usize,
    pub table_height_warning: usize,
    pub table_style_warning: usize,
    // Legacy PPT specific counters.
    pub table_malformed: usize,
    pub table_missing: usize,
    pub table_merge: usize,
    pub text_index: usize,
    pub text_runs: usize,
    pub text_font_index: usize,
    pub text_color_index: usize,
    pub text_unicode: usize,
    pub text_bytes_fallback: usize,
    pub text_malformed: usize,
    pub malformed: usize,
    pub missing_anchor: usize,
    pub zero_extent_ppt: usize,
    pub bad_pib: usize,
    pub unknown_blip: usize,
    pub image_decode: usize,
    pub gradient_horizontal: usize,
    pub gradient_missing: usize,
    pub scheme: usize,
}

impl Diagnostics {
    pub(crate) fn add_font_fallback(&mut self, family: &str) {
        if self.font_fallback_set.insert(family.to_owned()) {
            self.font_fallbacks.push(family.to_owned());
        }
    }

    pub(crate) fn add_glyph_warning(&mut self, warning: String) {
        if self.glyph_warning_set.insert(warning.clone()) {
            self.glyph_warnings.push(warning);
        }
    }

    pub(crate) fn add_fallback_shape(&mut self, name: &str) {
        if self.fallback_shape_set.insert(name.to_owned()) {
            self.fallback_shapes.push(name.to_owned());
        }
    }
}

pub(crate) struct FontUse {
    family: String,
    style: u32,
    text: String,
}

pub(crate) fn global_font_manager() -> Result<Arc<FontManager>> {
    static MANAGER: OnceLock<std::result::Result<Arc<FontManager>, String>> = OnceLock::new();
    let entry = MANAGER.get_or_init(|| {
        let options = FontManagerOptions {
            flags: FONT_MANAGER_PLATFORM_DIRECTORIES,
            // Match the generic families used by the Windows presentation reader.
            #[cfg(windows)]
            serif_families: Some("Times New Roman, Noto Serif SC, SimSun, Georgia".to_owned()),
            #[cfg(windows)]
            sans_serif_families: Some(
                "Segoe UI, Arial, Noto Sans SC, Microsoft YaHei, SimHei".to_owned(),
            ),
            ..FontManagerOptions::default()
        };
        FontManager::create(&options)
            .map(Arc::new)
            .map_err(|err| err.message)
    });
    match entry {
        Ok(manager) => Ok(Arc::clone(manager)),
        Err(message) => Err(Error::new(
            Status::Font,
            format!("Cannot discover platform fonts: {message}"),
        )),
    }
}

fn bullet_style(paragraph: &TextParagraphSpec) -> TextStyle {
    let mut style = paragraph
        .runs
        .iter()
        .find(|run| !run.is_break)
        .map_or_else(|| paragraph.base.clone(), |run| run.style.clone());
    if let Some(family) = &paragraph.style.bullet_family {
        style.latin.clone_from(family);
        style.ea.clone_from(family);
        style.cs.clone_from(family);
    }
    if let Some(color) = paragraph.style.bullet_color {
        style.color = color;
    }
    if let Some(size) = &paragraph.style.bullet_size {
        match size {
            BulletSize::Points(points) => style.size = *points,
            BulletSize::Ratio(ratio) => style.size *= *ratio,
        }
    }
    style
}

fn push_uses_for_text(
    uses: &mut Vec<FontUse>,
    style: &TextStyle,
    text: &str,
    mode: ScriptMode,
    scaled_size: Option<f64>,
) {
    let mut current_family: Option<String> = None;
    let mut current_text = String::new();
    let flush = |uses: &mut Vec<FontUse>,
                 family: &mut Option<String>,
                 current: &mut String,
                 style: &TextStyle| {
        if let Some(fam) = family.take()
            && !current.is_empty()
        {
            let _ = scaled_size;
            uses.push(FontUse {
                family: fam,
                style: style.flags & 3,
                text: std::mem::take(current),
            });
        }
        current.clear();
    };
    for ch in text.chars() {
        if matches!(ch, '\n' | '\r' | '\u{000b}') {
            flush(uses, &mut current_family, &mut current_text, style);
            continue;
        }
        let script = script_of(ch as u32, mode);
        let family = style.family_for(script).to_owned();
        if current_family.as_deref() != Some(family.as_str()) {
            flush(uses, &mut current_family, &mut current_text, style);
            current_family = Some(family);
        }
        current_text.push(ch);
    }
    flush(uses, &mut current_family, &mut current_text, style);
}

pub(crate) fn collect_font_uses(body: &TextBodySpec, mode: ScriptMode, uses: &mut Vec<FontUse>) {
    for paragraph in &body.paragraphs {
        if let Some(bullet) = &paragraph.style.bullet {
            let style = bullet_style(paragraph);
            push_uses_for_text(uses, &style, bullet, mode, None);
        }
        for run in &paragraph.runs {
            if run.is_break {
                continue;
            }
            push_uses_for_text(uses, &run.style, &run.text, mode, None);
        }
    }
}

pub(crate) struct FontContext {
    manager: Arc<FontManager>,
    font_set: Option<Arc<FontSet>>,
    face_map: HashMap<usize, usize>,
    fallback_face: Option<usize>,
    resolved: HashMap<String, String>,
    chains: HashMap<(String, u32), Vec<FontChainLink>>,
}

impl FontContext {
    pub(crate) fn build(
        uses: &[FontUse],
        diagnostics: &mut Diagnostics,
        allow_carlito: bool,
        mode: ScriptMode,
    ) -> Result<Self> {
        let manager = global_font_manager()?;
        if uses.is_empty() {
            return Ok(Self {
                manager,
                font_set: None,
                face_map: HashMap::new(),
                fallback_face: None,
                resolved: HashMap::new(),
                chains: HashMap::new(),
            });
        }
        let fallback_id = manager.pick("sans-serif", 0, '?' as u32)?.face;
        let mut resolved: HashMap<String, String> = HashMap::new();
        let mut chains: HashMap<(String, u32), Vec<FontChainLink>> = HashMap::new();
        let mut faces: BTreeSet<usize> = BTreeSet::new();
        let mut glyph_warnings: Vec<String> = Vec::new();
        let mut glyph_set: HashSet<String> = HashSet::new();
        for usage in uses {
            let resolved_family = if let Some(existing) = resolved.get(&usage.family) {
                existing.clone()
            } else {
                let family = if usage.family.is_empty() {
                    "sans-serif".to_owned()
                } else {
                    usage.family.clone()
                };
                let chosen = if family == "sans-serif" || manager.has_family(&family) {
                    family.clone()
                } else {
                    diagnostics.add_font_fallback(&family);
                    if allow_carlito
                        && family.eq_ignore_ascii_case("Calibri")
                        && manager.has_family("Carlito")
                    {
                        "Carlito".to_owned()
                    } else if manager.has_family("Segoe UI") {
                        "Segoe UI".to_owned()
                    } else {
                        "sans-serif".to_owned()
                    }
                };
                resolved.insert(usage.family.clone(), chosen.clone());
                chosen
            };
            let chain = chains
                .entry((resolved_family.clone(), usage.style))
                .or_insert_with(|| manager.chain(&resolved_family, usage.style))
                .clone();
            for ch in usage.text.chars() {
                let cp = ch as u32;
                let mut picked: Option<(usize, FontStep)> = None;
                for link in &chain {
                    if manager.face_covers(link.face, cp) {
                        picked = Some((link.face, link.step));
                        break;
                    }
                }
                let face = if let Some((face, step)) = picked {
                    if cp > 32
                        && matches!(
                            step,
                            FontStep::Fallback
                                | FontStep::Serif
                                | FontStep::SansSerif
                                | FontStep::Discovered
                        )
                    {
                        let warning = format!("{resolved_family} U+{cp:04X} fallback");
                        if glyph_set.insert(warning.clone()) {
                            glyph_warnings.push(warning);
                        }
                    }
                    Some(face)
                } else {
                    if cp > 32 {
                        let warning = format!("{resolved_family} U+{cp:04X} missing");
                        if glyph_set.insert(warning.clone()) {
                            glyph_warnings.push(warning);
                        }
                    }
                    fallback_id
                };
                if let Some(face) = face {
                    faces.insert(face);
                }
            }
            let _ = mode;
        }
        for warning in glyph_warnings {
            diagnostics.add_glyph_warning(warning);
        }
        if faces.is_empty() {
            return Ok(Self {
                manager,
                font_set: None,
                face_map: HashMap::new(),
                fallback_face: None,
                resolved,
                chains,
            });
        }
        let mut file_cache: HashMap<String, Arc<Vec<u8>>> = HashMap::new();
        let mut inputs = Vec::new();
        let mut face_map = HashMap::new();
        let mut total = 0usize;
        for face_id in faces {
            let info = manager.face(face_id)?;
            let bytes = if let Some(cached) = file_cache.get(&info.path) {
                Arc::clone(cached)
            } else {
                let raw = std::fs::read(&info.path)
                    .map_err(|err| Error::io(format!("Cannot read font {}: {err}", info.path)))?;
                // A collection may contribute several faces sharing a single blob.
                if raw.len() > (128 * 1024 * 1024usize).saturating_sub(total) {
                    return Err(Error::limit("Presentation font data exceeds 128 MiB"));
                }
                total += raw.len();
                let arc = Arc::new(raw);
                file_cache.insert(info.path.clone(), Arc::clone(&arc));
                arc
            };
            let local = inputs.len();
            inputs.push(FontInput {
                data: bytes,
                face_index: info.face_index,
            });
            face_map.insert(face_id, local);
        }
        if inputs.is_empty() {
            return Err(Error::new(
                Status::Font,
                "No usable font face could be loaded",
            ));
        }
        let font_set = Arc::new(FontSet::create(&inputs)?);
        let fallback_face = fallback_id.and_then(|id| face_map.get(&id).copied());
        Ok(Self {
            manager,
            font_set: Some(font_set),
            face_map,
            fallback_face,
            resolved,
            chains,
        })
    }

    pub(crate) fn font_set(&self) -> Option<Arc<FontSet>> {
        self.font_set.clone()
    }

    fn face_for(&mut self, family: &str, style: u32, cp: u32) -> usize {
        if self.font_set.is_none() {
            return 0;
        }
        let resolved = self
            .resolved
            .get(family)
            .cloned()
            .unwrap_or_else(|| family.to_owned());
        let key = (resolved.clone(), style);
        let chain = self
            .chains
            .entry(key)
            .or_insert_with(|| self.manager.chain(&resolved, style))
            .clone();
        for link in &chain {
            if self.manager.face_covers(link.face, cp)
                && let Some(local) = self.face_map.get(&link.face)
            {
                return *local;
            }
        }
        if let Some(local) = self.fallback_face {
            return local;
        }
        self.face_map.values().copied().min().unwrap_or(0)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct LaidOutGlyph {
    pub x: f64,
    pub baseline: f64,
    pub offset_x: f64,
    pub offset_y: f64,
    pub size: f64,
    pub advance: f64,
    pub color: u32,
    pub flags: u32,
    pub face: usize,
    pub glyph: u32,
    pub codepoint: u32,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TextLayout {
    pub glyphs: Vec<LaidOutGlyph>,
    pub content_height: f64,
}

#[derive(Clone)]
struct RawGlyph {
    cluster_start: bool,
    codepoint: u32,
    glyph: u32,
    face: usize,
    size: f64,
    color: u32,
    flags: u32,
    advance: f64,
    fitted: f32,
    kern: f64,
    tracking: f64,
    offset_x: f64,
    offset_y: f64,
}

impl RawGlyph {
    fn step(&self) -> f64 {
        self.advance + self.kern
    }

    /// Fit the design advance before adding synthetic weight and tracking.
    fn fit(&mut self) {
        let base = f64::from(self.fitted).max(0.);
        let strength = if base > 0. && self.flags & GLYPH_BOLD != 0 {
            ((self.size.round() * 64. - 1.).max(0.) / 24.).floor() / 64.
        } else {
            0.
        };
        self.advance = (base + strength + self.tracking).max(0.);
    }
}

struct LineDraft {
    glyphs: Vec<RawGlyph>,
    forced: bool,
}

/// The fixed-page flow fits ascent and descent separately to the font grid.
/// Leading comes from the paragraph rather than the font's line gap.
fn metrics(font_set: Option<&FontSet>, face: usize, size: f64) -> (f64, f64) {
    if let Some(font) = font_set
        && let Ok(m) = font.metrics(face)
    {
        let fitted = |em: f32| f64::from((em * size as f32).ceil());
        return (fitted(m.ascent_em), fitted(m.descent_em.abs()));
    }
    (size * 0.8, size * 0.2)
}

fn shape_piece(
    ctx: &mut FontContext,
    font_set: &Arc<FontSet>,
    text: &str,
    style: &TextStyle,
    scaled_size: f64,
    mode: ScriptMode,
    out: &mut Vec<RawGlyph>,
) -> Result<()> {
    let iter = text.char_indices();
    let mut chunk_start = 0usize;
    let mut chunk_face: Option<usize> = None;
    let mut chunk_script: Option<ScriptKind> = None;
    let mut chunks: Vec<(usize, usize, usize)> = Vec::new();
    for (idx, ch) in iter {
        let script = script_of(ch as u32, mode);
        let family = style.family_for(script);
        let face = ctx.face_for(family, style.flags & 3, ch as u32);
        match (chunk_face, chunk_script) {
            (Some(prev_face), Some(prev_script)) if prev_face == face && prev_script == script => {}
            (Some(_), Some(_)) => {
                chunks.push((chunk_start, idx, chunk_face.unwrap_or(0)));
                chunk_start = idx;
                chunk_face = Some(face);
                chunk_script = Some(script);
            }
            _ => {
                chunk_start = idx;
                chunk_face = Some(face);
                chunk_script = Some(script);
            }
        }
    }
    if let Some(face) = chunk_face {
        chunks.push((chunk_start, text.len(), face));
    }
    for (start, end, face) in chunks {
        let piece = &text[start..end];
        if piece.is_empty() {
            continue;
        }
        let mut options = ShapeOptions::new(scaled_size as f32);
        options.language = style.language;
        // The outline already includes the selected face's native weight and slant.
        let metrics = font_set.metrics(face)?;
        let mut flags = style.flags;
        if metrics.weight >= 600 {
            flags &= !GLYPH_BOLD;
        }
        if metrics.is_italic {
            flags &= !GLYPH_ITALIC;
        }
        options.style_flags = flags & (GLYPH_BOLD | GLYPH_ITALIC);
        let (mut shaped, kern) =
            exreader_reflow::layout::shape_run(font_set, face, piece, &options, false)?;
        let mut last_cluster = None;
        let first = out.len();
        let mut run = shaped.iter().peekable();
        let mut adjustments = kern.into_iter();
        while let Some(glyph) = run.next() {
            let cp = piece
                .get(glyph.start..)
                .and_then(|s| s.chars().next())
                .map_or(' ' as u32, |c| c as u32);
            out.push(RawGlyph {
                cluster_start: last_cluster.replace(glyph.start) != Some(glyph.start),
                codepoint: cp,
                glyph: glyph.glyph,
                face,
                size: scaled_size,
                color: style.color,
                flags,
                advance: f64::from(glyph.advance_x),
                fitted: glyph.advance_x,
                kern: f64::from(adjustments.next().unwrap_or_default()),
                tracking: if run.peek().is_some_and(|next| next.start == glyph.start) {
                    0.
                } else {
                    style.tracking
                },
                offset_x: f64::from(glyph.offset_x),
                offset_y: f64::from(glyph.offset_y),
            });
        }
        font_set.fit_horizontal_advances_26_6(face, options.font_size, &mut shaped)?;
        for (raw, fitted) in out[first..].iter_mut().zip(shaped) {
            raw.fitted = fitted.advance_x;
        }
    }
    Ok(())
}

fn is_cjk_char(cp: u32) -> bool {
    matches!(script_of(cp, ScriptMode::Two), ScriptKind::Ea)
}

#[allow(clippy::too_many_arguments)]
fn layout_paragraph(
    ctx: &mut FontContext,
    font_set: Option<&Arc<FontSet>>,
    paragraph: &TextParagraphSpec,
    body: &TextBodySpec,
    box_width: f64,
    mode: ScriptMode,
    y: &mut f64,
    origin_x: f64,
    glyphs: &mut Vec<LaidOutGlyph>,
) -> Result<()> {
    let base_scaled = paragraph.base.size * body.scale;
    let before = if paragraph.style.before_pct {
        paragraph.style.before * base_scaled
    } else {
        paragraph.style.before
    };
    let after = if paragraph.style.after_pct {
        paragraph.style.after * base_scaled
    } else {
        paragraph.style.after
    };
    *y += before;

    let mut paragraph_base = paragraph.base.clone();
    paragraph_base.size = base_scaled;

    // Build shaped glyph stream with forced-line markers separated out.
    let mut lines: Vec<LineDraft> = Vec::new();
    let mut current = LineDraft {
        glyphs: Vec::new(),
        forced: false,
    };
    let mut had_break = false;
    let push_forced = |current: &mut LineDraft, lines: &mut Vec<LineDraft>| {
        let mut line = std::mem::replace(
            current,
            LineDraft {
                glyphs: Vec::new(),
                forced: false,
            },
        );
        line.forced = true;
        lines.push(line);
    };
    for run in &paragraph.runs {
        if run.is_break {
            push_forced(&mut current, &mut lines);
            had_break = true;
            continue;
        }
        let mut style = run.style.clone();
        style.size *= body.scale;
        style.tracking *= body.scale;
        let mut piece_start = 0usize;
        for (idx, ch) in run.text.char_indices() {
            if matches!(ch, '\n' | '\r' | '\u{000b}') {
                if let Some(font) = font_set
                    && idx > piece_start
                {
                    shape_piece(
                        ctx,
                        font,
                        &run.text[piece_start..idx],
                        &style,
                        style.size,
                        mode,
                        &mut current.glyphs,
                    )?;
                }
                piece_start = idx + ch.len_utf8();
                push_forced(&mut current, &mut lines);
                had_break = true;
            }
        }
        if let Some(font) = font_set
            && piece_start < run.text.len()
        {
            shape_piece(
                ctx,
                font,
                &run.text[piece_start..],
                &style,
                style.size,
                mode,
                &mut current.glyphs,
            )?;
        }
    }
    if !current.glyphs.is_empty() || !had_break {
        lines.push(current);
    }

    // Word wrapping into visual lines.
    let bullet_style_scaled = {
        let mut style = bullet_style(paragraph);
        style.size *= body.scale;
        style.tracking = 0.;
        style
    };
    // The same fitted marker sets both the paragraph inset and the positions
    // of subsequent marker glyphs, including the period after a list number.
    let mut marker = Vec::new();
    if let (Some(font), Some(bullet)) = (font_set, &paragraph.style.bullet) {
        shape_piece(
            ctx,
            font,
            bullet,
            &bullet_style_scaled,
            bullet_style_scaled.size,
            mode,
            &mut marker,
        )?;
        marker.iter_mut().for_each(RawGlyph::fit);
    }
    let bullet_prefix_width = marker.iter().map(RawGlyph::step).sum::<f64>();
    let text_offset = if paragraph.style.bullet.is_some() {
        (paragraph.style.indent + bullet_prefix_width + bullet_style_scaled.size * 0.25).max(0.0)
    } else {
        0.0
    };
    let line_origin = origin_x + paragraph.style.margin + text_offset;
    // Flow receives a single-precision line width before alignment. Keep
    // this boundary even when the enclosing slide transform uses doubles.
    let max_width = f64::from((box_width - paragraph.style.margin - text_offset).max(1.0) as f32);
    let wrap = body.wrap;
    let first_indent = if paragraph.style.bullet.is_none() {
        paragraph.style.indent
    } else {
        0.
    };
    let mut visual_lines: Vec<LineDraft> = Vec::new();
    for mut line in lines {
        line.glyphs.iter_mut().for_each(RawGlyph::fit);
        if line.glyphs.is_empty() {
            visual_lines.push(LineDraft {
                glyphs: Vec::new(),
                forced: line.forced,
            });
            continue;
        }
        if !wrap {
            visual_lines.push(line);
            continue;
        }
        let mut cur: Vec<RawGlyph> = Vec::new();
        let mut cur_width = if visual_lines.is_empty() {
            first_indent
        } else {
            0.
        };
        let mut last_break = None;
        for mut glyph in line.glyphs {
            let is_space = matches!(glyph.codepoint, 32 | 9);
            if glyph.cluster_start
                && (is_cjk_char(glyph.codepoint)
                    || cur.last().is_some_and(|g| is_cjk_char(g.codepoint)))
            {
                last_break = Some(cur.len());
            }
            if glyph.cluster_start
                && !cur.is_empty()
                && cur_width + glyph.step() > max_width + 0.001
            {
                let at = last_break.take().filter(|&n| n > 0).unwrap_or(cur.len());
                let tail = cur.split_off(at);
                visual_lines.push(LineDraft {
                    glyphs: cur,
                    forced: false,
                });
                cur = tail;
                if let Some(first) = cur.first_mut() {
                    first.kern = 0.;
                }
                cur_width = cur.iter().map(RawGlyph::step).sum();
                // A carried word can itself be wider than the entire line.
                if !cur.is_empty() && cur_width + glyph.step() > max_width + 0.001 {
                    visual_lines.push(LineDraft {
                        glyphs: std::mem::take(&mut cur),
                        forced: false,
                    });
                    cur_width = 0.;
                }
            }
            if cur.is_empty() {
                glyph.kern = 0.;
            }
            cur_width += glyph.step();
            cur.push(glyph);
            if is_space {
                last_break = Some(cur.len());
            }
        }
        visual_lines.push(LineDraft {
            glyphs: cur,
            forced: line.forced,
        });
    }
    if visual_lines.is_empty() {
        visual_lines.push(LineDraft {
            glyphs: Vec::new(),
            forced: false,
        });
    }

    let line_count = visual_lines.len();
    let mut paragraph_glyphs: Vec<LaidOutGlyph> = Vec::new();
    let mut first_line_baseline = None;
    let mut last_line_was_forced = false;
    for (line_index, mut draft) in visual_lines.into_iter().enumerate() {
        // Trim trailing whitespace for width/alignment calculations while keeping interior spaces.
        while draft
            .glyphs
            .last()
            .is_some_and(|g| g.codepoint == 32 || g.codepoint == 9)
        {
            draft.glyphs.pop();
        }
        let line_width: f64 = draft.glyphs.iter().map(RawGlyph::step).sum();
        let (first_face, max_size) = if let Some(glyph) = draft.glyphs.first() {
            (
                glyph.face,
                draft.glyphs.iter().map(|g| g.size).fold(0.0, f64::max),
            )
        } else {
            let face = if font_set.is_some() {
                ctx.face_for(&paragraph_base.latin, paragraph_base.flags & 3, ' ' as u32)
            } else {
                0
            };
            (face, base_scaled.max(1.0))
        };
        let font = font_set.map(Arc::as_ref);
        let (ascent, descent) = if draft.glyphs.is_empty() {
            metrics(font, first_face, max_size)
        } else {
            draft
                .glyphs
                .iter()
                .map(|g| metrics(font, g.face, g.size))
                .fold((0.0_f64, 0.0_f64), |(a, d), (up, down)| {
                    (a.max(up), d.max(down))
                })
        };
        let natural_height = (ascent + descent).max(max_size);
        let mut advance = if paragraph.style.line_pct {
            natural_height * paragraph.style.line
        } else {
            paragraph.style.line
        };
        advance *= 1.0 - body.line_reduction;
        let baseline = *y + ascent + (natural_height - ascent - descent) * 0.5;
        if first_line_baseline.is_none() {
            first_line_baseline = Some(baseline);
        }
        let indent = if line_index == 0 { first_indent } else { 0. };
        let mut shift = indent;
        if paragraph.style.align == 1 {
            shift = f64::midpoint(max_width - line_width, indent);
        } else if paragraph.style.align == 2 {
            shift = max_width - line_width;
        }
        let justify = wrap
            && paragraph.style.align == 3
            && line_index + 1 < line_count
            && !draft.forced
            && !draft.glyphs.is_empty();
        let mut x = line_origin + shift;
        let mut extra_added = 0.0;
        let mut spaces_left = if justify {
            draft.glyphs.iter().filter(|g| g.codepoint == 32).count()
        } else {
            0
        };
        let extra = if justify && spaces_left > 0 {
            (max_width - line_width).max(0.0) / spaces_left as f64
        } else {
            0.0
        };
        for glyph in draft.glyphs {
            x += glyph.kern;
            let gx = x + extra_added;
            paragraph_glyphs.push(LaidOutGlyph {
                x: gx,
                baseline,
                offset_x: glyph.offset_x,
                offset_y: glyph.offset_y,
                size: glyph.size,
                advance: glyph.advance,
                color: glyph.color,
                flags: glyph.flags,
                face: glyph.face,
                glyph: glyph.glyph,
                codepoint: glyph.codepoint,
            });
            x += glyph.advance;
            if justify && glyph.codepoint == 32 && spaces_left > 0 {
                extra_added += extra;
                spaces_left -= 1;
            }
        }
        *y += advance;
        last_line_was_forced = draft.forced;
    }
    let _ = last_line_was_forced;

    if !paragraph_glyphs.is_empty() && !marker.is_empty() {
        let bullet_x = origin_x + paragraph.style.margin + paragraph.style.indent;
        let baseline = first_line_baseline.unwrap_or(*y);
        let mut x = bullet_x;
        for glyph in marker {
            x += glyph.kern;
            paragraph_glyphs.push(LaidOutGlyph {
                x,
                baseline,
                offset_x: glyph.offset_x,
                offset_y: glyph.offset_y,
                size: glyph.size,
                advance: glyph.advance,
                color: glyph.color,
                flags: glyph.flags,
                face: glyph.face,
                glyph: glyph.glyph,
                codepoint: glyph.codepoint,
            });
            x += glyph.advance;
        }
    }
    glyphs.extend(paragraph_glyphs);
    *y += after;
    Ok(())
}

pub(crate) fn layout_body(
    body: &TextBodySpec,
    width: f64,
    height: f64,
    cell: bool,
    ctx: &mut FontContext,
    mode: ScriptMode,
) -> Result<TextLayout> {
    let font_set = ctx.font_set();
    let mut glyphs = Vec::new();
    let mut y = 0.0f64;
    let content_width = (width - body.insets[3] - body.insets[1]).max(1.0);
    let origin_x = body.insets[3];
    if body.paragraphs.is_empty() {
        // Empty text bodies render nothing.
    }
    for paragraph in &body.paragraphs {
        layout_paragraph(
            ctx,
            font_set.as_ref(),
            paragraph,
            body,
            content_width,
            mode,
            &mut y,
            origin_x,
            &mut glyphs,
        )?;
    }
    let mut offset = body.insets[0];
    let content_height = y;
    let mut remaining = height - body.insets[0] - body.insets[2] - y;
    if cell {
        remaining = remaining.max(0.0);
    }
    if body.anchor == 1 {
        offset += remaining / 2.0;
    } else if body.anchor == 2 {
        offset += remaining;
    }
    for glyph in &mut glyphs {
        glyph.baseline += offset;
    }
    Ok(TextLayout {
        glyphs,
        content_height,
    })
}

fn transform_segment(segment: &PathSegment, m: [f64; 6]) -> PathSegment {
    let transform = |p: PathPoint| {
        PathPoint::new(
            m[0] * p.x + m[2] * p.y + m[4],
            m[1] * p.x + m[3] * p.y + m[5],
        )
    };
    PathSegment {
        verb: segment.verb,
        points: [
            transform(segment.points[0]),
            transform(segment.points[1]),
            transform(segment.points[2]),
        ],
    }
}

#[derive(Hash, PartialEq, Eq, Clone, Copy)]
struct GroupKey {
    color: u32,
    flags: u32,
    size_bits: u64,
}

pub(crate) fn draw_text_layout(
    canvas: &mut dyn crate::PresentationSink,
    layout: &TextLayout,
    font_set: Option<&FontSet>,
    shape_matrix: [f64; 6],
    view_matrix: [f64; 6],
) -> Result<()> {
    if layout.glyphs.is_empty() {
        return Ok(());
    }
    let combined = multiply_matrix(view_matrix, shape_matrix);
    let Some(font) = font_set else {
        return Ok(());
    };
    let batch_size = if canvas.batch_glyphs() {
        layout.glyphs.len()
    } else {
        1
    };
    for batch in layout.glyphs.chunks(batch_size) {
        let mut fill_matrix = combined;
        let mut groups: HashMap<GroupKey, (Vec<PathSegment>, Vec<PathSegment>)> = HashMap::new();
        for glyph in batch {
            if matches!(glyph.codepoint, 32 | 9) && glyph.flags & GLYPH_UNDERLINE == 0 {
                continue;
            }
            if glyph.flags & 4 != 0 {
                continue;
            }
            let key = GroupKey {
                color: glyph.color,
                flags: glyph.flags & 3,
                size_bits: glyph.size.to_bits(),
            };
            let entry = groups.entry(key).or_default();
            // Glyph zero is the selected face's .notdef outline.
            let path = font.glyph_design_outline(glyph.face, glyph.glyph)?;
            if path.is_empty() && glyph.flags & GLYPH_UNDERLINE == 0 {
                continue;
            }
            let mut g = Glyph {
                start: 0,
                end: 0,
                codepoint: glyph.codepoint,
                glyph: glyph.glyph,
                x: glyph.x as f32,
                baseline: glyph.baseline as f32,
                advance: glyph.advance as f32,
                size: glyph.size as f32,
                page: 0,
                node: 0,
                color: glyph.color,
                flags: 0,
                clip_left: 0.0,
                clip_right: 0.0,
                line_height: 0.0,
                font_index: glyph.face,
                offset_x: glyph.offset_x as f32,
                offset_y: glyph.offset_y as f32,
                bidi_level: 0,
                cluster_start: 0,
                cluster_end: 0,
                boundaries: 0,
            };
            // Clear flags not allowed by glyph_matrix validation.
            g.flags = 0;
            let mut local = glyph_matrix(&g)?;
            if glyph.flags & GLYPH_ITALIC != 0 {
                local[2] = local[0] * 0.2;
            }
            if batch_size == 1 {
                // Keep outlines in 1000-em coordinates until rasterization.
                // A synthetic stroke is constructed in this same space.
                fill_matrix = multiply_matrix(combined, local);
                entry.0 = path;
            } else {
                entry
                    .0
                    .extend(path.iter().map(|s| transform_segment(s, local)));
            }
            if glyph.flags & GLYPH_UNDERLINE != 0 {
                let y = glyph.baseline + glyph.size * 0.1;
                entry.1.push(PathSegment::move_to(glyph.x, y));
                entry
                    .1
                    .push(PathSegment::line_to(glyph.x + glyph.advance, y));
            }
        }
        for (key, (fill_path, underline)) in groups {
            if !fill_path.is_empty() {
                let bold = key.flags & GLYPH_BOLD != 0;
                let scale = if batch_size == 1 {
                    1.0
                } else {
                    f64::from_bits(key.size_bits) / 1000.0
                };
                let style = DrawStyle {
                    fill: key.color,
                    stroke: if bold { key.color } else { 0x0000_00ff },
                    flags: if bold {
                        DRAW_FILL | DRAW_STROKE
                    } else {
                        DRAW_FILL
                    },
                    rule: FillRule::NonZero,
                    line: PathStroke {
                        width: if bold { 25.0 * scale } else { 1.0 },
                        miter_limit: 10.0,
                        cap: LineCap::Butt,
                        join: LineJoin::Miter,
                    },
                    dashes: Vec::new(),
                    dash_phase: 0.0,
                    stroke_matrix: None,
                };
                canvas.draw_glyph_path(&fill_path, fill_matrix, &style)?;
            }
            if !underline.is_empty() {
                let size = f64::from_bits(key.size_bits);
                let style = DrawStyle {
                    fill: key.color,
                    stroke: key.color,
                    flags: DRAW_STROKE,
                    rule: FillRule::NonZero,
                    line: PathStroke {
                        width: (size / 16.0).max(0.5),
                        miter_limit: 4.0,
                        cap: LineCap::Butt,
                        join: LineJoin::Miter,
                    },
                    dashes: Vec::new(),
                    dash_phase: 0.0,
                    stroke_matrix: None,
                };
                canvas.draw_path(&underline, combined, &style)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use exreader_reflow::font_manager::FontLocation;

    #[test]
    fn scaled_text_keeps_its_design_advance_across_viewports() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/font_manager/latin-serif.ttf");
        let manager = FontManager::create(&FontManagerOptions {
            locations: vec![FontLocation::file(path)],
            ..FontManagerOptions::default()
        })
        .unwrap();
        let family = "EXR FM Latin Serif";
        let (font, _) = manager.create_font(family, 0).unwrap();
        let font = Arc::new(font);
        let mut ctx = FontContext {
            manager: Arc::new(manager),
            font_set: Some(Arc::clone(&font)),
            face_map: HashMap::from([(0, 0)]),
            fallback_face: None,
            resolved: HashMap::new(),
            chains: HashMap::new(),
        };
        let style = TextStyle {
            latin: family.into(),
            ..TextStyle::default()
        };
        let mut samples = Vec::new();
        for size in [2., 24., 512.] {
            let mut glyphs = Vec::new();
            shape_piece(
                &mut ctx,
                &font,
                "A",
                &style,
                size,
                ScriptMode::Two,
                &mut glyphs,
            )
            .unwrap();
            assert_eq!(glyphs.len(), 1);
            assert_ne!(glyphs[0].glyph, 0);
            samples.push(glyphs[0].advance / size);
        }
        assert!(samples[0] > 0.);
        assert!(samples.iter().all(|v| (v - samples[0]).abs() < 1e-6));
    }

    fn primary_font() -> (FontContext, Arc<FontSet>) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures/fonts/primary.ttf");
        let manager = FontManager::create(&FontManagerOptions {
            locations: vec![FontLocation::file(path)],
            ..FontManagerOptions::default()
        })
        .unwrap();
        let family = "EXR Test Primary";
        let (font, _) = manager.create_font(family, 0).unwrap();
        let font = Arc::new(font);
        let ctx = FontContext {
            manager: Arc::new(manager),
            font_set: Some(Arc::clone(&font)),
            face_map: HashMap::from([(0, 0)]),
            fallback_face: None,
            resolved: HashMap::new(),
            chains: HashMap::new(),
        };
        (ctx, font)
    }

    #[test]
    fn empty_list_paragraph_has_no_visible_marker() {
        let (mut ctx, font) = primary_font();
        let paragraph = TextParagraphSpec {
            base: TextStyle {
                latin: "EXR Test Primary".into(),
                ..TextStyle::default()
            },
            style: ParagraphStyle {
                bullet: Some("A".into()),
                ..ParagraphStyle::default()
            },
            runs: vec![],
        };
        let mut glyphs = Vec::new();
        let mut y = 0.;
        layout_paragraph(
            &mut ctx,
            Some(&font),
            &paragraph,
            &TextBodySpec::default(),
            120.,
            ScriptMode::Two,
            &mut y,
            0.,
            &mut glyphs,
        )
        .unwrap();
        assert!(glyphs.is_empty());
        assert!(y > 0.);
    }

    #[test]
    fn marker_spacing_and_prefix_use_the_same_fitted_advances() {
        let (mut ctx, font) = primary_font();
        let style = TextStyle {
            latin: "EXR Test Primary".into(),
            size: 31.,
            ..TextStyle::default()
        };
        let paragraph = TextParagraphSpec {
            base: style.clone(),
            style: ParagraphStyle {
                bullet: Some("AA".into()),
                ..ParagraphStyle::default()
            },
            runs: vec![TextRunSpec {
                text: "V".into(),
                style,
                is_break: false,
            }],
        };
        let mut glyphs = Vec::new();
        let mut y = 0.;
        layout_paragraph(
            &mut ctx,
            Some(&font),
            &paragraph,
            &TextBodySpec::default(),
            120.,
            ScriptMode::Two,
            &mut y,
            0.,
            &mut glyphs,
        )
        .unwrap();
        // The 15.5-unit marker advances snap to 16. Its gap remains 31/4.
        assert_eq!(glyphs.len(), 3);
        for (glyph, x) in glyphs.iter().zip([39.75, 0., 16.]) {
            assert!((glyph.x - x).abs() < 1e-6);
        }
    }

    #[test]
    fn fixed_point_boundary_is_shared_with_the_public_shaper() {
        let (_, font) = primary_font();
        // The half-em width is one and then half a 26.6 unit below 15.5.
        for (size, expected) in [(31. - 1. / 32., 15.), (31. - 1. / 64., 16.)] {
            let options = ShapeOptions::new(size);
            let direct = font.shape(0, "A", &options).unwrap();
            assert!((direct[0].advance_x - expected).abs() < 1e-6);
            let mut run = font.shape_for_layout(0, "A", &options, false).unwrap();
            font.fit_horizontal_advances_26_6(0, size, &mut run)
                .unwrap();
            assert!((run[0].advance_x - expected).abs() < 1e-6);
        }
    }

    #[test]
    fn fractional_positioning_is_applied_after_grid_fitting() {
        let (_, font) = primary_font();
        let mut run = font
            .shape_for_layout(0, "A", &ShapeOptions::new(31.), false)
            .unwrap();
        // A nominal 15.5-pixel advance snaps to 16. Keep the adjustment fractional.
        run[0].advance_x += 0.375;
        font.fit_horizontal_advances_26_6(0, 31., &mut run).unwrap();
        assert!((run[0].advance_x - 16.375).abs() < 1e-6);
    }

    #[test]
    fn odd_legacy_pair_spacing_leaves_both_nominal_advances_intact() {
        // Change only the signed value in the generated A/V kern pair.
        let mut bytes = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../tests/fixtures/fonts/primary.ttf"),
        )
        .unwrap();
        let directory = bytes[12..]
            .as_chunks::<16>()
            .0
            .iter()
            .find(|r| &r[..4] == b"kern")
            .unwrap();
        let offset = u32::from_be_bytes(directory[8..12].try_into().unwrap()) as usize;
        let value = offset + 22;
        assert_eq!(&bytes[value..value + 2], &(-100_i16).to_be_bytes());
        for (units, spacing) in [(-101_i16, -3.), (99, 3.), (-1, 0.)] {
            bytes[value..value + 2].copy_from_slice(&units.to_be_bytes());
            let font = FontSet::create(&[FontInput::from_vec(bytes.clone(), 0)]).unwrap();
            let (mut shaped, kern) =
                exreader_reflow::layout::shape_run(&font, 0, "AVA", &ShapeOptions::new(30.), false)
                    .unwrap();
            font.fit_horizontal_advances_26_6(0, 30., &mut shaped)
                .unwrap();
            assert!(shaped.iter().all(|g| (g.advance_x - 15.).abs() < 1e-5));
            assert_eq!(kern, [0., spacing, 0.]);
        }
    }

    #[test]
    fn legacy_kerning_moves_the_pen_only_within_a_line() {
        let (mut ctx, font) = primary_font();
        let family = "EXR Test Primary";
        // Both advances are 500/1000 em. The -100/1000 em pair correction
        // changes where the second glyph starts, not either glyph's advance.
        let style = TextStyle {
            latin: family.into(),
            size: 30.,
            ..TextStyle::default()
        };
        let paragraph = TextParagraphSpec {
            base: style.clone(),
            style: ParagraphStyle::default(),
            runs: vec![TextRunSpec {
                text: "AV".into(),
                style,
                is_break: false,
            }],
        };
        for (width, second_x) in [(27., 12.), (26., 0.)] {
            let mut glyphs = Vec::new();
            let mut y = 0.;
            layout_paragraph(
                &mut ctx,
                Some(&font),
                &paragraph,
                &TextBodySpec::default(),
                width,
                ScriptMode::Two,
                &mut y,
                0.,
                &mut glyphs,
            )
            .unwrap();
            assert_eq!(glyphs.len(), 2);
            assert!(glyphs.iter().all(|g| (g.advance - 15.).abs() < 1e-6));
            assert!((glyphs[1].x - second_x).abs() < 1e-6);
            assert_eq!(glyphs[1].baseline > glyphs[0].baseline, width < 27.);
        }
    }
}
