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
    symbolic_latin: Option<u128>,
    differences: HashMap<u32, String>,
    explicit: HashMap<u32, String>,
    reviewed_cids: HashMap<u32, super::identity::Recovered>,
    conflict_cids: HashMap<u32, char>,
    tips: HashMap<u32, super::tips::Stroke>,
    named_symbols: HashMap<u32, super::identity::RecoveredText>,
    // Codes named outside the Adobe list, with their verified text if any.
    inferred: HashMap<u32, Option<super::identity::RecoveredText>>,
    vertical_default: [f64; 2],
    vertical_ranges: Vec<(u32, u32, [f64; 3])>,
    latin_bounds: Option<Box<[[f64; 2]; 94]>>,
}
impl Metrics {
    pub(crate) fn read(dict: &Dict<'_>) -> Result<Self> {
        Self::read_text(dict, None, None)
    }
    pub(super) fn read_text(
        dict: &Dict<'_>,
        mut review: Option<&mut super::identity::Review>,
        control: Option<&super::Control<'_>>,
    ) -> Result<Self> {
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
                    if let Some((code, text)) = destination(key.as_bytes(), value.as_bytes()) {
                        explicit.insert(code, text);
                    }
                }
            }
            for (code, text) in block_destinations(&data) {
                explicit.entry(code).or_insert(text);
            }
        }
        let unicode_codes = !dict.contains_key(b"ToUnicode")
            && dict.get::<Name<'_>>(b"Encoding").is_some_and(|name| {
                let encoding = name.as_str();
                encoding.starts_with("Uni")
                    && (encoding.contains("-UTF16-") || encoding.contains("-UCS2-"))
            });
        // Type 3 glyph programs may label printable characters by the
        // original font's glyph index. Preserve every explicit CMap entry.
        if kind == FontKind::Type3
            && indexed_latin(&family, &differences)
            && let Some(occupied) = program_coverage(dict)
        {
            for (&code, name) in &differences {
                if (32..=126).contains(&code) && name != ".notdef" && !occupied[code as usize] {
                    explicit
                        .entry(code)
                        .or_insert_with(|| char::from(code as u8).to_string());
                }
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
        // PDF WinAnsi uses the Adobe glyph names /space and /hyphen
        // at these two slots, unlike a Windows-1252 byte decoder.
        if !mapped
            && matches!(kind, FontKind::Type1 | FontKind::TrueType)
            && encoding.as_deref() == Some(b"WinAnsiEncoding")
        {
            explicit.insert(0xa0, " ".to_owned());
            explicit.insert(0xad, "-".to_owned());
        }
        // Names are a fallback for incomplete Type 1 encodings. Retain
        // the interpreter's mapped value for ranges as well as bfchar.
        // A NUL is not such a value. Its name still decides the result.
        if mapped
            && kind == FontKind::Type1
            && differences
                .iter()
                .any(|(&code, name)| symbol(&family, name, code).is_some())
            && let Some(coverage) = program_coverage(dict)
        {
            differences.retain(|code, _| {
                !coverage.get(*code as usize).copied().unwrap_or(false)
                    || explicit.get(code).is_some_and(|text| text == "\0")
            });
        }
        let embedded = descriptor.as_ref().is_some_and(|d| {
            [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"]
                .iter()
                .any(|k| d.contains_key(k))
        });
        // An unembedded WinAnsi Arial run can carry literal line endings
        // at two unnamed control slots. Require an explicit replacement
        // in ToUnicode, not a missing entry or an intentional empty string.
        if kind == FontKind::TrueType
            && !embedded
            && mapped
            && encoding.as_deref() == Some(b"WinAnsiEncoding")
            && dict.get::<Name<'_>>(b"BaseFont").as_deref() == Some(b"Arial")
            && let Some((_, placeholders)) = program_slots(dict)
        {
            for code in *b"\n\r" {
                if placeholders[usize::from(code)] && !differences.contains_key(&u32::from(code)) {
                    explicit.insert(u32::from(code), char::from(code).to_string());
                }
            }
        }
        let math = math_family(&family);
        let reviewed_program =
            !mapped && kind == FontKind::Type1 && super::identity::known_family(&family);
        // A Type 1 program can supply its own encoding when the PDF
        // omits /Encoding. Use names only for verified gaps. A placeholder
        // requires independent confirmation by the embedded outline.
        if kind == FontKind::Type1
            && !dict.contains_key(b"Encoding")
            && (math || reviewed_program || mapped)
            && let Some((coverage, placeholders)) = program_slots(dict)
            && (math
                || reviewed_program
                || !coverage.iter().any(|covered| *covered)
                || placeholders.iter().any(|placeholder| *placeholder))
            && let Some(stream) = descriptor
                .as_ref()
                .and_then(|d| d.get::<Stream<'_>>(b"FontFile"))
            && let Ok(data) = stream.decoded_data()
            && data.len() <= exreader_core::document::MAX_RESOURCE_BYTES
            && let Ok(face) = skrifa::raw::ps::type1::Type1Font::new(&data)
            && let Some(encoding) = face.encoding()
        {
            for code in 0..=u8::MAX {
                let Some(name) = encoding.glyph_name(code) else {
                    continue;
                };
                let slot = usize::from(code);
                let named = (!coverage[slot])
                    .then(|| math_symbol(&family, name, u32::from(code)))
                    .flatten()
                    .map(super::identity::RecoveredText::Scalar);
                let recovered = if named.is_some() {
                    named
                } else if let Some(page) = review.as_deref_mut()
                    && (placeholders[slot]
                        || (!coverage[slot] && mapped)
                        || (reviewed_program
                            && unassigned_type1(name, page.needs_byte(u32::from(code)))))
                {
                    page.type1_symbol(&face, code, &family, control)?
                } else {
                    None
                };
                if let Some(found) = recovered {
                    explicit.insert(u32::from(code), found.into_string());
                }
            }
        }
        // An arrow tip has no character of its own. Its slot names are not
        // evidence, so verify the stroke and combine a pair at emission.
        let tips = if kind == FontKind::Type1
            && !dict.contains_key(b"Encoding")
            && let Some(side) = super::tips::Side::named(&family)
            && let Some(page) = review.as_deref_mut()
            && let Some(stream) = descriptor
                .as_ref()
                .and_then(|d| d.get::<Stream<'_>>(b"FontFile"))
            && let Ok(data) = stream.decoded_data()
            && data.len() <= exreader_core::document::MAX_RESOURCE_BYTES
            && let Ok(face) = skrifa::raw::ps::type1::Type1Font::new(&data)
            && face.upem() == 1000
        {
            page.tip_strokes(&face, side, control)?
        } else {
            HashMap::new()
        };
        // A Differences entry can select a glyph outside the program's
        // built-in encoding. Trust its reviewed shape and width only for
        // unresolved bytes. Never replace meaningful ToUnicode mappings.
        let mut named_symbols = HashMap::new();
        if kind == FontKind::Type1
            && let Some(page) = review.as_deref_mut()
            && differences.keys().any(|code| page.needs_byte(*code))
            && let Some((coverage, placeholders)) = program_slots(dict)
            && let Some(stream) = descriptor
                .as_ref()
                .and_then(|d| d.get::<Stream<'_>>(b"FontFile"))
            && let Ok(data) = stream.decoded_data()
            && data.len() <= exreader_core::document::MAX_RESOURCE_BYTES
            && let Ok(face) = skrifa::raw::ps::type1::Type1Font::new(&data)
            && face.num_glyphs() <= 65535
        {
            let wanted: std::collections::HashSet<_> = differences
                .iter()
                .filter_map(|(&code, name)| {
                    let slot = code as usize;
                    (page.needs_byte(code) && (!coverage[slot] || placeholders[slot]))
                        .then_some(name.as_str())
                })
                .collect();
            let mut glyphs = HashMap::new();
            for (gid, name) in face.glyph_names() {
                if gid.to_u32().is_multiple_of(256) {
                    super::check_cancelled(control)?;
                }
                if gid.to_u32() != 0 && wanted.contains(name) {
                    glyphs
                        .entry(name)
                        .and_modify(|v| *v = None)
                        .or_insert(Some(gid));
                }
            }
            for (&code, name) in &differences {
                let slot = code as usize;
                if page.needs_byte(code)
                    && (!coverage[slot] || placeholders[slot])
                    && let Some(&Some(gid)) = glyphs.get(name.as_str())
                    && let Some(scalar) =
                        page.type1_outline(&face, gid, code as u8, &family, control)?
                {
                    named_symbols.insert(code, scalar);
                }
            }
        }
        // A converted subset can keep only source glyph indices as names.
        // Such a name has no Unicode value, so verify the CFF outline too.
        if kind == FontKind::Type1
            && let Some(page) = review.as_deref_mut()
            && differences.keys().any(|code| page.needs_byte(*code))
            && let Some(stream) = descriptor
                .as_ref()
                .filter(|d| !d.contains_key(b"FontFile"))
                .and_then(|d| d.get::<Stream<'_>>(b"FontFile3"))
            && stream.dict().get::<Name<'_>>(b"Subtype").as_deref() == Some(b"Type1C")
            && let Some((coverage, placeholders)) = program_slots(dict)
            && let Ok(data) = stream.decoded_data()
            && data.len() <= exreader_core::document::MAX_RESOURCE_BYTES
        {
            let wanted: HashMap<_, _> = differences
                .iter()
                .filter(|&(&code, _)| {
                    let slot = code as usize;
                    page.needs_byte(code) && (!coverage[slot] || placeholders[slot])
                })
                .map(|(&code, name)| (code, name.as_str()))
                .collect();
            let width = |code| {
                let slot = code as usize;
                simple_widths
                    .as_deref()
                    .filter(|_| !coverage[slot])
                    .map(|table| table[slot])
            };
            page.type1c_symbols(&data, &family, &wanted, width, &mut named_symbols, control)?;
        }
        // A Type1C program has its own code -> glyph -> SID mapping.
        // Use it only when the PDF has no overriding encoding.
        if kind == FontKind::Type1
            && !dict.contains_key(b"Encoding")
            && math_family(&family)
            && let Some(stream) = descriptor
                .as_ref()
                .filter(|d| !d.contains_key(b"FontFile"))
                .and_then(|d| d.get::<Stream<'_>>(b"FontFile3"))
            && stream.dict().get::<Name<'_>>(b"Subtype").as_deref() == Some(b"Type1C")
            && let Some(coverage) = program_coverage(dict)
            && let Ok(data) = stream.decoded_data()
            && data.len() <= exreader_core::document::MAX_RESOURCE_BYTES
        {
            cff_symbols(&family, &data, &coverage, &mut explicit);
        }
        let font_file2 = || {
            descriptor
                .as_ref()
                .and_then(|d| d.get::<Stream<'_>>(b"FontFile2"))
                .and_then(|s| s.decoded_data().ok())
        };
        let mut symbolic_latin = None;
        if kind == FontKind::TrueType
            && !mapped
            && !dict.contains_key(b"Encoding")
            && descriptor
                .as_ref()
                .and_then(|desc| desc.get::<u32>(b"Flags"))
                .is_some_and(|flags| flags & 4 != 0)
            && let Some(data) = font_file2()
            && data.len() <= exreader_core::document::MAX_RESOURCE_BYTES
            && let Ok(face) = skrifa::FontRef::new(&data)
        {
            symbolic_latin = symbolic_codes(&face, &family);
            if let Some(mask) = symbolic_latin
                && let Some(page) = review.as_deref_mut()
            {
                page.simple_symbols(
                    &face,
                    &family,
                    &super::identity::SymbolCodes::Windows(mask),
                    &mut explicit,
                    control,
                )?;
            }
        }
        // A symbolic Symbol subset has its own byte encoding, whatever text
        // encoding the PDF names. Only a mapping or a glyph name precedes it.
        if kind == FontKind::TrueType
            && family == "SymbolMT"
            && review.is_some()
            && descriptor
                .as_ref()
                .and_then(|desc| desc.get::<u32>(b"Flags"))
                .is_some_and(|flags| flags & 4 != 0)
            && let Some(data) = font_file2()
            && data.len() <= exreader_core::document::MAX_RESOURCE_BYTES
            && skrifa::FontRef::new(&data).is_ok_and(|face| super::identity::has_byte_map(&face, 3))
            && let Some(coverage) = program_coverage(dict)
        {
            for code in 0..=u8::MAX {
                let slot = u32::from(code);
                if coverage[usize::from(code)] || differences.contains_key(&slot) {
                    continue;
                }
                if let Some(ch) = super::symbol_encoding::lookup(code) {
                    explicit.insert(slot, ch.to_string());
                } else {
                    explicit
                        .entry(slot)
                        .or_insert_with(|| char::REPLACEMENT_CHARACTER.to_string());
                }
            }
        }
        // A partial ToUnicode map can accompany a font with only a
        // Macintosh cmap. Its code indices are not ASCII. Inspect only
        // holes, preserving even empty or placeholder destinations.
        if kind == FontKind::TrueType
            && mapped
            && embedded
            && !dict.contains_key(b"Encoding")
            && let Some(page) = review.as_deref_mut()
            && let Some(data) = font_file2()
            && data.len() <= exreader_core::document::MAX_RESOURCE_BYTES
            && let Ok(face) = skrifa::FontRef::new(&data)
            && super::identity::only_roman(&face)
            && let Some(coverage) = program_coverage(dict)
        {
            page.simple_symbols(
                &face,
                &family,
                &super::identity::SymbolCodes::Roman(&coverage),
                &mut explicit,
                control,
            )?;
            // The map declares these codes without naming them. Ink that no
            // outline identifies is unknown text, not the byte's ASCII value.
            let declared = declared_bytes(dict);
            for code in super::identity::roman_ink(&face) {
                let slot = usize::from(code);
                if declared[slot] && !coverage[slot] {
                    explicit
                        .entry(u32::from(code))
                        .or_insert_with(|| char::REPLACEMENT_CHARACTER.to_string());
                }
            }
        }
        // Review every other unresolved slot, whatever encoding or partial
        // map accompanies it. Explicit text, even if empty, is not a gap.
        if matches!(kind, FontKind::TrueType | FontKind::Type1)
            && embedded
            && let Some((desc, page)) = descriptor.as_ref().zip(review.as_deref_mut())
            && let Some((coverage, placeholders)) = program_slots(dict)
        {
            let resolved: [bool; 256] = std::array::from_fn(|slot| {
                let code = slot as u32;
                let unknown = explicit
                    .get(&code)
                    .map_or_else(|| page.needs_byte(code), |text| text == "\u{fffd}");
                !unknown || (coverage[slot] && !placeholders[slot])
            });
            if resolved.iter().all(|known| *known) {
                // Most fonts need no outline at all.
            } else if kind == FontKind::Type1 {
                let codes: Vec<u8> = (0..=u8::MAX)
                    .filter(|&code| {
                        !resolved[usize::from(code)] && !differences.contains_key(&u32::from(code))
                    })
                    .collect();
                page.builtin_symbols(desc, &family, &codes, &mut named_symbols, control)?;
            } else if let Some(data) = font_file2()
                && data.len() <= exreader_core::document::MAX_RESOURCE_BYTES
                && let Ok(face) = skrifa::FontRef::new(&data)
            {
                let codes = if super::identity::has_byte_map(&face, 1) {
                    super::identity::SymbolCodes::Roman(&resolved)
                } else {
                    super::identity::SymbolCodes::Symbol(&resolved)
                };
                page.simple_symbols(&face, &family, &codes, &mut explicit, control)?;
            }
        }
        // Without a character map, an absent symbolic program leaves only
        // its private codes. The slots are not ASCII in any such face.
        if kind == FontKind::TrueType
            && !mapped
            && !embedded
            && !dict.contains_key(b"Encoding")
            && !dict
                .get::<Name<'_>>(b"BaseFont")
                .is_some_and(|name| standard_font(name.as_str()))
            && descriptor
                .as_ref()
                .and_then(|desc| desc.get::<u32>(b"Flags"))
                .is_some_and(|flags| flags & 4 != 0)
        {
            symbolic_latin = Some(0);
            if family == "Symbol,Italic" {
                explicit.insert(115, "σ".to_owned());
            }
        }
        let mut inferred = HashMap::new();
        if matches!(kind, FontKind::Type1 | FontKind::Type3)
            && let Some(page) = review.as_deref_mut()
            && let Some(coverage) = program_coverage(dict)
        {
            let builtin = kind == FontKind::Type1
                && encoding.is_none()
                && !dict
                    .get::<Dict<'_>>(b"Encoding")
                    .is_some_and(|enc| enc.contains_key(b"BaseEncoding"));
            let mut names = HashMap::new();
            let mut unnamed = Vec::new();
            for code in page.inferred_codes() {
                let slot = u32::from(code);
                if coverage[usize::from(code)] || explicit.contains_key(&slot) {
                    continue;
                }
                if let Some(name) = differences.get(&slot) {
                    if super::tex_names::listed(name) && symbol(&family, name, slot).is_none() {
                        names.insert(slot, name.clone());
                    }
                } else if builtin {
                    unnamed.push(code);
                }
            }
            if !names.is_empty() || !unnamed.is_empty() {
                inferred =
                    review_names(page, descriptor.as_ref(), &family, names, &unnamed, control)?;
            }
        }
        let mut reviewed_cids = HashMap::new();
        let mut conflict_cids = HashMap::new();
        let check_shapes = kind == FontKind::CidType2
            && identity_cid
            && review
                .as_ref()
                .is_some_and(|page| page.needs_outlines(dict, font));
        let check_conflicts = kind == FontKind::CidType2
            && mapped
            && !vertical_encoding
            && encoding.as_deref() == Some(b"Identity-H")
            && super::identity::known_family(&family)
            && review.as_ref().is_some_and(|page| page.has_ascii());
        // Keep the decoded bytes local to this font. Alternate repair
        // and contour checks may both need the same program.
        let program = std::cell::LazyCell::new(font_file2);
        let parsed = std::cell::LazyCell::new(|| {
            program
                .as_deref()
                .and_then(|data| super::alternates::face(data, &family))
        });
        if composite && mapped && embedded {
            explicit.extend(super::alternates::repair_lazy(dict, font, || {
                parsed.as_ref()
            })?);
        }
        if composite
            && (check_shapes || check_conflicts)
            && let Some(face) = parsed.as_ref()
            && let Some(data) = program.as_deref()
        {
            if check_shapes
                && data.len() <= exreader_core::document::MAX_RESOURCE_BYTES
                && let Some(page) = review.as_deref_mut()
            {
                reviewed_cids = page.recover_cids(dict, font, face, control)?;
            }
            if check_conflicts
                && data.len() <= exreader_core::document::MAX_RESOURCE_BYTES
                && let Some(page) = review.as_deref_mut()
            {
                conflict_cids = page.recover_conflicts(dict, font, face, &family, control)?;
            }
        }
        if kind == FontKind::CidType0
            && identity_cid
            && mapped
            && let Some((desc, page)) = descriptor.as_ref().zip(review.as_deref_mut())
        {
            reviewed_cids = page.recover_cff(dict, desc, control)?;
        }
        // Some SimSun subsets replace GBK-EUC-H with Identity-H. The code of
        // the full-width ellipsis is never sufficient without its geometry.
        if matches!(family.as_str(), "SimSun-GBK-EUC-H" | "宋体-GBK-EUC-H")
            && encoding.as_deref() == Some(b"Identity-H")
            && matches!(kind, FontKind::CidType0 | FontKind::CidType2)
            && let Some((desc, page)) = descriptor.as_ref().zip(review.as_deref_mut())
        {
            let code = super::identity::ELLIPSIS_CID;
            let end = widths.partition_point(|row| row.0 <= u32::from(code));
            let width = widths[..end]
                .last()
                .filter(|row| row.1 >= u32::from(code))
                .map_or_else(|| font.get::<f64>(b"DW").unwrap_or(1000.), |row| row.2);
            if (width - 1000.).abs() < 1e-9
                && !reviewed_cids.contains_key(&u32::from(code))
                && let Some(found) = page.ellipsis(font, desc, || parsed.as_ref(), control)?
            {
                reviewed_cids.insert(u32::from(code), found);
            }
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
            } else if identity_cid
                && !mapped
                && embedded
                && let Some((d, page)) = descriptor.as_ref().zip(review)
            {
                super::identity::identify(dict, font, d, page, &mut explicit, control)?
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
            reviewed_cids,
            conflict_cids,
            tips,
            named_symbols,
            inferred,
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

    pub(super) fn uses_declared_axes(&self, code: u32) -> bool {
        // A FontFile reference does not guarantee that the embedded font
        // could be loaded. A substitute may stretch an outline even when
        // the PDF has already provided the logical advance in Widths.
        self.type3_quad.is_none()
            && (!self.embedded || (self.simple_widths.is_some() && code <= 255))
    }

    pub(crate) fn advance_width(&self, code: u32, fallback: f64) -> f64 {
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

    /// A standard face without Widths has no advance at an unnamed code.
    /// The interpreter reports a nominal width for those missing glyphs.
    pub(super) fn unnamed_advance(&self, sample: &super::Sample) -> f64 {
        if self.hidden_bytes && self.simple_widths.is_none() && sample.unicode.is_none() {
            0.
        } else {
            sample.advance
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

    pub(super) fn fill_reviewed_cid(&self, code: u32, text: &mut Option<super::BfString>) {
        if let Some(current) = text.as_ref().and_then(single_printable_ascii)
            && let Some(&verified) = self.conflict_cids.get(&code)
            && verified != current
        {
            *text = Some(super::BfString::Char(verified));
            return;
        }
        let replaced = match text {
            None => false,
            Some(super::BfString::Char('\u{fffd}')) => true,
            Some(_) => return,
        };
        if let Some(found) = self.reviewed_cids.get(&code)
            && (found.reviewed || !replaced)
        {
            *text = Some(found.text.to_bf_string());
        }
    }

    pub(super) fn tip(&self, code: u32) -> Option<super::tips::Stroke> {
        self.tips.get(&code).copied()
    }

    pub(super) fn recovered_separator(&self, code: u32, text: &str) -> bool {
        self.symbolic_latin.is_some()
            || (text == "\u{fffd}"
                && (self.verified_identity() || self.named_symbols.contains_key(&code)))
    }

    fn verified_identity(&self) -> bool {
        self.embedded && self.identity.is_some()
    }

    pub(super) fn split_japan_cid(&self) -> bool {
        !self.embedded && self.identity == Some(super::identity::Profile::Adobe)
    }

    pub(super) fn recover_named(
        &self,
        code: u32,
        text: &mut String,
    ) -> Option<super::braces::Piece> {
        if text != "\u{fffd}" {
            return None;
        }
        let &found = self.named_symbols.get(&code)?;
        text.clear();
        found.push_to(text);
        if matches!(found.scalar(), Some('\u{23df}' | '\u{23af}')) {
            return super::braces::Piece::named(self.differences.get(&code)?);
        }
        None
    }
    pub(super) fn decode(&self, code: u32, text: &mut String) -> Option<u8> {
        if text == "\u{fffd}"
            && let Some(scalar) = self.identity.and_then(|profile| profile.lookup(code))
        {
            text.clear();
            text.push(scalar);
            return None;
        }
        if let Some(trusted) = self.symbolic_latin {
            text.clear();
            if let Some(value) = self.explicit.get(&code) {
                text.push_str(value);
            } else if (32..=126).contains(&code) && trusted & (1u128 << code) != 0 {
                text.push(code as u8 as char);
            } else {
                text.push(char::REPLACEMENT_CHARACTER);
            }
            return None;
        }
        let Some(mapped) = self.explicit.get(&code) else {
            return self.decode_name(code, text);
        };
        if mapped != "\0" {
            text.clone_from(mapped);
            return None;
        }
        // A single NUL destination yields to an Adobe glyph name. The names
        // of TeX delimiter sizes and generated slots have no standard value,
        // so there NUL is still the mapping that the PDF declares, unlike
        // an absent entry or an undecodable destination.
        let name = self.differences.get(&code).map(String::as_str);
        if let Some(ch) = name.and_then(adobe_symbol) {
            text.clear();
            text.push(ch);
        } else if text == "\u{fffd}"
            || name.is_some_and(|n| {
                n.starts_with("char") || tex_size(n).is_some() || super::tex_names::listed(n)
            })
        {
            "\0".clone_into(text);
        }
        None
    }

    fn decode_name(&self, code: u32, text: &mut String) -> Option<u8> {
        if let Some(found) = self.inferred.get(&code) {
            text.clear();
            match found {
                Some(verified) => verified.push_to(text),
                None => text.push(char::REPLACEMENT_CHARACTER),
            }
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
            text.clear();
            text.push(char::REPLACEMENT_CHARACTER);
        } else if let Some(mapped) = symbol(&self.family, name, code) {
            text.clear();
            text.push(mapped);
        }
        None
    }
}

// A partial ToUnicode stream leaves gaps. Explicit destinations, including
// empty strings and ranges, always take priority over the program's names.
// Reject ambiguous or inherited coverage instead of inferring missing codes.
#[cfg(test)]
fn simple_coverage(bytes: &[u8]) -> Option<[bool; 256]> {
    parse_slots(bytes).map(|(covered, _)| covered)
}

type Slots = ([bool; 256], [bool; 256]);
// Some PostScript CMaps put a "def" after every CIDSystemInfo entry
// inside << >>. A PDF object parser silently stops at that dictionary.
// Expose just its three declarations as ordinary PostScript operands,
// leaving every mapping operator and destination intact.
pub(super) fn cmap_declarations(bytes: &[u8]) -> Option<Vec<u8>> {
    let key = b"/CIDSystemInfo";
    let start = bytes.windows(key.len()).position(|w| w == key)? + key.len();
    let body = bytes[start..].trim_ascii_start().strip_prefix(b"<<")?;
    let end = body.windows(2).position(|w| w == b">>")?;
    let fields = &body[..end];
    if fields.contains(&b'<') || fields.contains(&b'>') {
        return None;
    }
    let mut names = fields
        .split(u8::is_ascii_whitespace)
        .filter(|v| !v.is_empty());
    for field in [b"/Registry".as_slice(), b"/Ordering", b"/Supplement"] {
        if names.next()? != field {
            return None;
        }
        names.next()?;
        if names.next()? != b"def" {
            return None;
        }
    }
    if names.next().is_some() {
        return None;
    }
    let offset = bytes.len() - body.len();
    let mut data = bytes.to_vec();
    data[offset - 2..offset].fill(b' ');
    data[offset + end..offset + end + 2].fill(b' ');
    Some(data)
}

fn destination(key: &[u8], value: &[u8]) -> Option<(u32, String)> {
    let &[code] = key else {
        return None;
    };
    if value.len() > 512 {
        return None;
    }
    let units: Vec<_> = value
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .collect();
    Some((u32::from(code), String::from_utf16(&units).ok()?))
}

// The page operator stack is shorter than a legal block of 100 pairs.
// Read complete blocks for the empty and NUL destinations beyond it. A
// range contributes only a NUL at its start; the interpreter resolves
// every other value but reports that one as missing.
fn block_destinations(bytes: &[u8]) -> Vec<(u32, String)> {
    if bytes.len() > Limits::MAX_PAGE_STRING_BYTES {
        return Vec::new();
    }
    let normalized = cmap_declarations(bytes);
    let Ok(content) = lopdf::content::Content::decode(normalized.as_deref().unwrap_or(bytes))
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for op in &content.operations {
        let width = match op.operator.as_str() {
            "endbfchar" => 2,
            "endbfrange" => 3,
            _ => continue,
        };
        for entry in op.operands.chunks_exact(width) {
            if let (Ok(key), Ok(value)) = (entry[0].as_str(), entry[width - 1].as_str())
                && (width == 2 || value == [0, 0])
            {
                found.extend(destination(key, value));
            }
        }
    }
    found
}

// A simple font can put its complete byte table in one block. The count
// must match the sole codespace, which starts at zero.
fn byte_table(before: &[lopdf::content::Operation]) -> Option<usize> {
    let mut spaces = before
        .iter()
        .skip_while(|op| op.operator != "begincmap")
        .filter(|op| op.operator.ends_with("codespacerange"));
    let (begin, end) = (spaces.next()?, spaces.next()?);
    if spaces.next().is_some()
        || begin.operator != "begincodespacerange"
        || end.operator != "endcodespacerange"
        || !matches!(begin.operands.as_slice(), [lopdf::Object::Integer(1)])
    {
        return None;
    }
    let [lo, hi] = end.operands.as_slice() else {
        return None;
    };
    match (lo.as_str().ok()?, hi.as_str().ok()?) {
        (&[0], &[last]) => Some(usize::from(last) + 1),
        _ => None,
    }
}

fn parse_slots(bytes: &[u8]) -> Option<Slots> {
    // Page operators have a small operand-stack limit. A legal bfchar
    // block can have 100 pairs, so parse the complete operand vectors.
    if bytes.len() > Limits::MAX_PAGE_STRING_BYTES {
        return None;
    }
    let mut coverage = [false; 256];
    let mut placeholders = [false; 256];
    let mut pending = None;
    let normalized = cmap_declarations(bytes);
    let mut in_cmap = false;
    let mut empty_block = false;
    let mut codespace = false;
    let mut blocks = false;
    let operations = lopdf::content::Content::decode(normalized.as_deref().unwrap_or(bytes))
        .ok()?
        .operations;
    for (at, op) in operations.iter().enumerate() {
        match op.operator.as_str() {
            "begincmap" if !in_cmap && pending.is_none() => in_cmap = true,
            "endcmap" if in_cmap && pending.is_none() => in_cmap = false,
            "begincmap" | "endcmap" | "usecmap" => return None,
            "endcodespacerange" if pending.is_none() => {
                codespace |= in_cmap
                    && matches!(op.operands.as_slice(),
                        [lopdf::Object::String(lo, _), lopdf::Object::String(hi, _), ..]
                            if lo.len() == 1 && hi.len() == 1 && lo <= hi);
            }
            "beginbfrange" | "beginbfchar" => {
                blocks = true;
                let [lopdf::Object::Integer(count)] = op.operands.as_slice() else {
                    return None;
                };
                let count = usize::try_from(*count).ok()?;
                let range = op.operator == "beginbfrange";
                if pending.is_some()
                    || (count > 100
                        && (range || !in_cmap || byte_table(&operations[..at]) != Some(count)))
                {
                    return None;
                }
                pending = Some((range, count));
            }
            "endbfrange" | "endbfchar" => {
                let (range, count) = pending.take()?;
                let width = if range { 3 } else { 2 };
                if range != (op.operator == "endbfrange") || op.operands.len() != count * width {
                    return None;
                }
                // A legal zero-entry block explicitly describes a subset
                // with no mappings. An absent or truncated block does not.
                empty_block |= count == 0 && in_cmap;
                for (index, entry) in op.operands.chunks_exact(width).enumerate() {
                    let &[lo] = entry[0].as_str().ok()? else {
                        return None;
                    };
                    // A long table lists every code once, in order, with a
                    // valid destination.
                    if count > 100
                        && (usize::from(lo) != index
                            || !entry[1].as_str().is_ok_and(|value| {
                                value.len().is_multiple_of(2) && destination(&[lo], value).is_some()
                            }))
                    {
                        return None;
                    }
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
                    let range = usize::from(lo)..=usize::from(hi);
                    if coverage[range.clone()].iter().any(|c| *c) {
                        return None;
                    }
                    coverage[range].fill(true);
                    if lo == hi && entry.last()?.as_str().is_ok_and(|s| s == b"\xff\xfd") {
                        placeholders[usize::from(lo)] = true;
                    }
                }
            }
            _ if pending.is_some() => return None,
            _ => {}
        }
    }
    // A complete map can also declare its code space and then no block at all.
    empty_block |= codespace && !blocks;
    (!in_cmap && pending.is_none() && (empty_block || coverage.iter().any(|v| *v)))
        .then_some((coverage, placeholders))
}
pub(super) fn program_coverage(dict: &Dict<'_>) -> Option<[bool; 256]> {
    program_slots(dict).map(|(covered, _)| covered)
}
fn program_slots(dict: &Dict<'_>) -> Option<Slots> {
    if !dict.contains_key(b"ToUnicode") {
        return Some(([false; 256], [false; 256]));
    }
    let stream = dict.get::<Stream<'_>>(b"ToUnicode")?;
    if stream.dict().contains_key(b"UseCMap") {
        return None;
    }
    parse_slots(&stream.decoded_data().ok()?)
}

/// The byte codes inside the codespaces of a simple font's map. Some writers
/// declare the full two-byte space for their single-byte codes.
fn declared_bytes(dict: &Dict<'_>) -> [bool; 256] {
    let mut declared = [false; 256];
    let Some(data) = dict
        .get::<Stream<'_>>(b"ToUnicode")
        .and_then(|stream| stream.decoded_data().ok())
        .filter(|data| data.len() <= Limits::MAX_PAGE_STRING_BYTES)
    else {
        return declared;
    };
    let normalized = cmap_declarations(&data);
    let Ok(content) = lopdf::content::Content::decode(normalized.as_deref().unwrap_or(&data))
    else {
        return declared;
    };
    for op in &content.operations {
        if op.operator != "endcodespacerange" {
            continue;
        }
        for [first, last] in op.operands.as_chunks().0 {
            match (first.as_str(), last.as_str()) {
                (Ok(&[lo]), Ok(&[hi])) if lo <= hi => {
                    declared[usize::from(lo)..=usize::from(hi)].fill(true);
                }
                (Ok(&[0, 0]), Ok(&[0xff, 0xff])) => declared = [true; 256],
                _ => {}
            }
        }
    }
    declared
}

fn indexed_latin(family: &str, names: &HashMap<u32, String>) -> bool {
    let mut verified = 0;
    for (&code, name) in names {
        if !(32..=126).contains(&code) || name == ".notdef" {
            continue;
        }
        let Some(hex) = name.strip_prefix("uni0000") else {
            return false;
        };
        if hex.len() != 4 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let expected = match family {
            "PalatinoLinotype-Roman" => match code {
                65..=90 => code - 62,
                97..=122 => code + 41,
                48..=57 => code + 294,
                32 => 561,
                40 | 41 => code + 467,
                45 => 556,
                _ => return false,
            },
            "MicrosoftYaHei" if code != 32 => code - 26,
            _ => code - 29,
        };
        if u32::from_str_radix(hex, 16) != Ok(expected) {
            return false;
        }
        verified += 1;
    }
    verified >= 3
}

// Type1C math subsets may leave extension pieces out of ToUnicode.
// Ordinary Type 1 named glyphs retain their Adobe glyph-list values.
fn cff_math_symbol(family: &str, name: &str, code: u32) -> Option<char> {
    if matches!(
        family.trim_end_matches(|c: char| c.is_ascii_digit()),
        "CMEX" | "LMMathExtension10-Regular" | "txexs" | "txexas"
    ) {
        let stem = name.split('.').next()?;
        return Some(match stem {
            "bracelefttp" => '⎧',
            "braceleftmid" => '⎨',
            "braceleftbt" => '⎩',
            "braceex" => '⎪',
            "bracerighttp" => '⎫',
            "bracerightmid" => '⎬',
            "bracerightbt" => '⎭',

            _ => return math_symbol(family, name, code),
        });
    }
    math_symbol(family, name, code)
}

fn cff_symbols(family: &str, data: &[u8], covered: &[bool; 256], out: &mut HashMap<u32, String>) {
    use skrifa::raw::ps::cff::CffFontRef;
    let Ok(face) = CffFontRef::new_cff(data, 0, None) else {
        return;
    };
    if face.is_cid() {
        return;
    }
    let Some(encoding) = face.encoding() else {
        return;
    };
    for code in 0..=u8::MAX {
        if !covered[usize::from(code)]
            && let Some(gid) = encoding.map(code)
            && gid.to_u32() != 0
            && let Some(sid) = encoding.charset().string_id(gid)
            && let Some(name) = face.string(sid).and_then(|s| std::str::from_utf8(s).ok())
            && let Some(symbol) = cff_math_symbol(family, name, u32::from(code))
        {
            out.entry(u32::from(code))
                .or_insert_with(|| symbol.to_string());
        }
    }
}

/// Whether the PDF processor supplies the metrics and encoding of a face.
fn standard_font(name: &str) -> bool {
    matches!(
        name,
        "Courier"
            | "Courier-Bold"
            | "Courier-Oblique"
            | "Courier-BoldOblique"
            | "Helvetica"
            | "Helvetica-Bold"
            | "Helvetica-Oblique"
            | "Helvetica-BoldOblique"
            | "Times-Roman"
            | "Times-Bold"
            | "Times-Italic"
            | "Times-BoldItalic"
            | "Symbol"
            | "ZapfDingbats"
    )
}

/// Review glyphs that only the TeX list names. `names` holds the PDF's own
/// names, `unnamed` the codes that the program's encoding may name. A
/// result without text means that the character stays unresolved.
fn review_names(
    page: &mut super::identity::Review,
    descriptor: Option<&Dict<'_>>,
    family: &str,
    mut names: HashMap<u32, String>,
    unnamed: &[u8],
    control: Option<&super::Control<'_>>,
) -> Result<HashMap<u32, Option<super::identity::RecoveredText>>> {
    use super::identity::RecoveredText;
    use skrifa::raw::ps::{cff::CffFontRef, type1::Type1Font};
    let mut results: HashMap<_, _> = names.keys().map(|&code| (code, None)).collect();
    let decode = |key: &[u8]| {
        descriptor
            .and_then(|d| d.get::<Stream<'_>>(key))
            .and_then(|s| s.decoded_data().ok())
            .filter(|data| data.len() <= exreader_core::document::MAX_RESOURCE_BYTES)
    };
    let mut add = |code: u8, name: &str, results: &mut HashMap<_, _>| {
        let slot = u32::from(code);
        if !super::tex_names::listed(name) {
            return false;
        }
        let known = cff_math_symbol(family, name, slot).map(RecoveredText::Scalar);
        results.insert(slot, known);
        if known.is_none() {
            names.insert(slot, name.to_owned());
        }
        known.is_none()
    };
    if let Some(data) = decode(b"FontFile") {
        let Ok(face) = Type1Font::new(&data) else {
            return Ok(results);
        };
        let mut glyphs = HashMap::new();
        if let Some(encoding) = face.encoding() {
            for &code in unnamed {
                if let Some(name) = encoding.glyph_name(code)
                    && add(code, name, &mut results)
                    && let Some(gid) = encoding.map(code)
                {
                    glyphs.insert(u32::from(code), gid);
                }
            }
        }
        if glyphs.len() < names.len() {
            for (gid, name) in face.glyph_names() {
                for (&code, _) in names.iter().filter(|(_, wanted)| wanted.as_str() == name) {
                    glyphs.entry(code).or_insert(gid);
                }
            }
        }
        for (code, gid) in glyphs {
            if gid.to_u32() != 0 {
                results.insert(
                    code,
                    page.type1_outline(&face, gid, code as u8, family, control)?,
                );
            }
        }
    } else if let Some(data) = decode(b"FontFile3") {
        let Ok(face) = CffFontRef::new_cff(&data, 0, None) else {
            return Ok(results);
        };
        if !face.is_cid()
            && let Some(encoding) = face.encoding()
        {
            for &code in unnamed {
                if let Some(gid) = encoding.map(code).filter(|gid| gid.to_u32() != 0)
                    && let Some(sid) = encoding.charset().string_id(gid)
                    && let Some(name) = face.string(sid).and_then(|s| std::str::from_utf8(s).ok())
                {
                    add(code, name, &mut results);
                }
            }
        }
        if !names.is_empty() {
            let wanted = names.iter().map(|(&c, n)| (c, n.as_str())).collect();
            let mut found = HashMap::new();
            page.type1c_symbols(&data, family, &wanted, |_| None, &mut found, control)?;
            results.extend(found.into_iter().map(|(code, text)| (code, Some(text))));
        }
    }
    Ok(results)
}

fn single_printable_ascii(text: &super::BfString) -> Option<char> {
    match text {
        super::BfString::Char(c) if (' '..='~').contains(c) => Some(*c),
        super::BfString::String(s) if s.len() == 1 => {
            let b = s.as_bytes()[0];
            (0x20..=0x7e).contains(&b).then_some(char::from(b))
        }
        _ => None,
    }
}

// Some built-in encodings omit an Adobe name for a math symbol.
// In particular, circlecopyrt gets an inferred copyright sign from
// the interpreter even for a plain ring. It still requires an exact
// match on the embedded contour and its advance.
fn unassigned_type1(name: &str, missing: bool) -> bool {
    (missing || name == "circlecopyrt") && name != ".notdef" && !name.is_empty()
}

fn math_family(family: &str) -> bool {
    family.starts_with("MathDesign-CH-Regular-")
        || family.starts_with("MathDesign-CH-Bold-")
        || matches!(
            family.trim_end_matches(|c: char| c.is_ascii_digit()),
            "LINE"
                | "LASY"
                | "LCIRCLE"
                | "MSAM"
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
                | "txsyc"
                | "bbding"
                | "FontAwesome5Free-Solid"
                | "MT2EXA"
                | "CJHebLSm"
                | "tcxtt"
        )
}

/// The base of a TeX extension name with a size suffix, such as
/// `parenleftBig`. These names are not part of the Adobe glyph list.
fn tex_size(name: &str) -> Option<&str> {
    let stem = name.split('.').next()?;
    ["bigg", "Bigg", "big", "Big", "text", "display"]
        .iter()
        .find_map(|size| stem.strip_suffix(size))
        .filter(|root| !root.is_empty())
}

/// Adobe values of the math names that can accompany a NUL destination.
/// They do not depend on the font family.
fn adobe_symbol(name: &str) -> Option<char> {
    if name.len() >= 128 {
        return None;
    }
    Some(match name.split('.').next()? {
        "parenleft" => '(',
        "parenright" => ')',
        "bracketleft" => '[',
        "bracketright" => ']',
        "braceleft" => '{',
        "braceright" => '}',
        "minus" => '−',
        "square" => '□',
        "radical" => '√',
        "union" => '∪',
        "intersection" => '∩',
        "logicaland" => '∧',
        "logicalor" => '∨',
        "angleleft" => '\u{2329}',
        "angleright" => '\u{232a}',
        "arrowright" => '→',
        "arrowleft" => '←',
        "summation" => '∑',
        "product" => '∏',
        "integral" => '∫',
        _ => return None,
    })
}

fn math_symbol(family: &str, name: &str, code: u32) -> Option<char> {
    if !math_family(family) {
        return None;
    }
    if family.starts_with("MathDesign-CH-Regular-") || family.starts_with("MathDesign-CH-Bold-") {
        // Adobe glyph names take precedence over the TeX extension
        // fallback. Preserve the original name here: union.display is
        // a variant of union, while uniondisplay is a large operator.
        if let Some(scalar) = adobe_symbol(name) {
            return Some(scalar);
        }
        if name.len() >= 64 {
            return None;
        }
        if name == "tildewide1" {
            return Some('\u{0303}');
        }
        let sized_big = name.len() > 4
            && matches!(name.as_bytes().last(), Some(b'1'..=b'7'))
            && name[..name.len() - 1].ends_with("big");
        let base = if sized_big {
            &name[..name.len() - 4]
        } else {
            name
        };
        let stem = base.split('.').next()?;
        let root = tex_size(base).unwrap_or(stem);
        let extended = match root {
            "parenleft" if sized_big || root != stem => Some('('),
            "parenright" if sized_big || root != stem => Some(')'),
            "bracketleft" if sized_big || root != stem => Some('['),
            "bracketright" if sized_big || root != stem => Some(']'),
            "braceleft" if sized_big || root != stem => Some('{'),
            "braceright" if sized_big || root != stem => Some('}'),
            "slash" if sized_big || root != stem => Some('/'),
            "backslash" if sized_big || root != stem => Some('\\'),
            "angbracketleft" => Some('⟨'),
            "angbracketright" => Some('⟩'),
            "floorleft" => Some('⌊'),
            "floorright" => Some('⌋'),
            "ceilingleft" => Some('⌈'),
            "ceilingright" => Some('⌉'),
            "radicaltp" => Some('┌'),
            "radicalbt" => Some('⎷'),
            "radicalvertex" => Some('⏐'),
            "radical" if sized_big || root != stem => Some('√'),
            "logicaland" => Some('⋀'),
            "logicalor" => Some('⋁'),
            "summation" if sized_big || root != stem => Some('∑'),
            "product" if sized_big || root != stem => Some('∏'),
            "integral" if sized_big || root != stem => Some('∫'),
            "coproduct" => Some('∐'),
            "union" => Some('⋃'),
            "intersection" => Some('⋂'),
            "vextendsingle" => Some('∣'),
            "vextenddouble" => Some('∥'),
            "bracehtipdownleft" | "bracehtipdownright" => Some('⏞'),
            "bracehtipupleft" | "bracehtipupright" => Some('⏟'),
            "bracehext" => Some('⎯'),
            "hatwide" | "hatwider" | "hatwidest" => Some('\u{0302}'),
            "tildewide" | "tildewider" | "tildewidest" => Some('\u{0303}'),
            _ => None,
        };
        if extended.is_some() {
            return extended;
        }
        return Some(match base {
            "angleleft" => '⟨',
            "angleright" => '⟩',
            "barex" => '∣',
            "radicallow" => '√',
            "epsilon1" => 'ϵ',
            "star" => '⋆',
            "lscript" => 'ℓ',
            "lessmuch" => '≪',
            "greatermuch" => '≫',
            "arrownortheast" => '↗',
            "prime" => '′',
            "negationslash" => '\u{0338}',
            "mapstochar" => '⊢',
            "diamondmath" => '⋄',
            "Nbbb" => 'ℕ',
            "Rbbb" => 'ℝ',
            "Zbbb" => 'ℤ',
            "square" => '□',
            "squaresolid" => '■',
            "bigstar" => '★',
            "check" => '✓',
            "trianglerightsld" => '▶',
            "triangleleftsld" => '◀',
            "trianglesolid" => '▲',
            _ => return None,
        });
    }
    if family == "bbding" {
        return match name {
            "enc-33" => Some('✓'),
            "enc-37" => Some('✗'),
            _ => None,
        };
    }
    if family == "FontAwesome5Free-Solid" {
        return (name == "play").then_some('▶');
    }
    if family == "txsyc" {
        return (name == "diamond1").then_some('◇');
    }
    if family == "MT2EXA" {
        return match (code, name) {
            (0, "NUL") => Some('('),
            (1, "SOH") => Some(')'),
            _ => None,
        };
    }
    if family == "CJHebLSm" {
        return (code == 33 && name == "endofword").then_some('\u{200b}');
    }
    if family == "tcxtt" {
        return (code == 96).then_some('`');
    }
    let family = family.trim_end_matches(|c: char| c.is_ascii_digit());
    if family == "LCIRCLE" {
        return (name == "a114").then_some('•');
    }
    if family == "LINE" {
        // TeX line.mf names slots by decimal value. Only reduced slopes
        // in the six-by-six line grid represent diagonal strokes. Some
        // of the other slots hold arrowheads, descending from 64 up.
        if code >= 128 || name.strip_prefix('a')?.parse::<u32>().ok()? != code {
            return None;
        }
        let rising = code < 64;
        let arrow = match (code, code % 64) {
            (27, _) => Some('←'),
            (45, _) => Some('→'),
            (54, _) => Some('↑'),
            (63, _) => Some('↓'),
            (_, 9 | 11 | 13 | 15 | 25 | 29 | 41 | 43 | 47 | 57 | 61) => {
                Some(if rising { '↙' } else { '↖' })
            }
            (_, 14 | 18 | 21 | 23 | 30 | 42 | 49 | 51 | 55 | 58 | 62) => {
                Some(if rising { '↗' } else { '↘' })
            }
            _ => None,
        };
        if arrow.is_some() {
            return arrow;
        }
        let mut x = code % 64 / 8 + 1;
        let mut y = code % 8 + 1;
        if x > 6 || y > 6 {
            return None;
        }
        while y != 0 {
            (x, y) = (y, x % y);
        }
        return (x == 1).then_some(if code < 64 { '╱' } else { '╲' });
    }
    if family == "LASY" {
        return Some(match name {
            "a3" => '⊳',
            "a50" => '□',
            "a51" => '◇',
            "a58" => '∼',
            _ => return None,
        });
    }
    let stem = name.split('.').next()?;
    let root = tex_size(name).unwrap_or(stem);
    if matches!(
        family,
        "CMSY" | "CMBSY" | "CMEX" | "LMMathExtension10-Regular" | "txexs" | "txexas"
    ) {
        let delimiter = match root {
            "angbracketleft" => Some('⟨'),
            "angbracketright" => Some('⟩'),
            "floorleft" => Some('⌊'),
            "floorright" => Some('⌋'),
            "ceilingleft" => Some('⌈'),
            "ceilingright" => Some('⌉'),
            _ => None,
        };
        if delimiter.is_some() {
            return delimiter;
        }
    }
    if matches!(
        family,
        "CMEX" | "LMMathExtension10-Regular" | "txexs" | "txexas"
    ) {
        return Some(match root {
            "parenleft" => '(',
            "parenright" => ')',
            "bracketleft" => '[',
            "bracketright" => ']',
            "braceleft" => '{',
            "braceright" => '}',
            "slash" => '/',
            "backslash" => '\\',
            "radicaltp" => '┌',
            "radicalbt" => '⎷',
            "radicalvertex" => '⏐',
            "radical" => '√',
            "logicaland" => '⋀',
            "logicalor" => '⋁',
            "summation" => '∑',
            "product" => '∏',
            "integral" => '∫',
            "coproduct" => '∐',
            "union" => '⋃',
            "intersection" => '⋂',
            "vextendsingle" => '∣',
            "vextenddouble" => '∥',
            "bracehtipdownleft" | "bracehtipdownright" => '⏞',
            "bracehtipupleft" | "bracehtipupright" => '⏟',
            "bracehext" => '⎯',
            "hatwide" | "hatwider" | "hatwidest" => '\u{0302}',
            "tildewide" | "tildewider" | "tildewidest" => '\u{0303}',
            _ => return None,
        });
    }
    Some(match name {
        "mapsto" => '↦',
        "circleminus" => '⊖',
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
        "shiftleft" => '↰',
        "shiftright" => '↱',
        "check" => '✓',
        "rightanglesw" => '⌞',
        "latticetop" => '⊤',
        "arrowhookleft" => '↪',
        "arrowhookright" => '↩',
        "triangleright" => '▹',
        "triangleleft" => '◃',
        "triangle" => '△',
        "trianglesolid" => '▲',
        "triangleinv" => '▽',
        "varint" | "dispvarint" => '∫',
        "varoint" => '∮',
        "XBox" => '☒',
        "CIRCLE" => '●',
        "rhd" => '⊳',
        "beth" => 'ℶ',
        _ => return None,
    })
}

fn symbol(family: &str, name: &str, code: u32) -> Option<char> {
    // AGL glyph names may have a dot suffix for display variants.
    // TeX names such as summationdisplay are distinct base names.
    if name.len() < 128 && name.split('.').next() == Some("summation") {
        return Some('\u{2211}');
    }
    if let Some(ch) = math_symbol(family, name, code) {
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

/// One `xnsh14` glyph: its byte, its box and the separator before it.
pub(super) type Fragment = (u8, TextRegion, Option<char>);

/// The length of the first run whose stems and marks can belong together.
pub(super) fn arabic_run(parts: &[Fragment]) -> usize {
    let Some((_, first, _)) = parts.first() else {
        return 0;
    };
    let em = first.quad[5] - first.quad[1];
    1 + parts
        .windows(2)
        .take_while(|pair| {
            let (last, next) = (&pair[0].1, &pair[1].1);
            next.flags == first.flags
                && next.quad[0] >= last.quad[0] - 0.8 * em
                && next.quad[0] <= last.quad[2] + em
                && (next.quad[1] - first.quad[1]).abs() <= em
        })
        .count()
}

struct ArabicLetter {
    stem: u8,
    region: TextRegion,
    accent: Option<char>,
    vowel: Option<char>,
    dots: Option<u8>,
}

impl ArabicLetter {
    /// Add a mark at `dy` from the baseline. Each kind occurs at most once.
    fn attach(&mut self, mark: u8, dy: f64) -> Option<()> {
        let up = dy > 0.;
        let previous = match mark {
            13 | 14 => self.accent.replace(match mark {
                14 => '\u{622}',
                _ if up => '\u{623}',
                _ => '\u{625}',
            }),
            11 | 12 | 15 | 21 => {
                if self.stem == 44 {
                    return None;
                }
                self.vowel.replace(match mark {
                    11 if up => '\u{64e}',
                    11 => '\u{650}',
                    12 => '\u{64f}',
                    15 => '\u{651}',
                    _ => '\u{652}',
                })
            }
            _ if matches!(mark, 10 | 46) == up => return None,
            _ => return self.dots.replace(mark).is_none().then_some(()),
        };
        previous.is_none().then_some(())
    }
}

/// Decode a complete horizontal run in which every mark lies over exactly one
/// stem. Keep the box of each stem, in logical order. The flag asks for a
/// word space before the letter.
pub(super) fn arabic(parts: &[Fragment]) -> Option<Vec<(bool, String, TextRegion)>> {
    if parts.len() > 128 {
        return None;
    }
    let is_mark = |c| matches!(c, 9..=21 | 46);
    let first = parts.first()?.1.quad;
    let em = first[5] - first[1];
    if em <= 0. || em.is_nan() {
        return None;
    }
    let mut stems: Vec<ArabicLetter> = Vec::new();
    for &(stem, region, _) in parts {
        let q = region.quad;
        // A mark can omit its width, in which case it stays at its origin.
        if (q[1] - q[3]).abs() > 1e-6
            || (q[0] - q[6]).abs() > 1e-6
            || q[2] < q[0]
            || (q[5] - q[1] - em).abs() > 0.01 * em
        {
            return None;
        }
        if is_mark(stem) {
            continue;
        }
        if q[2] <= q[0]
            || stems.last().is_some_and(|last| {
                q[0] < last.region.quad[2] - 0.06 * em
                    || (q[1] - stems[0].region.quad[1]).abs() > 0.25 * em
            })
        {
            return None;
        }
        stems.push(ArabicLetter {
            stem,
            region,
            accent: None,
            vowel: None,
            dots: None,
        });
    }
    for &(mark, region, _) in parts.iter().filter(|part| is_mark(part.0)) {
        let center = region.quad[0].midpoint(region.quad[2]);
        let mut hits = stems
            .iter_mut()
            .filter(|s| (s.region.quad[0]..=s.region.quad[2]).contains(&center));
        let (Some(hit), None) = (hits.next(), hits.next()) else {
            return None;
        };
        let dy = region.quad[1] - hit.region.quad[1];
        if !(0.03 * em..=0.95 * em).contains(&dy.abs()) {
            return None;
        }
        hit.attach(mark, dy)?;
    }
    let mut letters = Vec::new();
    // The letter to the right of the current one: its left edge, and whether
    // it is a comma.
    let mut right: Option<(f64, bool)> = None;
    for letter in stems.into_iter().rev() {
        let ArabicLetter {
            stem,
            region,
            accent,
            vowel,
            dots,
        } = letter;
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
        let comma = stem == 44;
        let space =
            !comma && right.is_some_and(|(edge, comma)| comma || edge - region.quad[2] > 0.2 * em);
        right = Some((region.quad[0], comma));
        let mut value = stem_char.to_string();
        value.extend(vowel);
        letters.push((space, value, region));
    }
    (!letters.is_empty()).then_some(letters)
}

// An embedded Microsoft symbol subtable can reuse ASCII positions in the
// private-use area. Slots can be sparse, but every named glyph must
// match an independent Mac Roman mapping. Never fill gaps in the subset.
fn symbolic_codes(face: &skrifa::FontRef<'_>, family: &str) -> Option<u128> {
    use skrifa::raw::TableProvider as _;
    let cmap = face.cmap().ok()?;
    let table = |platform: u16| {
        cmap.encoding_records()
            .iter()
            .position(|rec| rec.platform_id() as u16 == platform && rec.encoding_id() == 0)
            .and_then(|i| cmap.subtable(u16::try_from(i).ok()?).ok())
    };
    let windows = table(3)?;
    let limit = u32::from(face.maxp().ok()?.num_glyphs());
    let Some(mac) = table(1) else {
        return Some(0);
    };
    if !matches!(
        family.split(',').next()?,
        "TimesNewRoman"
            | "TimesNewRomanPSMT"
            | "TimesNewRomanPS-ItalicMT"
            | "Arial"
            | "ArialMT"
            | "Arial-BoldItalicMT"
            | "DejaVuSans"
            | "MS-Gothic+1"
            | "MS-PGothic"
            | "MS-UIGothic"
            | "MS-Gothic"
            | "MS-Mincho"
    ) || cmap.encoding_records().iter().any(|rec| {
        matches!(
            (rec.platform_id() as u16, rec.encoding_id()),
            (0, _) | (3, 1 | 10)
        )
    }) {
        return Some(0);
    }
    Some(sparse_latin(
        windows.iter().map(|(code, glyph)| (code, glyph.to_u32())),
        |code| {
            mac.map_codepoint(code)
                .map(skrifa::GlyphId::to_u32)
                .filter(|gid| *gid < limit)
        },
    ))
}

fn sparse_latin(
    entries: impl Iterator<Item = (u32, u32)>,
    mac: impl Fn(u32) -> Option<u32>,
) -> u128 {
    let mut previous = None;
    let mut count = 0;
    let mut mask = 0;
    for (index, (code, gid)) in entries.take(257).enumerate() {
        if index >= 256 {
            return 0;
        }
        if gid == 0 {
            continue;
        }
        if !(0xf000..=0xf0ff).contains(&code) || previous.is_some_and(|p| code <= p) {
            return 0;
        }
        previous = Some(code);
        let slot = code - 0xf000;
        if mac(slot) != Some(gid) {
            return 0;
        }
        count += 1;
        if (32..=126).contains(&slot) {
            mask |= 1u128 << slot;
        }
    }
    if count >= 3 { mask } else { 0 }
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
    fn indexed_latin_requires_three_independent_printable_slots() {
        let mut names = std::collections::HashMap::from([
            (40, "uni0000000b".into()),
            (41, "uni0000000C".into()),
            (0, "uni00000000".into()),
            (65, ".notdef".into()),
        ]);
        assert!(!super::indexed_latin("TimesNewRomanPSMT", &names));
        names.insert(48, "uni00000013".into());
        assert!(super::indexed_latin("TimesNewRomanPSMT", &names));
        assert!(!super::indexed_latin("MicrosoftYaHei", &names));
        names.insert(66, "uni00000024".into());
        assert!(!super::indexed_latin("TimesNewRomanPSMT", &names));
        let palatino = std::collections::HashMap::from([
            (65, "uni00000003".into()),
            (97, "uni0000008a".into()),
            (45, "uni0000022c".into()),
        ]);
        assert!(super::indexed_latin("PalatinoLinotype-Roman", &palatino));
        assert!(!super::indexed_latin("TimesNewRomanPSMT", &palatino));
    }

    #[test]
    fn postscript_declarations_do_not_hide_the_following_map() {
        let data=b"begincmap\r/CIDSystemInfo <<\r/Registry (Test) def\r/Ordering (Subset) def\r/Supplement 0 def\r>> def\r2 beginbfrange <02> <02> <fffd> <03> <03> <0041> endbfrange\rendcmap";
        let (occupied, placeholders) = super::parse_slots(data).unwrap();
        assert_eq!(occupied[1..5], [false, true, true, false]);
        assert_eq!(placeholders[1..5], [false, true, false, false]);
        assert!(super::parse_slots(&data[..data.len() - 7]).is_none());
    }

    #[test]
    fn only_a_single_explicit_replacement_can_trigger_shape_review() {
        let (_, unknown) = super::parse_slots(
            b"3 beginbfrange <41> <41> <fffd> <42> <42> <0041> <43> <43> <> endbfrange",
        )
        .unwrap();
        assert_eq!(&unknown[65..69], &[true, false, false, false]);
        assert!(super::parse_slots(b"2 beginbfchar <41> <fffd> <41> <0041> endbfchar").is_none());
    }

    #[test]
    fn review_unknown_slots_without_reinterpreting_named_characters() {
        assert!(super::unassigned_type1("shortrightarrow", true));
        assert!(super::unassigned_type1("circlecopyrt", false));
        assert!(!super::unassigned_type1("copyright", false));
        assert!(!super::unassigned_type1("shortrightarrow", false));
        assert!(!super::unassigned_type1(".notdef", true));
    }

    #[test]
    fn adobe_operators_precede_tex_size_fallback() {
        let face = "MathDesign-CH-Regular-Extension-10";
        for (name, ordinary, large) in [
            ("union", '∪', '⋃'),
            ("intersection", '∩', '⋂'),
            ("logicaland", '∧', '⋀'),
            ("logicalor", '∨', '⋁'),
        ] {
            assert_eq!(super::math_symbol(face, name, 50), Some(ordinary));
            assert_eq!(
                super::math_symbol(face, &format!("{name}.disp"), 50),
                Some(ordinary)
            );
            assert_eq!(
                super::math_symbol(face, &format!("{name}display"), 50),
                Some(large)
            );
        }
        assert_eq!(super::math_symbol(face, "angleleft", 1), Some('\u{2329}'));
        assert_eq!(super::math_symbol(face, "angleright", 2), Some('\u{232a}'));
        assert_eq!(super::math_symbol(face, "angleleftbig1", 3), Some('⟨'));
        assert_eq!(super::math_symbol(face, "unionbig8", 4), None);
        assert_eq!(super::math_symbol("Other", "union", 50), None);
    }

    #[test]
    fn tex_size_suffixes_and_line_slots_are_checked() {
        assert_eq!(
            super::math_symbol("CMEX10", "angbracketleftBigg", 68),
            Some('⟨')
        );
        assert_eq!(super::math_symbol("CMEX10", "slashBig", 46), Some('/'));
        assert_eq!(
            super::math_symbol("CMEX10", "backslashbigg", 47),
            Some('\\')
        );
        assert_eq!(super::math_symbol("CMMI10", "slashBig", 46), None);
        assert_eq!(
            super::math_symbol("CMEX10", "angbracketleftoversize", 68),
            None
        );
        assert_eq!(super::math_symbol("CMEX10", "bracelefttp", 56), None);
        assert_eq!(
            super::cff_math_symbol("CMEX10", "bracelefttp", 56),
            Some('⎧')
        );
        assert_eq!(super::cff_math_symbol("CMEX10", "braceex", 62), Some('⎪'));
        assert_eq!(super::cff_math_symbol("Helvetica", "bracelefttp", 56), None);
        assert_eq!(super::math_symbol("LINE10", "a24", 24), Some('╱'));
        assert_eq!(super::math_symbol("LINE10", "a24", 25), None);
        for (code, arrow) in [
            (9, '↙'),
            (18, '↗'),
            (27, '←'),
            (45, '→'),
            (54, '↑'),
            (58, '↗'),
            (63, '↓'),
            (73, '↖'),
            (122, '↘'),
        ] {
            let name = format!("a{code}");
            assert_eq!(super::math_symbol("LINE10", &name, code), Some(arrow));
            assert_eq!(super::math_symbol("LINE10", &name, code + 1), None);
        }
        // The heads of the four axes have no descending counterpart.
        assert_eq!(super::math_symbol("LINE10", "a91", 91), None);
        assert_eq!(super::math_symbol("LASY6", "a58", 58), Some('∼'));
        assert_eq!(super::math_symbol("LASY6", "a59", 59), None);
        assert_eq!(super::math_symbol("LASYX", "a58", 58), None);
        assert_eq!(
            super::math_symbol("MathDesign-CH-Regular-Extension-10", "braceleftbig6", 168),
            Some('{')
        );
        assert_eq!(
            super::math_symbol("MathDesign-CH-Regular-Extension-10", "tildewide1", 98),
            Some('\u{0303}')
        );
        assert_eq!(
            super::math_symbol("MathDesign-CH-Regular-Extension-10", "bracelefttp", 56),
            None
        );
        assert_eq!(
            super::math_symbol("MathDesign-CH-Regular-Extension-10", "braceleftbig8", 168),
            None
        );
        assert_eq!(
            super::math_symbol("MathDesign-CH-Bold-Italic-MathItalic-10", "epsilon1", 34),
            Some('ϵ')
        );
        assert_eq!(
            super::math_symbol("MathDesign-CH-Regular-MathDesignSymbolA-10", "Rbbb", 82),
            Some('ℝ')
        );
        assert_eq!(super::math_symbol("bbding", "enc-33", 33), Some('✓'));
        assert_eq!(super::math_symbol("bbding", "enc-37", 37), Some('✗'));
        assert_eq!(super::math_symbol("bbding", "enc-34", 34), None);
        assert_eq!(super::math_symbol("LCIRCLE10", "a114", 114), Some('•'));
        assert_eq!(super::math_symbol("txsyc", "diamond1", 1), Some('◇'));
        assert_eq!(
            super::math_symbol("FontAwesome5Free-Solid", "play", 1),
            Some('▶')
        );
        assert_eq!(super::math_symbol("MT2EXA", "NUL", 0), Some('('));
        assert_eq!(super::math_symbol("MT2EXA", "SOH", 1), Some(')'));
        assert_eq!(super::math_symbol("MT2EXA", "SOH", 0), None);
        assert_eq!(super::math_symbol("MSAM10", "shiftleft", 1), Some('↰'));
        for name in ["Rbbb", "epsilon1", "enc-33", "braceleftbig6"] {
            assert_eq!(super::math_symbol("Helvetica", name, 33), None);
        }
    }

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

    /// A map with one bfchar block. `row` replaces the pair at one index.
    fn byte_table(space: &str, declared: usize, rows: usize, row: Option<(usize, &str)>) -> String {
        use std::fmt::Write as _;
        let mut data = format!("begincmap {space} {declared} beginbfchar ");
        for code in 0..rows {
            match row {
                Some((at, text)) if at == code => write!(data, "{text} ").unwrap(),
                _ => write!(data, "<{:02x}> <{:04x}> ", code & 255, code + 256).unwrap(),
            }
        }
        data + "endbfchar endcmap"
    }

    fn codespace(first: &str, last: &str) -> String {
        format!("1 begincodespacerange <{first}> <{last}> endcodespacerange")
    }

    #[test]
    fn a_complete_byte_table_can_fill_one_block() {
        for size in [101, 128, 151, 200, 201, 255, 256] {
            let space = codespace("00", &format!("{:02x}", size - 1));
            let data = byte_table(&space, size, size, Some((100, "<64> <fffd>")));
            let (covered, unknown) = super::parse_slots(data.as_bytes()).unwrap();
            assert_eq!(covered.iter().filter(|v| **v).count(), size);
            assert!(covered[..size].iter().all(|v| *v));
            assert_eq!(unknown.iter().position(|v| *v), Some(100));
            assert_eq!(unknown.iter().filter(|v| **v).count(), 1);
        }
        let data = byte_table(&codespace("00", "96"), 151, 151, Some((100, "<64> <>")));
        assert!(simple_coverage(data.as_bytes()).unwrap()[100]);
    }

    #[test]
    fn a_long_block_needs_every_code_of_the_sole_codespace() {
        let part = codespace("00", "96");
        let full = codespace("00", "ff");
        let rejected = |data: &str| simple_coverage(data.as_bytes()).is_none();
        for (space, declared, rows) in [
            (part.clone(), 151, 150),
            (part.clone(), 151, 152),
            (part.clone(), 150, 150),
            (part.clone(), 152, 152),
            (full.clone(), 101, 101),
            (full.clone(), 128, 128),
            (full.clone(), 151, 151),
            (full.clone(), 256, 255),
            (full.clone(), 256, 257),
            (full.clone(), 257, 257),
            (String::new(), 256, 256),
            (codespace("01", "97"), 151, 151),
            (codespace("0000", "ffff"), 256, 256),
            (codespace("0000", "0096"), 151, 151),
            (part.replacen('1', "2", 1), 151, 151),
            (format!("{part} {}", codespace("97", "ff")), 151, 151),
            (codespace("00", "7f> <80> <ff"), 256, 256),
        ] {
            let data = byte_table(&space, declared, rows, None);
            assert!(rejected(&data), "{space} {declared} {rows}");
        }
        for (at, row) in [
            (100, "<63> <0163>"),
            (100, "<63> <fffd>"),
            (150, "<97> <0197>"),
            (120, "<0078> <0178>"),
            (120, "<78> <d800>"),
            (120, "<78> <78>"),
            (120, "<78> 376"),
            (120, "<78> [<0178>]"),
            (120, "<78>"),
        ] {
            assert!(
                rejected(&byte_table(&part, 151, 151, Some((at, row)))),
                "{row}"
            );
        }
        // The last two codes in the opposite order.
        let swapped = Some((149, "<96> <0196> <95> <0195>"));
        assert!(rejected(&byte_table(&part, 151, 150, swapped)));
        let table = byte_table(&part, 151, 151, None);
        assert!(!rejected(&table));
        for data in [
            table.replace("begincmap ", ""),
            table.replace(" endcmap", ""),
            table.replace("bfchar", "bfrange"),
            table.replace("endcmap", "1 beginbfchar <41> <0041> endbfchar endcmap"),
        ] {
            assert!(rejected(&data), "{data}");
        }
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

#[cfg(test)]
mod recovered_spacing {
    use super::super::{Affine, BfString, Projection, Sample, identity::Profile};
    use super::{Dict, Metrics};

    #[test]
    fn piece_name_without_a_verified_shape_cannot_replace_text() {
        let mut face = Metrics::read(&Dict::empty()).unwrap();
        face.differences.insert(81, "dcurlyleft".into());
        let mut missing = String::from("\u{fffd}");
        assert!(face.recover_named(81, &mut missing).is_none());
        assert_eq!(missing, "\u{fffd}");
        face.named_symbols.insert(
            81,
            super::super::identity::RecoveredText::Scalar('\u{23df}'),
        );
        for value in ["", "x", "\0"] {
            let mut mapped = String::from(value);
            assert!(face.recover_named(81, &mut mapped).is_none());
            assert_eq!(mapped, value);
        }
        assert!(face.recover_named(81, &mut missing).is_some());
        assert_eq!(missing, "\u{23df}");
    }

    #[test]
    fn an_explicit_nul_survives_only_without_a_meaningful_name() {
        let mut face = Metrics::read(&Dict::empty()).unwrap();
        for (code, name, value) in [
            (1, "A1", "\0"),
            (2, "summation.disp", "\0"),
            (7, "parenleftBig", "\0"),
            (8, "parenleft", "\0"),
            (3, "A3", "\u{fffd}"),
            (4, "A4", ""),
        ] {
            face.differences.insert(code, name.into());
            face.explicit.insert(code, value.into());
        }
        face.differences.insert(5, "A5".into());
        for (code, input, expected) in [
            (1, "\u{fffd}", "\0"),
            (1, "x", "x"),
            (2, "\u{fffd}", "∑"),
            (7, "\u{fffd}", "\0"),
            (7, "(", "\0"),
            (8, "\u{fffd}", "("),
            (3, "\u{fffd}", "\u{fffd}"),
            (4, "\u{fffd}", ""),
            (5, "\u{fffd}", "\u{fffd}"),
            (6, "\u{fffd}", "\u{fffd}"),
        ] {
            let mut text = String::from(input);
            assert!(face.decode(code, &mut text).is_none());
            assert_eq!(text, expected, "code {code}");
        }
    }

    #[test]
    fn outline_recovery_fills_only_an_absent_character() {
        use super::super::identity::{Recovered, RecoveredText};
        let mut face = Metrics::read(&Dict::empty()).unwrap();
        let record = |reviewed| Recovered {
            text: RecoveredText::Scalar('′'),
            reviewed,
        };
        face.reviewed_cids.insert(9, record(false));
        let mut absent = None;
        face.fill_reviewed_cid(9, &mut absent);
        assert!(matches!(absent, Some(BfString::Char('′'))));
        for ch in ['A', ' ', '\u{fffd}'] {
            let mut mapped = Some(BfString::Char(ch));
            face.fill_reviewed_cid(9, &mut mapped);
            assert!(matches!(mapped,Some(BfString::Char(value)) if value==ch));
        }
        let mut empty = Some(BfString::String(String::new()));
        face.fill_reviewed_cid(9, &mut empty);
        assert!(matches!(empty,Some(BfString::String(s)) if s.is_empty()));
        // A reviewed outline also resolves an explicit replacement.
        face.reviewed_cids.insert(9, record(true));
        for (ch, expected) in [('A', 'A'), (' ', ' '), ('\u{fffd}', '′')] {
            let mut mapped = Some(BfString::Char(ch));
            face.fill_reviewed_cid(9, &mut mapped);
            assert!(matches!(mapped,Some(BfString::Char(value)) if value==expected));
        }
        // A verified multi-character run fills absent or replacement CIDs
        // without displacing meaningful mapped characters.
        face.reviewed_cids.insert(
            12,
            Recovered {
                text: RecoveredText::Run("ti"),
                reviewed: true,
            },
        );
        let mut absent = None;
        face.fill_reviewed_cid(12, &mut absent);
        assert!(matches!(absent, Some(BfString::String(ref s)) if s == "ti"));
        let mut repl = Some(BfString::Char('\u{fffd}'));
        face.fill_reviewed_cid(12, &mut repl);
        assert!(matches!(repl, Some(BfString::String(ref s)) if s == "ti"));
        let mut mapped = Some(BfString::Char('A'));
        face.fill_reviewed_cid(12, &mut mapped);
        assert!(matches!(mapped, Some(BfString::Char('A'))));
    }

    #[test]
    fn ascii_conflict_override_replaces_only_conflicting_printable_ascii() {
        let mut face = Metrics::read(&Dict::empty()).unwrap();
        face.conflict_cids.insert(10, '\u{30fb}');
        face.conflict_cids.insert(11, ']');

        let mut mapped = Some(BfString::Char('7'));
        face.fill_reviewed_cid(10, &mut mapped);
        assert!(matches!(mapped, Some(BfString::Char('\u{30fb}'))));

        let mut single_str = Some(BfString::String("[".into()));
        face.fill_reviewed_cid(11, &mut single_str);
        assert!(matches!(single_str, Some(BfString::Char(']'))));

        // Same scalar stays unchanged; non-ASCII, control, multi-char, empty and
        // replacement mappings are never displaced by conflict_cids.
        for (code, input, expected_char) in [
            (11, BfString::Char(']'), Some(']')),
            (10, BfString::Char('\u{03b1}'), Some('\u{03b1}')),
            (10, BfString::Char('\u{211d}'), Some('\u{211d}')),
            (10, BfString::Char('\0'), Some('\0')),
            (10, BfString::Char('\u{fffd}'), Some('\u{fffd}')),
        ] {
            let mut value = Some(input);
            face.fill_reviewed_cid(code, &mut value);
            assert!(matches!(value, Some(BfString::Char(c)) if Some(c) == expected_char));
        }
        for multi in ["", "ab"] {
            let mut value = Some(BfString::String(multi.into()));
            face.fill_reviewed_cid(10, &mut value);
            assert!(matches!(value, Some(BfString::String(ref s)) if s == multi));
        }
        let mut missing = None;
        face.fill_reviewed_cid(10, &mut missing);
        assert!(missing.is_none());
    }

    #[test]
    fn line_break_precedes_a_space_identified_only_by_its_outline() {
        let mut face = Metrics::read(&Dict::empty()).unwrap();
        face.embedded = true;
        face.identity = Some(Profile::Legacy);
        let sample = |code, unicode: Option<char>, y| Sample {
            outline: None,
            code,
            unicode: unicode.map(BfString::Char),
            transform: Affine::translate((10., y)) * Affine::scale(0.012),
            advance: 500.,
            flags: 0,
            declared: super::super::Declared::Text,
        };
        for (mapped, expected) in [(None, "A\n "), (Some(' '), "A "), (Some('B'), "A\nB")] {
            let mut out = Projection::default();
            out.glyph(sample(65, Some('A'), 100.), Some(&face), true)
                .unwrap();
            out.positioned = true;
            out.glyph(sample(2, mapped, 70.), Some(&face), true)
                .unwrap();
            assert_eq!(out.text, expected);
            assert_eq!(out.regions.len(), 2);
            assert_eq!(out.regions[1].end, expected.len());
        }
    }
}

#[cfg(test)]
mod sparse_tests {
    use super::sparse_latin;
    #[test]
    fn sparse_symbols_require_complete_cross_platform_agreement() {
        let symbols = [(0xf020, 3), (0xf025, 8), (0xf041, 36), (0xf094, 191)];
        let mac = |slot| match slot {
            32 => Some(3),
            37 => Some(8),
            65 => Some(36),
            148 => Some(191),
            _ => None,
        };
        assert_eq!(
            sparse_latin(symbols.into_iter(), mac),
            1u128 << 32 | 1u128 << 37 | 1u128 << 65
        );
        assert_eq!(sparse_latin(symbols.into_iter().take(2), mac), 0);
        for bad in [(0xf094, 192), (0xf041, 36), (0x10001, 8)] {
            let mut entries = symbols;
            entries[3] = bad;
            assert_eq!(sparse_latin(entries.into_iter(), mac), 0);
        }
    }
}

#[cfg(test)]
mod type1_tests {
    use super::{parse_slots, symbol};
    #[test]
    fn empty_blocks_are_distinct_from_missing_or_invalid_cmaps() {
        let (covered, placeholders) =
            parse_slots(b"begincmap 0 beginbfrange endbfrange 0 beginbfchar endbfchar endcmap")
                .unwrap();
        assert!(covered.iter().chain(placeholders.iter()).all(|v| !*v));
        let space = "begincmap 1 begincodespacerange <00> <ff> endcodespacerange";
        let (covered, _) = parse_slots(format!("{space} endcmap").as_bytes()).unwrap();
        assert!(covered.iter().all(|v| !*v));
        for tail in [
            "",
            " /Base usecmap endcmap",
            " 1 beginbfchar endbfchar endcmap",
        ] {
            assert!(parse_slots(format!("{space}{tail}").as_bytes()).is_none());
        }
        for invalid in [
            b"begincmap 1 begincodespacerange <0000> <ffff> endcodespacerange endcmap".as_slice(),
            b"begincmap endcmap",
            b"begincmap 0 beginbfchar endbfchar",
            b"begincmap 0 beginbfchar <41> <0061> endbfchar endcmap",
            b"begincmap /Base usecmap 0 beginbfchar endbfchar endcmap",
        ] {
            assert!(parse_slots(invalid).is_none());
        }
    }

    #[test]
    fn adobe_variant_suffix_does_not_authorize_a_longer_base_name() {
        assert_eq!(symbol("Example", "summation.disp", 81), Some('∑'));
        assert_ne!(symbol("Example", "summationdisplay", 81), Some('∑'));
    }
}
