// SPDX-License-Identifier: MIT
//! Strict, self-contained OpenType SVG documents. Selection and validation
//! happen before usvg can resolve any resource or expand a reference.
use super::*;
use crate::graphics::{
    BlendMode, DRAW_FILL, DRAW_STROKE, DrawStyle, FillRule, LineCap, LineJoin, PathSegment,
};
use crate::text::{GlyphImage, MAX_SVG_DOCUMENT};
use flate2::read::GzDecoder;
use resvg::{tiny_skia, usvg};
use roxmltree::Node;
use std::fmt::Write;
use std::io::Read;

mod geometry;
mod stroke;

fn unsupported() -> Error {
    Error::unsupported("Unsupported OpenType SVG feature")
}
fn malformed() -> Error {
    Error::format("Malformed OpenType SVG document")
}
fn limit() -> Error {
    Error::limit("OpenType SVG complexity limit exceeded")
}

fn validate(node: Node<'_, '_>, attribute_bytes: &mut usize) -> Result<()> {
    // ancestors() includes both this element and the XML document node.
    if node.ancestors().count() > 33 || node.attributes().len() > 24 {
        return Err(limit());
    }
    let tag = node.tag_name().name();
    if !matches!(
        tag,
        "svg"
            | "g"
            | "defs"
            | "path"
            | "rect"
            | "circle"
            | "ellipse"
            | "polygon"
            | "polyline"
            | "line"
            | "title"
            | "desc"
    ) {
        return Err(unsupported());
    }
    for attr in node.attributes() {
        let name = attr.name();
        let v = attr.value().trim();
        *attribute_bytes += name.len() + attr.value().len() + 2;
        if name.len() > 64 || attr.value().len() > 512 || *attribute_bytes > 256 * 1024 {
            return Err(limit());
        }
        if v.contains("url(") || name.starts_with("on") {
            return Err(unsupported());
        }
        match name {
            "preserveAspectRatio" if attr.value() != "none" => return Err(unsupported()),
            "width" | "height"
                if tag == "svg" && !v.parse::<f64>().is_ok_and(|v| v > 0. && v.is_finite()) =>
            {
                return Err(unsupported());
            }
            "stroke-dasharray" | "stroke-dashoffset" | "style" | "href" | "filter" | "mask"
            | "clip-path" => return Err(unsupported()),
            "transform" if v.parse::<svgtypes::Transform>().is_err() => return Err(unsupported()),
            "opacity" | "fill-opacity" | "stroke-opacity" => {
                let (number, max) = v.strip_suffix('%').map_or((v, 1.), |n| (n, 100.));
                if !number
                    .parse::<f64>()
                    .is_ok_and(|v| (0.0..=max).contains(&v))
                {
                    return Err(malformed());
                }
            }
            "rx" | "ry" if tag == "rect" => {
                if attr.value() != "0" {
                    return Err(unsupported());
                }
            }
            "r" | "rx" | "ry" if !v.parse::<f64>().is_ok_and(|v| v > 0. && v.is_finite()) => {
                return Err(malformed());
            }
            "d" => {
                for (i, seg) in svgtypes::PathParser::from(v).enumerate() {
                    if i >= 65536 {
                        return Err(limit());
                    }
                    seg.map_err(|_| malformed())?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

// A shared document may put glyphs inside defs. Keep the requested element
// and its original ancestor transforms and group opacity, excluding siblings.
fn emit(node: Node<'_, '_>, target: Option<Node<'_, '_>>, out: &mut String) {
    let selected = target == Some(node);
    if target.is_some_and(|n| !n.ancestors().any(|a| a == node)) {
        return;
    }
    let name = node.tag_name().name();
    if name == "defs" && target.is_none() {
        return;
    }
    let tag = if matches!(name, "svg" | "defs") {
        "g"
    } else {
        name
    };
    // Styles and visibility come from usvg. Map each retained shape back
    // to its source geometry before the coordinates are rounded to f32.
    let _ = write!(out, "<{tag} id=\"node{}\"", node.id().get());
    for attr in node.attributes() {
        if matches!(
            attr.name(),
            "id" | "viewBox" | "preserveAspectRatio" | "version"
        ) || name == "svg" && matches!(attr.name(), "width" | "height")
        {
            continue;
        }
        if matches!(attr.name(), "opacity" | "fill-opacity" | "stroke-opacity") {
            let v = attr.value().trim();
            let normalized = v.strip_suffix('%').map_or_else(
                || v.to_owned(),
                |n| format!("{}", n.parse::<f64>().unwrap_or(100.0) / 100.0),
            );
            let _ = write!(out, " {}=\"{normalized}\"", attr.name());
            continue;
        }
        let value = attr.value().replace('"', "&quot;");
        let _ = write!(out, " {}=\"{value}\"", attr.name());
    }
    out.push('>');
    for child in node.children().filter(Node::is_element) {
        emit(child, if selected { None } else { target }, out);
    }
    let _ = write!(out, "</{tag}>");
}

pub(super) fn render(
    font: &FontSet,
    g: &Glyph,
    color: u32,
    control: Option<&Control<'_>>,
) -> Result<Option<GlyphImage>> {
    check_cancelled(control)?;
    let data = font
        .svg_data(g.font_index, g.glyph, control)?
        .ok_or_else(malformed)?;
    if data.is_empty() {
        return Err(Error::new(Status::Font, "Empty SVG document"));
    }
    let mut inflated = Vec::new();
    let data = if data.starts_with(&[0x1f, 0x8b]) {
        let invalid = || Error::new(Status::Font, "Invalid gzip SVG document");
        if data.len() < 18 {
            return Err(invalid());
        }
        let trailer = data.last_chunk::<4>().ok_or_else(invalid)?;
        let size = u32::from_le_bytes(*trailer) as usize;
        if !(1..=MAX_SVG_DOCUMENT).contains(&size) {
            return Err(limit());
        }
        let mut decoder = GzDecoder::new(data).take(size as u64 + 1);
        let mut chunk = [0; 16 * 1024];
        loop {
            check_cancelled(control)?;
            let n = decoder.read(&mut chunk).map_err(|_| invalid())?;
            if n == 0 {
                break;
            }
            inflated.extend_from_slice(&chunk[..n]);
        }
        if inflated.len() != size {
            return Err(invalid());
        }
        &inflated[..]
    } else {
        data
    };
    let input = std::str::from_utf8(data).map_err(|_| malformed())?;
    if input.contains("<!DOCTYPE")
        || input.contains("<!ENTITY")
        || input.contains('&')
        || input.contains("xlink:href")
    {
        return Err(unsupported());
    }
    let options = roxmltree::ParsingOptions {
        nodes_limit: 65_536,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(input, options).map_err(|e| match e {
        roxmltree::Error::NodesLimitReached => limit(),
        _ => malformed(),
    })?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return Err(malformed());
    }
    let id = format!("glyph{}", g.glyph);
    let mut target = None;
    let mut attribute_bytes = 0;
    for (index, n) in doc.descendants().filter(Node::is_element).enumerate() {
        check_cancelled(control)?;
        if index >= 2048 {
            return Err(limit());
        }
        validate(n, &mut attribute_bytes)?;
        if target.is_none() && n.attribute("id") == Some(&id) {
            target = Some(n);
        }
    }
    // usvg resolves inherited styles, transforms and simple shapes. Map
    // design coordinates directly onto the same coverage grid as COLR.
    // Scaling a square pixmap twice changes both baselines and edge alpha.
    let em = font.metrics(g.font_index)?.units_per_em;
    let size = f64::from(g.size);
    let mut view = if let Some(value) = root.attribute("viewBox") {
        let v = value
            .parse::<svgtypes::ViewBox>()
            .map_err(|_| unsupported())?;
        let (sx, sy) = (size / v.w, size / v.h);
        [sx, sy, -v.x * sx, -size - v.y * sy]
    } else {
        let s = size / f64::from(em);
        [s, s, 0., 0.]
    };
    let mut xml = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{em}" height="{em}" color="#{:06x}">"##,
        color >> 8
    );
    emit(root, target, &mut xml);
    xml.push_str("</svg>");
    let tree = usvg::Tree::from_str(&xml, &usvg::Options::default()).map_err(|_| malformed())?;
    check_cancelled(control)?;
    let bounds = tree.root().abs_stroke_bounding_box();
    let device_x = |v: f32| f64::from(v) * view[0] + view[2];
    let device_y = |v: f32| f64::from(v) * view[1] + view[3];
    let left = device_x(bounds.left()).floor();
    let top = device_y(bounds.top()).floor();
    let right = device_x(bounds.right()).ceil();
    let bottom = device_y(bounds.bottom()).ceil();
    if [left, top, right, bottom]
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 1e7)
    {
        return Err(limit());
    }
    let (w, h) = ((right - left) as u32, (bottom - top) as u32);
    if w == 0 || h == 0 || tree.root().children().is_empty() {
        return Ok(None);
    }
    if w.max(h) > 8192 || u64::from(w) * u64::from(h) > 8 * 1024 * 1024 {
        return Err(limit());
    }
    view[2] -= left;
    view[3] -= top;
    let mut canvas = Canvas::create_with_control(&CanvasConfig::rgba(w, h, 0), control)?;
    draw(&mut canvas, tree.root(), &doc, view, &mut 65536, control)?;
    Ok(Some(GlyphImage {
        bitmap: canvas.take()?,
        left: left as f32,
        top: top as f32,
        scale: 1.,
        flags: 0,
    }))
}

fn ink(paint: &usvg::Paint, opacity: usvg::Opacity) -> Result<u32> {
    let usvg::Paint::Color(rgb) = paint else {
        return Err(unsupported());
    };
    Ok(u32::from_be_bytes([
        rgb.red,
        rgb.green,
        rgb.blue,
        opacity.to_u8(),
    ]))
}

fn style(path: &usvg::Path) -> Result<DrawStyle> {
    let mut style = DrawStyle {
        flags: 0,
        ..DrawStyle::default()
    };
    if let Some(fill) = path.fill() {
        style.fill = ink(fill.paint(), fill.opacity())?;
        style.rule = match fill.rule() {
            usvg::FillRule::NonZero => FillRule::NonZero,
            usvg::FillRule::EvenOdd => FillRule::EvenOdd,
        };
        if style.fill as u8 != 0 {
            style.flags |= DRAW_FILL;
        }
    }
    if let Some(stroke) = path.stroke() {
        style.stroke = ink(stroke.paint(), stroke.opacity())?;
        style.line.width = f64::from(stroke.width().get());
        style.line.miter_limit = f64::from(stroke.miterlimit().get());
        style.line.cap = match stroke.linecap() {
            usvg::LineCap::Butt => LineCap::Butt,
            usvg::LineCap::Round => LineCap::Round,
            usvg::LineCap::Square => LineCap::Square,
        };
        style.line.join = match stroke.linejoin() {
            usvg::LineJoin::Miter => LineJoin::Miter,
            usvg::LineJoin::Round => LineJoin::Round,
            usvg::LineJoin::Bevel => LineJoin::Bevel,
            usvg::LineJoin::MiterClip => return Err(unsupported()),
        };
        if style.stroke as u8 != 0 {
            style.flags |= DRAW_STROKE;
        }
    }
    Ok(style)
}

fn segment(value: tiny_skia::PathSegment) -> PathSegment {
    use tiny_skia::PathSegment as S;
    let d = f64::from;
    match value {
        S::MoveTo(p) => PathSegment::move_to(d(p.x), d(p.y)),
        S::LineTo(p) => PathSegment::line_to(d(p.x), d(p.y)),
        S::QuadTo(a, p) => PathSegment::quad_to(d(a.x), d(a.y), d(p.x), d(p.y)),
        S::CubicTo(a, b, p) => {
            PathSegment::cubic_to(d(a.x), d(a.y), d(b.x), d(b.y), d(p.x), d(p.y))
        }
        S::Close => PathSegment::close(),
    }
}

fn draw(
    canvas: &mut Canvas<'_>,
    group: &usvg::Group,
    doc: &roxmltree::Document<'_>,
    view: [f64; 4],
    remaining: &mut usize,
    control: Option<&Control<'_>>,
) -> Result<()> {
    let opacity = f64::from(group.opacity().get());
    if opacity < 1. {
        canvas.begin_layer(opacity, BlendMode::Normal)?;
    }
    for node in group.children() {
        check_cancelled(control)?;
        match node {
            usvg::Node::Group(g) => draw(canvas, g, doc, view, remaining, control)?,
            usvg::Node::Path(path) => {
                if !path.is_visible() {
                    continue;
                }
                let source = path
                    .id()
                    .strip_prefix("node")
                    .and_then(|v| v.parse::<u32>().ok())
                    .and_then(|index| doc.get_node(roxmltree::NodeId::new(index)))
                    .ok_or_else(malformed)?;
                let mut style = style(path)?;
                if source.tag_name().name() == "line" {
                    style.flags &= !DRAW_FILL;
                }
                if style.flags == 0 {
                    continue;
                }
                let segments = if let Some(geometry) = geometry::segments(source)? {
                    *remaining = remaining.checked_sub(geometry.len()).ok_or_else(limit)?;
                    geometry
                } else {
                    let mut segments = Vec::new();
                    for value in path.data().segments() {
                        *remaining = remaining.checked_sub(1).ok_or_else(limit)?;
                        segments.push(segment(value));
                    }
                    segments
                };
                let matrix = geometry::transform(source, view)?;
                if style.flags == DRAW_STROKE
                    && let Some(outline) = stroke::outline(&segments, matrix, &style)?
                {
                    *remaining = remaining.checked_sub(outline.len()).ok_or_else(limit)?;
                    let paint = DrawStyle {
                        fill: style.stroke,
                        ..DrawStyle::default()
                    };
                    canvas.draw_path(&outline, [1., 0., 0., 1., 0., 0.], &paint)?;
                } else {
                    canvas.draw_path(&segments, matrix, &style)?;
                }
            }
            _ => return Err(unsupported()),
        }
    }
    if opacity < 1. {
        canvas.end_layer(true)?;
    }
    Ok(())
}
