// SPDX-License-Identifier: MIT

//! Synthesize normal appearance streams (`/AP /N`) for annotations and AcroForm
//! widgets that omit an appearance stream or require regeneration.

use std::collections::HashSet;
use std::fmt::Write as _;

use exreader_core::error::{Control, Error, Result, Status, check_cancelled};
use hayro_interpret::kurbo::Rect;

use crate::annotations_edit::{quad_hull, write_line_appearance};
use crate::edit::{
    EditDocument as Doc, PdfDict as Dict, PdfKind as Kind, PdfValue as Value,
    format_pdf_real as real,
};
use crate::encoding::decode_pdf_text_string;

use super::text::{
    DefaultAppearance, TextLayout, TextPainter, lookup_inherited_font, parse_da,
    parse_da_with_default,
};
use super::{Content, array, dictionary, malformed, number, numbers};

const KAPPA: f64 = 0.552_284_749_830_793_6;
const MAX_INK_COORDS: usize = 131_072;
const MAX_QUADS: usize = 32_768;
const MAX_WIDGET_CHARS: usize = 16_384;

#[derive(Clone, Copy)]
pub(super) enum Color {
    Gray(f64),
    Rgb([f64; 3]),
    Cmyk([f64; 4]),
}

impl Color {
    pub(super) fn write_fill(self, out: &mut String) {
        match self {
            Self::Gray(g) => {
                let _ = write!(out, "{} g", real(g));
            }
            Self::Rgb([r, g, b]) => {
                let _ = write!(out, "{} {} {} rg", real(r), real(g), real(b));
            }
            Self::Cmyk([c, m, y, k]) => {
                let _ = write!(out, "{} {} {} {} k", real(c), real(m), real(y), real(k));
            }
        }
    }

    pub(super) fn write_stroke(self, out: &mut String) {
        match self {
            Self::Gray(g) => {
                let _ = write!(out, "{} G", real(g));
            }
            Self::Rgb([r, g, b]) => {
                let _ = write!(out, "{} {} {} RG", real(r), real(g), real(b));
            }
            Self::Cmyk([c, m, y, k]) => {
                let _ = write!(out, "{} {} {} {} K", real(c), real(m), real(y), real(k));
            }
        }
    }
}

#[derive(Clone, Copy)]
enum ColorEntry {
    Absent,
    Transparent,
    Color(Color),
}

impl ColorEntry {
    fn color(self) -> Option<Color> {
        match self {
            Self::Color(c) => Some(c),
            Self::Absent | Self::Transparent => None,
        }
    }
}

fn parse_color(doc: &mut Doc<'_>, dict: &Dict, key: &[u8]) -> Result<ColorEntry> {
    let Some(val) = doc.dict_get(dict, key)? else {
        return Ok(ColorEntry::Absent);
    };
    let nums = numbers(doc, &val)?;
    match nums.as_slice() {
        [] => Ok(ColorEntry::Transparent),
        [g] => Ok(ColorEntry::Color(Color::Gray(g.clamp(0.0, 1.0)))),
        [r, g, b] => Ok(ColorEntry::Color(Color::Rgb([
            r.clamp(0.0, 1.0),
            g.clamp(0.0, 1.0),
            b.clamp(0.0, 1.0),
        ]))),
        [c, m, y, k] => Ok(ColorEntry::Color(Color::Cmyk([
            c.clamp(0.0, 1.0),
            m.clamp(0.0, 1.0),
            y.clamp(0.0, 1.0),
            k.clamp(0.0, 1.0),
        ]))),
        _ => Err(malformed()),
    }
}

#[derive(Clone)]
enum BorderKind {
    Solid,
    Dashed(Vec<f64>),
    Beveled,
    Inset,
    Underline,
}

#[derive(Clone)]
struct BorderStyle {
    width: f64,
    kind: BorderKind,
}

impl Default for BorderStyle {
    fn default() -> Self {
        Self {
            width: 1.0,
            kind: BorderKind::Solid,
        }
    }
}

fn validate_dashes(doc: &mut Doc<'_>, val: &Value) -> Result<Vec<f64>> {
    let dashes = numbers(doc, val)?;
    if dashes.is_empty() || dashes.len() > 256 {
        return Err(malformed());
    }
    let mut sum = 0.0;
    for &d in &dashes {
        if !d.is_finite() || d < 0.0 {
            return Err(malformed());
        }
        sum += d;
    }
    if sum <= 0.0 {
        return Err(malformed());
    }
    Ok(dashes)
}

fn parse_border(doc: &mut Doc<'_>, dict: &Dict) -> Result<(BorderStyle, bool)> {
    if let Some(bs_val) = doc.dict_get(dict, b"BS")? {
        let bs = bs_val.as_dict().ok_or_else(malformed)?;
        let width = match doc.dict_get(bs, b"W")? {
            Some(v) => {
                let w = number(&v)?;
                if w < 0.0 {
                    return Err(malformed());
                }
                w
            }
            None => 1.0,
        };
        let style_name = doc
            .dict_get(bs, b"S")?
            .and_then(|v| v.as_name().map(<[u8]>::to_vec));
        let kind = match style_name.as_deref() {
            Some(b"D") => {
                let dashes = match doc.dict_get(bs, b"D")? {
                    Some(v) => validate_dashes(doc, &v)?,
                    None => vec![3.0],
                };
                BorderKind::Dashed(dashes)
            }
            Some(b"B") => BorderKind::Beveled,
            Some(b"I") => BorderKind::Inset,
            Some(b"U") => BorderKind::Underline,
            _ => BorderKind::Solid,
        };
        return Ok((BorderStyle { width, kind }, true));
    }
    if let Some(border_val) = doc.dict_get(dict, b"Border")?
        && let Some(items) = border_val.as_array()
        && items.len() >= 3
    {
        let width_val = doc.resolve(&items[2])?;
        let width = width_val
            .as_number()
            .filter(|n| n.is_finite() && *n >= 0.0)
            .unwrap_or(1.0);
        let kind = if let Some(raw_dash) = items.get(3) {
            let resolved = doc.resolve(raw_dash)?;
            if resolved.as_array().is_some() {
                BorderKind::Dashed(validate_dashes(doc, &resolved)?)
            } else {
                BorderKind::Solid
            }
        } else {
            BorderKind::Solid
        };
        return Ok((BorderStyle { width, kind }, true));
    }
    Ok((BorderStyle::default(), false))
}

