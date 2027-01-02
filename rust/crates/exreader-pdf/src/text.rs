// SPDX-License-Identifier: MIT

//! Positioned PDF text extraction built on `hayro-interpret`'s [`Device`] interface.

use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};
use exreader_core::fixed::{FixedText, McidRange, REGION_INVISIBLE, REGION_VERTICAL, TextRegion};
use hayro_interpret::font::{FontQuery, Glyph, GlyphRun};
use hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro_interpret::hayro_syntax::page::Page;
use hayro_interpret::kurbo::{Affine, Point};
use hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, RenderContent, SoftMask, interpret_page,
};
use hayro_syntax::content::UntypedIter;
use hayro_syntax::object::{Array, Dict, Name, Object, Stream};
pub(crate) mod alternates;
mod braces;
pub(crate) mod carrier;
mod cells;
pub(crate) mod fonts;
mod identity;
mod plot;
mod recovery;
mod shape;
mod symbol_encoding;
mod tex_names;
mod tips;
mod type3;
mod type3_metrics;
use fonts::Metrics;

/// Extract semantic positioned text and marked-content byte ranges from `page`.
///
/// Interprets page content in native PDF page coordinates (`Affine::IDENTITY`)
/// so every returned [`TextRegion::quad`] lies in source page space.
pub fn extract_page_text(
    page: &Page<'_>,
    base_settings: &InterpreterSettings,
    control: Option<&Control<'_>>,
) -> Result<FixedText> {
    extract_with_policy(page, base_settings, control, false)
}
pub(crate) fn extract_with_policy(
    page: &Page<'_>,
    base_settings: &InterpreterSettings,
    control: Option<&Control<'_>>,
    native: bool,
) -> Result<FixedText> {
    check_cancelled(control)?;
    let joined = if native && page.raw().get::<Array<'_>>(b"Contents").is_some() {
        Some(crate::renderer::interpreter::collect_page_content(
            page.raw(),
            true,
            control,
        )?)
    } else {
        None
    };
    let mut settings = base_settings.clone();
    // Semantic text extraction covers the page content stream, matching src/pdf_document.c.
    settings.render_content = RenderContent::PAGE;
    // Hayro adapts the outline transform to a replacement face. Base-14
    // selection geometry must follow the PDF metrics, independent of which
    // fallback happens to be installed for painting.
    let mut parent = page.raw().clone();
    let mut resources = Dict::empty();
    for _ in 0..Limits::MAX_NAVIGATION_DEPTH {
        if let Some(r) = parent.get::<Dict<'_>>(b"Resources") {
            resources = r;
            break;
        }
        let Some(next) = parent.get::<Dict<'_>>(b"Parent") else {
            break;
        };
        parent = next;
    }
    carrier::configure(&mut settings, &resources);
    let cache = InterpreterCache::new();
    let crop = page.intersected_crop_box();
    let bbox = hayro_interpret::kurbo::Rect::new(crop.x0, crop.y0, crop.x1, crop.y1);
    let mut ctx = Context::new(Affine::IDENTITY, bbox, &cache, page.xref(), settings);
    let mut device = TextExtractDevice {
        samples: Vec::new(),
        last_fill_sig: None,
        error: None,
    };
    if let Some(content) = &joined {
        hayro_interpret::interpret(
            hayro_syntax::content::TypedIter::new(content),
            page.resources(),
            &mut ctx,
            &mut device,
        );
    } else {
        interpret_page(page, &mut ctx, &mut device);
    }
    if let Some(err) = device.error {
        return Err(err);
    }
    check_cancelled(control)?;
    let mut output = Projection::default();
    // Keep PDF content scope distinct from painting scope. An inline /MCID
    // in a reused Form belongs to that Form, even when its bytes are the
    // same as a tag on the enclosing page.
    let mut trace = Trace {
        review: identity::Review::with_ascii(
            device
                .samples
                .iter()
                .filter(|s| matches!(s.unicode, None | Some(BfString::Char('\u{fffd}'))))
                .map(|s| s.code),
            device
                .samples
                .iter()
                .filter(|s| {
                    s.unicode.as_ref().is_some_and(|u| match u {
                        BfString::Char(c) => (' '..='~').contains(c),
                        BfString::String(text) => {
                            text.len() == 1 && (0x20..=0x7e).contains(&text.as_bytes()[0])
                        }
                    })
                })
                .map(|s| s.code),
        )
        .with_inferred(
            device
                .samples
                .iter()
                .filter(|s| {
                    s.unicode
                        .as_ref()
                        .is_some_and(|u| tex_names::possible(s.code, u))
                })
                .map(|s| s.code),
        ),
        samples: device.samples.into_iter().peekable(),
        output: &mut output,
        settings: base_settings,
        resolver: shape::Resolver::default(),
        steps: 0,
        control,
    };
    let content = joined
        .as_deref()
        .or_else(|| page.page_stream())
        .unwrap_or_default();
    trace.visit(content, &resources, 0, 0, None)?;
    for sample in trace.samples {
        output.glyph(sample, None, true)?;
    }
    output.flush()?;
    if (!output.plots.is_empty() || output.legacy > 0 || output.fractions > 0)
        && let Some(content) = joined.as_deref().or_else(|| page.page_stream())
    {
        let mut ctx = plot::PlotContext {
            plots: &output.plots,
            hidden: &mut output.hidden,
            legacy: output.legacy,
            fractions: output.fractions,
            text: &mut output.text,
            regions: &mut output.regions,
            mcids: &mut output.mcids,
        };
        plot::recover(content, &mut ctx, control)?;
    }
    output.repair_indices();
    if !output.hidden.is_empty() {
        plot::compose_hidden(
            &output.hidden,
            &mut output.text,
            &mut output.regions,
            &mut output.mcids,
        )?;
    }
    output
        .mcids
        .sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
    FixedText::new(output.text, output.regions, output.mcids, control)
}

struct Sample {
    outline: Option<hayro_interpret::font::OutlineGlyph>,
    code: u32,
    unicode: Option<BfString>,
    transform: Affine,
    advance: f64,
    flags: u32,
    declared: Declared,
}

