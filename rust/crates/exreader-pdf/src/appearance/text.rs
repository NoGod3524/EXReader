// SPDX-License-Identifier: MIT

//! Text, default-appearance (`/DA`), inherited `/DR` font selection and
//! shaped outline rendering for synthesized annotation and widget appearances.

use std::fmt::Write as _;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::OnceLock;

use exreader_core::error::{Control, Error, Result, check_cancelled};
use hayro_interpret::InterpreterSettings;
use hayro_interpret::font::{FontData, FontQuery, StandardFont};
use hayro_interpret::kurbo::Rect;
use hayro_syntax::content::UntypedIter;
use hayro_syntax::object::Object;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlineGlyphFormat, OutlinePen};
use skrifa::{FontRef, MetadataProvider};

use crate::edit::{
    EditDocument as Doc, PdfDict as Dict, PdfValue as Value, format_pdf_real as real,
};

use super::shape::{ShapedGlyph, shape_run};
use super::synth::Color;

#[cfg(not(target_arch = "wasm32"))]
const EMBEDDED_FONT: &[u8] = include_bytes!("../../../../../bindings/assets/NotoSans-Regular.ttf");

const MAX_OUTLINE_SEGMENTS: usize = 1_048_576;

const HELVETICA_WIDTHS: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667,
    611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500,
    222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

#[derive(Clone, Copy)]
pub(super) struct TextLayout {
    pub(super) border_width: f64,
    pub(super) bevel: bool,
    pub(super) is_stamp: bool,
}

#[derive(Clone)]
pub(super) struct DefaultAppearance {
    pub(super) font_name: Vec<u8>,
    pub(super) font_size: f64,
    pub(super) color: Color,
}

impl Default for DefaultAppearance {
    fn default() -> Self {
        Self::with_size(0.0)
    }
}

impl DefaultAppearance {
    pub(super) fn with_size(font_size: f64) -> Self {
        Self {
            font_name: b"Helv".to_vec(),
            font_size,
            color: Color::Gray(0.0),
        }
    }
}

/// Parse `/DA` default appearance content instructions (font, size, fill color).
pub(super) fn parse_da(bytes: &[u8]) -> Result<DefaultAppearance> {
    parse_da_with_default(bytes, 0.0)
}

