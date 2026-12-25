// SPDX-License-Identifier: MIT

//! Bounded PPTX (Office Open XML) fixed-page reader mirroring `src/pptx.c`.

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use exreader_core::bitmap::Bitmap;
use exreader_core::error::{
    Control, Error, Limits, Result, Stage, Status, check_cancelled, poll_control,
};
use exreader_core::fixed::{
    FixedDocument, FixedPage, FixedText, PageAnnotation, RenderOptions, TileRect,
};
use exreader_core::source::read_file_limited;
use exreader_core::text::MetadataEntry;
use exreader_core::viewport::{PageGeometry, Viewport};
use exreader_formats::xml::decode_xml_bytes;
use exreader_reflow::graphics::{Canvas, CanvasConfig, decode_image_page};
use exreader_reflow::{FontSet, GLYPH_BOLD, GLYPH_ITALIC, GLYPH_UNDERLINE};
use roxmltree::{Document, Node};
use zip::{CompressionMethod, ZipArchive};

use crate::paint::{FillSpec, Geometry, IDENTITY, ShapePaint, draw_cell_borders, draw_paint_shape};
use crate::text::{
    Diagnostics, FontContext, ParagraphStyle, ScriptMode, TextBodySpec, TextLayout,
    TextParagraphSpec, TextRunSpec, TextStyle, collect_font_uses, draw_text_layout, layout_body,
};

const MAX_SLIDES: usize = 10_000;
const MAX_SHAPES: usize = 10_000;
const MAX_GROUP_DEPTH: u16 = 16;
const MAX_STOPS: usize = 256;
const MAX_TABLE_DIMENSION: usize = 200;
const MAX_BYTES: u64 = 128 * 1024 * 1024;

const P_NS: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const PS_NS: &str = "http://purl.oclc.org/ooxml/presentationml/main";
const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const AS_NS: &str = "http://purl.oclc.org/ooxml/drawingml/main";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const RS_NS: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";
const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CONTENT_TYPES_NS: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const MIME_PRESENTATION: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml";

const PRESENTATION: &str = "ppt/presentation.xml";
const PRESENTATION_RELS: &str = "ppt/_rels/presentation.xml.rels";
const THEME_PART: &str = "ppt/theme/theme1.xml";

const REL_SLIDE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide";
const REL_SLIDE_STRICT: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships/slide";
const REL_LAYOUT: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout";
const REL_LAYOUT_STRICT: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/slideLayout";
const REL_MASTER: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster";
const REL_MASTER_STRICT: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/slideMaster";
const REL_IMAGE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";
const REL_IMAGE_STRICT: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships/image";

type XNode<'a> = Node<'a, 'a>;

fn ps_ns(ns: Option<&str>) -> bool {
    ns == Some(P_NS) || ns == Some(PS_NS)
}

fn as_ns(ns: Option<&str>) -> bool {
    ns == Some(A_NS) || ns == Some(AS_NS)
}

fn is_p(node: Node<'_, '_>) -> bool {
    node.is_element() && ps_ns(node.tag_name().namespace())
}

fn is_a(node: Node<'_, '_>) -> bool {
    node.is_element() && as_ns(node.tag_name().namespace())
}

fn local<'a>(node: Node<'a, '_>) -> &'a str {
    node.tag_name().name()
}

fn p_child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children()
        .find(|child| is_p(*child) && local(*child) == name)
}

fn p_children<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Vec<Node<'a, 'input>> {
    node.children()
        .filter(|child| is_p(*child) && local(*child) == name)
        .collect()
}

fn a_child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children()
        .find(|child| is_a(*child) && local(*child) == name)
}

fn a_children<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Vec<Node<'a, 'input>> {
    node.children()
        .filter(|child| is_a(*child) && local(*child) == name)
        .collect()
}

fn drawing_child<'a, 'input>(
    node: Option<Node<'a, 'input>>,
    name: &str,
) -> Option<Node<'a, 'input>> {
    node.and_then(|parent| a_child(parent, name))
}

fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attribute(name)
}

fn attr_local<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attribute| attribute.name() == name)
        .map(|attribute| attribute.value())
}

fn rel_id<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    node.attributes()
        .find(|attribute| {
            attribute.name() == "id" && matches!(attribute.namespace(), Some(R_NS | RS_NS))
        })
        .map(|attribute| attribute.value())
}

fn integer(text: Option<&str>) -> Option<i64> {
    let text = text?;
    if text.is_empty() {
        return None;
    }
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    if digits.is_empty() {
        return None;
    }
    let maximum = 127_000_000_000u64;
    let mut value = 0u64;
    for byte in digits.bytes() {
        if !byte.is_ascii_digit() {
            return None;
        }
        let digit = u64::from(byte - b'0');
        if value > (maximum - digit) / 10 {
            return None;
        }
        value = value * 10 + digit;
    }
    let signed = i64::try_from(value).ok()?;
    Some(if negative { -signed } else { signed })
}

fn dimension(text: Option<&str>) -> Option<f64> {
    let text = text?;
    if text.is_empty() {
        return None;
    }
    let maximum = 127_000_000_000u64;
    let mut value = 0u64;
    for byte in text.bytes() {
        if !byte.is_ascii_digit() {
            return None;
        }
        let digit = u64::from(byte - b'0');
        if value > (maximum - digit) / 10 {
            return None;
        }
        value = value * 10 + digit;
    }
    if value == 0 {
        return None;
    }
    Some(value as f64 / 12700.0)
}

fn int_attr(node: XNode<'_>, name: &str) -> Option<i64> {
    integer(attr(node, name))
}

fn flipped(node: XNode<'_>, name: &str) -> bool {
    matches!(attr(node, name), Some("1" | "true"))
}

fn resolve_path(base_part: &str, target: &str) -> Option<String> {
    if target.is_empty() || target.contains('\\') || target.contains('\0') {
        return None;
    }
    if target.starts_with('/') || target.contains(':') {
        return None;
    }
    let mut segments: Vec<&str> = Vec::new();
    if !base_part.is_empty() {
        let dir = match base_part.rfind('/') {
            Some(pos) => &base_part[..pos],
            None => "",
        };
        if !dir.is_empty() {
            for segment in dir.split('/') {
                if segment.is_empty() {
                    return None;
                }
                segments.push(segment);
            }
        }
    }
    for segment in target.split('/') {
        if segment.is_empty() || segment == "." {
            return None;
        }
        if segment == ".." {
            segments.pop()?;
        } else {
            segments.push(segment);
        }
    }
    if segments.is_empty() || segments.join("/").len() > 2047 {
        return None;
    }
    Some(segments.join("/"))
}

fn target_path(base_part: &str, target: &str) -> Option<String> {
    let (base, target) = if let Some(rest) = target.strip_prefix('/') {
        ("", rest)
    } else {
        (base_part, target)
    };
    resolve_path(base, target)
}

fn rel_path_for(part: &str) -> String {
    match part.rfind('/') {
        Some(pos) => format!("{}_rels/{}.rels", &part[..=pos], &part[pos + 1..]),
        None => format!("_rels/{part}.rels"),
    }
}

#[derive(Clone, Debug)]
struct Relationship {
    id: String,
    target: String,
    kind: String,
    external: bool,
}

fn read_relationships(xml: &Document<'_>, path: &str) -> Result<Vec<Relationship>> {
    let root = xml.root_element();
    if local(root) != "Relationships" || root.tag_name().namespace() != Some(REL_NS) {
        return Err(Error::format("Invalid PPTX relationship namespace"));
    }
    let mut rels = Vec::new();
    for node in root.children().filter(|child| {
        child.is_element()
            && local(*child) == "Relationship"
            && child.tag_name().namespace() == Some(REL_NS)
    }) {
        let id = attr(node, "Id").unwrap_or("");
        let target = attr(node, "Target").unwrap_or("");
        let kind = attr(node, "Type");
        if id.is_empty() || target.is_empty() || kind.is_none_or(str::is_empty) {
            return Err(Error::format(format!(
                "Invalid PPTX relationship in {path}"
            )));
        }
        let external = attr(node, "TargetMode").is_some_and(|mode| mode != "Internal");
        rels.push(Relationship {
            id: id.to_owned(),
            target: target.to_owned(),
            kind: kind.unwrap_or("").to_owned(),
            external,
        });
        if rels.len() > MAX_SLIDES {
            return Err(Error::limit("PPTX relationships exceed 10000"));
        }
    }
    rels.sort_by(|a, b| a.id.cmp(&b.id));
    for pair in rels.windows(2) {
        if pair[0].id == pair[1].id {
            return Err(Error::format(format!(
                "Duplicate PPTX relationship ID: {}",
                pair[1].id
            )));
        }
    }
    Ok(rels)
}

fn find_relationship<'a>(rels: &'a [Relationship], id: Option<&str>) -> Option<&'a Relationship> {
    let id = id?;
    rels.binary_search_by(|rel| rel.id.as_str().cmp(id))
        .ok()
        .map(|index| &rels[index])
}

fn reject_dtd(data: &str) -> Result<()> {
    let upper = data.to_ascii_uppercase();
    if upper.contains("<!DOCTYPE") || upper.contains("<!ENTITY") {
        return Err(Error::format("Invalid PPTX XML entity"));
    }
    Ok(())
}

fn decode_utf16_xml(bytes: &[u8]) -> Result<Option<String>> {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        return Ok(Some(decode_xml_bytes(bytes)?));
    }
    Ok(None)
}

fn repair_xml_runs(bytes: &[u8]) -> Result<(String, usize)> {
    if let Some(decoded) = decode_utf16_xml(bytes)? {
        reject_dtd(&decoded)?;
        return Ok((decoded, 0));
    }
    let strict = std::str::from_utf8(bytes).map_err(|_| ());
    if let Ok(text) = strict {
        reject_dtd(text)?;
        Document::parse(text).map_err(|err| Error::format(format!("Invalid PPTX XML: {err}")))?;
        return Ok((text.to_owned(), 0));
    }
    let mut repaired = bytes.to_vec();
    let mut bad_offsets = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        match std::str::from_utf8(&bytes[at..]) {
            Ok(_) => break,
            Err(err) => {
                let valid = err.valid_up_to();
                at += valid;
                if at >= bytes.len() {
                    break;
                }
                let bad = err.error_len().unwrap_or(1).max(1);
                let end = (at + bad).min(bytes.len());
                for _ in at..end {
                    bad_offsets.push(at);
                }
                for byte in &mut repaired[at..end] {
                    *byte = b'?';
                }
                at = end;
            }
        }
    }
    let repaired_text =
        std::str::from_utf8(&repaired).map_err(|_| Error::format("PPTX UTF-8 recovery failed"))?;
    reject_dtd(repaired_text)?;
    let document = Document::parse(repaired_text)
        .map_err(|err| Error::format(format!("Invalid PPTX XML: {err}")))?;
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for bad in bad_offsets {
        let mut containing: Vec<XNode<'_>> = document
            .descendants()
            .filter(|node| {
                let range = node.range();
                range.start <= bad && bad < range.end
            })
            .collect();
        containing.sort_by_key(|node| node.range().start);
        let Some(innermost) = containing.last().copied() else {
            return Err(Error::format("Invalid PPTX XML outside recoverable run"));
        };
        if !innermost.is_text() {
            return Err(Error::format("Invalid PPTX XML outside recoverable run"));
        }
        let Some(t_element) = innermost.parent_element() else {
            return Err(Error::format("Invalid PPTX XML outside recoverable run"));
        };
        let Some(run) = t_element.parent_element() else {
            return Err(Error::format("Invalid PPTX XML outside recoverable run"));
        };
        if local(t_element) != "t"
            || !as_ns(t_element.tag_name().namespace())
            || local(run) != "r"
            || !as_ns(run.tag_name().namespace())
        {
            return Err(Error::format("Invalid PPTX XML outside recoverable run"));
        }
        let range = run.range();
        let item = (range.start, range.end);
        if !runs.contains(&item) {
            runs.push(item);
        }
    }
    for &(start, end) in &runs {
        for byte in &mut repaired[start..end] {
            *byte = b' ';
        }
    }
    let final_text =
        String::from_utf8(repaired).map_err(|_| Error::format("PPTX UTF-8 recovery failed"))?;
    Document::parse(&final_text)
        .map_err(|err| Error::format(format!("Invalid PPTX XML: {err}")))?;
    Ok((final_text, runs.len()))
}

