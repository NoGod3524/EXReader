// SPDX-License-Identifier: MIT
//! PDF metrics and fallback encodings that cannot be obtained from outlines.
use super::{Array, Dict, Name, Object, Stream, TextRegion, UntypedIter};
use exreader_core::error::{Error, Limits, Result};
use std::collections::HashMap;

pub(crate) struct Metrics {
    pub composite: bool,
    pub unicode_codes: bool,
    pub plot_labels: bool,
    pub hidden_bytes: bool,
    pub host_name: Option<String>,
    pub index_candidate: Option<u32>,
    pub extents: [f64; 2],
    pub type3: Option<([f64; 6], [f64; 4])>,
    family: String,
    widths: Vec<(u32, u32, f64)>,
    default_width: f64,
    symbolic_latin: Option<bool>,
    differences: HashMap<u32, String>,
    explicit: HashMap<u32, String>,
    vertical_default: [f64; 2],
    vertical_ranges: Vec<(u32, u32, [f64; 3])>,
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
        let mut extents = [-200., 800.];
        if let Some(desc) = font.get::<Dict<'_>>(b"FontDescriptor")
            && let (Some(low), Some(high)) =
                (desc.get::<f64>(b"Descent"), desc.get::<f64>(b"Ascent"))
            && low <= 0.
            && high > 0.
            && high - low < 4096.
        {
            extents = [low, high];
        }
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
        let type3 = if dict.get::<Name<'_>>(b"Subtype").as_deref() == Some(b"Type3") {
            dict.get::<[f64; 6]>(b"FontMatrix")
                .zip(dict.get::<[f64; 4]>(b"FontBBox"))
        } else {
            None
        };
        if let Some((matrix, bbox)) = type3 {
            super::type3::supplement(dict, matrix, bbox, &differences, &mut explicit);
        }
        let encoding = dict.get::<Name<'_>>(b"Encoding");
        let subtype = font.get::<Name<'_>>(b"Subtype");
        let mapped = dict.contains_key(b"ToUnicode");
        let descriptor = font.get::<Dict<'_>>(b"FontDescriptor");
        let embedded = descriptor.as_ref().is_some_and(|d| {
            [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"]
                .iter()
                .any(|k| d.contains_key(k))
        });
        if mapped
            && descendant.is_some()
            && let Some(stream) = descriptor
                .as_ref()
                .and_then(|d| d.get::<Stream<'_>>(b"FontFile2"))
            && let Ok(data) = stream.decoded_data()
            && let Some(face) = super::alternates::face(&data, &family)
        {
            explicit.extend(super::alternates::repair(dict, font, &face)?);
        }
        Ok(Self {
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
            type3,
            family,
            symbolic_latin,
            widths,
            default_width: font.get::<f64>(b"DW").unwrap_or(1000.),
            composite: descendant.is_some(),
            unicode_codes,
            extents,
            differences,
            explicit,
            vertical_default: font.get::<[f64; 2]>(b"DW2").unwrap_or([880., -1000.]),
            vertical_ranges,
        })
    }

    pub(super) fn width(&self, code: u32) -> f64 {
        let end = self.widths.partition_point(|row| row.0 <= code);
        self.widths[..end]
            .last()
            .filter(|row| row.1 >= code)
            .map_or(self.default_width, |row| row.2)
    }

    pub(crate) fn vertical(&self, code: u32, advance: f64) -> [f64; 3] {
        let [vy, step] = self.vertical_default;
        self.vertical_ranges
            .iter()
            .find(|(lo, hi, _)| (*lo..=*hi).contains(&code))
            .map_or([step, advance / 2., vy], |(_, _, record)| *record)
    }

    pub(super) fn decode(&self, code: u32, text: &mut String) -> Option<u8> {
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

fn symbol(family: &str, name: &str, code: u32) -> Option<char> {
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