fn apply_stroke_style(out: &mut String, border: &BorderStyle) {
    let _ = write!(out, "{} w ", real(border.width));
    if let BorderKind::Dashed(dashes) = &border.kind {
        out.push('[');
        for (i, &d) in dashes.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(&real(d));
        }
        out.push_str("] 0 d ");
    }
}

fn attach_gstate(content: &mut Content, opacity: f64, multiply: bool) {
    if !multiply && (opacity - 1.0).abs() < 1e-6 {
        return;
    }
    let mut gs = Dict::new();
    gs.insert(b"Type", Value::name(b"ExtGState"));
    gs.insert(b"ca", Value::real(opacity));
    gs.insert(b"CA", Value::real(opacity));
    if multiply {
        gs.insert(b"BM", Value::name(b"Multiply"));
    }
    content.resources.insert(
        b"ExtGState",
        Value::dict(dictionary([(b"GS", Value::dict(gs))])),
    );
    content.data.push_str("/GS gs ");
}

fn parse_opacity(doc: &mut Doc<'_>, dict: &Dict) -> Result<f64> {
    match doc.dict_get(dict, b"CA")? {
        Some(v) => Ok(number(&v)?.clamp(0.0, 1.0)),
        None => Ok(1.0),
    }
}

/// Synthesize a form appearance stream for an annotation lacking `/AP /N`.
#[allow(clippy::too_many_arguments)]
pub(super) fn synthesize(
    doc: &mut Doc<'_>,
    annot_id: Option<u32>,
    dict: &Dict,
    kind: &[u8],
    area: Rect,
    form: &Dict,
    page: &Dict,
    painter: &mut TextPainter,
    control: Option<&Control<'_>>,
) -> Result<Option<Content>> {
    check_cancelled(control)?;
    match kind {
        b"Highlight" | b"Underline" | b"StrikeOut" | b"Squiggly" => {
            synth_markup(doc, dict, kind, area, control)
        }
        b"Square" | b"Circle" => synth_box_shape(doc, dict, kind == b"Circle", area),
        b"Polygon" | b"PolyLine" => synth_poly(doc, dict, kind == b"Polygon", area),
        b"Ink" => synth_ink(doc, dict, control),
        b"Line" => synth_line(doc, dict),
        b"FreeText" => synth_free_text(doc, dict, area, form, page, painter, control),
        b"Stamp" => synth_stamp(doc, dict, area, painter, control),
        b"Widget" => synth_widget(doc, annot_id, dict, area, form, page, painter, control),
        _ => Ok(None),
    }
}

fn synth_markup(
    doc: &mut Doc<'_>,
    dict: &Dict,
    kind: &[u8],
    area: Rect,
    control: Option<&Control<'_>>,
) -> Result<Option<Content>> {
    let quads: Vec<[f64; 8]> = if let Some(val) = doc.dict_get(dict, b"QuadPoints")? {
        let coords = numbers(doc, &val)?;
        if coords.is_empty() || coords.len() % 8 != 0 {
            return Err(malformed());
        }
        let count = coords.len() / 8;
        if count > MAX_QUADS {
            return Err(Error::limit("PDF markup annotation exceeds quad limit"));
        }
        coords.as_chunks::<8>().0.to_vec()
    } else {
        vec![[
            area.x0, area.y1, area.x1, area.y1, area.x0, area.y0, area.x1, area.y0,
        ]]
    };

    let color = match parse_color(doc, dict, b"C")? {
        ColorEntry::Color(c) => c,
        ColorEntry::Transparent => return Ok(None),
        ColorEntry::Absent => {
            if kind == b"Highlight" {
                Color::Rgb([1.0, 1.0, 0.0])
            } else {
                Color::Gray(0.0)
            }
        }
    };
    let opacity = parse_opacity(doc, dict)?;
    let mut content = Content::default();
    content.data.push_str("q ");
    attach_gstate(&mut content, opacity, kind == b"Highlight");
    color.write_fill(&mut content.data);
    content.data.push('\n');

    if kind == b"Highlight" {
        let mut any = false;
        for (i, quad) in quads.iter().enumerate() {
            if i % 256 == 0 {
                check_cancelled(control)?;
            }
            let Some(hull) = quad_hull(quad) else {
                continue;
            };
            any = true;
            for (corner, pt) in hull.iter().enumerate() {
                let op = if corner == 0 { "m" } else { "l" };
                let _ = write!(content.data, "{} {} {op} ", real(pt[0]), real(pt[1]));
            }
            content.data.push_str("h\n");
        }
        if !any {
            return Ok(None);
        }
        content.data.push_str("f\nQ\n");
        return Ok(Some(content));
    }

    let kind_str = std::str::from_utf8(kind).map_err(|_| malformed())?;
    let mut ops = Vec::new();
    write_line_appearance(&mut ops, kind_str, &quads, [0.0; 4], control).map_err(|err| {
        if err.status == Status::Argument {
            malformed()
        } else {
            err
        }
    })?;
    content
        .data
        .push_str(std::str::from_utf8(&ops).map_err(|_| malformed())?);
    content.data.push_str("Q\n");
    Ok(Some(content))
}

fn write_ellipse(out: &mut String, rect: Rect) {
    let cx = f64::midpoint(rect.x0, rect.x1);
    let cy = f64::midpoint(rect.y0, rect.y1);
    let rx = rect.width() * 0.5;
    let ry = rect.height() * 0.5;
    let ox = rx * KAPPA;
    let oy = ry * KAPPA;
    let _ = writeln!(out, "{} {} m", real(cx + rx), real(cy));
    let _ = writeln!(
        out,
        "{} {} {} {} {} {} c",
        real(cx + rx),
        real(cy + oy),
        real(cx + ox),
        real(cy + ry),
        real(cx),
        real(cy + ry)
    );
    let _ = writeln!(
        out,
        "{} {} {} {} {} {} c",
        real(cx - ox),
        real(cy + ry),
        real(cx - rx),
        real(cy + oy),
        real(cx - rx),
        real(cy)
    );
    let _ = writeln!(
        out,
        "{} {} {} {} {} {} c",
        real(cx - rx),
        real(cy - oy),
        real(cx - ox),
        real(cy - ry),
        real(cx),
        real(cy - ry)
    );
    let _ = writeln!(
        out,
        "{} {} {} {} {} {} c h",
        real(cx + ox),
        real(cy - ry),
        real(cx + rx),
        real(cy - oy),
        real(cx + rx),
        real(cy)
    );
}