/// Whether the PDF itself assigns a separator to a glyph. Text recovered
/// from an outline does not change the word break at its position.
#[derive(Clone, Copy, Default, PartialEq)]
enum Declared {
    #[default]
    Text,
    Missing,
    Separator,
}

#[derive(Clone, Copy, PartialEq)]
struct RunSignature {
    len: usize,
    first: [f64; 6],
    last: [f64; 6],
}

struct TextExtractDevice {
    samples: Vec<Sample>,
    last_fill_sig: Option<RunSignature>,
    error: Option<Error>,
}

impl TextExtractDevice {
    fn record_glyph_run(
        &mut self,
        glyph_run: &GlyphRun<'_, '_>,
        props: &DrawProps<'_>,
        draw_mode: &DrawMode,
    ) {
        if self.error.is_some() {
            return;
        }
        let glyphs = glyph_run.glyphs();
        if glyphs.is_empty() {
            return;
        }
        let sig = RunSignature {
            len: glyphs.len(),
            first: (props.transform * glyphs[0].transform()).as_coeffs(),
            last: (props.transform * glyphs[glyphs.len() - 1].transform()).as_coeffs(),
        };
        // hayro-interpret emits FillStroke text as two consecutive calls (Fill then Stroke).
        match draw_mode {
            DrawMode::Fill(_) => {
                self.last_fill_sig = Some(sig);
            }
            DrawMode::Stroke(_) => {
                if self.last_fill_sig == Some(sig) {
                    self.last_fill_sig = None;
                    return;
                }
                self.last_fill_sig = None;
            }
            _ => {
                self.last_fill_sig = None;
            }
        }

        let mut flags = 0u32;
        if matches!(glyph_run.writing_mode(), WritingMode::Vertical) {
            flags |= REGION_VERTICAL;
        }
        if matches!(draw_mode, DrawMode::Invisible) {
            flags |= REGION_INVISIBLE;
        }

        for glyph in glyphs {
            if self.samples.len() >= Limits::MAX_ITEMS {
                self.error = Some(Error::limit("Extracted PDF glyphs exceed limit"));
                return;
            }
            let advance = match &**glyph {
                Glyph::Outline(g) => f64::from(g.advance_width().unwrap_or(500.0)),
                Glyph::Type3(g) => f64::from(g.advance_width().unwrap_or(500.0)),
            };
            let advance = if advance.is_finite() { advance } else { 500.0 };
            let unicode = glyph.as_unicode();
            self.samples.push(Sample {
                outline: match &**glyph {
                    Glyph::Outline(g) if unicode.is_none() || glyph.char_code() <= 255 => {
                        Some(g.clone())
                    }
                    _ => None,
                },
                code: glyph.char_code(),
                unicode,
                transform: props.transform * glyph.transform(),
                advance,
                flags,
                declared: Declared::Text,
            });
        }
    }
}

