// SPDX-License-Identifier: MIT

//! Text, default-appearance (`/DA`), inherited `/DR` font selection and
//! outline rendering for synthesized annotation and widget appearances.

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
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider as _;
use skrifa::{FontRef, GlyphId, MetadataProvider};

use crate::edit::{
    EditDocument as Doc, PdfDict as Dict, PdfValue as Value, format_pdf_real as real,
};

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

#[derive(Clone)]
pub(super) struct DefaultAppearance {
    pub(super) font_name: Vec<u8>,
    pub(super) font_size: f64,
    pub(super) color: Color,
}

impl Default for DefaultAppearance {
    fn default() -> Self {
        Self {
            font_name: b"Helv".to_vec(),
            font_size: 0.0,
            color: Color::Gray(0.0),
        }
    }
}

/// Parse `/DA` default appearance content instructions (font, size, fill color).
pub(super) fn parse_da(bytes: &[u8]) -> DefaultAppearance {
    let mut out = DefaultAppearance::default();
    let mut iter = UntypedIter::new(bytes);
    while let Some(op) = iter.next() {
        let mut args = op.operands();
        match &**op.operator {
            b"Tf" => {
                if let (Some(Object::Name(name)), Some(Object::Number(sz))) =
                    (args.next(), args.next())
                {
                    out.font_name = name.as_ref().to_vec();
                    let sz = sz.as_f64();
                    if sz.is_finite() && sz >= 0.0 {
                        out.font_size = sz.min(1000.0);
                    }
                }
            }
            b"g" => {
                if let Some(Object::Number(g)) = args.next() {
                    let v = g.as_f64();
                    if v.is_finite() {
                        out.color = Color::Gray(v.clamp(0.0, 1.0));
                    }
                }
            }
            b"rg" => {
                if let (Some(Object::Number(r)), Some(Object::Number(g)), Some(Object::Number(b))) =
                    (args.next(), args.next(), args.next())
                {
                    let vals = [r.as_f64(), g.as_f64(), b.as_f64()];
                    if vals.iter().all(|v| v.is_finite()) {
                        out.color = Color::Rgb(vals.map(|v| v.clamp(0.0, 1.0)));
                    }
                }
            }
            b"k" => {
                if let (
                    Some(Object::Number(c)),
                    Some(Object::Number(m)),
                    Some(Object::Number(y)),
                    Some(Object::Number(k)),
                ) = (args.next(), args.next(), args.next(), args.next())
                {
                    let vals = [c.as_f64(), m.as_f64(), y.as_f64(), k.as_f64()];
                    if vals.iter().all(|v| v.is_finite()) {
                        out.color = Color::Cmyk(vals.map(|v| v.clamp(0.0, 1.0)));
                    }
                }
            }
            _ => {}
        }
    }
    out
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
}

pub(super) struct TextPainter {
    faces: Vec<OutlineFace>,
    allow_fallback: bool,
    segments: usize,
}

#[cfg(not(target_arch = "wasm32"))]
fn native_fallback_bytes() -> &'static [u8] {
    static BYTES: OnceLock<&'static [u8]> = OnceLock::new();
    BYTES.get_or_init(|| EMBEDDED_FONT)
}