fn write_bevel(out: &mut String, area: Rect, w: f64, inset: bool) {
    if w <= 0.0 || area.width() <= 4.0 * w || area.height() <= 4.0 * w {
        return;
    }
    let x0 = area.x0 + w;
    let y0 = area.y0 + w;
    let x1 = area.x1 - w;
    let y1 = area.y1 - w;
    let ix0 = x0 + w;
    let iy0 = y0 + w;
    let ix1 = x1 - w;
    let iy1 = y1 - w;

    let (top_left, bottom_right) = if inset { (0.5, 1.0) } else { (1.0, 0.5) };
    let _ = writeln!(
        out,
        "{} g {} {} m {} {} l {} {} l {} {} l {} {} l {} {} l h f",
        real(top_left),
        real(x0),
        real(y0),
        real(x0),
        real(y1),
        real(x1),
        real(y1),
        real(ix1),
        real(iy1),
        real(ix0),
        real(iy1),
        real(ix0),
        real(iy0)
    );
    let _ = writeln!(
        out,
        "{} g {} {} m {} {} l {} {} l {} {} l {} {} l {} {} l h f",
        real(bottom_right),
        real(x0),
        real(y0),
        real(ix0),
        real(iy0),
        real(ix1),
        real(iy0),
        real(ix1),
        real(iy1),
        real(x1),
        real(y1),
        real(x1),
        real(y0)
    );
}

fn draw_box(
    out: &mut String,
    area: Rect,
    fill: Option<Color>,
    stroke: Option<Color>,
    border: &BorderStyle,
) {
    let has_stroke = stroke.is_some() && border.width > 0.0;
    if matches!(border.kind, BorderKind::Underline) {
        if let Some(bg) = fill {
            bg.write_fill(out);
            let _ = writeln!(
                out,
                " {} {} {} {} re f",
                real(area.x0),
                real(area.y0),
                real(area.width()),
                real(area.height())
            );
        }
        if let Some(bc) = stroke
            && border.width > 0.0
        {
            bc.write_stroke(out);
            out.push(' ');
            apply_stroke_style(out, border);
            let y = area.y0 + (border.width * 0.5).min(area.height() * 0.5);
            let _ = writeln!(
                out,
                "{} {} m {} {} l S",
                real(area.x0),
                real(y),
                real(area.x1),
                real(y)
            );
        }
        return;
    }

    if fill.is_some() || has_stroke {
        let half = if has_stroke {
            (border.width * 0.5)
                .min(area.width() * 0.5)
                .min(area.height() * 0.5)
        } else {
            0.0
        };
        if let Some(bg) = fill {
            bg.write_fill(out);
            out.push(' ');
        }
        if has_stroke {
            if let Some(bc) = stroke {
                bc.write_stroke(out);
                out.push(' ');
            }
            apply_stroke_style(out, border);
        }
        let op = match (fill.is_some(), has_stroke) {
            (true, true) => "B",
            (true, false) => "f",
            (false, true) => "S",
            (false, false) => unreachable!(),
        };
        let _ = writeln!(
            out,
            "{} {} {} {} re {op}",
            real(area.x0 + half),
            real(area.y0 + half),
            real((area.width() - 2.0 * half).max(0.0)),
            real((area.height() - 2.0 * half).max(0.0))
        );
    }

    if has_stroke {
        match border.kind {
            BorderKind::Beveled => write_bevel(out, area, border.width, false),
            BorderKind::Inset => write_bevel(out, area, border.width, true),
            _ => {}
        }
    }
}

fn synth_box_shape(
    doc: &mut Doc<'_>,
    dict: &Dict,
    circle: bool,
    area: Rect,
) -> Result<Option<Content>> {
    let (border, _) = parse_border(doc, dict)?;
    let stroke = parse_color(doc, dict, b"C")?.color();
    let fill = parse_color(doc, dict, b"IC")?.color();
    let has_stroke = stroke.is_some() && border.width > 0.0;
    if !has_stroke && fill.is_none() {
        return Ok(None);
    }
    let opacity = parse_opacity(doc, dict)?;
    let mut content = Content::default();
    content.data.push_str("q ");
    attach_gstate(&mut content, opacity, false);

    if circle {
        let half = if has_stroke {
            (border.width * 0.5)
                .min(area.width() * 0.5)
                .min(area.height() * 0.5)
        } else {
            0.0
        };
        let inner = Rect::new(
            area.x0 + half,
            area.y0 + half,
            area.x1 - half,
            area.y1 - half,
        );
        if let Some(bg) = fill {
            bg.write_fill(&mut content.data);
            content.data.push(' ');
        }
        if has_stroke {
            if let Some(bc) = stroke {
                bc.write_stroke(&mut content.data);
                content.data.push(' ');
            }
            apply_stroke_style(&mut content.data, &border);
        }
        write_ellipse(&mut content.data, inner);
        let op = match (fill.is_some(), has_stroke) {
            (true, true) => "B\n",
            (true, false) => "f\n",
            (false, true) => "S\n",
            (false, false) => unreachable!(),
        };
        content.data.push_str(op);
    } else if matches!(border.kind, BorderKind::Beveled | BorderKind::Inset) {
        draw_box(&mut content.data, area, fill, stroke, &border);
    } else {
        let half = if has_stroke {
            (border.width * 0.5)
                .min(area.width() * 0.5)
                .min(area.height() * 0.5)
        } else {
            0.0
        };
        let inner = Rect::new(
            area.x0 + half,
            area.y0 + half,
            area.x1 - half,
            area.y1 - half,
        );
        if let Some(bg) = fill {
            bg.write_fill(&mut content.data);
            content.data.push(' ');
        }
        if has_stroke {
            if let Some(bc) = stroke {
                bc.write_stroke(&mut content.data);
                content.data.push(' ');
            }
            apply_stroke_style(&mut content.data, &border);
        }
        let op = match (fill.is_some(), has_stroke) {
            (true, true) => "B",
            (true, false) => "f",
            (false, true) => "S",
            (false, false) => unreachable!(),
        };
        let _ = writeln!(
            content.data,
            "{} {} {} {} re {op}",
            real(inner.x0),
            real(inner.y0),
            real(inner.width()),
            real(inner.height())
        );
    }

    content.data.push_str("Q\n");
    Ok(Some(content))
}