pub(crate) fn content_types_is_pptx(data: &[u8]) -> Result<bool> {
    let mut archive = ZipArchive::new(Cursor::new(data))
        .map_err(|err| Error::format(format!("Invalid or truncated PPTX/ZIP container: {err}")))?;
    let Ok(mut member) = archive.by_name("[Content_Types].xml") else {
        return Ok(false);
    };
    if member.is_dir() {
        return Ok(false);
    }
    if member.size() > MAX_BYTES {
        return Err(Error::limit(
            "ZIP member exceeds 128 MiB: [Content_Types].xml",
        ));
    }
    let member_size = usize::try_from(member.size())
        .map_err(|_| Error::limit("PPTX content types part too large"))?;
    let mut bytes = Vec::with_capacity(member_size);
    member
        .read_to_end(&mut bytes)
        .map_err(|_| Error::format("Cannot read [Content_Types].xml"))?;
    let Ok((text, _)) = repair_xml_runs(&bytes) else {
        return Ok(false);
    };
    let Ok(document) = Document::parse(&text) else {
        return Ok(false);
    };
    let root = document.root_element();
    if local(root) != "Types" || root.tag_name().namespace() != Some(CONTENT_TYPES_NS) {
        return Ok(false);
    }
    for child in root.children().filter(roxmltree::Node::is_element) {
        if (local(child) == "Override" || local(child) == "Default")
            && child.tag_name().namespace() == Some(CONTENT_TYPES_NS)
            && attr(child, "ContentType") == Some(MIME_PRESENTATION)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

struct Package {
    archive: ZipArchive<Cursor<Vec<u8>>>,
    expanded: u64,
    paint_bytes: u64,
}

impl Package {
    fn new(bytes: Vec<u8>) -> Result<Self> {
        let archive = ZipArchive::new(Cursor::new(bytes)).map_err(|err| {
            Error::format(format!("Invalid or truncated PPTX ZIP container: {err}"))
        })?;
        Ok(Self {
            archive,
            expanded: 0,
            paint_bytes: 0,
        })
    }

    fn check_archive(&mut self, control: Option<&Control<'_>>) -> Result<()> {
        let count = self.archive.len();
        for index in 0..count {
            poll_control(control, Stage::Read, index as u64, count as u64)?;
            let entry = self
                .archive
                .by_index_raw(index)
                .map_err(|_| Error::format("Cannot inspect PPTX ZIP directory"))?;
            if entry.size() > MAX_BYTES {
                return Err(Error::limit(format!(
                    "ZIP member exceeds 128 MiB: {}",
                    entry.name()
                )));
            }
            if entry.encrypted() {
                return Err(Error::new(
                    Status::Unsupported,
                    format!("Encrypted PPTX ZIP member: {}", entry.name()),
                ));
            }
        }
        Ok(())
    }

    fn find_member(&self, path: &str) -> Option<usize> {
        self.archive.index_for_name(path)
    }

    fn has_member(&mut self, path: &str) -> bool {
        self.archive.index_for_name(path).is_some_and(|index| {
            self.archive
                .by_index_raw(index)
                .is_ok_and(|entry| !entry.is_dir())
        })
    }

    fn read_part(&mut self, path: &str, optional: bool, is_xml: bool) -> Result<Option<Vec<u8>>> {
        let Some(index) = self.archive.index_for_name(path) else {
            if optional {
                return Ok(None);
            }
            return Err(Error::format(format!("PPTX part missing: {path}")));
        };
        let mut entry = self
            .archive
            .by_index(index)
            .map_err(|_| Error::format(format!("Cannot inspect PPTX part: {path}")))?;
        if entry.is_dir() {
            if optional {
                return Ok(None);
            }
            return Err(Error::format(format!("PPTX part missing: {path}")));
        }
        if entry.encrypted()
            || !matches!(
                entry.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            return Err(Error::new(
                Status::Unsupported,
                format!("Unsupported PPTX ZIP member: {path}"),
            ));
        }
        let size = entry.size();
        let budget = self.expanded.saturating_add(self.paint_bytes);
        if size > MAX_BYTES.saturating_sub(budget) {
            return Err(Error::limit(if is_xml {
                format!("PPTX metadata exceeds 128 MiB: {path}")
            } else {
                "PPTX media exceeds 128 MiB".to_owned()
            }));
        }
        let size_usize = usize::try_from(size)
            .map_err(|_| Error::limit("PPTX part exceeds addressable size"))?;
        let mut data = vec![0u8; size_usize];
        let mut read = 0usize;
        while read < data.len() {
            let n = entry
                .read(&mut data[read..])
                .map_err(|_| Error::format(format!("Cannot decompress PPTX part: {path}")))?;
            if n == 0 {
                return Err(Error::format(format!(
                    "Cannot decompress PPTX part: {path}"
                )));
            }
            read += n;
        }
        self.expanded += size;
        Ok(Some(data))
    }
}

// The shaper accepts a four-byte, space-padded primary language subtag.
fn primary_language(tag: &str) -> Option<u32> {
    let primary = tag.split('-').next()?.as_bytes();
    if !(2..=4).contains(&primary.len()) || !primary.iter().all(u8::is_ascii_alphabetic) {
        return None;
    }
    let mut bytes = [b' '; 4];
    bytes[..primary.len()].copy_from_slice(primary);
    bytes.make_ascii_lowercase();
    Some(u32::from_be_bytes(bytes))
}

#[derive(Clone, Debug)]
struct PptxTextStyle {
    language: u32,
    size: f64,
    tracking: f64,
    margin: f64,
    indent: f64,
    line: f64,
    before: f64,
    after: f64,
    latin: String,
    ea: String,
    cs: String,
    bullet: Option<String>,
    color: u32,
    flags: u32,
    align: u8,
    line_pct: bool,
    before_pct: bool,
    after_pct: bool,
    number: bool,
    start: u32,
}

impl Default for PptxTextStyle {
    fn default() -> Self {
        Self {
            language: 0,
            size: 18.0,
            tracking: 0.0,
            margin: 0.0,
            indent: 0.0,
            line: 1.0,
            before: 0.0,
            after: 0.0,
            latin: "Segoe UI".to_owned(),
            ea: "sans-serif".to_owned(),
            cs: "sans-serif".to_owned(),
            bullet: None,
            color: 0x0000_00ff,
            flags: 0,
            align: 0,
            line_pct: true,
            before_pct: false,
            after_pct: false,
            number: false,
            start: 0,
        }
    }
}

impl PptxTextStyle {
    fn to_text_style(&self, theme: &Theme) -> TextStyle {
        TextStyle {
            size: self.size,
            color: self.color,
            flags: self.flags & (GLYPH_BOLD | GLYPH_ITALIC | GLYPH_UNDERLINE),
            latin: theme.resolve_family(&self.latin),
            ea: theme.resolve_family(&self.ea),
            cs: theme.resolve_family(&self.cs),
            language: self.language,
            tracking: self.tracking,
        }
    }

    fn paragraph_style(&self) -> ParagraphStyle {
        ParagraphStyle {
            align: self.align,
            margin: self.margin,
            indent: self.indent,
            line: self.line,
            line_pct: self.line_pct,
            before: self.before,
            before_pct: self.before_pct,
            after: self.after,
            after_pct: self.after_pct,
            bullet: self.bullet.clone(),
            bullet_color: None,
            bullet_family: None,
            bullet_size: None,
        }
    }
}

#[derive(Clone)]
struct Theme {
    colors: [u32; 12],
    fonts: HashMap<(String, String), String>,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            colors: [
                0x0000_0000,
                0x00ff_ffff,
                0x001f_497d,
                0x00ee_ece1,
                0x004f_81bd,
                0x00c0_504d,
                0x009b_bb59,
                0x0080_64a2,
                0x004b_acc6,
                0x00f7_9646,
                0x0000_00ff,
                0x0080_0080,
            ],
            fonts: HashMap::new(),
        }
    }
}

impl Theme {
    fn resolve_family(&self, family: &str) -> String {
        let Some(rest) = family.strip_prefix('+') else {
            return family.to_owned();
        };
        let (group, script) = match rest {
            "mj-lt" => ("majorFont", "latin"),
            "mj-ea" => ("majorFont", "ea"),
            "mj-cs" => ("majorFont", "cs"),
            "mn-lt" => ("minorFont", "latin"),
            "mn-ea" => ("minorFont", "ea"),
            "mn-cs" => ("minorFont", "cs"),
            _ => return family.to_owned(),
        };
        self.fonts
            .get(&(group.to_owned(), script.to_owned()))
            .cloned()
            .unwrap_or_else(|| family.to_owned())
    }
}

fn theme_slot(name: &str) -> Option<usize> {
    let index = match name {
        "dk1" | "tx1" => 0,
        "lt1" | "bg1" => 1,
        "dk2" | "tx2" => 2,
        "lt2" | "bg2" => 3,
        "accent1" => 4,
        "accent2" => 5,
        "accent3" => 6,
        "accent4" => 7,
        "accent5" => 8,
        "accent6" => 9,
        "hlink" => 10,
        "folHlink" => 11,
        _ => return None,
    };
    Some(index)
}

fn hex_rgb(value: &str) -> Option<u32> {
    if value.len() != 6 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(value, 16).ok()
}

fn clamp_unit(value: f64) -> f64 {
    value.clamp(0.0, 1.0)
}

fn rgb_hsl(rgb: u32) -> [f64; 3] {
    let r = f64::from((rgb >> 16) & 255) / 255.0;
    let g = f64::from((rgb >> 8) & 255) / 255.0;
    let b = f64::from(rgb & 255) / 255.0;
    let hi = r.max(g).max(b);
    let lo = r.min(g).min(b);
    let delta = hi - lo;
    let mut hsl = [0.0, 0.0, f64::midpoint(hi, lo)];
    if delta == 0.0 {
        return hsl;
    }
    hsl[1] = delta / (1.0 - (2.0 * hsl[2] - 1.0).abs());
    if r >= g && r >= b {
        hsl[0] = (g - b) / delta + if g < b { 6.0 } else { 0.0 };
    } else if g >= b && g >= r {
        hsl[0] = (b - r) / delta + 2.0;
    } else {
        hsl[0] = (r - g) / delta + 4.0;
    }
    hsl[0] /= 6.0;
    hsl
}