/// Parse `/DA` starting from `default_size` when no `Tf` operator appears.
pub(super) fn parse_da_with_default(bytes: &[u8], default_size: f64) -> Result<DefaultAppearance> {
    if bytes.len() > 65_536 {
        return Err(Error::limit("PDF default appearance exceeds 64 KiB"));
    }
    let mut out = DefaultAppearance::with_size(default_size);
    let mut iter = UntypedIter::new(bytes);
    while let Some(op) = iter.next() {
        let args: Vec<_> = op.operands().collect();
        match &**op.operator {
            b"Tf" if args.len() == 2 => {
                if let (Object::Name(name), Object::Number(sz)) = (args[0], args[1]) {
                    let sz = sz.as_f64();
                    if !sz.is_finite() || sz.abs() > 1e7 {
                        return Err(Error::limit("PDF annotation style operand exceeds budget"));
                    }
                    out.font_name = name.as_ref().to_vec();
                    out.font_size = sz.abs();
                }
            }
            b"g" if args.len() == 1 => {
                if let Object::Number(g) = args[0] {
                    let v = g.as_f64();
                    if !v.is_finite() || v.abs() > 1e7 {
                        return Err(Error::limit("PDF annotation style operand exceeds budget"));
                    }
                    out.color = Color::Gray(v.clamp(0.0, 1.0));
                }
            }
            b"rg" if args.len() == 3 => {
                if let (Object::Number(r), Object::Number(g), Object::Number(b)) =
                    (args[0], args[1], args[2])
                {
                    let vals = [r.as_f64(), g.as_f64(), b.as_f64()];
                    if vals.iter().any(|v| !v.is_finite() || v.abs() > 1e7) {
                        return Err(Error::limit("PDF annotation style operand exceeds budget"));
                    }
                    out.color = Color::Rgb(vals.map(|v| v.clamp(0.0, 1.0)));
                }
            }
            b"k" if args.len() == 4 => {
                if let (
                    Object::Number(c),
                    Object::Number(m),
                    Object::Number(y),
                    Object::Number(k),
                ) = (args[0], args[1], args[2], args[3])
                {
                    let vals = [c.as_f64(), m.as_f64(), y.as_f64(), k.as_f64()];
                    if vals.iter().any(|v| !v.is_finite() || v.abs() > 1e7) {
                        return Err(Error::limit("PDF annotation style operand exceeds budget"));
                    }
                    out.color = Color::Cmyk(vals.map(|v| v.clamp(0.0, 1.0)));
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Look up a named `/Font` resource along the inheritance chain:
/// annotation `/DR` -> ancestor `/DR` -> `/AcroForm /DR` -> page `/Resources`.
pub(super) fn lookup_inherited_font(
    doc: &mut Doc<'_>,
    font_name: &[u8],
    chain: &[Dict],
    form: &Dict,
    page: &Dict,
) -> Result<Option<(Value, bool)>> {
    if font_name.is_empty() {
        return Ok(None);
    }
    for dict in chain {
        if let Some(found) = font_in_res(doc, dict, b"DR", font_name)? {
            return Ok(Some(found));
        }
    }
    if let Some(found) = font_in_res(doc, form, b"DR", font_name)? {
        return Ok(Some(found));
    }
    if let Some(found) = font_in_res(doc, page, b"Resources", font_name)? {
        return Ok(Some(found));
    }
    Ok(None)
}

fn font_in_res(
    doc: &mut Doc<'_>,
    owner: &Dict,
    res_key: &[u8],
    font_name: &[u8],
) -> Result<Option<(Value, bool)>> {
    let Some(res) = doc.dict_get(owner, res_key)?.and_then(Value::into_dict) else {
        return Ok(None);
    };
    let Some(fonts) = doc.dict_get(&res, b"Font")?.and_then(Value::into_dict) else {
        return Ok(None);
    };
    let Some(raw) = fonts.get(font_name).cloned() else {
        return Ok(None);
    };
    let resolved = doc.resolve(&raw)?;
    let Some(font_dict) = resolved.as_dict() else {
        return Ok(None);
    };
    let subtype = font_dict.get(b"Subtype").and_then(Value::as_name);
    let simple = matches!(
        subtype,
        Some(b"Type1" | b"TrueType" | b"MMType1" | b"Type3")
    );
    if !simple {
        return Ok(None);
    }
    let embedded = if subtype == Some(b"Type3") {
        true
    } else if let Some(desc) = doc
        .dict_get(font_dict, b"FontDescriptor")?
        .and_then(Value::into_dict)
    {
        desc.contains(b"FontFile") || desc.contains(b"FontFile2") || desc.contains(b"FontFile3")
    } else {
        false
    };
    Ok(Some((raw, embedded)))
}

struct OutlineFace {
    data: FontSource,
    index: u32,
}

enum FontSource {
    Host(FontData),
    #[cfg(not(target_arch = "wasm32"))]
    Static(&'static [u8]),
}

impl OutlineFace {
    fn font_ref(&self) -> Option<FontRef<'_>> {
        let bytes: &[u8] = match &self.data {
            FontSource::Host(d) => d.as_ref().as_ref(),
            #[cfg(not(target_arch = "wasm32"))]
            FontSource::Static(s) => s,
        };
        FontRef::from_index(bytes, self.index).ok()
    }

    fn covers(&self, text: &str) -> bool {
        let Some(fref) = self.font_ref() else {
            return false;
        };
        let cmap = fref.charmap();
        text.chars()
            .filter(|&ch| (ch as u32) >= 32)
            .all(|ch| cmap.map(ch).is_some_and(|gid| gid.to_u32() != 0))
    }
}

pub(super) struct TextPainter {
    host: Option<OutlineFace>,
    fallback: Option<OutlineFace>,
    segments: usize,
}

#[cfg(not(target_arch = "wasm32"))]
fn native_fallback_bytes() -> &'static [u8] {
    static BYTES: OnceLock<&'static [u8]> = OnceLock::new();
    BYTES.get_or_init(|| EMBEDDED_FONT)
}

#[cfg(not(target_arch = "wasm32"))]
fn is_builtin_standard_helvetica(data: &[u8]) -> bool {
    static BUILTIN_REF: OnceLock<Option<(usize, usize)>> = OnceLock::new();
    let builtin = *BUILTIN_REF.get_or_init(|| {
        let defaults = InterpreterSettings::default();
        let (bytes, _) = (defaults.font_resolver)(&FontQuery::Standard(StandardFont::Helvetica))?;
        let slice = bytes.as_ref().as_ref();
        Some((slice.as_ptr() as usize, slice.len()))
    });
    builtin == Some((data.as_ptr() as usize, data.len()))
}

impl TextPainter {
    pub(super) fn new(settings: &InterpreterSettings, allow_fallback: bool) -> Self {
        let mut host = None;
        #[cfg(not(target_arch = "wasm32"))]
        let fallback = allow_fallback.then(|| OutlineFace {
            data: FontSource::Static(native_fallback_bytes()),
            index: 0,
        });
        #[cfg(target_arch = "wasm32")]
        let fallback = None;
        if allow_fallback
            && let Some((data, index)) =
                (settings.font_resolver)(&FontQuery::Standard(StandardFont::Helvetica))
            && FontRef::from_index(data.as_ref().as_ref(), index).is_ok()
        {
            #[cfg(not(target_arch = "wasm32"))]
            let is_builtin = is_builtin_standard_helvetica(data.as_ref().as_ref());
            #[cfg(target_arch = "wasm32")]
            let is_builtin = false;
            if !is_builtin {
                host = Some(OutlineFace {
                    data: FontSource::Host(data),
                    index,
                });
            }
        }
        Self {
            host,
            fallback,
            segments: 0,
        }
    }

    fn select_face(&self, text: &str) -> Option<&OutlineFace> {
        if let Some(ref host) = self.host {
            if self.fallback.is_none() || host.covers(text) {
                return Some(host);
            }
            return self.fallback.as_ref();
        }
        self.fallback.as_ref()
    }

    /// Paint a single line or wrapped multiline text block inside `area`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_block(
        &mut self,
        out: &mut String,
        resources: &mut Dict,
        text: &str,
        area: Rect,
        layout: TextLayout,
        da: &DefaultAppearance,
        quadding: i64,
        multiline: bool,
        inherited_font: Option<&(Value, bool)>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if text.is_empty() || area.width() <= 0.0 || area.height() <= 0.0 {
            return Ok(());
        }
        let inset = (layout.border_width * if layout.bevel { 2.0 } else { 1.0 } + 1.0).max(2.0);
        let horizontal = if layout.is_stamp {
            inset.max(area.width() * 0.08)
        } else {
            inset
        };
        let inner_w = area.width() - 2.0 * horizontal;
        let inner_h = area.height() - 2.0 * inset;
        if inner_w <= 0.0 || inner_h <= 0.0 {
            return Ok(());
        }

        // Only delegate to a PDF `/DR` font when it is genuinely embedded in the
        // document (e.g. a Type 3 or embedded TrueType/Type 1 program). Unembedded
        // standard font aliases like `/Helv` -> `/Helvetica` use the annotation font
        // so rendering succeeds even when host-only font policy is active.
        let use_pdf_font = inherited_font
            .filter(|(_, embedded)| *embedded)
            .filter(|_| {
                text.bytes()
                    .all(|b| b == b'\n' || b == b'\r' || (32..=126).contains(&b))
            });

        let base_size = if da.font_size > 0.0 {
            da.font_size
        } else if layout.is_stamp {
            inner_h * 0.8
        } else {
            14.0f64.min(inner_h * 0.8)
        };

        if let Some((font_val, _)) = use_pdf_font {
            return Self::paint_pdf_font_block(
                out, resources, text, area, inset, horizontal, inner_w, base_size, da, quadding,
                multiline, font_val, control,
            );
        }

        let Some(face_slot) = self.select_face(text) else {
            return Ok(());
        };
        let Some(fref) = face_slot.font_ref() else {
            return Ok(());
        };

        let single_buf;
        let source = if multiline {
            text
        } else {
            single_buf = text.replace(['\r', '\n'], " ");
            single_buf.as_str()
        };

        let mut size = base_size;
        let mut baseline_y = area.y1 - inset - size * 0.83;

        out.push_str("q ");
        da.color.write_fill(out);
        let _ = writeln!(
            out,
            " {} {} {} {} re W n",
            real(area.x0),
            real(area.y0),
            real(area.width()),
            real(area.height())
        );

        let mut segments = self.segments;
        let mut cursor = source;
        let mut first_para = true;
        while !cursor.is_empty() && (!multiline || baseline_y + size > area.y0) {
            if !first_para {
                check_cancelled(control)?;
            }
            first_para = false;
            let len = cursor.find(['\r', '\n']).unwrap_or(cursor.len());
            let para = &cursor[..len];
            if para.is_empty() {
                baseline_y -= 1.2 * size;
            } else {
                let glyphs = shape_run(&fref, para);
                let mut first = 0;
                while first < glyphs.len() {
                    check_cancelled(control)?;
                    let mut end = first;
                    let mut space = first;
                    let mut advance = 0.0;
                    let mut at_space = 0.0;
                    while end < glyphs.len() {
                        let glyph = &glyphs[end];
                        let adv = if glyph.hidden { 0.0 } else { glyph.advance_x };
                        if multiline
                            && end > first
                            && glyph.cluster != glyphs[end - 1].cluster
                            && (advance + adv) * size > inner_w
                        {
                            if space > first {
                                end = space;
                                advance = at_space;
                            }
                            break;
                        }
                        end += 1;
                        advance += adv;
                        if para.as_bytes().get(glyph.cluster) == Some(&b' ') {
                            space = end;
                            at_space = advance;
                        }
                    }
                    if !multiline {
                        if da.font_size == 0.0 && advance * size > inner_w && advance > 0.0 {
                            size = inner_w / advance;
                        }
                        baseline_y = f64::midpoint(area.y0, area.y1) - size * 0.34;
                    }
                    let origin_x = align_x(area.x0 + horizontal, inner_w, advance * size, quadding);
                    paint_shaped_run(
                        &mut segments,
                        out,
                        &fref,
                        &glyphs[first..end],
                        origin_x,
                        baseline_y,
                        size,
                        control,
                    )?;
                    first = end;
                    baseline_y -= 1.2 * size;
                    if baseline_y + size <= area.y0 {
                        break;
                    }
                }
            }
            cursor = &cursor[len..];
            if let Some(rest) = cursor.strip_prefix("\r\n") {
                cursor = rest;
            } else if let Some(rest) = cursor.strip_prefix(['\r', '\n']) {
                cursor = rest;
            }
        }
        self.segments = segments;
        out.push_str("Q\n");
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_pdf_font_block(
        out: &mut String,
        resources: &mut Dict,
        text: &str,
        area: Rect,
        inset: f64,
        horizontal: f64,
        w: f64,
        base_size: f64,
        da: &DefaultAppearance,
        quadding: i64,
        multiline: bool,
        font_val: &Value,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let font_key = if da.font_name.is_empty() {
            b"F".as_slice()
        } else {
            &da.font_name
        };
        let mut fonts = resources
            .get(b"Font")
            .and_then(Value::as_dict)
            .cloned()
            .unwrap_or_default();
        fonts.insert(font_key, font_val.clone());
        resources.insert(b"Font", Value::dict(fonts));

        let mut size = base_size;
        let lines = if multiline {
            wrap_ascii_lines(text, w, size)
        } else {
            let line = text.replace(['\r', '\n'], " ");
            let adv = ascii_width(&line);
            if da.font_size == 0.0 && adv * size > w && adv > 0.0 {
                size = w / adv;
            }
            vec![line]
        };

        out.push_str("q ");
        da.color.write_fill(out);
        let _ = writeln!(
            out,
            " {} {} {} {} re W n",
            real(area.x0),
            real(area.y0),
            real(area.width()),
            real(area.height())
        );
        let name = pdf_name_text(font_key);
        let mut y = if multiline {
            area.y1 - inset - size * 0.83
        } else {
            f64::midpoint(area.y0, area.y1) - size * 0.34
        };
        for line in &lines {
            check_cancelled(control)?;
            if multiline && y + size <= area.y0 {
                break;
            }
            if !line.is_empty() {
                let line_w = ascii_width(line) * size;
                let x = align_x(area.x0 + horizontal, w, line_w, quadding);
                let escaped = pdf_literal_escape(line);
                let _ = writeln!(
                    out,
                    "BT /{name} {} Tf 1 0 0 1 {} {} Tm ({escaped}) Tj ET",
                    real(size),
                    real(x),
                    real(y)
                );
            }
            y -= 1.2 * size;
        }
        out.push_str("Q\n");
        Ok(())
    }

    /// Paint evenly spaced comb cells across the full widget rectangle.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_comb(
        &mut self,
        out: &mut String,
        text: &str,
        area: Rect,
        layout: TextLayout,
        max_len: usize,
        da: &DefaultAppearance,
        quadding: i64,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if text.is_empty() || max_len == 0 || area.width() <= 0.0 || area.height() <= 0.0 {
            return Ok(());
        }
        let inset = (layout.border_width * if layout.bevel { 2.0 } else { 1.0 } + 1.0).max(2.0);
        let w = area.width() - 2.0 * inset;
        let h = area.height() - 2.0 * inset;
        if w <= 0.0 || h <= 0.0 {
            return Ok(());
        }
        let Some(face_slot) = self.select_face(text) else {
            return Ok(());
        };
        let Some(fref) = face_slot.font_ref() else {
            return Ok(());
        };

        let single_buf = text.replace(['\r', '\n'], " ");
        let chars: Vec<(usize, char)> = single_buf.char_indices().take(max_len).collect();
        let used = chars.len();
        let first = match quadding {
            1 => (max_len - used) / 2,
            2 => max_len - used,
            _ => 0,
        };
        let step = area.width() / max_len as f64;
        let mut size = if da.font_size > 0.0 {
            da.font_size
        } else {
            14.0f64.min(h * 0.8)
        };
        if da.font_size == 0.0 {
            size = size.min(step * 0.9);
        }
        let y = f64::midpoint(area.y0, area.y1) - size * 0.34;

        out.push_str("q ");
        da.color.write_fill(out);
        let _ = writeln!(
            out,
            " {} {} {} {} re W n",
            real(area.x0),
            real(area.y0),
            real(area.width()),
            real(area.height())
        );

        let mut segments = self.segments;
        for (i, &(byte_start, ch)) in chars.iter().enumerate() {
            if i % 64 == 0 {
                check_cancelled(control)?;
            }
            let slice = &single_buf[byte_start..byte_start + ch.len_utf8()];
            let glyphs = shape_run(&fref, slice);
            let adv: f64 = glyphs
                .iter()
                .filter(|g| !g.hidden)
                .map(|g| g.advance_x)
                .sum();
            let x = area.x0 + ((first + i) as f64 + 0.5) * step - adv * size * 0.5;
            paint_shaped_run(&mut segments, out, &fref, &glyphs, x, y, size, control)?;
        }
        self.segments = segments;
        out.push_str("Q\n");
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_shaped_run(
    segments: &mut usize,
    out: &mut String,
    fref: &FontRef<'_>,
    glyphs: &[ShapedGlyph],
    mut x: f64,
    y: f64,
    size: f64,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let outlines = fref.outline_glyphs();
    // Decompose TrueType in its own design units. In particular the
    // implied endpoint between consecutive off-curve points is integral
    // before conversion to the 1000-unit annotation coordinate system.
    let (outline_size, design_scale) = if outlines.format() == Some(OutlineGlyphFormat::Glyf) {
        let units = fref
            .metrics(Size::unscaled(), LocationRef::default())
            .units_per_em;
        if units == 0 {
            return Err(Error::format("Invalid annotation font units"));
        }
        (Size::unscaled(), Some(1000. / f64::from(units)))
    } else {
        (Size::new(1000.), None)
    };
    let scale = size / 1000.0;
    for (i, g) in glyphs.iter().enumerate() {
        if i % 64 == 0 {
            check_cancelled(control)?;
        }
        if g.hidden {
            continue;
        }
        if let Some(outline) = outlines.get(g.glyph_id) {
            let mut pen = PdfPen::new(design_scale);
            if outline
                .draw(
                    DrawSettings::unhinted(outline_size, LocationRef::default()),
                    &mut pen,
                )
                .is_ok()
                && pen.count > 0
            {
                *segments = segments.saturating_add(pen.count);
                if *segments > MAX_OUTLINE_SEGMENTS {
                    return Err(Error::limit("PDF appearance outline budget exceeded"));
                }
                let gx = x + g.offset_x * size;
                let gy = y + g.offset_y * size;
                let _ = writeln!(
                    out,
                    "q {} 0 0 {} {} {} cm\n{}f\nQ",
                    real(scale),
                    real(scale),
                    real(gx),
                    real(gy),
                    pen.ops
                );
            }
        }
        x += g.advance_x * size;
    }
    Ok(())
}

fn align_x(left: f64, w: f64, line_w: f64, quadding: i64) -> f64 {
    match quadding {
        1 => left + (w - line_w).max(0.0) * 0.5,
        2 => left + (w - line_w).max(0.0),
        _ => left,
    }
}

fn ascii_char_width(ch: char) -> f64 {
    let code = ch as u32;
    if (32..=126).contains(&code) {
        f64::from(HELVETICA_WIDTHS[(code - 32) as usize]) / 1000.0
    } else {
        0.6
    }
}

fn ascii_width(text: &str) -> f64 {
    text.chars().map(ascii_char_width).sum()
}

fn wrap_ascii_lines(text: &str, max_width: f64, size: f64) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cursor = text;
    while !cursor.is_empty() {
        let len = cursor.find(['\r', '\n']).unwrap_or(cursor.len());
        let para = &cursor[..len];
        if para.is_empty() {
            lines.push(String::new());
        } else {
            let bytes = para.as_bytes();
            let mut first = 0;
            while first < bytes.len() {
                let mut end = first;
                let mut space = first;
                let mut adv = 0.0;
                while end < bytes.len() {
                    let a = ascii_char_width(char::from(bytes[end]));
                    if end > first && (adv + a) * size > max_width {
                        if space > first {
                            end = space;
                        }
                        break;
                    }
                    adv += a;
                    end += 1;
                    if bytes[end - 1] == b' ' {
                        space = end;
                    }
                }
                lines.push(para[first..end].to_owned());
                first = end;
            }
        }
        cursor = &cursor[len..];
        if let Some(rest) = cursor.strip_prefix("\r\n") {
            cursor = rest;
        } else if let Some(rest) = cursor.strip_prefix(['\r', '\n']) {
            cursor = rest;
        }
    }
    lines
}

fn pdf_literal_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'(' | b')' | b'\\' => {
                out.push('\\');
                out.push(char::from(byte));
            }
            b => out.push(char::from(b)),
        }
    }
    out
}

fn pdf_name_text(name: &[u8]) -> String {
    let mut out = String::with_capacity(name.len());
    for &b in name {
        if (0x21..=0x7e).contains(&b)
            && !matches!(
                b,
                b'#' | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
            )
        {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "#{b:02X}");
        }
    }
    out
}