fn synth_poly(
    doc: &mut Doc<'_>,
    dict: &Dict,
    polygon: bool,
    _area: Rect,
) -> Result<Option<Content>> {
    let Some(verts_val) = doc.dict_get(dict, b"Vertices")? else {
        return Ok(None);
    };
    let coords = numbers(doc, &verts_val)?;
    let min_coords = if polygon { 6 } else { 4 };
    if coords.len() < min_coords || coords.len() % 2 != 0 {
        return Err(malformed());
    }
    let (border, _) = parse_border(doc, dict)?;
    let stroke = parse_color(doc, dict, b"C")?.color();
    let fill = if polygon {
        parse_color(doc, dict, b"IC")?.color()
    } else {
        None
    };
    let has_stroke = stroke.is_some() && border.width > 0.0;
    if !has_stroke && fill.is_none() {
        return Ok(None);
    }
    let opacity = parse_opacity(doc, dict)?;
    let mut content = Content::default();
    content.data.push_str("q ");
    attach_gstate(&mut content, opacity, false);
    if let Some(bg) = fill {
        bg.write_fill(&mut content.data);
        content.data.push(' ');
    }
    if has_stroke {
        if let Some(bc) = stroke {
            bc.write_stroke(&mut content.data);
            content.data.push(' ');
        }
        apply_stroke_style(&mut content.data, &border);
    }
    for (i, pt) in coords.as_chunks::<2>().0.iter().enumerate() {
        let op = if i == 0 { "m" } else { "l" };
        let _ = write!(content.data, "{} {} {op} ", real(pt[0]), real(pt[1]));
    }
    if polygon {
        let op = match (fill.is_some(), has_stroke) {
            (true, true) => "h B\n",
            (true, false) => "h f\n",
            (false, true) => "h S\n",
            (false, false) => unreachable!(),
        };
        content.data.push_str(op);
    } else {
        content.data.push_str("S\n");
        if has_stroke
            && let Some(le) = parse_line_endings(doc, dict)?
            && let Some(bc) = stroke
        {
            let pts = coords.as_chunks::<2>().0;
            let fill_le = parse_color(doc, dict, b"IC")?.color();
            draw_line_ending(
                &mut content.data,
                &le[0],
                pts[0],
                [pts[0][0] - pts[1][0], pts[0][1] - pts[1][1]],
                border.width,
                bc,
                fill_le,
            );
            let n = pts.len();
            draw_line_ending(
                &mut content.data,
                &le[1],
                pts[n - 1],
                [pts[n - 1][0] - pts[n - 2][0], pts[n - 1][1] - pts[n - 2][1]],
                border.width,
                bc,
                fill_le,
            );
        }
    }
    content.data.push_str("Q\n");
    Ok(Some(content))
}

fn synth_ink(
    doc: &mut Doc<'_>,
    dict: &Dict,
    control: Option<&Control<'_>>,
) -> Result<Option<Content>> {
    let Some(list_val) = doc.dict_get(dict, b"InkList")? else {
        return Ok(None);
    };
    let strokes_raw = list_val.as_array().ok_or_else(malformed)?.to_vec();
    let mut strokes = Vec::with_capacity(strokes_raw.len());
    let mut total_coords = 0usize;
    for raw in strokes_raw {
        check_cancelled(control)?;
        let resolved = doc.resolve(&raw)?;
        let coords = numbers(doc, &resolved)?;
        if coords.len() < 2 || coords.len() % 2 != 0 {
            return Err(malformed());
        }
        total_coords = total_coords.saturating_add(coords.len());
        if total_coords > MAX_INK_COORDS {
            return Err(Error::limit("PDF Ink annotation exceeds point limit"));
        }
        strokes.push(coords);
    }
    let (border, _) = parse_border(doc, dict)?;
    let stroke = match parse_color(doc, dict, b"C")? {
        ColorEntry::Color(c) => c,
        ColorEntry::Transparent => return Ok(None),
        ColorEntry::Absent => Color::Gray(0.0),
    };
    if border.width <= 0.0 || strokes.is_empty() {
        return Ok(None);
    }
    let opacity = parse_opacity(doc, dict)?;
    let mut content = Content::default();
    content.data.push_str("q 1 J 1 j ");
    attach_gstate(&mut content, opacity, false);
    stroke.write_stroke(&mut content.data);
    content.data.push(' ');
    stroke.write_fill(&mut content.data);
    content.data.push(' ');
    apply_stroke_style(&mut content.data, &border);
    content.data.push('\n');

    let radius = border.width * 0.5;
    for coords in strokes {
        check_cancelled(control)?;
        let pts = coords.as_chunks::<2>().0;
        let first = pts[0];
        let zero_len = pts
            .iter()
            .all(|p| (p[0] - first[0]).abs() < 1e-9 && (p[1] - first[1]).abs() < 1e-9);
        if zero_len {
            let dot = Rect::new(
                first[0] - radius,
                first[1] - radius,
                first[0] + radius,
                first[1] + radius,
            );
            write_ellipse(&mut content.data, dot);
            content.data.push_str("f\n");
        } else {
            for (i, pt) in pts.iter().enumerate() {
                let op = if i == 0 { "m" } else { "l" };
                let _ = write!(content.data, "{} {} {op} ", real(pt[0]), real(pt[1]));
            }
            content.data.push_str("S\n");
        }
    }
    content.data.push_str("Q\n");
    Ok(Some(content))
}

fn parse_line_endings(doc: &mut Doc<'_>, dict: &Dict) -> Result<Option<[Vec<u8>; 2]>> {
    let Some(val) = doc.dict_get(dict, b"LE")? else {
        return Ok(None);
    };
    let items = val.as_array().ok_or_else(malformed)?;
    if items.len() != 2 {
        return Err(malformed());
    }
    let a = doc
        .resolve(&items[0])?
        .as_name()
        .ok_or_else(malformed)?
        .to_vec();
    let b = doc
        .resolve(&items[1])?
        .as_name()
        .ok_or_else(malformed)?
        .to_vec();
    Ok(Some([a, b]))
}

