// SPDX-License-Identifier: MIT
//! Strict, self-contained OpenType SVG documents. Selection and validation
//! happen before usvg can resolve any resource or expand a reference.
use super::*;
use crate::text::GlyphImage;
use flate2::read::GzDecoder;
use resvg::{tiny_skia, usvg};
use roxmltree::Node;
use std::fmt::Write;
use std::io::Read;

const MAX_DOC: usize = 1024 * 1024;
fn unsupported() -> Error {
    Error::unsupported("Unsupported OpenType SVG feature")
}
fn malformed() -> Error {
    Error::format("Malformed OpenType SVG document")
}
fn limit() -> Error {
    Error::limit("OpenType SVG complexity limit exceeded")
}

fn validate(node: Node<'_, '_>) -> Result<()> {
    if node.ancestors().count() > 34 || node.attributes().len() > 24 {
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
        if v.len() > 512 && !matches!(name, "d" | "points") {
            return Err(limit());
        }
        if v.contains("url(") || name.starts_with("on") {
            return Err(unsupported());
        }
        match name {
            "preserveAspectRatio" if !matches!(v, "none" | "xMidYMid meet") => {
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
            "rx" | "ry" if tag == "rect" && v != "0" => return Err(unsupported()),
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
    let _ = write!(out, "<{tag}");
    for attr in node.attributes() {
        if matches!(attr.name(), "viewBox" | "preserveAspectRatio" | "version")
            || name == "svg" && matches!(attr.name(), "width" | "height")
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
) -> Result<GlyphImage> {
    let data = font
        .svg_data(g.font_index, g.glyph, control)?
        .ok_or_else(malformed)?;
    let mut inflated = Vec::new();
    let data = if data.starts_with(&[0x1f, 0x8b]) {
        GzDecoder::new(data)
            .take(MAX_DOC as u64 + 1)
            .read_to_end(&mut inflated)
            .map_err(|_| malformed())?;
        &inflated[..]
    } else {
        data
    };
    if data.len() > MAX_DOC {
        return Err(limit());
    }
    let input = std::str::from_utf8(data).map_err(|_| malformed())?;
    if input.contains("<!DOCTYPE")
        || input.contains("<!ENTITY")
        || input.contains('&')
        || input.contains("xlink:href")
    {
        return Err(unsupported());
    }
    let doc = roxmltree::Document::parse(input).map_err(|_| malformed())?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return Err(malformed());
    }
    let id = format!("glyph{}", g.glyph);
    let mut target = None;
    for (index, n) in doc.descendants().filter(Node::is_element).enumerate() {
        check_cancelled(control)?;
        if index >= 2048 {
            return Err(limit());
        }
        validate(n)?;
        if n.attribute("id") == Some(&id) {
            target = Some(n);
        }
    }
    let em = font.metrics(g.font_index)?.units_per_em;
    let default_view = format!("0 -{em} {em} {em}");
    let view = root.attribute("viewBox").unwrap_or(&default_view);
    view.parse::<svgtypes::ViewBox>()
        .map_err(|_| unsupported())?;
    let size = g.size.ceil() as u32;
    if size == 0 || size > 4096 {
        return Err(limit());
    }
    let mut xml = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view}" width="{size}" height="{size}" color="#{:06x}">"##,
        color >> 8
    );
    emit(root, target, &mut xml);
    xml.push_str("</svg>");
    let tree = usvg::Tree::from_str(&xml, &usvg::Options::default()).map_err(|_| malformed())?;
    check_cancelled(control)?;
    let mut pixels = tiny_skia::Pixmap::new(size, size).ok_or_else(limit)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixels.as_mut(),
    );
    for row in pixels.data_mut().chunks_exact_mut(4 * size as usize) {
        check_cancelled(control)?;
        for rgba in row.as_chunks_mut::<4>().0 {
            let a = u32::from(rgba[3]);
            if a > 0 && a < 255 {
                for v in &mut rgba[..3] {
                    *v = ((u32::from(*v) * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
    }
    let bitmap = Bitmap::from_raw(size, size, 4 * size, 4, pixels.take())?;
    Ok(GlyphImage {
        bitmap,
        left: 0.,
        top: -g.size,
        scale: g.size / size as f32,
        flags: 0,
    })
}