fn hsl_rgb(hsl: [f64; 3]) -> u32 {
    let chroma = (1.0 - (2.0 * hsl[2] - 1.0).abs()) * hsl[1];
    let hue = hsl[0] * 6.0;
    let x_component = chroma * (1.0 - (hue % 2.0 - 1.0).abs());
    let offset = hsl[2] - chroma / 2.0;
    let (red, green, blue) = if hue < 1.0 {
        (chroma, x_component, 0.0)
    } else if hue < 2.0 {
        (x_component, chroma, 0.0)
    } else if hue < 3.0 {
        (0.0, chroma, x_component)
    } else if hue < 4.0 {
        (0.0, x_component, chroma)
    } else if hue < 5.0 {
        (x_component, 0.0, chroma)
    } else {
        (chroma, 0.0, x_component)
    };
    let channel = |value: f64| -> u32 { (clamp_unit(value + offset) * 255.0 + 0.5).floor() as u32 };
    (channel(red) << 16) | (channel(green) << 8) | channel(blue)
}

#[derive(Clone, Debug)]
struct ParsedShape {
    paint: ShapePaint,
    text: Option<TextBodySpec>,
}

#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
enum ParsedItem {
    Shape(ParsedShape),
    Table(Vec<ParsedShape>),
}

#[derive(Clone, Debug, Default)]
struct ParsedSlide {
    label: String,
    background: ShapePaint,
    items: Vec<ParsedItem>,
}

struct PreparedShape {
    paint: ShapePaint,
    text: Option<TextLayout>,
}

#[allow(clippy::large_enum_variant)]
enum PreparedItem {
    Shape(PreparedShape),
    Table(Vec<PreparedShape>),
}

struct PreparedSlide {
    label: String,
    background: ShapePaint,
    items: Vec<PreparedItem>,
}

struct Parser {
    package: Package,
    diagnostics: Diagnostics,
    theme: Theme,
    theme_xml: Option<Rc<str>>,
    placeholder: u32,
    images: Vec<Option<Bitmap>>,
    image_paths: HashMap<String, usize>,
    shared: HashMap<String, (String, Rc<str>)>,
    default_text: Vec<PptxTextStyle>,
}