impl TextPainter {
    pub(super) fn new(settings: &InterpreterSettings, allow_fallback: bool) -> Self {
        let mut faces = Vec::new();
        if allow_fallback {
            if let Some((data, index)) =
                (settings.font_resolver)(&FontQuery::Standard(StandardFont::Helvetica))
                && FontRef::from_index(data.as_ref().as_ref(), index).is_ok()
            {
                faces.push(OutlineFace {
                    data: FontSource::Host(data),
                    index,
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                faces.push(OutlineFace {
                    data: FontSource::Static(native_fallback_bytes()),
                    index: 0,
                });
            }
        }
        Self {
            faces,
            allow_fallback,
            segments: 0,
        }
    }

    fn resolve_glyph(&self, ch: char) -> Option<(usize, GlyphId, f64)> {
        for (idx, face) in self.faces.iter().enumerate() {
            let Some(fref) = face.font_ref() else {
                continue;
            };
            let gid = fref.charmap().map(ch)?;
            if gid.to_u32() == 0 {
                continue;
            }
            let upem = f64::from(fref.head().ok()?.units_per_em());
            if upem <= 0.0 {
                continue;
            }
            let metrics = fref.glyph_metrics(Size::unscaled(), LocationRef::default());
            let adv = f64::from(metrics.advance_width(gid).unwrap_or(0.0)) * 1000.0 / upem;
            return Some((idx, gid, adv));
        }
        None
    }

    fn char_advance(&self, ch: char) -> f64 {
        if let Some((_, _, adv)) = self.resolve_glyph(ch) {
            return adv;
        }
        let code = ch as u32;
        if (32..=126).contains(&code) {
            f64::from(HELVETICA_WIDTHS[(code - 32) as usize])
        } else {
            600.0
        }
    }

    fn text_width(&self, text: &str) -> f64 {
        text.chars().map(|ch| self.char_advance(ch)).sum()
    }

    /// Paint a single line or wrapped multiline text block inside `box_rect`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_block(
        &mut self,
        out: &mut String,
        resources: &mut Dict,
        text: &str,
        box_rect: Rect,
        da: &DefaultAppearance,
        quadding: i64,
        multiline: bool,
        inherited_font: Option<&(Value, bool)>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if text.is_empty() || box_rect.width() <= 0.0 || box_rect.height() <= 0.0 {
            return Ok(());
        }
        let use_pdf_font = inherited_font
            .filter(|(_, embedded)| *embedded || self.allow_fallback)
            .filter(|_| {
                text.bytes()
                    .all(|b| b == b'\n' || b == b'\r' || (32..=126).contains(&b))
            });

        if use_pdf_font.is_none() && self.faces.is_empty() {
            return Ok(());
        }

        let padding = 2.0f64.min(box_rect.width() * 0.1);
        let inner_w = (box_rect.width() - 2.0 * padding).max(1.0);
        let inner_h = (box_rect.height() - 2.0).max(1.0);

        let size = if da.font_size > 0.0 {
            da.font_size.min(inner_h.max(4.0))
        } else if multiline {
            12.0f64.min(inner_h * 0.65).max(4.0)
        } else {
            let max_w = self.text_width(text).max(1.0);
            let fit_w = inner_w * 1000.0 / max_w;
            let fit_h = inner_h * 0.72;
            12.0f64.min(fit_h).min(fit_w).max(4.0)
        };

        let lines = if multiline {
            self.wrap_lines(text, inner_w, size)
        } else {
            vec![text.replace(['\r', '\n'], " ")]
        };

        let leading = size * 1.2;
        if let Some((font_val, _)) = use_pdf_font {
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

            out.push_str("q ");
            da.color.write_fill(out);
            let _ = writeln!(
                out,
                " {} {} {} {} re W n",
                real(box_rect.x0),
                real(box_rect.y0),
                real(box_rect.width()),
                real(box_rect.height())
            );
            for (i, line) in lines.iter().enumerate() {
                check_cancelled(control)?;
                let line_w = self.text_width(line) * size / 1000.0;
                let x = align_x(box_rect, padding, line_w, quadding);
                let y = line_y(box_rect, size, leading, i, multiline);
                if y + size < box_rect.y0 {
                    break;
                }
                let escaped = pdf_literal_escape(line);
                let name = pdf_name_text(font_key);
                let _ = writeln!(
                    out,
                    "BT /{name} {} Tf 1 0 0 1 {} {} Tm ({escaped}) Tj ET",
                    real(size),
                    real(x),
                    real(y)
                );
            }
            out.push_str("Q\n");
            return Ok(());
        }

        out.push_str("q ");
        da.color.write_fill(out);
        let _ = writeln!(
            out,
            " {} {} {} {} re W n",
            real(box_rect.x0),
            real(box_rect.y0),
            real(box_rect.width()),
            real(box_rect.height())
        );
        for (i, line) in lines.iter().enumerate() {
            check_cancelled(control)?;
            let line_w = self.text_width(line) * size / 1000.0;
            let x = align_x(box_rect, padding, line_w, quadding);
            let y = line_y(box_rect, size, leading, i, multiline);
            if y + size < box_rect.y0 {
                break;
            }
            self.paint_outline_run(out, line, x, y, size, control)?;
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
        rect: Rect,
        max_len: usize,
        da: &DefaultAppearance,
        quadding: i64,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        if text.is_empty() || max_len == 0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
            return Ok(());
        }
        if self.faces.is_empty() {
            return Ok(());
        }
        let chars: Vec<char> = text.chars().take(max_len).collect();
        let cell_w = rect.width() / max_len as f64;
        let size = if da.font_size > 0.0 {
            da.font_size
                .min(rect.height() * 0.78)
                .min(cell_w * 0.9)
                .max(4.0)
        } else {
            12.0f64
                .min(rect.height() * 0.72)
                .min(cell_w * 0.75)
                .max(4.0)
        };
        let start_cell = match quadding {
            1 => max_len.saturating_sub(chars.len()) / 2,
            2 => max_len.saturating_sub(chars.len()),
            _ => 0,
        };
        let baseline = rect.y0 + ((rect.height() - size) * 0.5 + size * 0.2).max(1.0);

        out.push_str("q ");
        da.color.write_fill(out);
        let _ = writeln!(
            out,
            " {} {} {} {} re W n",
            real(rect.x0),
            real(rect.y0),
            real(rect.width()),
            real(rect.height())
        );
        for (i, &ch) in chars.iter().enumerate() {
            if i % 64 == 0 {
                check_cancelled(control)?;
            }
            let cell = start_cell + i;
            if cell >= max_len {
                break;
            }
            let adv = self.char_advance(ch) * size / 1000.0;
            let x = rect.x0 + (cell as f64 + 0.5) * cell_w - adv * 0.5;
            self.paint_outline_char(out, ch, x, baseline, size)?;
        }
        out.push_str("Q\n");
        Ok(())
    }

    fn wrap_lines(&self, text: &str, max_width: f64, size: f64) -> Vec<String> {
        let mut lines = Vec::new();
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        for paragraph in normalized.split('\n') {
            if paragraph.is_empty() {
                lines.push(String::new());
                continue;
            }
            let mut current = String::new();
            let mut current_w = 0.0;
            for word in paragraph.split(' ') {
                let word_w = self.text_width(word) * size / 1000.0;
                let space_w = self.char_advance(' ') * size / 1000.0;
                if current.is_empty() {
                    current.push_str(word);
                    current_w = word_w;
                } else if current_w + space_w + word_w <= max_width {
                    current.push(' ');
                    current.push_str(word);
                    current_w += space_w + word_w;
                } else {
                    lines.push(std::mem::take(&mut current));
                    current.push_str(word);
                    current_w = word_w;
                }
            }
            lines.push(current);
        }
        lines
    }

    fn paint_outline_run(
        &mut self,
        out: &mut String,
        text: &str,
        mut x: f64,
        y: f64,
        size: f64,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        for (i, ch) in text.chars().enumerate() {
            if i % 64 == 0 {
                check_cancelled(control)?;
            }
            let adv = self.paint_outline_char(out, ch, x, y, size)?;
            x += adv;
        }
        Ok(())
    }

    fn paint_outline_char(
        &mut self,
        out: &mut String,
        ch: char,
        x: f64,
        y: f64,
        size: f64,
    ) -> Result<f64> {
        let Some((face_idx, gid, adv_units)) = self.resolve_glyph(ch) else {
            return Ok(self.char_advance(ch) * size / 1000.0);
        };
        let adv = adv_units * size / 1000.0;
        if ch.is_whitespace() {
            return Ok(adv);
        }
        let Some(fref) = self.faces[face_idx].font_ref() else {
            return Ok(adv);
        };
        let Some(outline) = fref.outline_glyphs().get(gid) else {
            return Ok(adv);
        };
        let mut pen = PdfPen::new();
        if outline
            .draw(
                DrawSettings::unhinted(Size::new(1000.0), LocationRef::default()),
                &mut pen,
            )
            .is_err()
        {
            return Ok(adv);
        }
        if pen.count == 0 {
            return Ok(adv);
        }
        self.segments = self.segments.saturating_add(pen.count);
        if self.segments > MAX_OUTLINE_SEGMENTS {
            return Err(Error::limit("PDF appearance outline budget exceeded"));
        }
        let scale = size / 1000.0;
        let _ = writeln!(
            out,
            "q {} 0 0 {} {} {} cm\n{}f\nQ",
            real(scale),
            real(scale),
            real(x),
            real(y),
            pen.ops
        );
        Ok(adv)
    }
}

fn align_x(rect: Rect, padding: f64, line_w: f64, quadding: i64) -> f64 {
    match quadding {
        1 => rect.x0 + (rect.width() - line_w) * 0.5,
        2 => rect.x1 - padding - line_w,
        _ => rect.x0 + padding,
    }
}

fn line_y(rect: Rect, size: f64, leading: f64, index: usize, multiline: bool) -> f64 {
    if multiline {
        rect.y1 - 2.0 - size * 0.85 - (index as f64) * leading
    } else {
        rect.y0 + ((rect.height() - size) * 0.5 + size * 0.2).max(1.0)
    }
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
    count: usize,
}

impl PdfPen {
    fn new() -> Self {
        Self {
            ops: String::new(),
            current: [0.0, 0.0],
            count: 0,
        }
    }
}

impl OutlinePen for PdfPen {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = [f64::from(x), f64::from(y)];
        let _ = writeln!(self.ops, "{} {} m", real(p[0]), real(p[1]));
        self.current = p;
        self.count += 1;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = [f64::from(x), f64::from(y)];
        let _ = writeln!(self.ops, "{} {} l", real(p[0]), real(p[1]));
        self.current = p;
        self.count += 1;
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let c = [f64::from(cx), f64::from(cy)];
        let end = [f64::from(x), f64::from(y)];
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
        let end = [f64::from(x), f64::from(y)];
        let _ = writeln!(
            self.ops,
            "{} {} {} {} {} {} c",
            real(f64::from(cx1)),
            real(f64::from(cy1)),
            real(f64::from(cx2)),
            real(f64::from(cy2)),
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