fn draw_line_ending(
    out: &mut String,
    ending: &[u8],
    tip: [f64; 2],
    dir: [f64; 2],
    width: f64,
    stroke: Color,
    fill: Option<Color>,
) {
    if ending == b"None" {
        return;
    }
    let norm = dir[0].hypot(dir[1]);
    if norm < 1e-9 {
        return;
    }
    let ux = dir[0] / norm;
    let uy = dir[1] / norm;
    let px = -uy;
    let py = ux;
    let len = (width * 5.0).max(8.0);
    let half = len * 0.55;

    out.push_str("q [] 0 d ");
    stroke.write_stroke(out);
    out.push(' ');
    let _ = write!(out, "{} w ", real(width));
    if let Some(bg) = fill {
        bg.write_fill(out);
        out.push(' ');
    }

    match ending {
        b"OpenArrow" | b"ClosedArrow" | b"ROpenArrow" | b"RClosedArrow" => {
            let sign = if ending.starts_with(b"R") { 1.0 } else { -1.0 };
            let bx = tip[0] + sign * ux * len;
            let by = tip[1] + sign * uy * len;
            let p1 = [bx + px * half, by + py * half];
            let p2 = [bx - px * half, by - py * half];
            let closed = ending == b"ClosedArrow" || ending == b"RClosedArrow";
            let _ = write!(
                out,
                "{} {} m {} {} l {} {} l ",
                real(p1[0]),
                real(p1[1]),
                real(tip[0]),
                real(tip[1]),
                real(p2[0]),
                real(p2[1])
            );
            if closed {
                out.push_str(if fill.is_some() { "h B\n" } else { "h S\n" });
            } else {
                out.push_str("S\n");
            }
        }
        b"Circle" => {
            let r = half * 0.65;
            write_ellipse(
                out,
                Rect::new(tip[0] - r, tip[1] - r, tip[0] + r, tip[1] + r),
            );
            out.push_str(if fill.is_some() { "B\n" } else { "S\n" });
        }
        b"Square" => {
            let r = half * 0.65;
            let _ = writeln!(
                out,
                "{} {} {} {} re {}",
                real(tip[0] - r),
                real(tip[1] - r),
                real(2.0 * r),
                real(2.0 * r),
                if fill.is_some() { "B" } else { "S" }
            );
        }
        b"Diamond" => {
            let r = half * 0.75;
            let _ = writeln!(
                out,
                "{} {} m {} {} l {} {} l {} {} l h {}",
                real(tip[0] + ux * r),
                real(tip[1] + uy * r),
                real(tip[0] + px * r),
                real(tip[1] + py * r),
                real(tip[0] - ux * r),
                real(tip[1] - uy * r),
                real(tip[0] - px * r),
                real(tip[1] - py * r),
                if fill.is_some() { "B" } else { "S" }
            );
        }
        b"Butt" => {
            let _ = writeln!(
                out,
                "{} {} m {} {} l S",
                real(tip[0] + px * half),
                real(tip[1] + py * half),
                real(tip[0] - px * half),
                real(tip[1] - py * half)
            );
        }
        b"Slash" => {
            let sx = (ux + px) * 0.707 * half;
            let sy = (uy + py) * 0.707 * half;
            let _ = writeln!(
                out,
                "{} {} m {} {} l S",
                real(tip[0] - sx),
                real(tip[1] - sy),
                real(tip[0] + sx),
                real(tip[1] + sy)
            );
        }
        _ => {}
    }
    out.push_str("Q\n");
}

fn synth_line(doc: &mut Doc<'_>, dict: &Dict) -> Result<Option<Content>> {
    if !dict.contains(b"L") {
        return Ok(None);
    }
    let [x1, y1, x2, y2] = array::<4>(doc, dict, b"L")?;
    let (border, _) = parse_border(doc, dict)?;
    let stroke = match parse_color(doc, dict, b"C")? {
        ColorEntry::Color(c) => c,
        ColorEntry::Transparent => return Ok(None),
        ColorEntry::Absent => Color::Gray(0.0),
    };
    if border.width <= 0.0 {
        return Ok(None);
    }
    let fill = parse_color(doc, dict, b"IC")?.color();
    let endings = parse_line_endings(doc, dict)?;
    let opacity = parse_opacity(doc, dict)?;

    let mut content = Content::default();
    content.data.push_str("q ");
    attach_gstate(&mut content, opacity, false);
    stroke.write_stroke(&mut content.data);
    content.data.push(' ');
    apply_stroke_style(&mut content.data, &border);
    let _ = writeln!(
        content.data,
        "{} {} m {} {} l S",
        real(x1),
        real(y1),
        real(x2),
        real(y2)
    );
    if let Some([ref le0, ref le1]) = endings {
        draw_line_ending(
            &mut content.data,
            le0,
            [x1, y1],
            [x1 - x2, y1 - y2],
            border.width,
            stroke,
            fill,
        );
        draw_line_ending(
            &mut content.data,
            le1,
            [x2, y2],
            [x2 - x1, y2 - y1],
            border.width,
            stroke,
            fill,
        );
    }
    content.data.push_str("Q\n");
    Ok(Some(content))
}

fn synth_free_text(
    doc: &mut Doc<'_>,
    dict: &Dict,
    area: Rect,
    form: &Dict,
    page: &Dict,
    painter: &mut TextPainter,
    control: Option<&Control<'_>>,
) -> Result<Option<Content>> {
    let (mut border, border_set) = parse_border(doc, dict)?;
    if !border_set {
        border.width = 0.0;
    }
    let c_entry = parse_color(doc, dict, b"C")?;
    let ic_entry = parse_color(doc, dict, b"IC")?;
    let stroke = match c_entry {
        ColorEntry::Color(c) => Some(c),
        ColorEntry::Transparent => None,
        ColorEntry::Absent => Some(Color::Gray(0.0)),
    };
    let fill = match ic_entry {
        ColorEntry::Color(c) => Some(c),
        ColorEntry::Absent if border.width == 0.0 && matches!(c_entry, ColorEntry::Color(_)) => {
            stroke
        }
        ColorEntry::Transparent | ColorEntry::Absent => None,
    };
    let da = match doc.dict_get(dict, b"DA")? {
        Some(v) => {
            let bytes = v.as_string_bytes().ok_or_else(malformed)?;
            parse_da_with_default(bytes, 12.0)?
        }
        None => DefaultAppearance::with_size(12.0),
    };
    let quadding = doc
        .dict_get(dict, b"Q")?
        .and_then(|v| v.as_int())
        .unwrap_or(0);
    let text = doc
        .dict_get(dict, b"Contents")?
        .and_then(|v| v.as_string_bytes().map(decode_pdf_text_string))
        .transpose()?
        .unwrap_or_default();

    let opacity = parse_opacity(doc, dict)?;
    let mut content = Content::default();
    content.data.push_str("q ");
    attach_gstate(&mut content, opacity, false);
    draw_box(&mut content.data, area, fill, stroke, &border);

    let layout = TextLayout {
        border_width: border.width,
        bevel: matches!(border.kind, BorderKind::Beveled | BorderKind::Inset),
        is_stamp: false,
    };
    let chain = [dict.clone()];
    let inherited_font = lookup_inherited_font(doc, &da.font_name, &chain, form, page)?;
    painter.paint_block(
        &mut content.data,
        &mut content.resources,
        &text,
        area,
        layout,
        &da,
        quadding,
        true,
        inherited_font.as_ref(),
        control,
    )?;
    content.data.push_str("Q\n");
    Ok(Some(content))
}

