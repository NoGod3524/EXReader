// SPDX-License-Identifier: MIT
//! PDF metrics and fallback encodings that cannot be obtained from outlines.
use super::{Array, Dict, Name, Object, Stream, TextRegion, UntypedIter};
use exreader_core::error::{Error, Limits, Result};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FontKind {
    Type1,
    TrueType,
    Type3,
    CidType0,
    CidType2,
    Other,
}

pub(crate) struct Metrics {
    pub(super) kind: FontKind,
    pub composite: bool,
    pub(super) identity_cid: bool,
    pub(super) embedded: bool,
    pub unicode_codes: bool,
    pub plot_labels: bool,
    pub hidden_bytes: bool,
    pub host_name: Option<String>,
    pub index_candidate: Option<u32>,
    pub extents: [f64; 2],
    pub(super) type3_quad: Option<[f64; 8]>,
    identity: Option<super::identity::Profile>,
    family: String,
    simple_widths: Option<Box<[f64; 256]>>,
    widths: Vec<(u32, u32, f64)>,
    default_width: f64,
    symbolic_latin: Option<bool>,
    differences: HashMap<u32, String>,
    explicit: HashMap<u32, String>,
    vertical_default: [f64; 2],
    vertical_ranges: Vec<(u32, u32, [f64; 3])>,
    latin_bounds: Option<Box<[[f64; 2]; 94]>>,
}
impl Metrics {
    pub(crate) fn read(dict: &Dict<'_>) -> Result<Self> {
        let family = dict
            .get::<Name<'_>>(b"BaseFont")
            .map(|n| n.as_str().to_owned())
            .unwrap_or_default();
        let family = family
            .split_once('+')
            .filter(|(tag, _)| tag.len() == 6)
            .map_or(family.as_str(), |(_, name)| name)
            .to_owned();
        let descendant = dict
            .get::<Array<'_>>(b"DescendantFonts")
            .and_then(|a| a.iter::<Dict<'_>>().next());
        let font = descendant.as_ref().unwrap_or(dict);
        let composite = descendant.is_some();
        let subtype = font.get::<Name<'_>>(b"Subtype");
        let kind = match subtype.as_deref() {
            Some(b"Type1" | b"MMType1") => FontKind::Type1,
            Some(b"TrueType") => FontKind::TrueType,
            Some(b"Type3") => FontKind::Type3,
            Some(b"CIDFontType0") => FontKind::CidType0,
            Some(b"CIDFontType2") => FontKind::CidType2,
            _ => FontKind::Other,
        };
        let encoding = dict.get::<Name<'_>>(b"Encoding");
        let identity_cid =
            composite && matches!(encoding.as_deref(), Some(b"Identity-H" | b"Identity-V"));
        let vertical_encoding = composite
            && (encoding.as_deref().is_some_and(|n| n.ends_with(b"-V"))
                || dict
                    .get::<Stream<'_>>(b"Encoding")
                    .and_then(|s| s.dict().get::<f64>(b"WMode"))
                    .is_some_and(|w| (0.5..=1.5).contains(&w)));
        let descriptor = font.get::<Dict<'_>>(b"FontDescriptor");
        let mut ascent = 800.0;
        let mut descent = -200.0;
        if let Some(desc) = descriptor.as_ref() {
            let mut oversized_box = false;
            if let Some(box_arr) = desc.get::<[f64; 4]>(b"FontBBox")
                && box_arr.iter().all(|v| v.is_finite() && v.abs() <= 1e7)
                && box_arr[0] <= box_arr[2]
                && box_arr[1] <= box_arr[3]
            {
                let height = box_arr[3] - box_arr[1];
                oversized_box = box_arr[2] - box_arr[0] > 2000.0
                    && (height > 2000.0 || (composite && height >= 1500.0));
                if box_arr[1] < box_arr[3] {
                    ascent = box_arr[3];
                    descent = box_arr[1];
                }
            }
            let metric = |key: &[u8]| {
                desc.get::<f64>(key)
                    .filter(|v| v.is_finite() && v.abs() <= Limits::MAX_COORD)
            };
            let explicit_ascent = metric(b"Ascent");
            let explicit_descent = metric(b"Descent");
            let mut a = explicit_ascent.unwrap_or(ascent);
            let mut d = explicit_descent.unwrap_or(descent);
            // Keep the declared midline and use one em for the logical text cell
            // only when both metrics repeat an oversized, centered font box.
            if oversized_box
                && (composite || kind == FontKind::TrueType)
                && !vertical_encoding
                && explicit_ascent == Some(ascent)
                && explicit_descent == Some(descent)
            {
                let center = a.midpoint(d);
                if center > 0.0 && center < 500.0 {
                    a = center + 500.0;
                    d = center - 500.0;
                }
            }
            if a > d {
                ascent = a;
                descent = d;
            }
        }
        let extents = [descent, ascent];
        let mut differences = HashMap::new();
        if let Some(entries) = dict
            .get::<Dict<'_>>(b"Encoding")
            .and_then(|enc| enc.get::<Array<'_>>(b"Differences"))
        {
            let mut at = 0;
            for entry in entries.iter::<Object<'_>>() {
                match entry {
                    Object::Number(n) => at = n.as_f64() as u32,
                    Object::Name(n) if at <= 255 => {
                        differences.insert(at, n.as_str().to_owned());
                        at += 1;
                    }
                    _ => {}
                }
            }
        }
        let mut explicit = HashMap::new();
        if !differences.is_empty()
            && let Some(cmap) = dict.get::<Stream<'_>>(b"ToUnicode")
            && let Ok(data) = cmap.decoded_data()
        {
            // Preserve explicit empty mappings. The generic cmap resolver
            // otherwise treats them as absent and consults the glyph name.
            let mut iter = UntypedIter::new(&data);
            while let Some(op) = iter.next() {
                if &**op.operator != b"endbfchar" {
                    continue;
                }
                let mut args = op.operands();
                while let (Some(Object::String(key)), Some(Object::String(value))) =
                    (args.next(), args.next())
                {
                    if key.as_bytes().len() != 1 || value.as_bytes().len() > 512 {
                        continue;
                    }
                    let key = u32::from(key.as_bytes()[0]);
                    let units: Vec<_> = value
                        .as_bytes()
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_be_bytes([c[0], c[1]]))
                        .collect();
                    if let Ok(s) = String::from_utf16(&units) {
                        explicit.insert(key, s);
                    }
                }
            }
        }
        let symbolic_latin = symbolic_latin(dict, &family);
        let unicode_codes = !dict.contains_key(b"ToUnicode")
            && dict.get::<Name<'_>>(b"Encoding").is_some_and(|name| {
                let encoding = name.as_str();
                encoding.starts_with("Uni")
                    && (encoding.contains("-UTF16-") || encoding.contains("-UCS2-"))
            });
        // Some Type 3 export tools use zero-padded glyph indices rather
        // than Unicode values. Require a continuous ASCII run with the
        // standard 3-glyph TrueType prefix, never infer from a lone name.
        if dict
            .get::<Name<'_>>(b"Subtype")
            .is_some_and(|n| n.as_ref() == b"Type3")
            && differences.len() >= 3
            && differences.iter().all(|(&code, name)| {
                (32..=126).contains(&code) && name == &format!("uni{:08X}", code - 29)
            })
        {
            for &code in differences.keys() {
                explicit
                    .entry(code)
                    .or_insert_with(|| char::from(code as u8).to_string());
            }
        }

        let mut widths = vec![];
        if let Some(array) = font.get::<Array<'_>>(b"W") {
            let mut entries = array.iter::<Object<'_>>();
            while let Some(Object::Number(first)) = entries.next() {
                let start = first.as_f64() as u32;
                match entries.next() {
                    Some(Object::Number(last)) => {
                        if let Some(Object::Number(width)) = entries.next() {
                            widths.push((start, last.as_f64() as u32, width.as_f64()));
                        }
                    }
                    Some(Object::Array(values)) => {
                        for (i, width) in values.iter::<f64>().enumerate() {
                            if widths.len() >= Limits::MAX_ITEMS {
                                return Err(Error::limit("PDF CID width limit"));
                            }
                            let code = start.saturating_add(i as u32);
                            widths.push((code, code, width));
                        }
                    }
                    _ => break,
                }
                if widths.len() > Limits::MAX_ITEMS {
                    return Err(Error::limit("PDF CID width limit"));
                }
            }
        }
        widths.sort_unstable_by_key(|record| record.0);
        let mut vertical_ranges = vec![];
        if let Some(array) = font.get::<Array<'_>>(b"W2") {
            let mut entries = array.iter::<Object<'_>>();
            let mut push = |start, end, w, vx, vy| {
                if vertical_ranges.len() >= Limits::MAX_ITEMS {
                    return Err(Error::limit("PDF vertical metrics limit"));
                }
                vertical_ranges.push((start, end, [w, vx, vy]));
                Ok(())
            };
            while let Some(Object::Number(n)) = entries.next() {
                let start = n.as_f64() as u32;
                match entries.next() {
                    Some(Object::Array(values)) => {
                        let mut items = values.iter::<f64>();
                        let mut code = start;
                        while let (Some(w), Some(x), Some(y)) =
                            (items.next(), items.next(), items.next())
                        {
                            push(code, code, w, x, y)?;
                            code = code.saturating_add(1);
                        }
                    }
                    Some(Object::Number(last)) => {
                        if let (
                            Some(Object::Number(w)),
                            Some(Object::Number(x)),
                            Some(Object::Number(y)),
                        ) = (entries.next(), entries.next(), entries.next())
                        {
                            push(
                                start,
                                last.as_f64() as u32,
                                w.as_f64(),
                                x.as_f64(),
                                y.as_f64(),
                            )?;
                        }
                    }
                    _ => break,
                }
            }
        }
        let type3 = if kind == FontKind::Type3 {
            dict.get::<[f64; 6]>(b"FontMatrix")
                .zip(dict.get::<[f64; 4]>(b"FontBBox"))
        } else {
            None
        };
        if let Some((matrix, bbox)) = type3 {
            super::type3::supplement(dict, matrix, bbox, &differences, &mut explicit);
        }
        let type3_quad = type3.and_then(|(matrix, mut bbox)| {
            if !matrix.iter().all(|v| v.is_finite()) || !bbox.iter().all(|v| v.is_finite()) {
                return None;
            }
            // With a reflected vertical axis some producers list y in page order.
            // Normalize the box only. The glyph still uses the original matrix.
            if bbox[1] > bbox[3]
                && matrix[0] > 0.0
                && matrix[1] == 0.0
                && matrix[2] == 0.0
                && matrix[3] < 0.0
            {
                bbox.swap(1, 3);
            }
            if bbox[0] > bbox[2] || bbox[1] > bbox[3] {
                return None;
            }
            let m = matrix.map(|v| v * 1000.0);
            let xs = [bbox[0], bbox[2], bbox[2], bbox[0]];
            let ys = [bbox[1], bbox[1], bbox[3], bbox[3]];
            let mut quad = [0.0; 8];
            for i in 0..4 {
                quad[i * 2] = m[0] * xs[i] + m[2] * ys[i] + m[4];
                quad[i * 2 + 1] = m[1] * xs[i] + m[3] * ys[i] + m[5];
            }
            Some(quad)
        });
        let simple_widths = if !composite
            && let (Some(values), Some(first), Some(last)) = (
                dict.get::<Array<'_>>(b"Widths"),
                dict.get::<f64>(b"FirstChar"),
                dict.get::<f64>(b"LastChar"),
            )
            && first.fract() == 0.0
            && last.fract() == 0.0
            && (0.0..=255.0).contains(&first)
            && (0.0..=255.0).contains(&last)
            && first <= last
        {
            let missing = descriptor
                .as_ref()
                .and_then(|d| d.get::<f64>(b"MissingWidth"))
                .filter(|v| v.is_finite() && v.abs() <= 1e7)
                .unwrap_or(0.0);
            let mut table = Box::new([missing; 256]);
            let start = first as usize;
            let end = last as usize;
            let mut valid = true;
            for (i, w) in values.iter::<f64>().take(end - start + 1).enumerate() {
                if !w.is_finite() || w.abs() > 1e7 {
                    valid = false;
                    break;
                }
                table[start + i] = w;
            }
            if valid {
                if let Some((matrix, _)) = type3 {
                    let scale = matrix[0] * 1000.0;
                    for w in &mut *table {
                        *w *= scale;
                    }
                }
                Some(table)
            } else {
                None
            }
        } else {
            None
        };
        let mapped = dict.contains_key(b"ToUnicode");
        let embedded = descriptor.as_ref().is_some_and(|d| {
            [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"]
                .iter()
                .any(|k| d.contains_key(k))
        });
        // A Type 1 program can supply its own encoding when the PDF
        // omits /Encoding. Only fill verified gaps in a partial CMEX
        // ToUnicode map, never an explicit destination. Override ambiguous
        // Adobe names for math fonts whose conventions we understand.
        if kind == FontKind::Type1
            && !dict.contains_key(b"Encoding")
            && math_family(&family)
            && (!mapped || family.trim_end_matches(|c: char| c.is_ascii_digit()) == "CMEX")
            && let Some(coverage) = program_coverage(dict)
            && let Some(stream) = descriptor
                .as_ref()
                .and_then(|d| d.get::<Stream<'_>>(b"FontFile"))
            && let Ok(data) = stream.decoded_data()
            && data.len() <= exreader_core::document::MAX_RESOURCE_BYTES
            && let Ok(face) = skrifa::raw::ps::type1::Type1Font::new(&data)
            && let Some(encoding) = face.encoding()
        {
            for code in 0..=u8::MAX {
                if !coverage[usize::from(code)]
                    && let Some(name) = encoding.glyph_name(code)
                    && let Some(ch) = math_symbol(&family, name)
                {
                    explicit.insert(u32::from(code), ch.to_string());
                }
            }
        }
        let font_file2 = || {
            descriptor
                .as_ref()
                .and_then(|d| d.get::<Stream<'_>>(b"FontFile2"))
                .and_then(|s| s.decoded_data().ok())
        };
        if mapped
            && composite
            && let Some(data) = font_file2().as_deref()
            && let Some(face) = super::alternates::face(data, &family)
        {
            explicit.extend(super::alternates::repair(dict, font, &face)?);
        }
        let latin_bounds = if kind == FontKind::TrueType && embedded {
            let [lo, hi] = extents;
            let center = lo.midpoint(hi);
            let flags = descriptor
                .as_ref()
                .and_then(|d| d.get::<u32>(b"Flags"))
                .unwrap_or(0);
            let cap_height = descriptor
                .as_ref()
                .and_then(|d| d.get::<f64>(b"CapHeight"))
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or_else(|| standard_cap_height(&family));
            let win_ansi = encoding.as_deref() == Some(b"WinAnsiEncoding")
                || dict
                    .get::<Dict<'_>>(b"Encoding")
                    .and_then(|e| e.get::<Name<'_>>(b"BaseEncoding"))
                    .as_deref()
                    == Some(b"WinAnsiEncoding")
                || (!dict.contains_key(b"Encoding") && (flags & 4) == 0);
            if hi - lo >= 1500.0
                && hi > 1000.0
                && center > 0.0
                && center < 500.0
                && cap_height > 0.0
                && cap_height <= center + 500.0
                && (flags & 4) == 0
                && win_ansi
                && let Some(data) = font_file2().as_deref()
            {
                compute_latin_bounds(data, &family, extents, &differences)
            } else {
                None
            }
        } else {
            None
        };
        Ok(Self {
            identity: if identity_cid && !embedded && super::identity::declared_japan(dict, font) {
                Some(super::identity::Profile::Adobe)
            } else if identity_cid && !mapped && embedded {
                descriptor
                    .as_ref()
                    .and_then(|d| super::identity::identify(dict, font, d))
            } else {
                None
            },
            kind,
            composite,
            identity_cid,
            embedded,
            host_name: embedded
                .then(|| {
                    descendant
                        .as_ref()
                        .and_then(|f| f.get::<Name<'_>>(b"BaseFont"))
                        .map(|n| n.as_str().to_owned())
                })
                .flatten()
                .map(|name| {
                    name.split_once('+')
                        .filter(|(prefix, _)| {
                            prefix.len() == 6 && prefix.bytes().all(|b| b.is_ascii_uppercase())
                        })
                        .map_or(name.as_str(), |(_, family)| family)
                        .to_owned()
                }),
            hidden_bytes: family == "Times-Roman"
                && subtype.as_deref() == Some(b"Type1")
                && !embedded
                && !mapped
                && !dict.contains_key(b"Encoding"),
            plot_labels: mapped
                && subtype.as_deref() == Some(b"CIDFontType2")
                && encoding.as_deref() == Some(b"Identity-H"),
            index_candidate: font
                .get::<f64>(b"FirstChar")
                .filter(|v| {
                    mapped
                        && embedded
                        && subtype.as_deref() == Some(b"TrueType")
                        && encoding.as_deref() == Some(b"WinAnsiEncoding")
                        && (0.0..32.).contains(v)
                })
                .map(|v| v as u32),
            type3_quad,
            family,
            simple_widths,
            symbolic_latin,
            widths,
            default_width: font.get::<f64>(b"DW").unwrap_or(1000.),
            unicode_codes,
            extents,
            differences,
            explicit,
            vertical_default: font.get::<[f64; 2]>(b"DW2").unwrap_or([880., -1000.]),
            vertical_ranges,
            latin_bounds,
        })
    }

    /// An explicit CID width may be used to fit ink, unlike an implicit DW.
    pub(crate) fn declared_width(&self, code: u32) -> Option<f64> {
        if !self.identity_cid {
            return None;
        }
        let end = self.widths.partition_point(|row| row.0 <= code);
        self.widths[..end]
            .last()
            .filter(|row| row.1 >= code)
            .map(|row| row.2)
    }

    pub(super) fn width(&self, code: u32) -> f64 {
        let end = self.widths.partition_point(|row| row.0 <= code);
        self.widths[..end]
            .last()
            .filter(|row| row.1 >= code)
            .map_or(self.default_width, |row| row.2)
    }

    pub(super) fn advance_width(&self, code: u32, fallback: f64) -> f64 {
        if self.composite {
            if self.identity_cid {
                self.width(code)
            } else if self.widths.is_empty() {
                self.default_width
            } else {
                fallback
            }
        } else if let Some(table) = self.simple_widths.as_deref()
            && code <= 255
        {
            table[code as usize]
        } else {
            fallback
        }
    }

    pub(super) fn needs_type1_bounds(&self) -> bool {
        self.kind == FontKind::Type1
            && self.embedded
            && self.extents[0] < -1500.0
            && self.extents[1] > 0.0
            && self.extents[1] - self.extents[0] > 2000.0
    }

    pub(super) fn latin_extents(&self, code: u32, text: &str) -> Option<[f64; 2]> {
        let table = self.latin_bounds.as_deref()?;
        if (33..=126).contains(&code)
            && text.len() == 1
            && u32::from(text.as_bytes()[0]) == code
            && !self.differences.contains_key(&code)
        {
            Some(table[(code - 33) as usize])
        } else {
            None
        }
    }

    pub(crate) fn vertical(&self, code: u32, advance: f64) -> [f64; 3] {
        let [vy, step] = self.vertical_default;
        self.vertical_ranges
            .iter()
            .find(|(lo, hi, _)| (*lo..=*hi).contains(&code))
            .map_or([step, advance / 2., vy], |(_, _, record)| *record)
    }

    pub(super) fn split_japan_cid(&self) -> bool {
        !self.embedded && self.identity == Some(super::identity::Profile::Adobe)
    }

    pub(super) fn decode(&self, code: u32, text: &mut String) -> Option<u8> {
        if text == "\u{fffd}"
            && let Some(scalar) = self.identity.and_then(|profile| profile.lookup(code))
        {
            *text = scalar.to_string();
            return None;
        }
        if let Some(trusted) = self.symbolic_latin {
            *text = if trusted && (32..=126).contains(&code) {
                (code as u8 as char).to_string()
            } else {
                "\u{fffd}".to_owned()
            };
            return None;
        }
        if let Some(mapped) = self.explicit.get(&code)
            && mapped != "\0"
        {
            text.clone_from(mapped);
            return None;
        }
        let name = self.differences.get(&code)?;
        if name.starts_with("char") {
            if matches!(self.family.as_str(), "xnsh14" | "xnsh14bf")
                && code > 0
                && name == &format!("char{code:02x}")
            {
                return Some(code as u8);
            }
            *text = String::from("\u{fffd}");
        } else if let Some(mapped) = symbol(&self.family, name, code) {
            *text = mapped.to_string();
        }
        None
    }
}

// A partial ToUnicode stream leaves gaps. Explicit destinations, including
// empty strings and ranges, always take priority over the program's names.
// Reject ambiguous or inherited coverage instead of inferring missing codes.
fn simple_coverage(bytes: &[u8]) -> Option<[bool; 256]> {
    // Page operators have a small operand-stack limit. A legal bfchar
    // block can have 100 pairs, so parse the complete operand vectors.
    if bytes.len() > Limits::MAX_PAGE_STRING_BYTES {
        return None;
    }
    let mut coverage = [false; 256];
    let mut pending = None;
    for op in lopdf::content::Content::decode(bytes).ok()?.operations {
        match op.operator.as_str() {
            "usecmap" => return None,
            "beginbfrange" | "beginbfchar" => {
                let [lopdf::Object::Integer(count)] = op.operands.as_slice() else {
                    return None;
                };
                if pending.is_some() || !(0..=100).contains(count) {
                    return None;
                }
                pending = Some((op.operator == "beginbfrange", *count as usize));
            }
            "endbfrange" | "endbfchar" => {
                let (range, count) = pending.take()?;
                let width = if range { 3 } else { 2 };
                if range != (op.operator == "endbfrange") || op.operands.len() != count * width {
                    return None;
                }
                for entry in op.operands.chunks_exact(width) {
                    let &[lo] = entry[0].as_str().ok()? else {
                        return None;
                    };
                    let hi = if range {
                        let &[hi] = entry[1].as_str().ok()? else {
                            return None;
                        };
                        hi
                    } else {
                        lo
                    };
                    if hi < lo
                        || !matches!(
                            entry.last()?,
                            lopdf::Object::String(..) | lopdf::Object::Array(_)
                        )
                    {
                        return None;
                    }
                    coverage[usize::from(lo)..=usize::from(hi)].fill(true);
                }
            }
            _ if pending.is_some() => return None,
            _ => {}
        }
    }
    (pending.is_none() && coverage.iter().any(|v| *v)).then_some(coverage)
}
fn program_coverage(dict: &Dict<'_>) -> Option<[bool; 256]> {
    if !dict.contains_key(b"ToUnicode") {
        return Some([false; 256]);
    }
    let stream = dict.get::<Stream<'_>>(b"ToUnicode")?;
    if stream.dict().contains_key(b"UseCMap") {
        return None;
    }
    simple_coverage(&stream.decoded_data().ok()?)
}

fn math_family(family: &str) -> bool {
    matches!(
        family.trim_end_matches(|c: char| c.is_ascii_digit()),
        "MSAM"
            | "MSBM"
            | "CMSY"
            | "CMBSY"
            | "Cmsy"
            | "CMMI"
            | "CMMIB"
            | "wasy"
            | "CMEX"
            | "LMMathExtension10-Regular"
            | "txexs"
            | "txexas"
    )
}

fn math_symbol(family: &str, name: &str) -> Option<char> {
    if !math_family(family) {
        return None;
    }
    let family = family.trim_end_matches(|c: char| c.is_ascii_digit());
    if matches!(
        family,
        "CMEX" | "LMMathExtension10-Regular" | "txexs" | "txexas"
    ) {
        return Some(match name.split('.').next()? {
            "bracehtipdownleft" | "bracehtipdownright" => '⏞',
            "bracehtipupleft" | "bracehtipupright" => '⏟',
            "bracehext" => '⎯',
            "hatwide" | "hatwider" | "hatwidest" => '\u{0302}',
            "tildewide" | "tildewider" | "tildewidest" => '\u{0303}',
            _ => return None,
        });
    }
    Some(match name {
        "epsilon1" => 'ϵ',
        "vector" => '\u{20d7}',
        "negationslash" => '\u{0338}',
        "tildewide" => '\u{0303}',
        "prime" => '′',
        "star" => '⋆',
        "lscript" => 'ℓ',
        "lessmuch" => '≪',
        "greatermuch" => '≫',
        "circledivide" => '⊘',
        "circledot" => '⊙',
        "circlering" => '⊚',
        "bardbl" => '∥',
        "diamondmath" => '⋄',
        "square" => '□',
        "squaresolid" => '■',
        "check" => '✓',
        "triangleright" => '▹',
        "triangleleft" => '◃',
        "triangle" => '△',
        "trianglesolid" => '▲',
        "triangleinv" => '▽',
        _ => return None,
    })
}

fn symbol(family: &str, name: &str, code: u32) -> Option<char> {
    if let Some(ch) = math_symbol(family, name) {
        return Some(ch);
    }
    let bad = '\u{fffd}';
    let family = family.trim_end_matches(|c: char| c.is_ascii_digit());
    let ch = match (family, name) {
        ("CMSY", "minus") => '\u{2212}',
        ("CMEX", "summationdisplay" | "summationtext") => '\u{2211}',
        ("CMSY", "angbracketleft") => '\u{27e8}',
        ("CMSY", "circleminus") => '\u{2296}',
        ("CMSY", "floorright") => '\u{230b}',
        ("CMSY", "ceilingleft") => '\u{2308}',
        ("MSAM", "square") => '\u{25a1}',
        ("Dingbats" | "ZapfDingbats", "a19") => '\u{2713}',
        ("LINE", "a8") if code == 8 => '\u{2571}',
        ("LINE", "a88") if code == 88 => '\u{2572}',
        ("LINE", "a9") if code == 9 => '\u{2199}',
        ("LINE", "a18") if code == 18 => '\u{2197}',
        ("LINE", "a82") if code == 82 => '\u{2198}',
        ("wasy", "varint" | "dispvarint") => '\u{222b}',
        ("wasy", "varoint" | "dispvaroint") => '\u{222e}',
        ("MT2EXA", "NUL") | ("LMMathExtension10-Regular" | "CMEX", "parenleftbig") => '(',
        ("MT2EXA", "SOH") => ')',
        (f, "radicallow") if f.starts_with("MathDesign-") => '\u{221a}',
        (f, n)
            if f.starts_with("MathDesign-")
                && n.starts_with("parenleftbig")
                && n[12..].parse::<u8>().is_ok_and(|v| v <= 5) =>
        {
            '('
        }
        (
            _,
            "summationdisplay" | "summationtext" | "square" | "floorright" | "varint" | "NUL"
            | "SOH" | "a19",
        )
        | ("LINE", _) => bad,
        (_, n) if n.starts_with("parenleftbig") || n.starts_with("summation") => bad,
        _ => return None,
    };
    Some(ch)
}

pub(super) fn arabic(parts: &[(u8, TextRegion)]) -> Option<Vec<(String, TextRegion)>> {
    if parts.len() > 128 {
        return None;
    }
    let is_mark = |c| matches!(c, 9..=21 | 46);
    let mut letters = Vec::new();
    for &(stem, region) in parts {
        if is_mark(stem) {
            continue;
        }
        let [x, y, x2, _, _, top, _, _] = region.quad;
        let height = top - y;
        if x2 <= x || height <= 0. {
            return None;
        }
        let mut accent = None;
        let mut vowel = None;
        let mut dots = None;
        for &(mark, m) in parts {
            if !is_mark(mark) || (m.quad[0] - x).abs() > height * 0.2 {
                continue;
            }
            let up = m.quad[1] > y;
            let old = match mark {
                13 | 14 => accent.replace(if mark == 14 {
                    '\u{622}'
                } else if up {
                    '\u{623}'
                } else {
                    '\u{625}'
                }),
                11 | 12 | 15 | 21 => vowel.replace(match mark {
                    11 if up => '\u{64e}',
                    11 => '\u{650}',
                    12 => '\u{64f}',
                    15 => '\u{651}',
                    _ => '\u{652}',
                }),
                _ => {
                    if matches!(mark, 10 | 46) == up || dots.replace(mark).is_some() {
                        return None;
                    }
                    None
                }
            };
            if old.is_some() {
                return None;
            }
        }
        let stem_char = match (stem, dots.unwrap_or(0)) {
            (64 | 65, 0) => accent.unwrap_or('\u{627}'),
            _ if accent.is_some() => return None,
            (72..=75 | 30 | 31 | 230 | 231, 46) => '\u{628}',
            (72..=75 | 30 | 31 | 230 | 231, 16) => '\u{62a}',
            (72..=75 | 30 | 31 | 230 | 231, 17) => '\u{62b}',
            (74 | 75 | 30 | 31 | 230 | 231 | 224 | 225, 9) => '\u{646}',
            (74 | 75 | 30 | 31 | 230 | 231 | 248..=250, 10) => '\u{64a}',
            (248..=250, 0) => '\u{649}',
            (80 | 81, 0) => '\u{631}',
            (80 | 81, 9) => '\u{632}',
            (88 | 89, 0) => '\u{62f}',
            (88 | 89, 9) => '\u{630}',
            (104..=107, 0) => '\u{62d}',
            (104..=107, 9) => '\u{62e}',
            (104..=107, 46) => '\u{62c}',
            (128..=131, 0) => '\u{633}',
            (128..=131, 17) => '\u{634}',
            (144..=147, 0) => '\u{635}',
            (144..=147, 9) => '\u{636}',
            (160..=163, 0) => '\u{637}',
            (160..=163, 9) => '\u{638}',
            (168..=171, 0) => '\u{639}',
            (168..=171, 9) => '\u{63a}',
            (44, 0) => '\u{60c}',
            (90, 0) => '\u{621}',
            (188..=191, 0) => '\u{643}',
            (200..=203, 0) => '\u{644}',
            (208..=211 | 213, 0) => '\u{645}',
            (232..=235, 0) => '\u{647}',
            (240 | 241, 0) => '\u{648}',
            _ => return None,
        };
        let mut value = stem_char.to_string();
        value.extend(vowel);
        letters.push((value, region));
    }
    if letters.is_empty() {
        return None;
    }
    letters.sort_by(|a, b| b.1.quad[0].total_cmp(&a.1.quad[0]));
    Some(letters)
}

// An embedded Microsoft symbol subtable can reuse ASCII positions in the
// private-use area. Recover Latin only when the independent Mac Roman cmap
// agrees on every declared character code, including the glyph identities.
fn symbolic_latin(dict: &Dict<'_>, family: &str) -> Option<bool> {
    use skrifa::raw::TableProvider as _;
    if dict.contains_key(b"Encoding") || dict.contains_key(b"ToUnicode") {
        return None;
    }
    let desc = dict.get::<Dict<'_>>(b"FontDescriptor")?;
    if desc.get::<u32>(b"Flags")? & 4 == 0 {
        return None;
    }
    let stream = desc.get::<Stream<'_>>(b"FontFile2")?;
    let bytes = stream.decoded_data().ok()?;
    let face = skrifa::FontRef::new(&bytes).ok()?;
    let cmap = face.cmap().ok()?;
    let table = |platform: u16| {
        cmap.encoding_records()
            .iter()
            .position(|rec| rec.platform_id() as u16 == platform && rec.encoding_id() == 0)
            .and_then(|i| cmap.subtable(u16::try_from(i).ok()?).ok())
    };
    let windows = table(3)?;
    let Some(mac) = table(1) else {
        return Some(false);
    };
    let first = dict.get::<u32>(b"FirstChar")?;
    let last = dict.get::<u32>(b"LastChar")?;
    let latin = [
        "Arial",
        "TimesNewRoman",
        "CourierNew",
        "Calibri",
        "Verdana",
        "Tahoma",
        "Helvetica",
    ]
    .iter()
    .any(|name| family.starts_with(name));
    Some(
        latin
            && first <= last
            && last <= 255
            && (first..=last).all(|code| {
                let id = mac.map_codepoint(code);
                id.is_some() && windows.map_codepoint(0xf000 + code) == id
            }),
    )
}

fn standard_cap_height(name: &str) -> f64 {
    match name {
        "Helvetica" | "Helvetica-Bold" | "Helvetica-Oblique" | "Helvetica-BoldOblique" => 718.0,
        "Courier" | "Courier-Bold" | "Courier-Oblique" | "Courier-BoldOblique" => 562.0,
        "Times-Roman" => 662.0,
        "Times-Italic" => 653.0,
        "Times-Bold" => 676.0,
        "Times-BoldItalic" => 669.0,
        _ => 0.0,
    }
}

fn compute_latin_bounds(
    data: &[u8],
    family: &str,
    extents: [f64; 2],
    differences: &HashMap<u32, String>,
) -> Option<Box<[[f64; 2]; 94]>> {
    use skrifa::MetadataProvider as _;
    use skrifa::instance::{LocationRef, Size};
    use skrifa::outline::{DrawSettings, OutlinePen};
    use skrifa::raw::TableProvider as _;

    struct YBounds {
        min_y: f64,
        max_y: f64,
        has_point: bool,
    }
    impl YBounds {
        fn include(&mut self, y: f32) {
            let y = f64::from(y);
            if self.has_point {
                self.min_y = self.min_y.min(y);
                self.max_y = self.max_y.max(y);
            } else {
                self.min_y = y;
                self.max_y = y;
                self.has_point = true;
            }
        }
    }
    impl OutlinePen for YBounds {
        fn move_to(&mut self, _: f32, y: f32) {
            self.include(y);
        }
        fn line_to(&mut self, _: f32, y: f32) {
            self.include(y);
        }
        fn quad_to(&mut self, _: f32, cy: f32, _: f32, y: f32) {
            self.include(cy);
            self.include(y);
        }
        fn curve_to(&mut self, _: f32, cy1: f32, _: f32, cy2: f32, _: f32, y: f32) {
            self.include(cy1);
            self.include(cy2);
            self.include(y);
        }
        fn close(&mut self) {}
    }

    let face = super::alternates::face(data, family)?;
    let upem = f64::from(face.head().ok()?.units_per_em());
    if upem <= 0.0 {
        return None;
    }
    let scale = 1000.0 / upem;
    let [lo, hi] = extents;
    let center = lo.midpoint(hi);
    let charmap = face.charmap();
    let loca = face.loca(None).ok();
    let glyf = face.glyf().ok();
    let outlines = face.outline_glyphs();
    let mut table = Box::new([extents; 94]);
    let mut changed = false;
    for code in 33u32..=126 {
        if differences.contains_key(&code) {
            continue;
        }
        let Some(gid) = charmap.map(code) else {
            continue;
        };
        if gid.to_u32() == 0 {
            continue;
        }
        let y_range = loca
            .as_ref()
            .zip(glyf.as_ref())
            .and_then(|(l, g)| l.get_glyf(gid, g).ok().flatten())
            .map(|g| (f64::from(g.y_min()) * scale, f64::from(g.y_max()) * scale))
            .or_else(|| {
                let outline = outlines.get(gid)?;
                let mut pen = YBounds {
                    min_y: 0.0,
                    max_y: 0.0,
                    has_point: false,
                };
                outline
                    .draw(
                        DrawSettings::unhinted(Size::unscaled(), LocationRef::default()),
                        &mut pen,
                    )
                    .ok()?;
                pen.has_point
                    .then_some((pen.min_y * scale, pen.max_y * scale))
            });
        if let Some((a, b)) = y_range
            && a < b
            && a >= lo
            && b <= hi
        {
            let half = 500.0_f64.max((center - a).max(b - center));
            table[(code - 33) as usize] = [center - half, center + half];
            changed = true;
        }
    }
    changed.then_some(table)
}

#[cfg(test)]
mod coverage_tests {
    use super::simple_coverage;
    #[test]
    fn full_bfchar_block_does_not_hit_page_operand_limit() {
        let mut data = String::from("100 beginbfchar ");
        for code in 0..100 {
            use std::fmt::Write as _;
            write!(data, "<{code:02x}> <0041> ").unwrap();
        }
        data.push_str("endbfchar");
        let result = simple_coverage(data.as_bytes()).unwrap();
        assert!(result[..100].iter().all(|x| *x));
        assert!(!result[100]);
    }

    #[test]
    fn partial_maps_reserve_empty_values_and_ranges() {
        let coverage=simple_coverage(b"1 beginbfchar <41> <> endbfchar 2 beginbfrange <43> <45> <0061> <48> <49> [<0079> <007a>] endbfrange").unwrap();
        assert_eq!(
            coverage[65..74],
            [true, false, true, true, true, false, false, true, true]
        );
        assert!(simple_coverage(b"/Other usecmap 1 beginbfchar <41> <0061> endbfchar").is_none());
        assert!(simple_coverage(b"2 beginbfchar <41> <0061> endbfchar").is_none());
    }
}