impl<'a> Device<'a> for TextExtractDevice {
    fn draw_path(&mut self, _: &hayro_interpret::kurbo::BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_glyph_run(
        &mut self,
        glyph_run: &GlyphRun<'_, 'a>,
        props: DrawProps<'a>,
        draw_mode: &DrawMode,
    ) {
        self.record_glyph_run(glyph_run, &props, draw_mode);
    }
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

type Face = std::sync::Arc<Metrics>;
struct Trace<'o, 'c> {
    review: identity::Review,
    samples: std::iter::Peekable<std::vec::IntoIter<Sample>>,
    output: &'o mut Projection,
    settings: &'o InterpreterSettings,
    resolver: shape::Resolver,
    steps: usize,
    control: Option<&'c Control<'c>>,
}

impl Trace<'_, '_> {
    fn visit(
        &mut self,
        content: &[u8],
        resources: &Dict<'_>,
        stream: u32,
        depth: usize,
        mut face: Option<Face>,
    ) -> Result<()> {
        if depth >= Limits::MAX_NAVIGATION_DEPTH {
            return Err(Error::limit("PDF Form nesting exceeds limit"));
        }
        let mut stack = Vec::new();
        let mut faces = std::collections::HashMap::new();
        let fonts = resources.get::<Dict<'_>>(b"Font");
        let objects = resources.get::<Dict<'_>>(b"XObject");
        let properties = resources.get::<Dict<'_>>(b"Properties");
        let mut instructions = UntypedIter::new(content);
        while let Some(op) = instructions.next() {
            self.steps += 1;
            if self.steps > Limits::MAX_ITEMS {
                return Err(Error::limit("PDF text operation limit"));
            }
            if self.steps.is_multiple_of(256) {
                check_cancelled(self.control)?;
            }
            let mut args = op.operands();
            match &**op.operator {
                b"q" => stack.push((face.clone(), self.output.spacing)),
                b"Q" => {
                    if let Some(saved) = stack.pop() {
                        (face, self.output.spacing) = saved;
                    }
                }
                b"ET" if self.output.pending_space.is_some() => self.output.flush()?,
                b"BT" => {
                    self.output.spacing.axes = Affine::IDENTITY;
                    self.output.spacing.cursor = Affine::IDENTITY;
                    self.output.positioned = true;
                }
                b"Tm" | b"cm" => {
                    let mut matrix = [0.; 6];
                    if matrix.iter_mut().all(|v| {
                        if let Some(Object::Number(value)) = args.next() {
                            *v = value.as_f64();
                            true
                        } else {
                            false
                        }
                    }) {
                        let transform = Affine::new(native_operands(
                            content,
                            op.operator,
                            op.operands().count(),
                            matrix,
                        ));
                        if &**op.operator == b"Tm" {
                            self.output.spacing.axes = transform;
                            self.output.spacing.cursor = transform;
                            self.output.positioned = true;
                        } else {
                            self.output.spacing.ctm *= transform;
                        }
                    }
                }
                b"Td" | b"TD" => {
                    if let (Some(Object::Number(x)), Some(Object::Number(y))) =
                        (args.next(), args.next())
                    {
                        let [left, up] = native_operands(
                            content,
                            op.operator,
                            op.operands().count(),
                            [x.as_f64(), y.as_f64()],
                        );
                        if &**op.operator == b"TD" {
                            self.output.spacing.leading = -up;
                        }
                        self.output.spacing.move_line(left, up);
                    }
                    self.output.positioned = true;
                }
                b"TL" => {
                    if let Some(Object::Number(value)) = args.next() {
                        self.output.spacing.leading = native_operands(
                            content,
                            op.operator,
                            op.operands().count(),
                            [value.as_f64()],
                        )[0];
                    }
                }
                b"T*" => {
                    self.output
                        .spacing
                        .move_line(0., -self.output.spacing.leading);
                    self.output.positioned = true;
                }

                b"Tr" => {
                    if let Some(Object::Number(mode)) = args.next() {
                        self.output.spacing.render_mode = mode.as_i64() as u8;
                    }
                }
                b"Tc" | b"Tw" | b"Ts" | b"Tz" => {
                    if let Some(Object::Number(n)) = args.next() {
                        let value = native_operands(
                            content,
                            op.operator,
                            op.operands().count(),
                            [n.as_f64()],
                        )[0];
                        match &**op.operator {
                            b"Tc" => self.output.spacing.character = value,
                            b"Tw" => self.output.spacing.word = value,
                            b"Tz" => self.output.spacing.scale = Some(value),
                            _ => self.output.spacing.rise = value,
                        }
                    }
                }
                b"Tf" => {
                    if let Some(Object::Name(name)) = args.next() {
                        if let Some(Object::Number(size)) = args.next() {
                            self.output.spacing.size = native_operands(
                                content,
                                op.operator,
                                op.operands().count().saturating_sub(1),
                                [size.as_f64()],
                            )[0];
                        }
                        let key: &[u8] = name.as_ref();
                        if let Some(cached) = faces.get(key) {
                            face = Some(std::sync::Arc::clone(cached));
                        } else if let Some(dict) =
                            fonts.as_ref().and_then(|fonts| fonts.get::<Dict<'_>>(key))
                        {
                            let attrs = std::sync::Arc::new(Metrics::read_text(
                                &dict,
                                Some(&mut self.review),
                                self.control,
                            )?);
                            faces.insert(key.to_vec(), attrs.clone());
                            face = Some(attrs);
                        } else {
                            face = None;
                        }
                    }
                }
                b"Tj" | b"'" | b"\"" => {
                    if &**op.operator != b"Tj" {
                        self.output
                            .spacing
                            .move_line(0., -self.output.spacing.leading);
                        self.output.positioned = true;
                    }
                    if &**op.operator == b"\""
                        && let (Some(Object::Number(word)), Some(Object::Number(character))) =
                            (args.next(), args.next())
                    {
                        self.output.spacing.word = native_number(word.as_f64());
                        self.output.spacing.character = native_number(character.as_f64());
                    }
                    if let Some(Object::String(text)) = args.last() {
                        self.show(text.as_bytes(), face.as_deref())?;
                    }
                }
                b"TJ" => {
                    if let Some(Object::Array(parts)) = args.next() {
                        for part in parts.iter::<Object<'_>>() {
                            match part {
                                Object::Number(n) => {
                                    self.output.spacing.move_tracking(native_number(n.as_f64()));
                                    self.output.adjustment += n.as_f64();
                                    self.output.positioned |= n.as_f64() != 0.;
                                }
                                Object::String(text) => {
                                    self.show(text.as_bytes(), face.as_deref())?;
                                }
                                _ => {}
                            }
                        }
                        self.output.adjustment = 0.;
                    }
                }
                b"Do" => {
                    if let Some(Object::Name(key)) = args.next()
                        && let Some(form) = objects
                            .as_ref()
                            .and_then(|objects| objects.get::<Stream<'_>>(key.as_ref()))
                        && form
                            .dict()
                            .get::<Name<'_>>(b"Subtype")
                            .is_some_and(|n| n.as_ref() == b"Form")
                    {
                        self.output.flush()?;
                        let inner = form.dict().get::<Dict<'_>>(b"Resources");
                        let data = form
                            .decoded_data()
                            .map_err(|_| Error::format("Invalid PDF Form data"))?;
                        let marks = std::mem::take(&mut self.output.marks);
                        let previous = self.output.pen.take();
                        let logical_pen = self.output.logical_pen.take();
                        let spacing = self.output.spacing;
                        let positioned = std::mem::take(&mut self.output.positioned);
                        if let Some(matrix) = form.dict().get::<[f64; 6]>(b"Matrix") {
                            self.output.spacing.ctm *= Affine::new(matrix.map(native_number));
                        }
                        self.visit(
                            &data,
                            inner.as_ref().unwrap_or(resources),
                            form.obj_id().obj_number,
                            depth + 1,
                            face.clone(),
                        )?;
                        self.output.flush()?;
                        self.output.marks = marks;
                        self.output.pen = previous;
                        self.output.logical_pen = logical_pen;
                        self.output.spacing = spacing;
                        self.output.positioned = positioned;
                    }
                }
                b"BDC" | b"BMC" => {
                    self.output.brace.reset();
                    self.output.flush_fragments()?;
                    if self.output.marks.len() >= 64 {
                        return Err(Error::limit("PDF marked content too deep"));
                    }
                    let property = match (args.next(), args.next()) {
                        (Some(Object::Name(_)), Some(Object::Dict(d))) => Some(d.clone()),
                        (Some(Object::Name(_)), Some(Object::Name(key))) => properties
                            .as_ref()
                            .and_then(|p| p.get::<Dict<'_>>(key.as_ref())),
                        _ => None,
                    };
                    let mcid = property
                        .and_then(|d| d.get::<f64>(b"MCID"))
                        .filter(|v| v.fract() == 0. && (0.0..=f64::from(u32::MAX)).contains(v));
                    if mcid.is_some() {
                        self.output.tip.reset();
                    }
                    let first = self.output.regions.len()
                        + usize::from(self.output.pending_space.is_some());
                    self.output.marks.push(mcid.map(|v| (v as u32, first)));
                }
                b"EMC" => self.output.close_mark(stream)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn show(&mut self, mut bytes: &[u8], font: Option<&Metrics>) -> Result<()> {
        let mut first = true;
        while let Some(next) = self.samples.peek()
            && !bytes.is_empty()
        {
            let next_code = next.code;
            if next.flags == REGION_INVISIBLE
                && font.is_some_and(|f| f.hidden_bytes)
                && next_code == u32::from(bytes[0])
                && let Some(mut lead) = self.samples.next()
            {
                let byte = bytes[0];
                lead.advance = font.map_or(lead.advance, |f| f.unnamed_advance(&lead));
                let missing = matches!(lead.unicode, None | Some(BfString::Char('\u{fffd}')));
                if (129..=152).contains(&byte) && lead.advance == 0. && missing {
                    self.output.fractions += 1;
                }
                if (byte == 176 || byte == 215) && missing {
                    lead.unicode = Some(BfString::Char(byte.into()));
                } else if byte == 0 {
                    lead.unicode = Some(BfString::Char('\u{fffd}'));
                }
                if byte == 0 || byte == 239 {
                    self.output.legacy += 1;
                }
                let hidden_tag = (byte == 0 || byte >= 128 || byte.is_ascii_digit())
                    .then_some(plot::HiddenTag::Byte(byte));
                let before = self.output.regions.len();
                self.output.glyph(lead, font, first)?;
                if let Some(tag) = hidden_tag
                    && self.output.regions.len() == before + 1
                {
                    self.output.hidden.insert(before, tag);
                }
                bytes = &bytes[1..];
                first = false;
                continue;
            }
            // The Adobe Uni* encodings reserve UTF-16 codes even for
            // characters absent from the corresponding CJK collection.
            // An absent Japan1 font can likewise yield two byte glyphs.
            // Its Identity code must be resolved as a CID, not a scalar.
            let split_japan = font.is_some_and(Metrics::split_japan_cid);
            if (split_japan || font.is_some_and(|f| f.unicode_codes))
                && bytes.len() >= 2
                && next_code == u32::from(bytes[0])
            {
                let unit = u16::from_be_bytes([bytes[0], bytes[1]]);
                if let Some(mut lead) = self.samples.next() {
                    if self
                        .samples
                        .peek()
                        .is_some_and(|trail| trail.code == u32::from(bytes[1]))
                    {
                        self.samples.next();
                        lead.code = u32::from(unit);
                        lead.unicode = if split_japan {
                            None
                        } else {
                            char::from_u32(lead.code).map(BfString::Char)
                        };
                        bytes = &bytes[2..];
                    } else {
                        bytes = &bytes[1..];
                    }
                    self.output.glyph(lead, font, first)?;
                    first = false;
                    continue;
                }
            }
            // Variable-width CID encodings are matched against the code
            // decoded by the interpreter, never by counting UTF-8 bytes.
            let width = if font.is_some_and(|f| f.composite) {
                1..=bytes.len().min(4)
            } else {
                1..=1
            };
            let Some(n) = width
                .into_iter()
                .find(|&n| next_code.to_be_bytes()[4 - n..] == bytes[..n])
            else {
                bytes = &bytes[1..];
                continue;
            };
            bytes = &bytes[n..];
            if let Some(mut sample) = self.samples.next() {
                // The code of a Uni* CMap is its character, also where the
                // collection has no glyph or only a similar one. Byte 32 of
                // the other CJK CMaps is a space, whatever its glyph.
                if n == 2
                    && font.is_some_and(|f| f.unicode_codes)
                    && let Some(c) = char::from_u32(sample.code)
                {
                    sample.unicode = Some(BfString::Char(c));
                } else if n == 1
                    && sample.code == 32
                    && matches!(sample.unicode, Some(BfString::Char('\u{2002}')))
                {
                    sample.unicode = Some(BfString::Char(' '));
                }
                sample.declared = match &sample.unicode {
                    None | Some(BfString::Char(char::REPLACEMENT_CHARACTER)) => Declared::Missing,
                    Some(BfString::Char(' ')) => Declared::Separator,
                    Some(_) => Declared::Text,
                };
                if let Some(face) = font {
                    face.fill_reviewed_cid(sample.code, &mut sample.unicode);
                }
                if sample.unicode.is_none()
                    && let (Some(face), Some(outline)) = (font, &sample.outline)
                    && let Some(ch) =
                        self.resolver
                            .recover(self.settings, face, outline, self.control)?
                {
                    sample.unicode = Some(BfString::String(ch));
                }
                self.output.glyph(sample, font, first)?;
                first = false;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Default)]
struct Spacing {
    ctm: Affine,
    axes: Affine,
    // Unrounded PDF text matrix, distinct from the line matrix in axes.
    cursor: Affine,
    leading: f64,
    render_mode: u8,
    size: f64,
    rise: f64,
    character: f64,
    word: f64,
    scale: Option<f64>,
}

// A one-ulp change in the text origin can turn an exact tracking step
// into a word break. Re-evaluate only plain decimals already accepted
// by the content parser. If the operator does not borrow from this
// stream, the window cuts a token, or the operands disagree, retain
// the parser's values for the entire instruction.
fn native_operands<const N: usize>(
    content: &[u8],
    operator: &[u8],
    count: usize,
    values: [f64; N],
) -> [f64; N] {
    if count != N || values.iter().all(|value| value.fract() == 0.) {
        return values;
    }
    let Some(end) = operator
        .as_ptr()
        .addr()
        .checked_sub(content.as_ptr().addr())
        .filter(|&i| i < content.len() && content[i..].starts_with(operator))
    else {
        return values;
    };
    // A percent sign between the operands stays inside one of these tokens
    // and fails to parse. One in an earlier string or comment is unrelated.
    let data = &content[end.saturating_sub(256)..end];
    let mut tokens = data
        .rsplit(u8::is_ascii_whitespace)
        .filter(|v| !v.is_empty());
    let mut exact = values;
    for value in exact.iter_mut().rev() {
        let Some(raw) = tokens.next() else {
            return values;
        };
        let Some(number) = crate::decimal(raw) else {
            return values;
        };
        if (raw.as_ptr() == data.as_ptr() && end > data.len())
            || std::str::from_utf8(raw)
                .ok()
                .and_then(|v| v.parse::<f64>().ok())
                .is_none_or(|v| v.to_bits() != value.to_bits())
        {
            return values;
        }
        *value = number;
    }
    exact
}

// An operand inside an array or object has no source position. The shortest
// decimal of its parsed value has the same significant digits as an ordinary
// token, and trailing zeros do not change the native sum.
fn native_number(value: f64) -> f64 {
    if value.fract() == 0. {
        return value;
    }
    crate::decimal(value.to_string().as_bytes()).unwrap_or(value)
}

// Keep text movement in PDF operator order. Rounding each font size to
// the paint engine's f32 scale can change the side of an exact tracking
// or line-height boundary even when glyph boxes coincide visually.
impl Spacing {
    fn move_line(&mut self, x: f64, y: f64) {
        self.axes *= Affine::translate((x, y));
        self.cursor = self.axes;
    }

    fn move_tracking(&mut self, shift: f64) {
        self.cursor *= Affine::translate((
            -shift * self.size / 1000. * (self.scale.unwrap_or(100.) / 100.),
            0.,
        ));
    }

    fn advance_origin(&mut self, width: f64, word: f64) -> (Affine, Affine) {
        let scale = self.scale.unwrap_or(100.) / 100.;
        let base = self.ctm * self.cursor;
        let origin = self.ctm
            * (self.cursor
                * Affine::scale_non_uniform(self.size * scale / 1000., self.size / 1000.));
        let advance = width * self.size / 1000. + (self.character + word);
        self.cursor *= Affine::translate((advance * scale, 0.));
        let [across, up, _, _, x, y] = base.as_coeffs();
        let pen = origin
            .with_translation((x + across * advance * scale, y + up * advance * scale).into());
        (origin, pen)
    }
}

fn separation(previous: Affine, current: Affine) -> Option<(f64, f64)> {
    let [a, b, c, d, px, py] = previous.as_coeffs();
    let [across, up, _, _, current_x, current_y] = current.as_coeffs();
    let alignment = a * across + b * up;
    let divisor = 1000. * (a * d - b * c);
    if divisor == 0. || alignment <= 0. || (a * up - b * across).abs() > 0.01 * alignment {
        return None;
    }
    let dx = current_x - px;
    let dy = current_y - py;
    let along = (dx * d - dy * c) / divisor;
    let offset = ((dy * a - dx * b) / divisor).abs();
    (along.is_finite() && offset.is_finite()).then_some((along, offset))
}

#[derive(Default)]
struct Projection {
    glyph_buffer: String,
    spacing: Spacing,
    text: String,
    regions: Vec<TextRegion>,
    mcids: Vec<McidRange>,
    pen: Option<(Affine, u32)>,
    logical_pen: Option<Affine>,
    adjustment: f64,
    positioned: bool,
    pending_space: Option<(TextRegion, Affine, u8)>,
    marks: Vec<Option<(u32, usize)>>,
    pending_ranges: usize,
    ink: std::collections::HashMap<u128, [f64; 2]>,
    fragments: Vec<fonts::Fragment>,
    brace: braces::Assembly,
    tip: tips::Overlay,
    plots: Vec<usize>,
    hidden: std::collections::HashMap<usize, plot::HiddenTag>,
    legacy: usize,
    fractions: usize,
    indices: Vec<usize>,
}

// A mapped control or zero-width space already separates the adjacent
// runs. Do not infer another separator from the positioning operator.
fn separates_runs(ch: char) -> bool {
    matches!(ch,'\0'..=' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200b}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}')
}

fn same_tab_origin(space: Affine, next: Affine) -> bool {
    let [a, b, c, d, origin_x, origin_y] = space.as_coeffs();
    let [next_x, next_y, _, _, tx, ty] = next.as_coeffs();
    let tolerance = 30. * (a * d - b * c).abs();
    let dx = tx - origin_x;
    let dy = ty - origin_y;
    tolerance > 0.
        && a * next_x + b * next_y > 0.
        && (dx * d - dy * c).abs() <= tolerance
        && (dy * a - dx * b).abs() <= tolerance
}

impl Projection {
    // A deferred space belongs to the marks in force when it was drawn.
    // An EMC may close those marks before the tab stop becomes known.
    fn close_mark(&mut self, stream: u32) -> Result<()> {
        self.brace.reset();
        self.flush_fragments()?;
        let Some(Some((mcid, first))) = self.marks.pop() else {
            return Ok(());
        };
        self.tip.reset();
        let deferred = self.pending_space.is_some();
        let start = if let Some(region) = self.regions.get(first) {
            region.start
        } else if deferred && first == self.regions.len() {
            self.text.len()
        } else {
            return Ok(());
        };
        if self.mcids.len() >= Limits::MAX_MCID_REFS {
            return Err(Error::limit("PDF marked content limit"));
        }
        self.mcids.push(McidRange {
            mcid,
            stream,
            start,
            end: self.text.len() + usize::from(deferred),
        });
        self.pending_ranges += usize::from(deferred);
        Ok(())
    }

    fn discard_space(&mut self) {
        self.pending_space = None;
        for (_, first) in self.marks.iter_mut().flatten() {
            *first = (*first).min(self.regions.len());
        }
        let first_pending = self.mcids.len() - self.pending_ranges;
        for index in (first_pending..self.mcids.len()).rev() {
            let range = &mut self.mcids[index];
            range.end -= 1;
            if range.start == range.end {
                self.mcids.swap_remove(index);
            }
        }
        self.pending_ranges = 0;
    }

    fn flush(&mut self) -> Result<()> {
        if let Some((space, _, _)) = self.pending_space.take() {
            cells::trim(&mut self.regions, &self.text, " ", &space);
            self.append(" ", space)?;
            self.pending_ranges = 0;
        }
        self.flush_fragments()
    }

    fn flush_fragments(&mut self) -> Result<()> {
        let fragments = std::mem::take(&mut self.fragments);
        let mut rest = fragments.as_slice();
        while !rest.is_empty() {
            let (run, tail) = rest.split_at(fonts::arabic_run(rest));
            rest = tail;
            if let Some(letters) = fonts::arabic(run) {
                self.text.extend(run[0].2);
                for (space, s, r) in letters {
                    if space {
                        self.text.push(' ');
                    }
                    self.append(&s, r)?;
                }
            } else {
                for &(_, region, gap) in run {
                    self.text.extend(gap);
                    self.append("\u{fffd}", region)?;
                }
            }
        }
        Ok(())
    }

    fn append(&mut self, s: &str, mut region: TextRegion) -> Result<()> {
        if s.len() > Limits::MAX_TEXT.saturating_sub(self.text.len())
            || self.regions.len() >= Limits::MAX_ITEMS
        {
            return Err(Error::limit("Extracted PDF text exceeds limit"));
        }
        region.start = self.text.len();
        self.text.push_str(s);
        region.end = self.text.len();
        self.regions.push(region);
        Ok(())
    }
    fn glyph(&mut self, mut sample: Sample, font: Option<&Metrics>, first: bool) -> Result<()> {
        let marker = sample.code == 65535
            && matches!(
                sample.unicode,
                Some(BfString::Char(char::REPLACEMENT_CHARACTER))
            )
            && self.spacing.render_mode == 3;
        // Keep the common scalar case allocation-free after the first glyph.
        // A CMap sequence can be arbitrarily long; consume its owned String
        // directly and retain only a small scratch area across calls.
        let ch = match sample.unicode.take() {
            Some(BfString::String(mut text)) => {
                return self.project(sample, font, first, &mut text, marker);
            }
            Some(BfString::Char(ch)) => ch,
            None => char::REPLACEMENT_CHARACTER,
        };
        let mut text = std::mem::take(&mut self.glyph_buffer);
        text.push(ch);
        let result = self.project(sample, font, first, &mut text, marker);
        if text.capacity() <= 64 {
            text.clear();
            self.glyph_buffer = text;
        }
        result
    }

    fn project(
        &mut self,
        sample: Sample,
        font: Option<&Metrics>,
        first: bool,
        text: &mut String,
        plot_marker: bool,
    ) -> Result<()> {
        let Sample {
            outline,
            code,
            unicode: _,
            mut transform,
            advance,
            flags,
            declared,
        } = sample;
        let adjustment = std::mem::take(&mut self.adjustment);
        let positioned = std::mem::take(&mut self.positioned);
        // A glyph discovered to be a space only by outline recovery still
        // carries its original positioning break. Explicitly mapped spaces
        // already delimit words and need no additional separator.
        let outline_recovery = font.is_some_and(|f| f.recovered_separator(code, text));
        let mut fragment = None;
        if let Some(metrics) = font {
            fragment = metrics.decode(code, text);
        }
        let brace = font
            .filter(|_| fragment.is_none())
            .and_then(|f| f.recover_named(code, text));
        if brace.is_none() {
            self.brace.reset();
        }
        let tip = font
            .filter(|_| fragment.is_none() && text == "\u{fffd}")
            .and_then(|f| f.tip(code));
        let advance = font.map_or(advance, |f| f.advance_width(code, advance));
        let word = if code == 32 && !font.is_some_and(|f| f.composite) {
            self.spacing.word
        } else {
            0.
        };
        if text.is_empty() {
            // An explicit empty mapping still moves the PDF cursor. It leaves
            // no pen to measure the next glyph from and settles a deferred
            // space, so its own width never reads as a word break.
            self.spacing.advance_origin(advance, word);
            self.logical_pen = None;
            self.pen = None;
            if self.pending_space.is_some() {
                self.flush()?;
            }
            return Ok(());
        }
        let separator = match declared {
            Declared::Separator => !outline_recovery,
            Declared::Missing if text == " " => false,
            _ => !outline_recovery && text.starts_with(separates_runs),
        };
        let vertical = flags & REGION_VERTICAL != 0;
        let [vertical_step, vx, vy] = if vertical {
            font.map_or([-1000., advance / 2., 880.], |f| f.vertical(code, advance))
        } else {
            [0.; 3]
        };
        // Hayro moves vertical glyphs to their outline origins. Restore the
        // writing origin before comparing consecutive advances.
        if vertical {
            transform *= Affine::translate((vx, vy));
        }
        let mut gap = None;
        let spacing = self.spacing;
        let units = if spacing.size.abs() > 1e-9 {
            1000. / spacing.size
        } else {
            0.
        };
        // The interpreter rounds Tf and Tz before applying them to the
        // affine axes. Retain its rotation, skew and glyph stretch while
        // restoring the scale specified by the content stream.
        if units != 0. {
            let size = f64::from(spacing.size as f32);
            let scale = spacing.scale.unwrap_or(100.);
            let rounded_scale = f64::from(scale as f32 / 100.);
            if size.is_finite() && size != 0. && rounded_scale.is_finite() && rounded_scale != 0. {
                let factor = spacing.size / size;
                transform *=
                    Affine::scale_non_uniform(factor * (scale / 100.) / rounded_scale, factor);
            }
        }
        // A substitute face can stretch the ink of each glyph by a
        // different factor. Logical widths and gaps use the declared
        // text axes, independent of the substitute's design advances.
        if !vertical && spacing.size != 0. && font.is_some_and(|f| f.uses_declared_axes(code)) {
            let axes = spacing.ctm
                * spacing.axes
                * Affine::scale_non_uniform(
                    spacing.size * spacing.scale.unwrap_or(100.) / 100_000.,
                    spacing.size / 1000.,
                );
            transform = axes.with_translation(transform.translation());
        }
        let rise = units * spacing.rise;
        let (logical, logical_next) = self.spacing.advance_origin(advance, word);
        let last = self.logical_pen.take();
        if !vertical && flags == 0 && advance > 0. {
            self.logical_pen = Some(logical_next);
        }
        let extra = (spacing.character + word) * units;
        let step = if vertical {
            (0., vertical_step + extra)
        } else {
            (advance + extra, 0.)
        };
        let mut baseline = transform * Affine::translate((0., -rise));
        if advance > 0.
            && let Some((pen, previous_flags)) = self.pen
            && flags == previous_flags
        {
            // Measure in the previous baseline's coordinate system. Correct
            // accumulated f32 advance jitter before exposing f64 coordinates.
            let relative = (pen.inverse() * baseline).as_coeffs();
            let [a, b, _, _, dx, dy] = relative;
            if a > 0. && b.abs() <= a * 0.01 && dx.is_finite() && dy.is_finite() {
                // A TJ adjustment moves the next origin but still contributes
                // to the observed gap used for semantic space insertion.
                let offset = if vertical {
                    (0., -adjustment)
                } else {
                    (-adjustment, 0.)
                };
                if (dx - offset.0).abs() < 0.01 && (dy - offset.1).abs() < 0.01 {
                    let predicted = pen * Affine::translate(offset);
                    baseline = baseline.with_translation(predicted.translation());
                    transform = baseline * Affine::translate((0., rise));
                }
                if flags == 0 && positioned && first {
                    // Use only a pen consistent with the interpreted glyphs.
                    // A missing width or skipped glyph can invalidate the
                    // declared cursor, in which case retain measured spacing.
                    let (tracking, cross) = last
                        .and_then(|pen| separation(pen, logical))
                        .filter(|(x, y)| {
                            (x * 1000. - dx).abs() < 0.01 && (y * 1000. - dy.abs()).abs() < 0.01
                        })
                        .unwrap_or((dx / 1000., dy.abs() / 1000.));
                    if cross > 1. || (cross > 0.5 && tracking < -0.2) {
                        gap = Some('\n');
                    } else if tracking > 0.102 {
                        gap = Some(' ');
                    }
                }
            }
        }
        // A space reached by a word or line movement is a real separator, not
        // a tab stop, even though it needs no second one inferred before it.
        let moved = gap.is_some();
        if separator
            || self.pending_space.is_some()
            || (self.fragments.is_empty() && self.text.ends_with(separates_runs))
        {
            gap = None;
        }
        self.pen = (advance > 0.).then(|| (baseline * Affine::translate(step), flags));
        let corners = if let Some(quad) = font.and_then(|f| f.type3_quad) {
            std::array::from_fn(|i| (quad[i * 2], quad[i * 2 + 1]))
        } else if vertical {
            let half = advance.abs() / 2.;
            [
                (-half, 0.),
                (-half, vertical_step),
                (half, vertical_step),
                (half, 0.),
            ]
        } else {
            let [low, high] = font.map_or([-200., 800.], |f| {
                if fragment.is_some() || tip.is_some() {
                    return f.extents;
                }
                if f.needs_type1_bounds()
                    && code <= 255
                    && let Some(glyph) = &outline
                    && glyph.glyph_id().to_u32() != 0
                {
                    let key = glyph.identifier().glyph_key();
                    if self.ink.len() < 512 || self.ink.contains_key(&key) {
                        let [lo, hi] = *self.ink.entry(key).or_insert_with(|| {
                            let bounds = glyph.outline().control_box();
                            [bounds.y0, bounds.y1]
                        });
                        if lo < hi && lo >= f.extents[0] && hi <= f.extents[1] {
                            return [lo, hi];
                        }
                    }
                }
                f.latin_extents(code, text).unwrap_or(f.extents)
            });
            [(0., low), (advance, low), (advance, high), (0., high)]
        };
        let mut quad = [0.; 8];
        for (pair, corner) in quad.as_chunks_mut::<2>().0.iter_mut().zip(corners) {
            let p = transform * Point::from(corner);
            pair.copy_from_slice(&[p.x, p.y]);
        }
        if quad
            .iter()
            .any(|v| !v.is_finite() || v.abs() > Limits::MAX_COORD)
        {
            return Ok(());
        }
        let region = TextRegion {
            start: 0,
            end: 0,
            quad,
            flags,
        };
        // Some writers show an ordinary space as a tab stop, then reset
        // the pen to its origin. A move within 0.03 em on both axes can
        // supersede that space until the end of the text object.
        if flags == 0
            && positioned
            && !text.starts_with(' ')
            && !moved
            && self.pending_space.is_some_and(|(_, origin, mode)| {
                mode == spacing.render_mode && same_tab_origin(origin, transform)
            })
        {
            self.discard_space();
        }
        if let Some(part) = fragment {
            if self.pending_space.is_some() {
                self.flush()?;
            }
            if self.fragments.len() >= Limits::MAX_ITEMS {
                return Err(Error::limit("PDF text fragments exceed limit"));
            }
            self.fragments.push((part, region, gap));
        } else {
            self.flush()?;
            if let Some(sep) = gap {
                self.text.push(sep);
            }
            if text == "\u{fffd}"
                && let Some(font) = font
            {
                if flags == REGION_INVISIBLE
                    && plot_marker
                    && font.plot_labels
                    && self.plots.len() <= plot::MAX_MARKS
                {
                    self.plots.push(self.regions.len());
                }
                if flags == 0 && font.index_candidate == Some(code) {
                    self.indices.push(self.regions.len());
                }
            }
            if flags == 0
                && code == 32
                && text == " "
                && advance > 30.
                && !moved
                && font.is_some_and(|f| !f.composite && f.kind != fonts::FontKind::Type3)
            {
                self.pending_space = Some((region, transform, spacing.render_mode));
                return Ok(());
            }
            if flags == 0 && tip.is_none() && font.is_none_or(|f| f.type3_quad.is_none()) {
                cells::trim(&mut self.regions, &self.text, text, &region);
            }
            self.append(text, region)?;
            if let Some(piece) = brace {
                self.brace.push(piece, &mut self.text, &mut self.regions);
            }
            if let Some(stroke) = tip
                && let Some(angle) = stroke.angle(transform)
            {
                self.tip
                    .push(stroke.side, angle, &mut self.text, &mut self.regions);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod separation_tests {
    use super::separates_runs;

    #[test]
    fn scalar_reuse_preserves_sequences_holes_and_byte_offsets() {
        use super::{Affine, BfString, Projection, Sample};
        let mut out = Projection::default();
        let mut ptr = None;
        for (i, unicode) in [
            Some(BfString::Char('字')),
            Some(BfString::String(String::new())),
            Some(BfString::String("ff".into())),
            None,
            Some(BfString::Char('X')),
        ]
        .into_iter()
        .enumerate()
        {
            out.glyph(
                Sample {
                    outline: None,
                    code: 1,
                    unicode,
                    transform: Affine::translate((i as f64, 0.)),
                    advance: 1.,
                    flags: 0,
                    declared: super::Declared::Text,
                },
                None,
                false,
            )
            .unwrap();
            assert_eq!(out.glyph_buffer, "");
            assert!(out.glyph_buffer.capacity() >= 3);
            assert_eq!(
                *ptr.get_or_insert(out.glyph_buffer.as_ptr()),
                out.glyph_buffer.as_ptr()
            );
        }
        assert_eq!(out.text, "字ff�X");
        assert_eq!(
            out.regions
                .iter()
                .map(|r| (r.start, r.end))
                .collect::<Vec<_>>(),
            [(0, 3), (3, 5), (5, 8), (8, 9)]
        );
    }

    #[test]
    fn controls_and_zero_width_spaces_already_separate_runs() {
        for ch in ['\u{14}', '\u{1d}', '\u{200b}', '\u{a0}'] {
            assert!(separates_runs(ch));
        }
        for ch in ['\u{85}', '\u{200d}', 'X'] {
            assert!(!separates_runs(ch));
        }
    }

    // Show glyphs of a 10-point font with half-em advances. Each entry is a
    // new position, or None to continue at the pen, and its mapped text.
    fn place(glyphs: &[(Option<f64>, &str)]) -> String {
        use super::{Affine, BfString, Declared, Dict, Metrics, Projection, Sample};
        let font = Metrics::read(&Dict::empty()).unwrap();
        let mut out = Projection::default();
        out.spacing.size = 10.;
        let mut pen = 0.;
        for &(position, text) in glyphs {
            if let Some(x) = position {
                pen = x;
                out.spacing.axes = Affine::translate((x, 30.));
                out.spacing.cursor = out.spacing.axes;
                out.positioned = true;
            }
            let sample = Sample {
                outline: None,
                code: text.bytes().next().map_or(1, u32::from),
                unicode: Some(BfString::String(text.to_owned())),
                transform: Affine::translate((pen, 30.)) * Affine::scale(0.01),
                advance: 500.,
                flags: 0,
                declared: if text == " " {
                    Declared::Separator
                } else {
                    Declared::Text
                },
            };
            out.glyph(sample, Some(&font), position.is_some()).unwrap();
            pen += 5.;
        }
        out.flush().unwrap();
        out.text
    }

    #[test]
    fn only_a_space_at_the_pen_is_a_tab_stop() {
        // The next glyph returns to the origin of the space in both cases.
        let at_pen = [(Some(20.), "A"), (Some(25.), " "), (Some(25.), "B")];
        assert_eq!(place(&at_pen), "AB");
        let apart = [(Some(20.), "A"), (Some(30.), " "), (Some(30.), "B")];
        assert_eq!(place(&apart), "A B");
    }

    #[test]
    fn an_empty_mapping_is_not_a_word_gap() {
        let skipped = [(Some(20.), "A"), (None, ""), (Some(30.), "B")];
        assert_eq!(place(&skipped), "AB");
        let apart = [(Some(20.), "A"), (Some(30.), "B")];
        assert_eq!(place(&apart), "A B");
        // It also settles a space deferred before it.
        let settled = [(Some(20.), "A"), (None, " "), (None, ""), (Some(25.), "B")];
        assert_eq!(place(&settled), "A B");
    }
}

#[cfg(test)]
mod numeric_tests {
    use super::{native_number, native_operands};

    #[test]
    fn array_numbers_accumulate_like_source_operands() {
        for raw in ["-10.825", "1.14", "-0.7", "102.0625"] {
            let exact = crate::decimal(raw.as_bytes()).unwrap();
            let parsed = raw.parse::<f64>().unwrap();
            assert_eq!(native_number(parsed).to_bits(), exact.to_bits(), "{raw}");
        }
        for value in [-102., 0., 1e-40] {
            assert_eq!(native_number(value).to_bits(), value.to_bits());
        }
    }

    #[test]
    fn an_earlier_percent_sign_does_not_hide_the_operands() {
        let parsed = [-10.825_f64, 2.5];
        for raw in [
            b"(5%) Tj -10.825 2.5 Td".as_slice(),
            b"% note\n-10.825 2.5 Td",
        ] {
            let operator = &raw[raw.len() - 2..];
            assert_eq!(
                native_operands(raw, operator, 2, parsed)[0].to_bits(),
                (-10.825_000_000_000_001_f64).to_bits()
            );
        }
    }

    #[test]
    fn decimal_positions_require_intact_matching_operands() {
        let parsed = [-10.825_f64, 2.5];
        let good = b"-10.825 +2.5 Td";
        let operator = &good[good.len() - 2..];
        let position = native_operands(good, operator, 2, parsed);
        assert_eq!(
            position[0].to_bits(),
            (-10.825_000_000_000_001_f64).to_bits()
        );
        assert_ne!(position[0].to_bits(), parsed[0].to_bits());
        let unchanged = parsed.map(f64::to_bits);
        assert_eq!(
            native_operands(good, b"TD", 2, parsed).map(f64::to_bits),
            unchanged
        );
        assert_eq!(
            native_operands(good, operator, 3, parsed).map(f64::to_bits),
            unchanged
        );
        let cut = format!("1-10.825{}2.5 Td", " ".repeat(245));
        for raw in [
            b"-10.825 % comment\n 2.5 Td".as_slice(),
            b"-10.825 2.6 Td",
            b"-10.825 2.5e0 Td",
            b"-10.825 2..5 Td",
            cut.as_bytes(),
        ] {
            let op = &raw[raw.len() - 2..];
            assert_eq!(
                native_operands(raw, op, 2, parsed).map(f64::to_bits),
                unchanged
            );
        }
    }
}