fn synth_stamp(
    doc: &mut Doc<'_>,
    dict: &Dict,
    area: Rect,
    painter: &mut TextPainter,
    control: Option<&Control<'_>>,
) -> Result<Option<Content>> {
    let color = match parse_color(doc, dict, b"C")? {
        ColorEntry::Color(c) => c,
        ColorEntry::Transparent => return Ok(None),
        ColorEntry::Absent => Color::Rgb([180.0 / 255.0, 43.0 / 255.0, 50.0 / 255.0]),
    };
    let raw_name = doc
        .dict_get(dict, b"Name")?
        .and_then(|v| v.as_name().map(<[u8]>::to_vec))
        .unwrap_or_default();
    let label = if raw_name.is_empty() {
        "Draft".to_owned()
    } else {
        String::from_utf8_lossy(&raw_name).into_owned()
    };
    let opacity = parse_opacity(doc, dict)?;

    let (mut border, border_set) = parse_border(doc, dict)?;
    if !border_set {
        border.width = (area.height() * 0.065).min(3.0);
    }

    let mut content = Content::default();
    content.data.push_str("q ");
    attach_gstate(&mut content, opacity, false);
    content.data.push_str("1 j ");
    draw_box(&mut content.data, area, None, Some(color), &border);

    let layout = TextLayout {
        border_width: border.width,
        bevel: matches!(border.kind, BorderKind::Beveled | BorderKind::Inset),
        is_stamp: true,
    };
    let da = DefaultAppearance {
        font_name: b"Helv".to_vec(),
        font_size: 0.0,
        color,
    };
    painter.paint_block(
        &mut content.data,
        &mut content.resources,
        &label,
        area,
        layout,
        &da,
        1,
        false,
        None,
        control,
    )?;
    content.data.push_str("Q\n");
    Ok(Some(content))
}

/// Walk the `/Parent` chain of a Widget annotation, rejecting cycles with `EXR_FORMAT`.
pub(super) fn field_chain(
    doc: &mut Doc<'_>,
    annot_id: Option<u32>,
    dict: &Dict,
) -> Result<(Vec<Dict>, Option<usize>)> {
    let mut chain = vec![dict.clone()];
    let mut visited = HashSet::new();
    if let Some(id) = annot_id {
        visited.insert(id);
    }
    let mut kid_index = None;
    let mut current_parent = dict.get(b"Parent").cloned();
    for depth in 0..64 {
        let Some(raw_parent) = current_parent.take() else {
            return Ok((chain, kid_index));
        };
        if let Some((pid, _)) = Doc::reference_id(&raw_parent)
            && !visited.insert(pid)
        {
            return Err(malformed());
        }
        let resolved = doc.resolve(&raw_parent)?;
        if resolved.is_null() {
            return Ok((chain, kid_index));
        }
        let parent_dict = resolved.into_dict().ok_or_else(malformed)?;
        if depth == 0
            && let Some(aid) = annot_id
            && let Some(kids_val) = doc.dict_get(&parent_dict, b"Kids")?
            && let Some(kids) = kids_val.as_array()
        {
            kid_index = kids
                .iter()
                .position(|k| Doc::reference_id(k).map(|(id, _)| id) == Some(aid));
        }
        current_parent = parent_dict.get(b"Parent").cloned();
        chain.push(parent_dict);
    }
    if current_parent.is_some() {
        return Err(Error::limit(
            "PDF widget Parent hierarchy exceeds depth limit",
        ));
    }
    Ok((chain, kid_index))
}

pub(super) fn inherited_get(
    doc: &mut Doc<'_>,
    chain: &[Dict],
    key: &[u8],
) -> Result<Option<Value>> {
    for d in chain {
        if let Some(v) = doc.dict_get(d, key)? {
            return Ok(Some(v));
        }
    }
    Ok(None)
}