impl Parser {
    fn xml_read(
        &mut self,
        path: &str,
        root_name: &str,
        optional: bool,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Rc<str>>> {
        check_cancelled(control)?;
        let Some(bytes) = self.package.read_part(path, optional, true)? else {
            return Ok(None);
        };
        let (text, skipped) = repair_xml_runs(&bytes)
            .map_err(|_| Error::format(format!("Invalid PPTX XML part: {path}")))?;
        self.diagnostics.invalid_utf8 += skipped;
        let document = Document::parse(&text)
            .map_err(|_| Error::format(format!("Invalid PPTX XML part: {path}")))?;
        if local(document.root_element()) != root_name {
            return Err(Error::format(format!("Invalid PPTX XML part: {path}")));
        }
        Ok(Some(Rc::from(text)))
    }

    fn shared_part(
        &mut self,
        path: &str,
        tag: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Rc<str>>> {
        if let Some((stored_tag, xml)) = self.shared.get(path) {
            if stored_tag != tag {
                return Err(Error::format(format!("Conflicting PPTX part type: {path}")));
            }
            return Ok(Some(Rc::clone(xml)));
        }
        let xml = self.xml_read(path, tag, true, control)?;
        if let Some(stored) = &xml {
            self.shared
                .insert(path.to_owned(), (tag.to_owned(), Rc::clone(stored)));
        }
        Ok(xml)
    }

    fn read_relationships_for(
        &mut self,
        part: &str,
        shared: bool,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<Relationship>> {
        let rel_path = rel_path_for(part);
        let xml = if shared {
            self.shared_part(&rel_path, "Relationships", control)?
        } else {
            self.xml_read(&rel_path, "Relationships", true, control)?
        };
        let Some(xml) = xml else {
            return Ok(Vec::new());
        };
        let document = Document::parse(&xml)
            .map_err(|_| Error::format(format!("Invalid PPTX XML part: {rel_path}")))?;
        read_relationships(&document, &rel_path)
    }

    fn related_part(
        &mut self,
        part: &str,
        rels: &[Relationship],
        kinds: &[&str],
        tag: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Option<(String, Rc<str>)>> {
        for rel in rels {
            if rel.external || !kinds.contains(&rel.kind.as_str()) {
                continue;
            }
            let Some(path) = target_path(part, &rel.target) else {
                break;
            };
            let xml = self.shared_part(&path, tag, control)?;
            return Ok(xml.map(|xml| (path, xml)));
        }
        Ok(None)
    }

    fn read_theme(&mut self, control: Option<&Control<'_>>) -> Result<()> {
        let xml = self.xml_read(THEME_PART, "theme", true, control)?;
        let Some(xml) = xml else {
            self.diagnostics.theme_warning += 1;
            return Ok(());
        };
        let document = Document::parse(&xml)
            .map_err(|_| Error::format(format!("Invalid PPTX XML part: {THEME_PART}")))?;
        let mut root = Some(document.root_element());
        if !root.is_some_and(|node| local(node) == "theme" && is_a(node)) {
            root = None;
        }
        let elements = drawing_child(root, "themeElements");
        let color_scheme = drawing_child(elements, "clrScheme");
        if color_scheme.is_none() {
            self.diagnostics.theme_warning += 1;
        } else if let Some(scheme) = color_scheme {
            for child in scheme.children().filter(|node| is_a(*node)) {
                let Some(slot) = theme_slot(local(child)) else {
                    continue;
                };
                let value = if let Some(node) = a_child(child, "srgbClr") {
                    attr(node, "val")
                } else if let Some(node) = a_child(child, "sysClr") {
                    attr(node, "lastClr")
                } else {
                    None
                };
                if let Some(rgb) = value.and_then(hex_rgb) {
                    self.theme.colors[slot] = rgb;
                } else {
                    self.diagnostics.invalid_color += 1;
                }
            }
        }
        if let Some(scheme) = drawing_child(elements, "fontScheme") {
            for group in ["majorFont", "minorFont"] {
                if let Some(group_node) = a_child(scheme, group) {
                    for script in ["latin", "ea", "cs"] {
                        if let Some(node) = a_child(group_node, script)
                            && let Some(value) = attr(node, "typeface")
                            && !value.is_empty()
                        {
                            self.theme
                                .fonts
                                .insert((group.to_owned(), script.to_owned()), value.to_owned());
                        }
                    }
                }
            }
        }
        self.theme_xml = Some(xml);
        Ok(())
    }

    fn color(&mut self, fill: XNode<'_>) -> u32 {
        let mut rgb = 0u32;
        let mut alpha = 255u32;
        let mut color_node = a_child(fill, "srgbClr");
        let mut valid = false;
        if let Some(node) = color_node {
            valid = attr(node, "val")
                .and_then(hex_rgb)
                .map(|value| rgb = value)
                .is_some();
        } else {
            color_node = a_child(fill, "schemeClr");
            let value = color_node.and_then(|node| attr(node, "val"));
            if let Some(slot) = value.and_then(theme_slot) {
                rgb = self.theme.colors[slot];
                valid = true;
            } else if value == Some("phClr") {
                rgb = self.placeholder >> 8;
                alpha = self.placeholder & 255;
                valid = true;
            } else if color_node.is_none() {
                color_node = a_child(fill, "sysClr");
                if let Some(node) = color_node {
                    valid = attr(node, "lastClr")
                        .and_then(hex_rgb)
                        .map(|value| rgb = value)
                        .is_some();
                }
            }
        }
        let Some(node) = color_node else {
            self.diagnostics.invalid_color += 1;
            return 0x0000_00ff;
        };
        if !valid {
            self.diagnostics.invalid_color += 1;
            return 0x0000_00ff;
        }
        let mut hsl = rgb_hsl(rgb);
        for op in node.children().filter(|child| is_a(*child)) {
            let name = local(op);
            if name == "alpha" {
                match int_attr(op, "val") {
                    Some(amount) if (0..=100_000).contains(&amount) => {
                        alpha = ((amount as u64 * 255 + 50_000) / 100_000) as u32;
                    }
                    _ => {
                        alpha = 255;
                        self.diagnostics.invalid_alpha += 1;
                    }
                }
                continue;
            }
            let modifier = name == "lumMod";
            let offset = name == "lumOff";
            let tint = name == "tint";
            let shade = name == "shade";
            if !(modifier || offset || tint || shade) {
                continue;
            }
            let Some(amount) = int_attr(op, "val") else {
                self.diagnostics.invalid_color += 1;
                continue;
            };
            if (offset && amount < 0) || ((tint || shade) && amount > 100_000) {
                self.diagnostics.invalid_color += 1;
                continue;
            }
            let fraction = amount as f64 / 100_000.0;
            if modifier || shade {
                hsl[2] *= fraction;
            } else if offset {
                hsl[2] += fraction;
            } else {
                hsl[2] = 1.0 - (1.0 - hsl[2]) * fraction;
            }
            hsl[2] = clamp_unit(hsl[2]);
        }
        (hsl_rgb(hsl) << 8) | alpha
    }

    fn image_read(&mut self, path: &str, control: Option<&Control<'_>>) -> Result<usize> {
        if let Some(index) = self.image_paths.get(path) {
            return Ok(*index);
        }
        let index = self.images.len();
        self.image_paths.insert(path.to_owned(), index);
        self.images.push(None);
        let Some(index_in_zip) = self.package.find_member(path) else {
            return Ok(index);
        };
        let entry_info = {
            let Ok(entry) = self.package.archive.by_index_raw(index_in_zip) else {
                return Ok(index);
            };
            if entry.is_dir() {
                return Ok(index);
            }
            (
                entry.size(),
                entry.compressed_size(),
                entry.encrypted(),
                entry.compression(),
            )
        };
        if entry_info.0 > MAX_BYTES.saturating_sub(self.package.expanded + self.package.paint_bytes)
        {
            return Err(Error::limit("PPTX media exceeds 128 MiB"));
        }
        if entry_info.2
            || !matches!(
                entry_info.3,
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            let _ = entry_info.1;
            return Ok(index);
        }
        let Some(encoded) = self.package.read_part(path, true, false)? else {
            return Ok(index);
        };
        let bitmap = match decode_image_page(&encoded, 0) {
            Ok(bitmap) => bitmap,
            Err(err) if err.status == Status::Cancelled => return Err(err),
            Err(err) if err.status == Status::Memory => return Err(err),
            Err(_) => return Ok(index),
        };
        let bytes = u64::from(bitmap.width) * u64::from(bitmap.height) * 4;
        if bytes > MAX_BYTES.saturating_sub(self.package.expanded + self.package.paint_bytes) {
            return Err(Error::limit("PPTX decoded images exceed 128 MiB"));
        }
        self.package.paint_bytes += bytes;
        self.images[index] = Some(bitmap);
        check_cancelled(control)?;
        Ok(index)
    }

    fn image_fill(
        &mut self,
        fill: XNode<'_>,
        owner_part: &str,
        rels: &[Relationship],
        control: Option<&Control<'_>>,
    ) -> Result<FillSpec> {
        let blip = a_child(fill, "blip");
        let id = blip.and_then(|node| attr_local(node, "embed"));
        let rel = find_relationship(rels, id);
        let fallback = FillSpec::Solid(0xcccc_ccff);
        let Some(rel) = rel else {
            self.diagnostics.image_warning += 1;
            return Ok(fallback);
        };
        if rel.external || !(rel.kind == REL_IMAGE || rel.kind == REL_IMAGE_STRICT) {
            self.diagnostics.image_warning += 1;
            return Ok(fallback);
        }
        let Some(path) = target_path(owner_part, &rel.target) else {
            self.diagnostics.image_warning += 1;
            return Ok(fallback);
        };
        let image = self.image_read(&path, control)?;
        if self.images.get(image).and_then(Option::as_ref).is_none() {
            self.diagnostics.image_warning += 1;
            return Ok(fallback);
        }
        let mut tile = false;
        if let Some(tile_node) = a_child(fill, "tile") {
            let mut simple = true;
            let checks = [("tx", 0), ("ty", 0), ("sx", 100_000), ("sy", 100_000)];
            for (name, expected) in checks {
                if let Some(value) = attr(tile_node, name)
                    && integer(Some(value)) != Some(expected)
                {
                    simple = false;
                }
            }
            if let Some(value) = attr(tile_node, "flip")
                && value != "none"
            {
                simple = false;
            }
            if let Some(value) = attr(tile_node, "algn")
                && value != "tl"
            {
                simple = false;
            }
            if simple {
                tile = true;
            } else {
                self.diagnostics.tile_warning += 1;
            }
        }
        Ok(FillSpec::Image { image, tile })
    }

    fn gradient_fill(&mut self, fill: XNode<'_>) -> Result<FillSpec> {
        let list = a_child(fill, "gsLst");
        let stops_count = list.map_or(0, |node| {
            node.children()
                .filter(|child| is_a(*child) && local(*child) == "gs")
                .count()
        });
        if stops_count > MAX_STOPS {
            return Err(Error::limit("PPTX gradient exceeds 256 stops"));
        }
        if stops_count < 2 {
            if let Some(list) = list
                && let Some(gs) = list
                    .children()
                    .find(|child| is_a(*child) && local(*child) == "gs")
            {
                self.diagnostics.gradient_warning += 1;
                return Ok(FillSpec::Solid(self.color(gs)));
            }
            self.diagnostics.gradient_warning += 1;
            return Ok(FillSpec::Solid(0x0000_00ff));
        }
        let mut stops: Vec<(f64, u32)> = Vec::with_capacity(stops_count);
        for gs in list
            .expect("counted stops")
            .children()
            .filter(|child| is_a(*child) && local(*child) == "gs")
        {
            let value = match int_attr(gs, "pos") {
                Some(value) if (0..=100_000).contains(&value) => value,
                _ => {
                    self.diagnostics.gradient_warning += 1;
                    0
                }
            };
            let rgba = self.color(gs);
            let stop = (value as f64 / 100_000.0, rgba);
            let mut at = stops.len();
            while at > 0 && stops[at - 1].0 > stop.0 {
                at -= 1;
            }
            stops.insert(at, stop);
        }
        let lin = a_child(fill, "lin");
        let mut angle_value = 0i64;
        match lin.and_then(|node| int_attr(node, "ang")) {
            Some(value) => {
                angle_value = value;
                if lin.is_none() {
                    self.diagnostics.gradient_warning += 1;
                }
            }
            None => {
                self.diagnostics.gradient_warning += 1;
            }
        }
        let angle = (angle_value % 21_600_000) as f64 / 60_000.0 * std::f64::consts::PI / 180.0;
        Ok(FillSpec::Gradient { stops, angle })
    }

    fn parse_fill(
        &mut self,
        node: XNode<'_>,
        owner_part: &str,
        rels: &[Relationship],
        control: Option<&Control<'_>>,
    ) -> Result<FillSpec> {
        match local(node) {
            "noFill" => Ok(FillSpec::None),
            "solidFill" => Ok(FillSpec::Solid(self.color(node))),
            "gradFill" => self.gradient_fill(node),
            "blipFill" => self.image_fill(node, owner_part, rels, control),
            _ => {
                self.diagnostics.invalid_color += 1;
                Ok(FillSpec::None)
            }
        }
    }

    fn read_text_body(
        &mut self,
        sp: XNode<'_>,
        cell: bool,
        slide_styles: &[[PptxTextStyle; 9]; 3],
    ) -> Option<TextBodySpec> {
        let body = if cell {
            a_child(sp, "txBody")?
        } else {
            p_child(sp, "txBody")?
        };
        let props = a_child(body, "bodyPr");
        let list = a_child(body, "lstStyle");
        let mut inset = [3.6, 7.2, 3.6, 7.2];
        let mut anchor = 0u8;
        let mut wrap = true;
        let mut scale = 1.0f64;
        let mut reduction = 0.0f64;
        if let Some(props) = props {
            if let Some(value) = attr(props, "anchor") {
                anchor = match value {
                    "ctr" => 1,
                    "b" => 2,
                    _ => 0,
                };
            }
            if attr(props, "wrap") == Some("none") {
                wrap = false;
            }
            for (index, name) in ["tIns", "rIns", "bIns", "lIns"].iter().enumerate() {
                if let Some(value) = int_attr(props, name)
                    && value >= 0
                {
                    inset[index] = value as f64 / 12700.0;
                }
            }
            if let Some(auto) = a_child(props, "normAutofit") {
                if let Some(value) = attr(auto, "fontScale") {
                    match integer(Some(value)) {
                        Some(n) if (1..=100_000).contains(&n) => {
                            scale = n as f64 / 100_000.0;
                        }
                        _ => {
                            self.diagnostics.text_scale_warning += 1;
                        }
                    }
                }
                if let Some(n) = int_attr(auto, "lnSpcReduction")
                    && (0..=100_000).contains(&n)
                {
                    reduction = n as f64 / 100_000.0;
                }
            }
        }
        if cell {
            anchor = 0;
            inset = [7.2, 7.2, 7.2, 7.2];
            if let Some(tcpr) = a_child(sp, "tcPr") {
                if let Some(value) = attr(tcpr, "anchor") {
                    anchor = match value {
                        "ctr" => 1,
                        "b" => 2,
                        _ => 0,
                    };
                }
                for (index, name) in ["marT", "marR", "marB", "marL"].iter().enumerate() {
                    if let Some(value) = int_attr(tcpr, name)
                        && value >= 0
                    {
                        inset[index] = value as f64 / 12700.0;
                    }
                }
            }
        }
        let kind = placeholder(sp).map_or(2, |ph| placeholder_kind(placeholder_type(ph)));
        let mut paragraphs = Vec::new();
        let mut numbers = [0u32; 9];
        for paragraph in a_children(body, "p") {
            let ppr = a_child(paragraph, "pPr");
            let mut level = 0usize;
            if let Some(ppr) = ppr
                && let Some(n) = int_attr(ppr, "lvl")
            {
                let mut n = n;
                if n > 8 {
                    n = 8;
                    self.diagnostics.text_level_warning += 1;
                }
                if n >= 0 {
                    level = n as usize;
                }
            }
            let mut style = slide_styles[kind][level].clone();
            self.text_list_style(&mut style, list, level);
            self.text_paragraph_style(&mut style, ppr);
            if style.number {
                numbers[level] = if style.start != 0 {
                    style.start
                } else {
                    numbers[level].saturating_add(1)
                };
                style.start = numbers[level];
                style.bullet = Some(format!("{}.", style.start));
            } else {
                numbers[level] = 0;
            }
            for number in &mut numbers[level + 1..] {
                *number = 0;
            }
            if !style.number
                && let Some(bullet) = &style.bullet
            {
                let mut chars = bullet.chars();
                let first = chars.next().map(|ch| ch.to_string());
                style.bullet = first;
            }
            let base = style.to_text_style(&self.theme);
            let mut runs = Vec::new();
            for child in paragraph.children().filter(|node| is_a(*node)) {
                match local(child) {
                    "br" => runs.push(TextRunSpec {
                        text: String::new(),
                        style: base.clone(),
                        is_break: true,
                    }),
                    "r" | "fld" => {
                        let mut run_style = style.clone();
                        self.text_run_style(&mut run_style, a_child(child, "rPr"));
                        let mut text = String::new();
                        if let Some(t) = a_child(child, "t") {
                            for node in t.children().filter(roxmltree::Node::is_text) {
                                if let Some(value) = node.text() {
                                    text.push_str(value);
                                }
                            }
                        }
                        runs.push(TextRunSpec {
                            text,
                            style: run_style.to_text_style(&self.theme),
                            is_break: false,
                        });
                    }
                    _ => {}
                }
            }
            paragraphs.push(TextParagraphSpec {
                base,
                style: style.paragraph_style(),
                runs,
            });
        }
        if paragraphs.is_empty() {
            return None;
        }
        Some(TextBodySpec {
            paragraphs,
            insets: inset,
            anchor,
            wrap,
            scale,
            line_reduction: reduction,
        })
    }

    fn text_run_style(&mut self, style: &mut PptxTextStyle, node: Option<XNode<'_>>) {
        let Some(node) = node else {
            return;
        };
        if let Some(lang) = attr(node, "lang").and_then(primary_language) {
            style.language = lang;
        }
        if let Some(value) = int_attr(node, "sz")
            && value > 0
            && value <= 409_600
        {
            style.size = value as f64 / 100.0;
        }
        if let Some(value) = int_attr(node, "spc") {
            style.tracking = value as f64 / 100.0;
        }
        if let Some(value) = attr(node, "b") {
            style.flags &= !GLYPH_BOLD;
            if value == "1" || value == "true" {
                style.flags |= GLYPH_BOLD;
            }
        }
        if let Some(value) = attr(node, "i") {
            style.flags &= !GLYPH_ITALIC;
            if value == "1" || value == "true" {
                style.flags |= GLYPH_ITALIC;
            }
        }
        if let Some(value) = attr(node, "u") {
            style.flags &= !GLYPH_UNDERLINE;
            if value != "none" {
                style.flags |= GLYPH_UNDERLINE;
            }
        }
        if let Some(fill) = a_child(node, "solidFill") {
            style.color = self.color(fill);
        }
        for (tag, target) in [
            ("latin", &mut style.latin),
            ("ea", &mut style.ea),
            ("cs", &mut style.cs),
        ] {
            if let Some(child) = a_child(node, tag)
                && let Some(value) = attr(child, "typeface")
                && !value.is_empty()
            {
                value.clone_into(target);
            }
        }
    }

    fn text_spacing(node: XNode<'_>, tag: &str) -> Option<(f64, bool)> {
        let parent = a_child(node, tag)?;
        if let Some(child) = a_child(parent, "spcPct")
            && let Some(n) = int_attr(child, "val")
            && n >= 0
        {
            return Some((n as f64 / 100_000.0, true));
        }
        if let Some(child) = a_child(parent, "spcPts")
            && let Some(n) = int_attr(child, "val")
            && n >= 0
        {
            return Some((n as f64 / 100.0, false));
        }
        None
    }

    fn text_paragraph_style(&mut self, style: &mut PptxTextStyle, node: Option<XNode<'_>>) {
        let Some(node) = node else {
            return;
        };
        if let Some(value) = attr(node, "algn") {
            style.align = match value {
                "ctr" => 1,
                "r" => 2,
                "just" => 3,
                _ => 0,
            };
        }
        if let Some(n) = int_attr(node, "marL") {
            style.margin = n as f64 / 12700.0;
        }
        if let Some(n) = int_attr(node, "indent") {
            style.indent = n as f64 / 12700.0;
        }
        if let Some((value, pct)) = Self::text_spacing(node, "lnSpc") {
            style.line = value;
            style.line_pct = pct;
        }
        if let Some((value, pct)) = Self::text_spacing(node, "spcBef") {
            style.before = value;
            style.before_pct = pct;
        }
        if let Some((value, pct)) = Self::text_spacing(node, "spcAft") {
            style.after = value;
            style.after_pct = pct;
        }
        if a_child(node, "buNone").is_some() {
            style.bullet = None;
            style.number = false;
        }
        if let Some(child) = a_child(node, "buChar") {
            style.bullet = attr(child, "char").map(str::to_owned);
            style.number = false;
        }
        if let Some(child) = a_child(node, "buAutoNum") {
            style.bullet = None;
            style.number = true;
            style.start = 0;
            if let Some(n) = int_attr(child, "startAt")
                && (1..=32767).contains(&n)
            {
                style.start = n as u32;
            }
        }
        self.text_run_style(style, a_child(node, "defRPr"));
    }

    fn text_list_style(
        &mut self,
        style: &mut PptxTextStyle,
        list: Option<XNode<'_>>,
        level: usize,
    ) {
        let Some(list) = list else {
            return;
        };
        self.text_paragraph_style(style, a_child(list, "defPPr"));
        let tag = format!("lvl{}pPr", level + 1);
        self.text_paragraph_style(style, a_child(list, &tag));
    }

    fn transform(&mut self, xfrm: Option<XNode<'_>>, group: bool) -> Option<([f64; 6], [f64; 2])> {
        let xfrm = xfrm?;
        let off_node = a_child(xfrm, "off")?;
        let ext_node = a_child(xfrm, "ext")?;
        let off = [
            int_attr(off_node, "x")? as f64 / 12700.0,
            int_attr(off_node, "y")? as f64 / 12700.0,
        ];
        let ext_x = int_attr(ext_node, "cx")?;
        let ext_y = int_attr(ext_node, "cy")?;
        if ext_x < 0 || ext_y < 0 {
            return None;
        }
        let size = [ext_x as f64 / 12700.0, ext_y as f64 / 12700.0];
        let mut ch_off = [0.0, 0.0];
        let mut ch_ext = [0.0, 0.0];
        if group {
            let ch_off_node = a_child(xfrm, "chOff")?;
            let ch_ext_node = a_child(xfrm, "chExt")?;
            ch_off = [
                int_attr(ch_off_node, "x")? as f64 / 12700.0,
                int_attr(ch_off_node, "y")? as f64 / 12700.0,
            ];
            ch_ext = [
                int_attr(ch_ext_node, "cx")? as f64 / 12700.0,
                int_attr(ch_ext_node, "cy")? as f64 / 12700.0,
            ];
        }
        let mut turn = 0usize;
        if let Some(rot) = attr(xfrm, "rot") {
            match integer(Some(rot)) {
                Some(angle) if angle % 5_400_000 == 0 => {
                    turn = ((angle / 5_400_000 % 4 + 4) % 4) as usize;
                }
                _ => self.diagnostics.rotation += 1,
            }
        }
        let mut sx = 1.0;
        let mut sy = 1.0;
        if group {
            if ch_ext[0] == 0.0 || ch_ext[1] == 0.0 {
                self.diagnostics.zero_extent += 1;
            }
            if ch_ext[0] != 0.0 {
                sx = size[0] / ch_ext[0];
            }
            if ch_ext[1] != 0.0 {
                sy = size[1] / ch_ext[1];
            }
        }
        let base = [
            sx,
            0.0,
            0.0,
            sy,
            off[0] - ch_off[0] * sx,
            off[1] - ch_off[1] * sy,
        ];
        let center = [off[0] + size[0] / 2.0, off[1] + size[1] / 2.0];
        let cosine = [1.0, 0.0, -1.0, 0.0][turn];
        let sine = [0.0, 1.0, 0.0, -1.0][turn];
        let flip_h = if flipped(xfrm, "flipH") { -1.0 } else { 1.0 };
        let flip_v = if flipped(xfrm, "flipV") { -1.0 } else { 1.0 };
        let orientation = [
            cosine * flip_h,
            sine * flip_h,
            -sine * flip_v,
            cosine * flip_v,
            center[0] - cosine * flip_h * center[0] - (-sine * flip_v) * center[1],
            center[1] - sine * flip_h * center[0] - cosine * flip_v * center[1],
        ];
        let matrix = exreader_core::viewport::multiply_matrix(orientation, base);
        Some((matrix, size))
    }

    fn preset(&mut self, name: Option<&str>) -> Geometry {
        match name {
            None | Some("rect") => Geometry::Rect,
            Some("ellipse") => Geometry::Ellipse,
            Some("roundRect") => Geometry::RoundRect,
            Some("triangle") => Geometry::Triangle,
            Some("line") => Geometry::Line,
            Some(other) => {
                self.diagnostics.add_fallback_shape(other);
                Geometry::Rect
            }
        }
    }

    fn inherited_transform(
        &mut self,
        mut key: Option<PlaceholderKey>,
        parents: &[Option<Document<'_>>; 2],
    ) -> Option<([f64; 6], [f64; 2])> {
        for (index, xml) in parents.iter().enumerate() {
            let xml = xml.as_ref()?;
            let matched = matching_placeholder_key(xml, key.as_ref()?, index == 1)?;
            key = placeholder(matched).map(placeholder_key);
            let xfrm = drawing_child(p_child(matched, "spPr"), "xfrm");
            if let Some(result) = self.transform(xfrm, false) {
                return Some(result);
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_tree(
        &mut self,
        items: &mut Vec<ParsedItem>,
        document: &Document<'_>,
        container: XNode<'_>,
        parent_matrix: [f64; 6],
        depth: u16,
        slide_part: &str,
        rels: &[Relationship],
        parents: &[Option<Document<'_>>; 2],
        slide_styles: &[[PptxTextStyle; 9]; 3],
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        for node in container.children().filter(roxmltree::Node::is_element) {
            check_cancelled(control)?;
            let name = local(node);
            let group = is_p(node) && name == "grpSp";
            let pic = is_p(node) && name == "pic";
            if is_p(node) && name == "graphicFrame" {
                if let Some(cells) = self.table_read(
                    document,
                    node,
                    parent_matrix,
                    slide_part,
                    rels,
                    slide_styles,
                    control,
                )? {
                    items.push(ParsedItem::Table(cells));
                }
                continue;
            }
            if pic && p_child(node, "spPr").is_none() && placeholder(node).is_none() {
                self.diagnostics.unsupported += 1;
                continue;
            }
            if !(group || pic || (is_p(node) && (name == "sp" || name == "cxnSp"))) {
                continue;
            }
            if group && depth >= MAX_GROUP_DEPTH {
                self.diagnostics.depth += 1;
                continue;
            }
            let properties = if group {
                p_child(node, "grpSpPr")
            } else {
                p_child(node, "spPr")
            };
            let xfrm = drawing_child(properties, "xfrm");
            let transform = self.transform(xfrm, group).or_else(|| {
                if group {
                    None
                } else {
                    let key = placeholder(node).map(placeholder_key);
                    self.inherited_transform(key, parents)
                }
            });
            let Some((local_matrix, size)) = transform else {
                self.diagnostics.missing_off_ext += 1;
                continue;
            };
            let matrix = exreader_core::viewport::multiply_matrix(parent_matrix, local_matrix);
            if group {
                self.shape_tree(
                    items,
                    document,
                    node,
                    matrix,
                    depth + 1,
                    slide_part,
                    rels,
                    parents,
                    slide_styles,
                    control,
                )?;
                continue;
            }
            let geometry_node = drawing_child(properties, "prstGeom");
            let geometry = self.preset(geometry_node.and_then(|node| attr(node, "prst")));
            let mut fill = FillSpec::None;
            if geometry != Geometry::Line && drawing_child(properties, "noFill").is_none() {
                if let Some(blip_fill) = if pic {
                    p_child(node, "blipFill")
                } else {
                    drawing_child(properties, "blipFill")
                } {
                    fill = self.image_fill(blip_fill, slide_part, rels, control)?;
                } else if let Some(gradient) = drawing_child(properties, "gradFill") {
                    fill = self.gradient_fill(gradient)?;
                } else if let Some(solid) = drawing_child(properties, "solidFill") {
                    fill = FillSpec::Solid(self.color(solid));
                }
            }
            let mut stroke = None;
            if let Some(line) = drawing_child(properties, "ln")
                && let Some(solid) = a_child(line, "solidFill")
                && a_child(line, "noFill").is_none()
            {
                let width = match int_attr(line, "w") {
                    Some(value) if value >= 0 => value as f64 / 12700.0,
                    _ => 1.0,
                };
                stroke = Some((self.color(solid), width));
            }
            let text = self.read_text_body(node, false, slide_styles);
            if fill == FillSpec::None && stroke.is_none() && text.is_none() {
                continue;
            }
            let paint = ShapePaint {
                geometry,
                width: size[0],
                height: size[1],
                matrix,
                fill,
                stroke,
                ..ShapePaint::default()
            };
            items.push(ParsedItem::Shape(ParsedShape { paint, text }));
        }
        Ok(())
    }

    fn table_span(&mut self, cell: XNode<'_>, name: &str, remaining: usize) -> usize {
        let Some(value) = attr(cell, name) else {
            return 1;
        };
        let mut n = 0usize;
        for byte in value.bytes() {
            if !byte.is_ascii_digit() {
                self.diagnostics.table_span_warning += 1;
                return 1;
            }
            let digit = usize::from(byte - b'0');
            if n <= remaining {
                n = n.saturating_mul(10).saturating_add(digit);
            }
        }
        if n == 0 {
            self.diagnostics.table_span_warning += 1;
            return 1;
        }
        if n > remaining {
            self.diagnostics.table_span_warning += 1;
            return remaining;
        }
        n
    }

    /// Cell has no tcPr and no txBody: default black borders for legacy tables.
    #[allow(clippy::too_many_arguments)]
    fn table_read(
        &mut self,
        document: &Document<'_>,
        frame: XNode<'_>,
        parent: [f64; 6],
        _slide_part: &str,
        _rels: &[Relationship],
        slide_styles: &[[PptxTextStyle; 9]; 3],
        control: Option<&Control<'_>>,
    ) -> Result<Option<Vec<ParsedShape>>> {
        let Some(graphic) = a_child(frame, "graphic") else {
            self.diagnostics.unsupported += 1;
            return Ok(None);
        };
        let Some(data) = a_child(graphic, "graphicData") else {
            self.diagnostics.unsupported += 1;
            return Ok(None);
        };
        let Some(table) = a_child(data, "tbl") else {
            self.diagnostics.unsupported += 1;
            return Ok(None);
        };
        let _ = document;
        let grid = a_child(table, "tblGrid");
        let props = a_child(table, "tblPr");
        if let Some(props) = props
            && (a_child(props, "tableStyleId").is_some()
                || flipped(props, "firstRow")
                || flipped(props, "bandRow"))
        {
            self.diagnostics.table_style_warning += 1;
        }
        let mut xs = vec![0.0f64];
        let mut cols = 0usize;
        if let Some(grid) = grid {
            for col in a_children(grid, "gridCol") {
                if cols == MAX_TABLE_DIMENSION {
                    return Err(Error::limit("PPTX table columns exceed 200"));
                }
                let width = dimension(attr(col, "w"));
                if width.is_none() {
                    self.diagnostics.table_grid_warning += 1;
                }
                let next = xs[cols] + width.unwrap_or(0.0);
                xs.push(next);
                cols += 1;
            }
        }
        let mut row_nodes = Vec::new();
        let mut row_cells = Vec::new();
        let mut ys = vec![0.0f64];
        for row in a_children(table, "tr") {
            if row_nodes.len() == MAX_TABLE_DIMENSION {
                return Err(Error::limit("PPTX table rows exceed 200"));
            }
            let mut count = 0usize;
            for _ in a_children(row, "tc") {
                count += 1;
                if count > MAX_TABLE_DIMENSION {
                    return Err(Error::limit("PPTX table row cells exceed 200"));
                }
            }
            row_nodes.push(row);
            row_cells.push(count);
            let height = match int_attr(row, "h") {
                Some(value) if value >= 0 => value as f64 / 12700.0,
                _ => {
                    self.diagnostics.table_grid_warning += 1;
                    0.0
                }
            };
            ys.push(ys[ys.len() - 1] + height);
        }
        let rows = row_nodes.len();
        if xs[cols] > 10_000_000.0 || ys[rows] > 10_000_000.0 {
            return Err(Error::limit("PPTX table extent exceeds 1e7 points"));
        }
        let xfrm = p_child(frame, "xfrm");
        let Some((local, size)) = self.transform(xfrm, false) else {
            self.diagnostics.missing_off_ext += 1;
            return Ok(None);
        };
        let matrix = exreader_core::viewport::multiply_matrix(parent, local);
        if (xs[cols] - size[0]).abs() > 0.5 / 12700.0 {
            self.diagnostics.table_grid_warning += 1;
        }
        let mut cells = Vec::new();
        for r in 0..rows {
            let count = row_cells[r];
            if count == 0 {
                self.diagnostics.table_row_warning += 1;
                continue;
            }
            if count != cols {
                self.diagnostics.table_grid_warning += 1;
            }
            for (c, cell) in a_children(row_nodes[r], "tc").into_iter().enumerate() {
                if c >= cols {
                    break;
                }
                check_cancelled(control)?;
                let cs = self.table_span(cell, "gridSpan", cols - c);
                let rs = self.table_span(cell, "rowSpan", rows - r);
                let offset = [1.0, 0.0, 0.0, 1.0, xs[c], ys[r]];
                let width = xs[c + cs] - xs[c];
                let height = ys[r + rs] - ys[r];
                if flipped(cell, "hMerge") || flipped(cell, "vMerge") {
                    continue;
                }
                let cell_matrix = exreader_core::viewport::multiply_matrix(matrix, offset);
                let mut paint = ShapePaint {
                    geometry: Geometry::Rect,
                    width,
                    height,
                    matrix: cell_matrix,
                    ..ShapePaint::default()
                };
                let tcpr = a_child(cell, "tcPr");
                if let Some(tcpr) = tcpr
                    && a_child(tcpr, "noFill").is_none()
                    && let Some(fill) = a_child(tcpr, "solidFill")
                {
                    paint.fill = FillSpec::Solid(self.color(fill));
                }
                let sides = ["lnL", "lnR", "lnT", "lnB"];
                for (index, side) in sides.iter().enumerate() {
                    let line = tcpr.and_then(|tcpr| a_child(tcpr, side));
                    let solid = line.and_then(|line| a_child(line, "solidFill"));
                    if let Some(solid) =
                        solid.filter(|_| line.is_some_and(|line| a_child(line, "noFill").is_none()))
                    {
                        let color = self.color(solid);
                        let width = match line.and_then(|line| int_attr(line, "w")) {
                            Some(value) if value >= 0 => value as f64 / 12700.0,
                            _ => 1.0,
                        };
                        paint.borders[index] = Some((color, width));
                    } else if tcpr.is_none() && a_child(cell, "txBody").is_none() {
                        paint.borders[index] = Some((0x0000_00ff, 1.0));
                    }
                }
                let text = self.read_text_body(cell, true, slide_styles);
                cells.push(ParsedShape { paint, text });
            }
        }
        if cells.is_empty() {
            return Ok(None);
        }
        Ok(Some(cells))
    }

    fn read_background(
        &mut self,
        slide_part: &str,
        slide_document: &Document<'_>,
        slide_rels: &[Relationship],
        layout: Option<&(String, Rc<str>, Vec<Relationship>)>,
        master: Option<&(String, Rc<str>, Vec<Relationship>)>,
        control: Option<&Control<'_>>,
    ) -> Result<ShapePaint> {
        let mut background = ShapePaint {
            geometry: Geometry::Rect,
            width: 0.0,
            height: 0.0,
            matrix: IDENTITY,
            ..ShapePaint::default()
        };
        let mut fill =
            self.background_fill_from(slide_document, slide_part, slide_rels, control)?;
        if fill.is_none()
            && let Some((part, xml, rels)) = layout
        {
            let doc = Document::parse(xml.as_ref())
                .map_err(|_| Error::format(format!("Invalid PPTX XML part: {part}")))?;
            if let Some(value) = self.background_fill_from(&doc, part, rels, control)? {
                fill = Some(value);
            }
        }
        if fill.is_none()
            && let Some((part, xml, rels)) = master
        {
            let doc = Document::parse(xml.as_ref())
                .map_err(|_| Error::format(format!("Invalid PPTX XML part: {part}")))?;
            if let Some(value) = self.background_fill_from(&doc, part, rels, control)? {
                fill = Some(value);
            }
        }
        if let Some(value) = fill {
            background.fill = value;
        }
        Ok(background)
    }

    fn background_fill_from(
        &mut self,
        document: &Document<'_>,
        part: &str,
        rels: &[Relationship],
        control: Option<&Control<'_>>,
    ) -> Result<Option<FillSpec>> {
        let c_sld = p_child(document.root_element(), "cSld");
        let Some(bg) = c_sld.and_then(|value| p_child(value, "bg")) else {
            return Ok(None);
        };
        if let Some(props) = p_child(bg, "bgPr") {
            if let Some(fill_node) = props.children().find(roxmltree::Node::is_element) {
                if fill_node.tag_name().namespace() == Some(A_NS)
                    || fill_node.tag_name().namespace() == Some(AS_NS)
                {
                    return Ok(Some(self.parse_fill(fill_node, part, rels, control)?));
                }
                if matches!(
                    local(fill_node),
                    "noFill" | "solidFill" | "gradFill" | "blipFill"
                ) {
                    return Ok(Some(self.parse_fill(fill_node, part, rels, control)?));
                }
                self.diagnostics.invalid_color += 1;
            }
            return Ok(Some(FillSpec::None));
        }
        if let Some(bg_ref) = p_child(bg, "bgRef") {
            let previous = self.placeholder;
            match int_attr(bg_ref, "idx") {
                Some(index) if index >= 0 => {
                    if index != 0 && index != 1000 {
                        self.placeholder = self.color(bg_ref);
                        let mut found_fill = None;
                        if let Some(theme_xml) = self.theme_xml.clone()
                            && let Ok(doc) = Document::parse(theme_xml.as_ref())
                        {
                            let root = doc.root_element();
                            let list = a_child(root, "themeElements")
                                .and_then(|node| a_child(node, "fmtScheme"))
                                .and_then(|node| {
                                    a_child(
                                        node,
                                        if index >= 1001 {
                                            "bgFillStyleLst"
                                        } else {
                                            "fillStyleLst"
                                        },
                                    )
                                });
                            if let Some(list) = list {
                                let mut nth = if index >= 1001 {
                                    index - 1001
                                } else {
                                    index - 1
                                };
                                let mut node = list.children().find(roxmltree::Node::is_element);
                                while let Some(current) = node {
                                    if nth == 0 {
                                        let theme_rels =
                                            self.read_relationships_for(THEME_PART, true, control)?;
                                        found_fill = Some(self.parse_fill(
                                            current,
                                            THEME_PART,
                                            &theme_rels,
                                            control,
                                        )?);
                                        break;
                                    }
                                    nth -= 1;
                                    node = current.next_sibling_element();
                                }
                            }
                        }
                        self.placeholder = previous;
                        if found_fill.is_some() {
                            return Ok(found_fill);
                        }
                        self.diagnostics.invalid_color += 1;
                    }
                    return Ok(Some(FillSpec::None));
                }
                _ => {
                    self.diagnostics.invalid_color += 1;
                    return Ok(Some(FillSpec::None));
                }
            }
        }
        Ok(Some(FillSpec::None))
    }
}

fn placeholder<'a, 'input>(sp: Node<'a, 'input>) -> Option<Node<'a, 'input>> {
    let name = if local(sp) == "pic" {
        "nvPicPr"
    } else if local(sp) == "cxnSp" {
        "nvCxnSpPr"
    } else {
        "nvSpPr"
    };
    let nv = p_child(sp, name)?;
    let nv_pr = p_child(nv, "nvPr")?;
    p_child(nv_pr, "ph")
}

fn placeholder_type<'a>(ph: Node<'a, '_>) -> &'a str {
    attr(ph, "type").unwrap_or("obj")
}

fn placeholder_kind(kind: &str) -> usize {
    match kind {
        "title" | "ctrTitle" => 0,
        "body" | "obj" | "subTitle" => 1,
        _ => 2,
    }
}

#[derive(Clone)]
struct PlaceholderKey {
    kind_name: String,
    kind: usize,
    index: Option<i64>,
    indexed: bool,
    has_index: bool,
}

fn placeholder_key(ph: Node<'_, '_>) -> PlaceholderKey {
    let kind_name = placeholder_type(ph).to_owned();
    let kind = placeholder_kind(&kind_name);
    let index_attr = attr(ph, "idx");
    let index = index_attr.and_then(|value| integer(Some(value)));
    let indexed = index.is_some_and(|value| (0..=i64::from(u32::MAX)).contains(&value));
    PlaceholderKey {
        kind_name,
        kind,
        index,
        indexed,
        has_index: index_attr.is_some(),
    }
}

fn matching_placeholder_key<'a, 'input>(
    xml: &'a Document<'input>,
    key: &PlaceholderKey,
    master: bool,
) -> Option<Node<'a, 'input>> {
    let root = xml.root_element();
    if local(root) != if master { "sldMaster" } else { "sldLayout" } {
        return None;
    }
    let tree = p_child(p_child(root, "cSld")?, "spTree")?;
    let mut best = 0u8;
    let mut matched = None;
    for child in p_children(tree, "sp") {
        let Some(candidate_ph) = placeholder(child) else {
            continue;
        };
        let candidate = placeholder_type(candidate_ph);
        let candidate_kind = placeholder_kind(candidate);
        let rank = if candidate == key.kind_name.as_str() {
            2u8
        } else {
            u8::from(key.kind != 2 && key.kind == candidate_kind)
        };
        let candidate_idx_text = attr(candidate_ph, "idx").unwrap_or("0");
        let candidate_idx = integer(Some(candidate_idx_text));
        if key.indexed
            && (!master || rank != 0)
            && candidate_idx.is_some_and(|number| number == key.index.unwrap_or(-1))
        {
            return Some(child);
        }
        if (master || !key.has_index) && rank > best {
            best = rank;
            matched = Some(child);
        }
    }
    matched
}

fn parse_master_styles(
    parser: &mut Parser,
    master: Option<&Rc<str>>,
    default_text: &[PptxTextStyle],
) -> Result<[[PptxTextStyle; 9]; 3]> {
    let mut styles: [[PptxTextStyle; 9]; 3] =
        std::array::from_fn(|_| std::array::from_fn(|_| default_text[0].clone()));
    for (kind, values) in styles.iter_mut().enumerate() {
        for (level, value) in values.iter_mut().enumerate() {
            *value = default_text[level].clone();
            let _ = kind;
        }
    }
    let Some(xml) = master else {
        return Ok(styles);
    };
    let document =
        Document::parse(xml.as_ref()).map_err(|_| Error::format("Invalid PPTX master XML"))?;
    let root = document.root_element();
    if local(root) != "sldMaster" || !is_p(root) {
        return Ok(styles);
    }
    let Some(list) = p_child(root, "txStyles") else {
        return Ok(styles);
    };
    let tags = ["titleStyle", "bodyStyle", "otherStyle"];
    for (kind, tag) in tags.iter().enumerate() {
        let group = p_child(list, tag);
        for (level, style) in styles[kind].iter_mut().enumerate() {
            parser.text_list_style(style, group, level);
        }
    }
    Ok(styles)
}

fn format_warnings(d: &Diagnostics) -> Option<String> {
    fn push(message: &mut String, text: &str) {
        if message.len() + text.len() <= 255 {
            message.push_str(text);
        }
    }
    let mut message = String::from("PPTX warning: ");
    macro_rules! field {
        ($value:expr, $label:expr) => {
            if $value != 0 {
                push(&mut message, &format!(concat!($label, "={}; "), $value));
            }
        };
    }
    if d.table_grid_warning != 0 {
        push(
            &mut message,
            &format!(
                "table gridCol count/width mismatch or invalid dimensions={}; ",
                d.table_grid_warning
            ),
        );
    }
    if d.table_span_warning != 0 {
        push(
            &mut message,
            &format!("table span clipped/invalid={}; ", d.table_span_warning),
        );
    }
    if d.table_row_warning != 0 {
        push(
            &mut message,
            &format!("table row missing tc={}; ", d.table_row_warning),
        );
    }
    if d.table_height_warning != 0 {
        push(
            &mut message,
            &format!(
                "table overflow (no auto row height)={}; ",
                d.table_height_warning
            ),
        );
    }
    if d.table_style_warning != 0 {
        push(
            &mut message,
            &format!(
                "tableStyleId/firstRow/bandRow styling not applied={}; ",
                d.table_style_warning
            ),
        );
    }
    field!(d.invalid_utf8, "invalid UTF-8 skipped run(s)");
    field!(d.text_scale_warning, "invalid fontScale (100%)");
    field!(d.text_level_warning, "level>8 (clamped)");
    if d.skipped_slides != 0 {
        push(
            &mut message,
            &format!(
                "skipped {} slide reference(s) with missing or invalid parts; ",
                d.skipped_slides
            ),
        );
    }
    field!(d.missing_off_ext, "missing off/ext");
    field!(d.zero_extent, "chExt=0 (1:1)");
    field!(d.rotation, "ignored rotation");
    field!(d.depth, "depth>16");
    field!(d.invalid_color, "invalid color");
    field!(
        d.theme_warning,
        "missing theme1.xml/clrScheme (default theme)"
    );
    field!(d.invalid_alpha, "invalid alpha (opaque)");
    field!(d.image_warning, "missing/invalid image (gray)");
    field!(d.gradient_warning, "gradient fallback/invalid");
    field!(d.tile_warning, "unsupported tile (stretch)");
    field!(d.unsupported, "skipped pic/graphicFrame");
    if !d.fallback_shapes.is_empty() {
        push(
            &mut message,
            &format!("rect fallback={}", d.fallback_shapes.join(",")),
        );
    }
    if !d.font_fallbacks.is_empty() {
        push(
            &mut message,
            &format!("font fallback={}; ", d.font_fallbacks.join(",")),
        );
    }
    if !d.glyph_warnings.is_empty() {
        let mut first = true;
        for warning in &d.glyph_warnings {
            let prefix = if first { "missing glyph: " } else { "" };
            let addition = format!("{prefix}{warning}; ");
            if message.len() + addition.len() > 255 {
                break;
            }
            message.push_str(&addition);
            first = false;
        }
    }
    if message.len() > "PPTX warning: ".len() {
        Some(message)
    } else {
        None
    }
}

fn prepare_parser(
    parser: &mut Parser,
    parsed: Vec<ParsedSlide>,
    width: f64,
    height: f64,
) -> Result<(Vec<PreparedSlide>, Option<Arc<FontSet>>)> {
    let mut uses = Vec::new();
    for slide in &parsed {
        for item in &slide.items {
            match item {
                ParsedItem::Shape(shape) => {
                    if let Some(text) = &shape.text {
                        collect_font_uses(text, ScriptMode::Three, &mut uses);
                    }
                }
                ParsedItem::Table(cells) => {
                    for cell in cells {
                        if let Some(text) = &cell.text {
                            collect_font_uses(text, ScriptMode::Three, &mut uses);
                        }
                    }
                }
            }
        }
    }
    let mut fonts = FontContext::build(&uses, &mut parser.diagnostics, true, ScriptMode::Three)?;
    let font_set = fonts.font_set();
    let mut prepared = Vec::with_capacity(parsed.len());
    for mut slide in parsed {
        slide.background.width = width;
        slide.background.height = height;
        let mut items = Vec::with_capacity(slide.items.len());
        for item in slide.items {
            match item {
                ParsedItem::Shape(shape) => {
                    let text = match &shape.text {
                        Some(body) => Some(layout_body(
                            body,
                            shape.paint.width,
                            shape.paint.height,
                            false,
                            &mut fonts,
                            ScriptMode::Three,
                        )?),
                        None => None,
                    };
                    items.push(PreparedItem::Shape(PreparedShape {
                        paint: shape.paint,
                        text,
                    }));
                }
                ParsedItem::Table(cells) => {
                    let mut prepared_cells = Vec::with_capacity(cells.len());
                    for cell in cells {
                        let text = match &cell.text {
                            Some(body) => {
                                let layout = layout_body(
                                    body,
                                    cell.paint.width,
                                    cell.paint.height,
                                    true,
                                    &mut fonts,
                                    ScriptMode::Three,
                                )?;
                                if layout.content_height + body.insets[0] + body.insets[2]
                                    > cell.paint.height + 0.01
                                {
                                    parser.diagnostics.table_height_warning += 1;
                                }
                                Some(layout)
                            }
                            None => None,
                        };
                        prepared_cells.push(PreparedShape {
                            paint: cell.paint,
                            text,
                        });
                    }
                    items.push(PreparedItem::Table(prepared_cells));
                }
            }
        }
        prepared.push(PreparedSlide {
            label: slide.label,
            background: slide.background,
            items,
        });
    }
    Ok((prepared, font_set))
}

/// Opened PPTX slide deck implementing [`FixedDocument`].
pub struct PptxDocument {
    title: String,
    width: f64,
    height: f64,
    slides: Vec<PreparedSlide>,
    images: Vec<Bitmap>,
    font_set: Option<Arc<FontSet>>,
    warnings: Option<String>,
}

impl PptxDocument {
    /// Open a PPTX file from disk.
    pub fn open_path(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_path_with_control(path, None)
    }

    /// Open a PPTX file with optional cooperative cancellation.
    pub fn open_path_with_control(
        path: impl AsRef<Path>,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let path = path.as_ref();
        check_cancelled(control)?;
        let bytes = read_file_limited(path, Limits::MAX_INPUT)?;
        let title = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        Self::open_bytes(bytes, title, control)
    }

    /// Open a PPTX archive from memory with an empty fallback title.
    pub fn open_memory(data: &[u8]) -> Result<Self> {
        Self::open_memory_with_title(data, "", None)
    }

    /// Open a PPTX archive from memory with a title and optional cancellation.
    pub fn open_memory_with_title(
        data: &[u8],
        title: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        if data.len() as u64 > Limits::MAX_INPUT {
            return Err(Error::limit("PPTX input exceeds 128 MiB"));
        }
        Self::open_bytes(data.to_vec(), title, control)
    }

    fn open_bytes(bytes: Vec<u8>, title: &str, control: Option<&Control<'_>>) -> Result<Self> {
        check_cancelled(control)?;
        if !content_types_is_pptx(&bytes)? {
            return Err(Error::format(
                "PPTX presentation content type missing in [Content_Types].xml",
            ));
        }
        let package = Package::new(bytes)?;
        let mut parser = Parser {
            package,
            diagnostics: Diagnostics::default(),
            theme: Theme::default(),
            theme_xml: None,
            placeholder: 0x0000_00ff,
            images: Vec::new(),
            image_paths: HashMap::new(),
            shared: HashMap::new(),
            default_text: Vec::new(),
        };
        parser.package.check_archive(control)?;
        let presentation_xml = parser
            .xml_read(PRESENTATION, "presentation", false, control)?
            .ok_or_else(|| Error::format(format!("PPTX part missing: {PRESENTATION}")))?;
        let presentation = Document::parse(presentation_xml.as_ref())
            .map_err(|_| Error::format(format!("Invalid PPTX XML part: {PRESENTATION}")))?;
        let root = presentation.root_element();
        if local(root) != "presentation" || !is_p(root) {
            return Err(Error::format("Invalid PPTX presentation namespace"));
        }
        let relationships = parser.xml_read(PRESENTATION_RELS, "Relationships", true, control)?;
        let rels = if let Some(rels_xml) = relationships {
            let doc = Document::parse(rels_xml.as_ref()).map_err(|_| {
                Error::format(format!("Invalid PPTX XML part: {PRESENTATION_RELS}"))
            })?;
            read_relationships(&doc, PRESENTATION_RELS)?
        } else {
            Vec::new()
        };
        let mut width = 720.0f64;
        let mut height = 540.0f64;
        if let Some(size_node) = p_child(root, "sldSz")
            && let (Some(w), Some(h)) = (
                dimension(attr(size_node, "cx")),
                dimension(attr(size_node, "cy")),
            )
        {
            width = w;
            height = h;
        }
        let mut slide_parts = Vec::new();
        if let Some(list) = p_child(root, "sldIdLst") {
            let slide_count = p_children(list, "sldId").len();
            if slide_count > MAX_SLIDES {
                return Err(Error::limit("PPTX slides exceed 10000"));
            }
            for (index, slide_id) in p_children(list, "sldId").into_iter().enumerate() {
                poll_control(control, Stage::Read, index as u64, slide_count as u64)?;
                let id = rel_id(slide_id);
                let rel = find_relationship(&rels, id);
                let valid = rel.is_some_and(|rel| {
                    !rel.external
                        && (rel.kind == REL_SLIDE || rel.kind == REL_SLIDE_STRICT)
                        && target_path(PRESENTATION, &rel.target).is_some()
                });
                if !valid {
                    parser.diagnostics.skipped_slides += 1;
                    continue;
                }
                let rel = rel.expect("checked");
                let path = target_path(PRESENTATION, &rel.target).expect("checked");
                if !parser.package.has_member(&path) {
                    parser.diagnostics.skipped_slides += 1;
                    continue;
                }
                slide_parts.push(path);
            }
        }
        parser.default_text = vec![PptxTextStyle::default(); 9];
        {
            let presentation_doc = Document::parse(presentation_xml.as_ref())
                .map_err(|_| Error::format(format!("Invalid PPTX XML part: {PRESENTATION}")))?;
            let list = p_child(presentation_doc.root_element(), "defaultTextStyle");
            for level in 0..9 {
                let mut style = PptxTextStyle::default();
                parser.text_list_style(&mut style, list, level);
                parser.default_text[level] = style;
            }
        }
        parser.read_theme(control)?;
        let mut parsed_slides = Vec::with_capacity(slide_parts.len());
        for (page_index, slide_part) in slide_parts.iter().enumerate() {
            poll_control(
                control,
                Stage::Read,
                page_index as u64,
                slide_parts.len() as u64,
            )?;
            let slide_xml = parser
                .xml_read(slide_part, "sld", false, control)?
                .ok_or_else(|| Error::format(format!("PPTX part missing: {slide_part}")))?;
            let slide_doc = Document::parse(slide_xml.as_ref())
                .map_err(|_| Error::format(format!("Invalid PPTX XML part: {slide_part}")))?;
            let slide_root = slide_doc.root_element();
            if local(slide_root) != "sld" || !is_p(slide_root) {
                return Err(Error::format("Invalid PPTX slide namespace"));
            }
            let tree = p_child(slide_root, "cSld").and_then(|c| p_child(c, "spTree"));
            if let Some(tree) = tree {
                let mut count = 0usize;
                let mut stack = vec![tree];
                while let Some(node) = stack.pop() {
                    for child in node.children().filter(roxmltree::Node::is_element) {
                        if is_p(child)
                            && matches!(
                                local(child),
                                "sp" | "grpSp" | "cxnSp" | "pic" | "graphicFrame"
                            )
                        {
                            count += 1;
                            if count > MAX_SHAPES {
                                return Err(Error::limit(format!(
                                    "PPTX shapes exceed 10000 on slide {}",
                                    page_index + 1
                                )));
                            }
                        }
                        stack.push(child);
                    }
                }
            }
            let slide_rels = parser.read_relationships_for(slide_part, false, control)?;
            let layout_part = parser.related_part(
                slide_part,
                &slide_rels,
                &[REL_LAYOUT, REL_LAYOUT_STRICT],
                "sldLayout",
                control,
            )?;
            let layout_rels = if let Some((path, _)) = &layout_part {
                parser.read_relationships_for(path, true, control)?
            } else {
                Vec::new()
            };
            let master_part = if let Some((path, _)) = &layout_part {
                parser.related_part(
                    path,
                    &layout_rels,
                    &[REL_MASTER, REL_MASTER_STRICT],
                    "sldMaster",
                    control,
                )?
            } else {
                None
            };
            let master_rels = if let Some((path, _)) = &master_part {
                parser.read_relationships_for(path, true, control)?
            } else {
                Vec::new()
            };
            let layout_cached = layout_part
                .as_ref()
                .map(|(path, xml)| (path.clone(), Rc::clone(xml), layout_rels));
            let master_cached = master_part
                .as_ref()
                .map(|(path, xml)| (path.clone(), Rc::clone(xml), master_rels));
            let defaults = parser.default_text.clone();
            let slide_styles = parse_master_styles(
                &mut parser,
                master_cached.as_ref().map(|(_, xml, _)| xml),
                &defaults,
            )?;
            let background = {
                let layout_for_bg = layout_cached
                    .as_ref()
                    .map(|(path, xml, rels)| (path.clone(), Rc::clone(xml), rels.clone()));
                let master_for_bg = master_cached
                    .as_ref()
                    .map(|(path, xml, rels)| (path.clone(), Rc::clone(xml), rels.clone()));
                parser.read_background(
                    slide_part,
                    &slide_doc,
                    &slide_rels,
                    layout_for_bg.as_ref(),
                    master_for_bg.as_ref(),
                    control,
                )?
            };
            let mut items = Vec::new();
            if let Some(tree) = tree {
                let parents: [Option<Document<'_>>; 2] = [
                    layout_cached
                        .as_ref()
                        .and_then(|(_, xml, _)| Document::parse(xml.as_ref()).ok()),
                    master_cached
                        .as_ref()
                        .and_then(|(_, xml, _)| Document::parse(xml.as_ref()).ok()),
                ];
                parser.shape_tree(
                    &mut items,
                    &slide_doc,
                    tree,
                    IDENTITY,
                    0,
                    slide_part,
                    &slide_rels,
                    &parents,
                    &slide_styles,
                    control,
                )?;
            }
            parsed_slides.push(ParsedSlide {
                label: slide_part.clone(),
                background,
                items,
            });
            if page_index == 0 || page_index == 19 {}
        }
        let images: Vec<Bitmap> = parser
            .images
            .iter()
            .map(|image| {
                image.clone().unwrap_or_else(|| {
                    Bitmap::from_raw(1, 1, 4, 4, vec![0xcc, 0xcc, 0xcc, 255]).expect("gray")
                })
            })
            .collect();
        let (slides, font_set) = prepare_parser(&mut parser, parsed_slides, width, height)?;
        let warnings = format_warnings(&parser.diagnostics);
        // C stores legacy image slots even when decoding failed; only valid decoded
        // images are referenced by FillSpec::Image.
        poll_control(
            control,
            Stage::Read,
            slides.len() as u64,
            slides.len() as u64,
        )?;
        Ok(Self {
            title: title.to_owned(),
            width,
            height,
            slides,
            images,
            font_set,
            warnings,
        })
    }

    /// Diagnostic warning string produced while opening this presentation.
    #[must_use]
    pub fn warnings(&self) -> Option<&str> {
        self.warnings.as_deref()
    }

    fn render_inner(
        &self,
        page: usize,
        scale: f64,
        tile: Option<TileRect>,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        check_cancelled(control)?;
        poll_control(control, Stage::Render, 0, 1)?;
        self.slides
            .get(page)
            .ok_or_else(|| Error::argument("Invalid PPTX slide index"))?;
        let geometry = PageGeometry {
            bounds: [0.0, 0.0, self.width, self.height],
            unit_scale: 1.0,
            rotation: 0,
            y_down: true,
        };
        let base_view = Viewport::new(&geometry, scale)?;
        let view = match tile {
            Some(rect) => base_view.crop_tile(rect.x, rect.y, rect.width, rect.height)?,
            None => base_view,
        };
        let (pixel_w, pixel_h) = match tile {
            Some(rect) => {
                if rect.width == 0
                    || rect.height == 0
                    || rect.width > Limits::MAX_BITMAP_DIM
                    || rect.height > Limits::MAX_BITMAP_DIM
                {
                    return Err(Error::limit(format!(
                        "Fixed page bitmap dimensions exceed {}",
                        Limits::MAX_BITMAP_DIM
                    )));
                }
                (rect.width, rect.height)
            }
            None => view.pixel_size()?,
        };
        let mut canvas = Canvas::create(&CanvasConfig {
            width: pixel_w,
            height: pixel_h,
            channels: options.channels,
            background: options.background,
            mask_budget: options.layer_budget,
        })?;
        self.draw(page, view.matrix, &mut canvas, control)?;
        canvas.take()
    }

    /// Paint a prepared slide to a synchronous path and image sink.
    pub fn draw(
        &self,
        page: usize,
        matrix: [f64; 6],
        canvas: &mut dyn crate::PresentationSink,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        check_cancelled(control)?;
        let slide = self
            .slides
            .get(page)
            .ok_or_else(|| Error::argument("Invalid PPTX slide index"))?;

        draw_paint_shape(
            canvas,
            &slide.background,
            &self.images,
            self.font_set.as_deref(),
            None,
            matrix,
        )?;
        for (index, item) in slide.items.iter().enumerate() {
            poll_control(
                control,
                Stage::Render,
                index as u64,
                slide.items.len() as u64,
            )?;
            match item {
                PreparedItem::Shape(shape) => {
                    draw_paint_shape(
                        canvas,
                        &shape.paint,
                        &self.images,
                        self.font_set.as_deref(),
                        shape.text.as_ref(),
                        matrix,
                    )?;
                }
                PreparedItem::Table(cells) => {
                    for cell in cells {
                        if cell.paint.fill != FillSpec::None {
                            draw_paint_shape(
                                canvas,
                                &cell.paint,
                                &self.images,
                                self.font_set.as_deref(),
                                None,
                                matrix,
                            )?;
                        }
                    }
                    for cell in cells {
                        draw_cell_borders(canvas, &cell.paint, matrix)?;
                        if let Some(text) = &cell.text
                            && canvas.wants_paths()
                            && !text.glyphs.is_empty()
                        {
                            let combined =
                                exreader_core::viewport::multiply_matrix(matrix, cell.paint.matrix);
                            let path = crate::paint::geometry_path(
                                cell.paint.geometry,
                                cell.paint.width,
                                cell.paint.height,
                            );
                            crate::paint::clipped(canvas, &path, combined, |canvas| {
                                draw_text_layout(
                                    canvas,
                                    text,
                                    self.font_set.as_deref(),
                                    cell.paint.matrix,
                                    matrix,
                                )
                            })?;
                        }
                    }
                }
            }
        }
        poll_control(control, Stage::Render, 1, 1)
    }
}

impl FixedDocument for PptxDocument {
    fn title(&self) -> &str {
        &self.title
    }

    fn page_count(&self) -> usize {
        self.slides.len()
    }

    fn page_at(&self, page: usize) -> Result<FixedPage> {
        let slide = self
            .slides
            .get(page)
            .ok_or_else(|| Error::argument("Invalid PPTX slide index"))?;
        Ok(FixedPage {
            id: format!("page-{}", page + 1),
            label: slide.label.clone(),
            geometry: PageGeometry {
                bounds: [0.0, 0.0, self.width, self.height],
                unit_scale: 1.0,
                rotation: 0,
                y_down: true,
            },
        })
    }

    fn render(
        &self,
        page: usize,
        scale: f64,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        self.render_inner(page, scale, None, options, control)
    }

    fn render_tile(
        &self,
        page: usize,
        scale: f64,
        tile: TileRect,
        options: &RenderOptions,
        control: Option<&Control<'_>>,
    ) -> Result<Bitmap> {
        self.render_inner(page, scale, Some(tile), options, control)
    }

    fn load_text(&self, page: usize, _control: Option<&Control<'_>>) -> Result<FixedText> {
        if page >= self.slides.len() {
            return Err(Error::argument("Invalid PPTX slide index"));
        }
        Ok(FixedText::empty())
    }

    fn load_metadata(&self, _control: Option<&Control<'_>>) -> Result<Vec<MetadataEntry>> {
        Ok(Vec::new())
    }

    fn load_annotations(
        &self,
        page: usize,
        _control: Option<&Control<'_>>,
    ) -> Result<Vec<PageAnnotation>> {
        if page >= self.slides.len() {
            return Err(Error::argument("Invalid PPTX slide index"));
        }
        Ok(Vec::new())
    }
}