struct PdfPen {
    ops: String,
    current: [f64; 2],
    design_scale: Option<f64>,
    count: usize,
}

impl PdfPen {
    fn new(design_scale: Option<f64>) -> Self {
        Self {
            ops: String::new(),
            current: [0.0, 0.0],
            design_scale,
            count: 0,
        }
    }

    fn point(&self, x: f32, y: f32) -> [f64; 2] {
        [x, y].map(|v| match self.design_scale {
            Some(scale) => f64::from(v.trunc()) * scale,
            None => f64::from(v),
        })
    }
}

impl OutlinePen for PdfPen {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.point(x, y);
        let _ = writeln!(self.ops, "{} {} m", real(p[0]), real(p[1]));
        self.current = p;
        self.count += 1;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.point(x, y);
        let _ = writeln!(self.ops, "{} {} l", real(p[0]), real(p[1]));
        self.current = p;
        self.count += 1;
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let c = self.point(cx, cy);
        let end = self.point(x, y);
        let c1 = [
            self.current[0] + (c[0] - self.current[0]) * (2.0 / 3.0),
            self.current[1] + (c[1] - self.current[1]) * (2.0 / 3.0),
        ];
        let c2 = [
            end[0] + (c[0] - end[0]) * (2.0 / 3.0),
            end[1] + (c[1] - end[1]) * (2.0 / 3.0),
        ];
        let _ = writeln!(
            self.ops,
            "{} {} {} {} {} {} c",
            real(c1[0]),
            real(c1[1]),
            real(c2[0]),
            real(c2[1]),
            real(end[0]),
            real(end[1])
        );
        self.current = end;
        self.count += 1;
    }

    fn curve_to(&mut self, cx1: f32, cy1: f32, cx2: f32, cy2: f32, x: f32, y: f32) {
        let c1 = self.point(cx1, cy1);
        let c2 = self.point(cx2, cy2);
        let end = self.point(x, y);
        let _ = writeln!(
            self.ops,
            "{} {} {} {} {} {} c",
            real(c1[0]),
            real(c1[1]),
            real(c2[0]),
            real(c2[1]),
            real(end[0]),
            real(end[1])
        );
        self.current = end;
        self.count += 1;
    }

    fn close(&mut self) {
        self.ops.push_str("h\n");
        self.count += 1;
    }
}