fn value_as_text(val: &Value) -> Result<Option<String>> {
    match &val.kind {
        Kind::String(bytes) => Ok(Some(decode_pdf_text_string(bytes)?)),
        Kind::Name(bytes) => Ok(Some(String::from_utf8_lossy(bytes).into_owned())),
        _ => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
fn synth_widget(
    doc: &mut Doc<'_>,
    annot_id: Option<u32>,
    dict: &Dict,
    area: Rect,
    form: &Dict,
    page: &Dict,
    painter: &mut TextPainter,
    control: Option<&Control<'_>>,
) -> Result<Option<Content>> {
    let (chain, kid_index) = field_chain(doc, annot_id, dict)?;
    let ft = inherited_get(doc, &chain, b"FT")?
        .and_then(|v| v.as_name().map(<[u8]>::to_vec))
        .unwrap_or_default();
    let ff = inherited_get(doc, &chain, b"Ff")?
        .and_then(|v| v.as_int())
        .unwrap_or(0) as u32;
    let q = inherited_get(doc, &chain, b"Q")?
        .and_then(|v| v.as_int())
        .or_else(|| form.get(b"Q").and_then(Value::as_int))
        .unwrap_or(0);
    let da = match inherited_get(doc, &chain, b"DA")? {
        Some(v) => {
            let bytes = v.as_string_bytes().ok_or_else(malformed)?;
            parse_da(bytes)?
        }
        None => match doc.dict_get(form, b"DA")? {
            Some(v) => {
                let bytes = v.as_string_bytes().ok_or_else(malformed)?;
                parse_da(bytes)?
            }
            None => DefaultAppearance::default(),
        },
    };
    let (border, border_set) = parse_border(doc, dict)?;
    let layout = TextLayout {
        border_width: border.width,
        bevel: matches!(border.kind, BorderKind::Beveled | BorderKind::Inset),
        is_stamp: false,
    };
    let mk = doc.dict_get(dict, b"MK")?.and_then(Value::into_dict);
    let has_mk = mk.is_some();

    let bg = if let Some(ref mk_d) = mk {
        match parse_color(doc, mk_d, b"BG")? {
            ColorEntry::Color(c) => Some(c),
            ColorEntry::Transparent => None,
            ColorEntry::Absent => parse_color(doc, dict, b"IC")?.color(),
        }
    } else {
        parse_color(doc, dict, b"IC")?.color()
    };

    let bc = if let Some(ref mk_d) = mk {
        match parse_color(doc, mk_d, b"BC")? {
            ColorEntry::Color(c) => Some(c),
            ColorEntry::Transparent => None,
            ColorEntry::Absent => {
                if border_set || dict.contains(b"C") {
                    match parse_color(doc, dict, b"C")? {
                        ColorEntry::Color(c) => Some(c),
                        ColorEntry::Transparent => None,
                        ColorEntry::Absent => Some(Color::Gray(0.0)),
                    }
                } else {
                    None
                }
            }
        }
    } else {
        match parse_color(doc, dict, b"C")? {
            ColorEntry::Color(c) => Some(c),
            ColorEntry::Transparent => None,
            ColorEntry::Absent => Some(Color::Gray(0.0)),
        }
    };

    let opacity = parse_opacity(doc, dict)?;
    let mut content = Content::default();
    content.data.push_str("q ");
    attach_gstate(&mut content, opacity, false);

    match ft.as_slice() {
        b"Btn" => {
            let is_push = ff & (1 << 16) != 0;
            let is_radio = ff & (1 << 15) != 0;
            if is_push {
                draw_box(&mut content.data, area, bg, bc, &border);
                if let Some(ref mk_d) = mk
                    && let Some(ca) = doc.dict_get(mk_d, b"CA")?
                    && let Some(caption) = value_as_text(&ca)?
                {
                    let inherited_font =
                        lookup_inherited_font(doc, &da.font_name, &chain, form, page)?;
                    painter.paint_block(
                        &mut content.data,
                        &mut content.resources,
                        &caption,
                        area,
                        layout,
                        &da,
                        1,
                        false,
                        inherited_font.as_ref(),
                        control,
                    )?;
                }
            } else if is_radio {
                let selected = radio_selected(doc, dict, &chain, kid_index)?;
                let cx = f64::midpoint(area.x0, area.x1);
                let cy = f64::midpoint(area.y0, area.y1);
                let r = area.width().min(area.height()) * 0.5;
                if let Some(fill_c) = bg {
                    fill_c.write_fill(&mut content.data);
                    content.data.push(' ');
                    write_ellipse(&mut content.data, Rect::new(cx - r, cy - r, cx + r, cy + r));
                    content.data.push_str("f\n");
                }
                if let Some(stroke_c) = bc
                    && border.width > 0.0
                {
                    let sr = (r - border.width * 0.5).max(0.5);
                    stroke_c.write_stroke(&mut content.data);
                    content.data.push(' ');
                    apply_stroke_style(&mut content.data, &border);
                    write_ellipse(
                        &mut content.data,
                        Rect::new(cx - sr, cy - sr, cx + sr, cy + sr),
                    );
                    content.data.push_str("S\n");
                }
                if selected {
                    let dot_r = (r * 0.45).max(1.5);
                    let dot_color = parse_color(doc, dict, b"C")?
                        .color()
                        .or(bc)
                        .unwrap_or(da.color);
                    dot_color.write_fill(&mut content.data);
                    content.data.push(' ');
                    write_ellipse(
                        &mut content.data,
                        Rect::new(cx - dot_r, cy - dot_r, cx + dot_r, cy + dot_r),
                    );
                    content.data.push_str("f\n");
                }
            } else {
                // Checkbox
                draw_box(&mut content.data, area, bg, bc, &border);
                let checked = checkbox_selected(doc, dict, &chain)?;
                if checked {
                    let mark_color = parse_color(doc, dict, b"C")?.color().unwrap_or(da.color);
                    let min_dim = area.width().min(area.height());
                    let sw = (min_dim * 0.14).clamp(1.2, 3.0);
                    let x0 = area.x0 + area.width() * 0.22;
                    let y0 = area.y0 + area.height() * 0.48;
                    let x1 = area.x0 + area.width() * 0.42;
                    let y1 = area.y0 + area.height() * 0.24;
                    let x2 = area.x0 + area.width() * 0.78;
                    let y2 = area.y0 + area.height() * 0.76;
                    mark_color.write_stroke(&mut content.data);
                    let _ = writeln!(
                        content.data,
                        " 1 J 1 j {} w {} {} m {} {} l {} {} l S",
                        real(sw),
                        real(x0),
                        real(y0),
                        real(x1),
                        real(y1),
                        real(x2),
                        real(y2)
                    );
                }
            }
        }
        b"Tx" => {
            draw_box(&mut content.data, area, bg, bc, &border);
            let max_len = inherited_get(doc, &chain, b"MaxLen")?
                .and_then(|v| v.as_int())
                .unwrap_or(0);
            if max_len < 0 {
                return Err(malformed());
            }
            let max_len = max_len as usize;
            let raw_text = inherited_get(doc, &chain, b"V")?
                .and_then(|v| value_as_text(&v).transpose())
                .transpose()?
                .unwrap_or_default();
            let char_count = raw_text.chars().count();
            if char_count > MAX_WIDGET_CHARS || max_len > MAX_WIDGET_CHARS {
                return Err(Error::limit("PDF text widget exceeds character limit"));
            }
            if !raw_text.is_empty() {
                let display = if ff & (1 << 13) != 0 {
                    "*".repeat(char_count)
                } else {
                    raw_text
                };
                let is_multiline = ff & (1 << 12) != 0;
                // ISO 32000-1 Table 228: Comb applies only when Multiline,
                // Password, and FileSelect are all clear and MaxLen is positive.
                let is_comb =
                    ff & (1 << 24) != 0 && ff & (4096 | 8192 | (1 << 20)) == 0 && max_len > 0;
                if is_comb {
                    painter.paint_comb(
                        &mut content.data,
                        &display,
                        area,
                        layout,
                        max_len,
                        &da,
                        q,
                        control,
                    )?;
                } else {
                    let inherited_font =
                        lookup_inherited_font(doc, &da.font_name, &chain, form, page)?;
                    painter.paint_block(
                        &mut content.data,
                        &mut content.resources,
                        &display,
                        area,
                        layout,
                        &da,
                        q,
                        is_multiline,
                        inherited_font.as_ref(),
                        control,
                    )?;
                }
            }
        }
        b"Ch" => {
            draw_box(&mut content.data, area, bg, bc, &border);
            let options = parse_choice_options(doc, &chain)?;
            let selected = choice_display_text(doc, &chain, &options)?;
            if !selected.is_empty() {
                let inherited_font = lookup_inherited_font(doc, &da.font_name, &chain, form, page)?;
                painter.paint_block(
                    &mut content.data,
                    &mut content.resources,
                    &selected,
                    area,
                    layout,
                    &da,
                    q,
                    false,
                    inherited_font.as_ref(),
                    control,
                )?;
            }
        }
        _ => {
            if bg.is_none() && (bc.is_none() || has_mk) {
                return Ok(None);
            }
            draw_box(&mut content.data, area, bg, bc, &border);
        }
    }

    content.data.push_str("Q\n");
    Ok(Some(content))
}

fn checkbox_selected(doc: &mut Doc<'_>, dict: &Dict, chain: &[Dict]) -> Result<bool> {
    if let Some(v) = inherited_get(doc, chain, b"V")?
        && let Some(text) = value_as_text(&v)?
    {
        return Ok(!text.is_empty() && text != "Off");
    }
    let as_name = doc
        .dict_get(dict, b"AS")?
        .and_then(|v| v.as_name().map(<[u8]>::to_vec));
    Ok(as_name.is_some_and(|n| !n.is_empty() && n != b"Off"))
}

fn radio_selected(
    doc: &mut Doc<'_>,
    dict: &Dict,
    chain: &[Dict],
    kid_index: Option<usize>,
) -> Result<bool> {
    let ap_on_state = doc
        .dict_get(dict, b"AP")?
        .and_then(Value::into_dict)
        .and_then(|ap| ap.get(b"N").cloned())
        .map(|raw| doc.resolve(&raw))
        .transpose()?
        .and_then(Value::into_dict)
        .and_then(|states| {
            states
                .entries
                .into_iter()
                .find(|(k, _)| k.as_slice() != b"Off")
                .map(|(k, _)| String::from_utf8_lossy(&k).into_owned())
        });

    let opt_state = if let Some(idx) = kid_index
        && let Some(opt_val) = inherited_get(doc, chain, b"Opt")?
        && let Some(items) = opt_val.as_array()
        && let Some(raw) = items.get(idx)
    {
        let resolved = doc.resolve(raw)?;
        value_as_text(&resolved)?
    } else {
        None
    };

    let on_state = ap_on_state
        .or(opt_state)
        .or_else(|| kid_index.map(|i| i.to_string()));

    if let Some(v) = inherited_get(doc, chain, b"V")?
        && let Some(vs) = value_as_text(&v)?
    {
        if vs.is_empty() || vs == "Off" {
            return Ok(false);
        }
        if let Some(ref on) = on_state {
            return Ok(vs == *on);
        }
        let as_name = doc
            .dict_get(dict, b"AS")?
            .and_then(|v| v.as_name().map(<[u8]>::to_vec));
        return Ok(as_name.is_some_and(|a| a != b"Off" && a == vs.as_bytes()));
    }
    let as_name = doc
        .dict_get(dict, b"AS")?
        .and_then(|v| v.as_name().map(<[u8]>::to_vec));
    Ok(as_name.is_some_and(|a| !a.is_empty() && a != b"Off"))
}

fn parse_choice_options(doc: &mut Doc<'_>, chain: &[Dict]) -> Result<Vec<(String, String)>> {
    let Some(opt_val) = inherited_get(doc, chain, b"Opt")? else {
        return Ok(Vec::new());
    };
    let Some(items) = opt_val.as_array() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(items.len());
    for raw in items {
        let resolved = doc.resolve(raw)?;
        if let Some(pair) = resolved.as_array() {
            if pair.len() >= 2 {
                let exp = doc.resolve(&pair[0])?;
                let lbl = doc.resolve(&pair[1])?;
                let export = value_as_text(&exp)?.unwrap_or_default();
                let label = value_as_text(&lbl)?.unwrap_or_default();
                out.push((export, label));
            }
        } else if let Some(text) = value_as_text(&resolved)? {
            out.push((text.clone(), text));
        }
    }
    Ok(out)
}

fn choice_display_text(
    doc: &mut Doc<'_>,
    chain: &[Dict],
    options: &[(String, String)],
) -> Result<String> {
    if let Some(v) = inherited_get(doc, chain, b"V")? {
        let selected = if let Some(text) = value_as_text(&v)? {
            Some(text)
        } else if let Some(items) = v.as_array()
            && let Some(first) = items.first()
        {
            let resolved = doc.resolve(first)?;
            value_as_text(&resolved)?
        } else {
            None
        };
        if let Some(val) = selected {
            if let Some((_, label)) = options.iter().find(|(exp, _)| exp == &val) {
                return Ok(label.clone());
            }
            return Ok(val);
        }
    }
    if let Some(indices) = inherited_get(doc, chain, b"I")?
        && let Some(items) = indices.as_array()
        && let Some(first) = items.first()
    {
        let resolved = doc.resolve(first)?;
        if let Some(idx) = resolved.as_int().and_then(|n| usize::try_from(n).ok())
            && let Some((_, label)) = options.get(idx)
        {
            return Ok(label.clone());
        }
    }
    Ok(String::new())
}

pub(super) fn is_known_standard_subtype(kind: &[u8]) -> bool {
    matches!(
        kind,
        b"Square"
            | b"Circle"
            | b"Line"
            | b"Polygon"
            | b"PolyLine"
            | b"Ink"
            | b"Highlight"
            | b"Underline"
            | b"StrikeOut"
            | b"Squiggly"
            | b"Stamp"
            | b"FreeText"
            | b"Widget"
            | b"Link"
            | b"Text"
            | b"Caret"
            | b"FileAttachment"
            | b"Sound"
            | b"Redact"
            | b"Popup"
            | b"Watermark"
            | b"PrinterMark"
            | b"TrapNet"
            | b"Screen"
            | b"Movie"
            | b"3D"
    )
}

pub(super) fn is_synthesizable_subtype(kind: &[u8]) -> bool {
    matches!(
        kind,
        b"Square"
            | b"Circle"
            | b"Line"
            | b"Polygon"
            | b"PolyLine"
            | b"Ink"
            | b"Highlight"
            | b"Underline"
            | b"StrikeOut"
            | b"Squiggly"
            | b"Stamp"
            | b"FreeText"
            | b"Widget"
    )
}
