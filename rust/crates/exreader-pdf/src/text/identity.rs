// SPDX-License-Identifier: MIT
//! Verify embedded outlines before recovering missing Identity text.
#[path = "equation_data.rs"]
mod equation_data;
#[path = "equation_families.rs"]
mod equation_families;
use skrifa::{
    GlyphId,
    raw::{
        model::glyph::outline::PathSink,
        ps::{Sid, cff::CffFontRef},
    },
};

#[path = "reviewed_data.rs"]
mod reviewed_data;

use exreader_core::error::{Control, Result, check_cancelled};
use std::collections::HashMap;

/// Restrict review to page CIDs with no decoded text (and printable ASCII CIDs
/// that may need conflict verification against verified embedded outlines).
/// Keep a single page budget across fonts and nested forms, without retaining
/// font programs.
#[derive(Default)]
pub(super) struct Review {
    codes: Vec<u16>,
    ascii_codes: Vec<u16>,
    missing_bytes: [u64; 4],
    inferred_bytes: [u64; 4],
    glyphs: usize,
    points: usize,
}

/// Recovered text for an unresolved glyph: either a single scalar or a
/// verified multi-character run (e.g., ligature or Indic conjunct).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecoveredText {
    Scalar(char),
    /// A vowel sign and the mark that follows it.
    Pair(char, char),
    Run(&'static str),
}

impl RecoveredText {
    pub(super) fn to_bf_string(self) -> BfString {
        match self {
            Self::Scalar(ch) => BfString::Char(ch),
            _ => BfString::String(self.into_string()),
        }
    }

    pub(super) fn into_string(self) -> String {
        let mut text = String::new();
        self.push_to(&mut text);
        text
    }

    pub(super) fn push_to(self, out: &mut String) {
        match self {
            Self::Scalar(ch) => out.push(ch),
            Self::Pair(base, mark) => out.extend([base, mark]),
            Self::Run(text) => out.push_str(text),
        }
    }

    pub(super) fn scalar(self) -> Option<char> {
        match self {
            Self::Scalar(ch) => Some(ch),
            Self::Pair(..) | Self::Run(_) => None,
        }
    }
}

/// Text for an unresolved CID. `reviewed` means that its outline is in
/// the reviewed table, independent of the glyph order of an equation font.
#[derive(Clone, Copy)]
pub(super) struct Recovered {
    pub(super) text: RecoveredText,
    pub(super) reviewed: bool,
}

pub(super) fn known_family(family: &str) -> bool {
    equation_families::FAMILIES.binary_search(&family).is_ok()
}

fn collect_cids(values: impl Iterator<Item = u32>) -> (Vec<u16>, [u64; 4]) {
    let mut seen = Vec::new();
    let mut codes = Vec::new();
    for cid in values
        .filter_map(|n| u16::try_from(n).ok())
        .filter(|n| *n != 0)
    {
        if seen.is_empty() {
            seen.resize(1024, 0_u64);
        }
        let word = &mut seen[usize::from(cid) / 64];
        let mask = 1u64 << (cid % 64);
        if *word & mask == 0 {
            *word |= mask;
            codes.push(cid);
        }
    }
    let mut bytes = [0; 4];
    if !seen.is_empty() {
        bytes.copy_from_slice(&seen[..4]);
    }
    (codes, bytes)
}

impl Review {
    #[cfg(test)]
    pub(super) fn new(values: impl Iterator<Item = u32>) -> Self {
        Self::with_ascii(values, std::iter::empty())
    }

    pub(super) fn with_ascii(
        missing: impl Iterator<Item = u32>,
        ascii: impl Iterator<Item = u32>,
    ) -> Self {
        let (codes, missing_bytes) = collect_cids(missing);
        let (ascii_codes, _) = collect_cids(ascii);
        Self {
            codes,
            ascii_codes,
            missing_bytes,
            ..Self::default()
        }
    }

    /// Add the simple codes whose text may be inferred from a TeX name.
    pub(super) fn with_inferred(mut self, codes: impl Iterator<Item = u32>) -> Self {
        for code in codes.filter(|code| *code < 256) {
            self.inferred_bytes[(code / 64) as usize] |= 1u64 << (code % 64);
        }
        self
    }

    pub(super) fn has_ascii(&self) -> bool {
        !self.ascii_codes.is_empty()
    }

    pub(super) fn needs_byte(&self, code: u32) -> bool {
        code < 256 && self.missing_bytes[(code / 64) as usize] & (1u64 << (code % 64)) != 0
    }

    pub(super) fn inferred_codes(&self) -> impl Iterator<Item = u8> + use<> {
        let bytes = self.inferred_bytes;
        (0..=u8::MAX).filter(move |&code| bytes[usize::from(code / 64)] & (1 << (code % 64)) != 0)
    }

    /// Verify an explicit replacement character against the embedded
    /// Type 1 charstring. A glyph name alone cannot displace a CMap.
    pub(super) fn type1_symbol(
        &mut self,
        font: &skrifa::raw::ps::type1::Type1Font,
        code: u8,
        family: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Option<RecoveredText>> {
        let Some(gid) = font
            .encoding()
            .and_then(|enc| enc.map(code))
            .filter(|g| g.to_u32() != 0)
        else {
            return Ok(None);
        };
        self.type1_outline(font, gid, code, family, control)
    }

    pub(super) fn type1_outline(
        &mut self,
        font: &skrifa::raw::ps::type1::Type1Font,
        gid: GlyphId,
        code: u8,
        family: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Option<RecoveredText>> {
        let shape = self.type1_shape(font, gid, control)?;
        Ok(shape.and_then(|shape| shape.reviewed_text(u16::from(code), family)))
    }

    /// Measure the half strokes of an arrow tip font with its own encoding.
    /// Slot zero is a valid direction, although it never denotes a CID.
    pub(super) fn tip_strokes(
        &mut self,
        font: &skrifa::raw::ps::type1::Type1Font,
        side: super::tips::Side,
        control: Option<&Control<'_>>,
    ) -> Result<HashMap<u32, super::tips::Stroke>> {
        let mut strokes = HashMap::new();
        let Some(encoding) = font.encoding() else {
            return Ok(strokes);
        };
        for code in 0..=u8::MAX {
            let slot = u32::from(code);
            if (code != 0 && !self.needs_byte(slot)) || encoding.glyph_name(code).is_none() {
                continue;
            }
            let Some(gid) = encoding.map(code).filter(|g| g.to_u32() != 0) else {
                continue;
            };
            if let Some(shape) = self.type1_shape(font, gid, control)?
                && !shape.overflow
                && shape.advance == Some(0)
                && shape.endpoints.len() == 1
                && let Some(stroke) = super::tips::Stroke::measure(side, &shape.points)
            {
                strokes.insert(slot, stroke);
            }
        }
        Ok(strokes)
    }

    fn type1_shape(
        &mut self,
        font: &skrifa::raw::ps::type1::Type1Font,
        gid: GlyphId,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Outline>> {
        self.measure(control, || {
            let mut shape = Outline::default();
            shape.advance = font
                .draw(gid, None, &mut shape)
                .ok()
                .flatten()
                .and_then(integral_advance);
            Some(shape)
        })
    }

    /// Look up `names` in a name-keyed CFF program and keep only glyphs with
    /// a reviewed outline and advance, or a verified source glyph index.
    /// `width` is the declared advance of a code that no map covers.
    /// Repeated names are ambiguous.
    pub(super) fn type1c_symbols(
        &mut self,
        data: &[u8],
        family: &str,
        names: &HashMap<u32, &str>,
        width: impl Fn(u32) -> Option<f64>,
        results: &mut HashMap<u32, RecoveredText>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let Ok(face) = CffFontRef::new_cff(data, 0, None) else {
            return Ok(());
        };
        let Some(charset) = face.charset().filter(|_| !face.is_cid()) else {
            return Ok(());
        };
        let wanted: std::collections::HashSet<_> = names.values().copied().collect();
        let mut glyphs = HashMap::new();
        for id in 1..=u32::from(u16::MAX) {
            if id.is_multiple_of(256) {
                check_cancelled(control)?;
            }
            let gid = GlyphId::new(id);
            let Some(sid) = charset.string_id(gid) else {
                break;
            };
            if let Some(name) = face.string(sid).and_then(|s| std::str::from_utf8(s).ok())
                && wanted.contains(name)
            {
                glyphs
                    .entry(name)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(gid));
            }
        }
        let equations = face.upem() == 1000 && program_family(data) == Some("Cambria");
        for (&code, name) in names {
            let Ok(slot) = u16::try_from(code) else {
                continue;
            };
            let Some(&Some(gid)) = glyphs.get(name) else {
                continue;
            };
            let Some(shape) = self.measure(control, || cff_shape(&face, gid))? else {
                continue;
            };
            let recovered = shape.reviewed_text(slot, family).or_else(|| {
                let width = width(code)?;
                if *name == "g3"
                    && let Some(advance) = named_space(family, slot, gid.to_u32(), face.upem())
                {
                    return (shape.points.is_empty() && shape.advance == Some(advance))
                        .then_some(RecoveredText::Scalar(' '));
                }
                equations
                    .then(|| indexed_equation(name, width, shape.advance?))
                    .flatten()
                    .map(RecoveredText::Scalar)
            });
            if let Some(recovered) = recovered {
                results.insert(code, recovered);
            }
        }
        Ok(())
    }

    /// Review codes that only the program's own Type 1 encoding selects.
    pub(super) fn builtin_symbols(
        &mut self,
        descriptor: &Dict<'_>,
        family: &str,
        codes: &[u8],
        results: &mut HashMap<u32, RecoveredText>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let program = |key: &[u8]| {
            descriptor
                .get::<Stream<'_>>(key)
                .and_then(|s| Some(s.decoded_data().ok()?.into_owned()))
                .filter(|data| data.len() <= exreader_core::document::MAX_RESOURCE_BYTES)
        };
        if let Some(data) = program(b"FontFile") {
            let Ok(face) = skrifa::raw::ps::type1::Type1Font::new(&data) else {
                return Ok(());
            };
            for &code in codes {
                if let Some(found) = self.type1_symbol(&face, code, family, control)? {
                    results.entry(u32::from(code)).or_insert(found);
                }
            }
        } else if let Some(data) = program(b"FontFile3") {
            let Ok(face) = CffFontRef::new_cff(&data, 0, None) else {
                return Ok(());
            };
            let Some(encoding) = face.encoding().filter(|_| !face.is_cid()) else {
                return Ok(());
            };
            for &code in codes {
                let Some(gid) = encoding.map(code).filter(|gid| gid.to_u32() != 0) else {
                    continue;
                };
                if let Some(shape) = self.measure(control, || cff_shape(&face, gid))?
                    && let Some(found) = shape.reviewed_text(u16::from(code), family)
                {
                    results.entry(u32::from(code)).or_insert(found);
                }
            }
        }
        Ok(())
    }

    fn measure(
        &mut self,
        control: Option<&Control<'_>>,
        load: impl FnOnce() -> Option<Outline>,
    ) -> Result<Option<Outline>> {
        if self.glyphs >= 131_072 || self.points >= 8_000_000 {
            return Ok(None);
        }
        if self.glyphs.is_multiple_of(64) {
            check_cancelled(control)?;
        }
        self.glyphs += 1;
        let Some(shape) = load() else {
            return Ok(None);
        };
        self.points += shape.points.len();
        Ok((self.points <= 8_000_000).then_some(shape))
    }

    fn inspect(
        &mut self,
        profile: Option<Profile>,
        family: &str,
        results: &mut HashMap<u32, String>,
        control: Option<&Control<'_>>,
        mut load: impl FnMut(u16) -> Option<Outline>,
    ) -> Result<Option<Profile>> {
        for &cid in &self.codes {
            if self.glyphs >= 131_072 || self.points >= 8_000_000 {
                break;
            }
            if self.glyphs.is_multiple_of(64) {
                check_cancelled(control)?;
            }
            self.glyphs += 1;
            if profile.is_some_and(|p| p.lookup(u32::from(cid)).is_some()) {
                continue;
            }
            let Some(outline) = load(cid) else { continue };
            self.points += outline.points.len();
            if self.points <= 8_000_000
                && let Some(found) = outline
                    .reviewed_text(cid, family)
                    .or_else(|| outline.keyed_space(cid, family))
            {
                results
                    .entry(u32::from(cid))
                    .or_insert_with(|| found.into_string());
            }
        }
        Ok(profile)
    }
}

fn lookup_reviewed(key: u64, width: u16, cid: u16) -> Option<char> {
    let records = reviewed_data::REVIEWED;
    let start = records.partition_point(|row| row.0 < key);
    let mut answer = None;
    for &(fingerprint, advance, slot, scalar) in &records[start..] {
        if fingerprint != key {
            break;
        }
        if advance == width && (slot == 0 || slot == cid) {
            let value = char::from_u32(scalar)?;
            if answer.is_some_and(|previous| previous != value) {
                return None;
            }
            answer = Some(value);
        }
    }
    answer
}

fn family_scalar(key: u64, width: u16, family: &str) -> Option<char> {
    let records = equation_families::SHAPES;
    let start = records.partition_point(|row| row.0 < key);
    let mut answer = None;
    for &(fingerprint, advance, index, scalar) in &records[start..] {
        if fingerprint != key {
            break;
        }
        if advance == width && equation_families::FAMILIES.get(usize::from(index)) == Some(&family)
        {
            let value = char::from_u32(scalar)?;
            if answer.is_some_and(|previous| previous != value) {
                return None;
            }
            answer = Some(value);
        }
    }
    answer
}

fn family_run(key: u64, width: u16, family: &str) -> Option<&'static str> {
    let records = equation_families::RUNS;
    let start = records.partition_point(|row| row.0 < key);
    records[start..]
        .iter()
        .take_while(|row| row.0 == key)
        .find(|row| row.1 == width && row.2 == family)
        .map(|row| row.3)
}

#[derive(Default)]
struct Outline {
    points: Vec<(i32, i32, u8)>,
    endpoints: Vec<u16>,
    advance: Option<u16>,
    start: usize,
    overflow: bool,
}

impl Outline {
    fn point(&mut self, x: f32, y: f32, tag: u8) {
        if self.points.len() >= 65535 || !x.is_finite() || !y.is_finite() {
            self.overflow = true;
            return;
        }
        self.points.push((x.floor() as i32, y.floor() as i32, tag));
    }
    fn reviewed_text(&self, cid: u16, family: &str) -> Option<RecoveredText> {
        let key = self.relative_hash()?;
        let width = self.advance?;
        lookup_reviewed(key, width, cid)
            .or_else(|| family_scalar(key, width, family))
            .map(RecoveredText::Scalar)
            .or_else(|| family_run(key, width, family).map(RecoveredText::Run))
    }
    /// The blank slot of a CID-keyed face, with its own design advance.
    fn keyed_space(&self, cid: u16, family: &str) -> Option<RecoveredText> {
        let advance = match family {
            "MicrosoftYaHei-GBK-EUC-H" => 296,
            "MicrosoftYaHei-Bold-GBK-EUC-H" => 298,
            _ => return None,
        };
        (cid == 3 && self.points.is_empty() && !self.overflow && self.advance == Some(advance))
            .then_some(RecoveredText::Scalar(' '))
    }
    /// Three equal round dots, evenly spaced across one em. `TrueType` and
    /// CFF programs can start a contour anywhere and in either direction.
    fn horizontal_ellipsis(&self, em: f64) -> bool {
        if em < 128. || self.overflow || self.endpoints.len() != 3 || self.points.len() > 144 {
            return false;
        }
        let near = |value: f64, target: f64| (value / em - target).abs() <= 0.025;
        let mut slots = [false; 3];
        let mut first = 0;
        for &last in &self.endpoints {
            let end = usize::from(last) + 1;
            let Some(dot) = self.points.get(first..end).filter(|dot| dot.len() >= 8) else {
                return false;
            };
            first = end;
            let point = |&(x, y, _): &(i32, i32, u8)| (f64::from(x), f64::from(y));
            let (mut low, mut high) = (point(&dot[0]), point(&dot[0]));
            for (x, y) in dot.iter().map(point) {
                low = (low.0.min(x), low.1.min(y));
                high = (high.0.max(x), high.1.max(y));
            }
            let (x, y) = (low.0.midpoint(high.0), low.1.midpoint(high.1));
            let slot = if x < 0.33 * em {
                0
            } else if x < 0.67 * em {
                1
            } else {
                2
            };
            if !near(x, 0.18 + 0.32 * slot as f64)
                || !near(y, 0.36)
                || !near(high.0 - low.0, 0.15)
                || !near(high.1 - low.1, 0.15)
                || dot
                    .iter()
                    .map(point)
                    .any(|(px, py)| !(0.06 * em..=0.1 * em).contains(&(px - x).hypot(py - y)))
            {
                return false;
            }
            slots[slot] = true;
        }
        slots == [true; 3]
    }
    fn verified_family_scalar(&self, family: &str) -> Option<char> {
        let key = self.relative_hash()?;
        let width = self.advance?;
        family_scalar(key, width, family)
    }
    fn relative_hash(&self) -> Option<u64> {
        let &(x, y, _) = self.points.first()?;
        let relative = self.hash_from(x, y)?;
        let key = self.endpoints.iter().fold(relative, |h, &n| {
            h.wrapping_mul(65599).wrapping_add(u64::from(n))
        });
        Some(key)
    }
    fn hash(&self) -> Option<u64> {
        self.hash_from(0, 0)
    }
    fn hash_from(&self, origin_x: i32, origin_y: i32) -> Option<u64> {
        if self.overflow || self.points.is_empty() || self.endpoints.is_empty() {
            return None;
        }
        Some(
            self.points
                .iter()
                .fold(self.endpoints.len() as u64, |hash, &(x, y, tag)| {
                    [x.wrapping_sub(origin_x), y.wrapping_sub(origin_y)]
                        .into_iter()
                        .fold(hash, |acc, c| {
                            acc.wrapping_mul(65599).wrapping_add(u64::from(c as u32))
                        })
                        .wrapping_mul(5)
                        .wrapping_add(u64::from(tag))
                }),
        )
    }
}

impl PathSink for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = self.points.len();
        self.point(x, y, 1);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.point(x, y, 1);
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.point(cx, cy, 0);
        self.line_to(x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.point(x1, y1, 2);
        self.point(x2, y2, 2);
        self.line_to(x, y);
    }
    fn close(&mut self) {
        if self.points.len() > self.start + 1 && self.points.last() == self.points.get(self.start) {
            self.points.pop();
        }
        if self.points.len() > self.start && !self.overflow {
            self.endpoints.push((self.points.len() - 1) as u16);
        }
    }
}
fn cff_outline(face: &CffFontRef<'_>, cid: u16) -> Option<Outline> {
    cff_shape(face, face.charset()?.glyph_id(Sid::new(cid))?)
}
fn cff_shape(face: &CffFontRef<'_>, gid: GlyphId) -> Option<Outline> {
    let index = if face.is_cid() {
        face.subfont_index(gid)?
    } else {
        0
    };
    let subfont = face.subfont(index, &[]).ok()?;
    let mut shape = Outline::default();
    shape.advance = face
        .draw(&subfont, gid, &[], None, &mut shape)
        .ok()?
        .and_then(integral_advance);
    Some(shape)
}

// The first Name INDEX entry of a bare CFF program, without a subset tag.
fn program_family(data: &[u8]) -> Option<&str> {
    let index = data.get(usize::from(*data.get(2)?)..)?;
    let &[count_high, count_low, size, ..] = index else {
        return None;
    };
    let count = usize::from(u16::from_be_bytes([count_high, count_low]));
    let size = usize::from(size);
    if count == 0 || !(1..=4).contains(&size) {
        return None;
    }
    let offset = |i: usize| {
        let raw = index.get(3 + i * size..3 + (i + 1) * size)?;
        Some(raw.iter().fold(0_usize, |n, &b| n << 8 | usize::from(b)))
    };
    let base = 2 + (count + 1) * size;
    family_name(index.get(base + offset(0)?..base + offset(1)?)?)
}

// The advance of the blank glyph that a converted TrueType subset calls
// `g3`. Printers that rename the family also renumber the subset, so there
// the slot and the glyph must both agree.
fn named_space(family: &str, slot: u16, gid: u32, em: i32) -> Option<u16> {
    match (family, slot, gid) {
        ("TT262oI00", 18, 4) => Some(451),
        ("TT362oI00", 9, 9) => Some(448),
        ("Cambria", ..) if em == 1000 => Some(220),
        _ => None,
    }
}

// A CFF conversion can preserve the original glyph index in its names, but
// redraws the outline with cubics on a different grid. The declared and the
// embedded advance must both agree with the source glyph of that index.
fn indexed_equation(name: &str, width: f64, advance: u16) -> Option<char> {
    let digits = name.strip_prefix('g')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let gid = digits.parse::<u16>().ok()?;
    let records = equation_data::CAMBRIA;
    let index = records.binary_search_by_key(&gid, |record| record.0).ok()?;
    let (_, source, scalar, _) = records[index];
    if (width - f64::from(source) * 1000. / 2048.).abs() > 0.51
        || (f64::from(advance) - width).abs() > 1.
    {
        return None;
    }
    char::from_u32(scalar)
}

fn integral_advance(width: f32) -> Option<u16> {
    (width.fract() == 0. && (0.0..=65535.).contains(&width)).then_some(width as u16)
}

// Profiles identify the glyph order, not merely the font family.
// Both independent anchors must exist in the embedded subset.
use super::{Dict, Name, Object, Stream};
use hayro_interpret::hayro_cmap::{BfString, CMap, CMapName, CidFamily, load_embedded};
use skrifa::raw::{
    TableProvider,
    tables::glyf::{Anchor, Component, CompositeGlyphFlags, Glyph, Transform},
};

#[path = "identity_data.rs"]
mod data;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Profile {
    Modern,
    Legacy,
    Adobe,
}

impl Profile {
    pub(super) fn lookup(self, code: u32) -> Option<char> {
        let cid = u16::try_from(code).ok()?;
        let pairs = match self {
            Self::Modern => data::MODERN,
            Self::Legacy => data::LEGACY,
            Self::Adobe => {
                static JAPAN: std::sync::OnceLock<Option<CMap>> = std::sync::OnceLock::new();
                let map = JAPAN
                    .get_or_init(|| {
                        CMap::parse(load_embedded(CMapName::AdobeJapan1Ucs2)?, load_embedded)
                    })
                    .as_ref()?;
                return match map.lookup_bf_string(code)? {
                    BfString::Char(c) if c != '\u{fffd}' => Some(c),
                    _ => None,
                };
            }
        };
        let i = pairs.binary_search_by_key(&cid, |p| p.0).ok()?;
        char::from_u32(u32::from(pairs[i].1))
    }
}

struct Signature {
    family: &'static str,
    cff: bool,
    profile: Profile,
    anchors: [(u16, u64); 2],
}

const SIGNATURES: &[Signature] = &[
    Signature {
        family: "MS-PGothic",
        cff: false,
        profile: Profile::Modern,
        anchors: [
            (18_174, 0x6953_ec51_a12e_140b),
            (18_171, 0x85ef_afb5_8000_6f23),
        ],
    },
    Signature {
        family: "MS-PMincho",
        cff: false,
        profile: Profile::Modern,
        anchors: [
            (18_436, 0x8e51_92a2_26e9_e3fd),
            (18_437, 0xaa91_9e52_fea3_f68f),
        ],
    },
    Signature {
        family: "MS-UIGothic",
        cff: false,
        profile: Profile::Modern,
        anchors: [
            (20_780, 0x6692_22a8_cf36_8e7e),
            (20_832, 0x3d6c_3b04_1c2f_d0a9),
        ],
    },
    Signature {
        family: "MS-Gothic",
        cff: false,
        profile: Profile::Modern,
        anchors: [
            (2_146, 0x6953_ec51_a12e_140b),
            (2_143, 0xd305_b74a_7bc1_5da5),
        ],
    },
    Signature {
        family: "MS-Mincho",
        cff: false,
        profile: Profile::Modern,
        anchors: [
            (2_146, 0x3f02_fca4_c67a_2ca4),
            (2_058, 0x5e36_33db_c104_a1dc),
        ],
    },
    Signature {
        family: "MS-Gothic",
        cff: true,
        profile: Profile::Modern,
        anchors: [
            (2_146, 0xa999_e66c_46a8_50d3),
            (2_143, 0xd628_8f2c_eba9_0051),
        ],
    },
    Signature {
        family: "MS-Mincho",
        cff: true,
        profile: Profile::Modern,
        anchors: [
            (2_146, 0x40a4_af9f_a778_d20b),
            (2_058, 0x1711_ed6a_d534_0e79),
        ],
    },
    Signature {
        family: "MS-Gothic",
        cff: true,
        profile: Profile::Legacy,
        anchors: [
            (2_025, 0x40c5_f26d_7cd5_fbb0),
            (1_940, 0x15a9_e97a_32fa_25c3),
        ],
    },
    Signature {
        family: "MS-Mincho",
        cff: true,
        profile: Profile::Legacy,
        anchors: [
            (2_025, 0x7aed_d724_7641_2bf0),
            (1_940, 0x1401_a94c_863b_3d9c),
        ],
    },
    Signature {
        family: "IPAexMincho",
        cff: false,
        profile: Profile::Adobe,
        anchors: [(887, 0xad28_91bd_c510_3a50), (634, 0x09a8_068f_6c4b_9961)],
    },
    Signature {
        family: "IPAexGothic",
        cff: false,
        profile: Profile::Adobe,
        anchors: [(887, 0x4058_15d8_a5ec_20ef), (1_575, 0xf699_5bb5_8317_32c4)],
    },
];

/// The GBK-EUC-H identifier of the full-width ellipsis.
pub(super) const ELLIPSIS_CID: u16 = 258;

const CP932_GOTHIC: &[u8] = b"\x82\x6c\x82\x72\x83\x53\x83\x56\x83\x62\x83\x4e";

fn untagged(raw: &[u8]) -> &[u8] {
    if raw.get(6) == Some(&b'+') && raw[..6].iter().all(u8::is_ascii_uppercase) {
        &raw[7..]
    } else {
        raw
    }
}

fn family_name(raw: &[u8]) -> Option<&str> {
    let name = untagged(raw);
    match name {
        CP932_GOTHIC => Some("MS-Gothic"),
        b"\x82\x6c\x82\x72\x96\xbe\x92\xa9" => Some("MS-Mincho"),
        _ => std::str::from_utf8(name).ok(),
    }
}

// A printer can append an encoding suffix to an embedded family.
// It must start at a hyphen boundary; the program still has to pass
// the same two shape checks as an unsuffixed name.
impl Signature {
    fn matches(&self, family: &str, cff: bool) -> bool {
        self.cff == cff
            && family
                .strip_prefix(self.family)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with('-'))
    }
}

fn recognize(
    family: &str,
    cff: bool,
    mut fingerprint: impl FnMut(u16) -> Option<u64>,
) -> Option<Profile> {
    SIGNATURES
        .iter()
        .find(|s| {
            s.matches(family, cff)
                && s.anchors
                    .iter()
                    .all(|&(cid, expected)| fingerprint(cid) == Some(expected))
        })
        .map(|s| s.profile)
}

pub(super) fn declared_japan(parent: &Dict<'_>, child: &Dict<'_>) -> bool {
    if parent.contains_key(b"ToUnicode")
        || parent.get::<Name<'_>>(b"Encoding").as_deref() != Some(b"Identity-H")
    {
        return false;
    }
    declared_collection(parent, child) == Some(CidFamily::AdobeJapan1)
}

fn has_identity_order(parent: &Dict<'_>, child: &Dict<'_>) -> bool {
    if parent.contains_key(b"ToUnicode")
        || parent.get::<Name<'_>>(b"Encoding").as_deref() != Some(b"Identity-H")
        || (child.contains_key(b"CIDToGIDMap")
            && child.get::<Name<'_>>(b"CIDToGIDMap").as_deref() != Some(b"Identity"))
    {
        return false;
    }
    declared_collection(parent, child) == Some(CidFamily::AdobeIdentity)
}

pub(super) fn declared_collection(parent: &Dict<'_>, child: &Dict<'_>) -> Option<CidFamily> {
    let scope = if child.contains_key(b"CIDSystemInfo") {
        child
    } else {
        parent
    };
    let info = scope.get::<Dict<'_>>(b"CIDSystemInfo")?;
    let Object::String(registry) = info.get::<Object<'_>>(b"Registry")? else {
        return None;
    };
    let Object::String(ordering) = info.get::<Object<'_>>(b"Ordering")? else {
        return None;
    };
    match (registry.as_bytes(), ordering.as_bytes()) {
        (b"Adobe", b"Identity") => Some(CidFamily::AdobeIdentity),
        (b"Adobe", b"Japan1") => Some(CidFamily::AdobeJapan1),
        (b"Adobe", b"GB1") => Some(CidFamily::AdobeGB1),
        (b"Adobe", b"CNS1") => Some(CidFamily::AdobeCNS1),
        (b"Adobe", b"Korea1") => Some(CidFamily::AdobeKorea1),
        _ => None,
    }
}

// A single untransformed component can reuse another outline with a
// different advance. Require an explicit zero displacement and keep the
// enclosing glyph's own metrics. Never follow nested component graphs.
fn simple_alias(component: &Component) -> Option<GlyphId> {
    let allowed = CompositeGlyphFlags::ARGS_ARE_XY_VALUES
        | CompositeGlyphFlags::ARG_1_AND_2_ARE_WORDS
        | CompositeGlyphFlags::ROUND_XY_TO_GRID;
    (matches!(component.anchor, Anchor::Offset { x: 0, y: 0 })
        && component.transform == Transform::default()
        && component.glyph.to_u32() != 0
        && allowed.contains(component.flags)
        && component
            .flags
            .contains(CompositeGlyphFlags::ARGS_ARE_XY_VALUES))
    .then_some(component.glyph)
}

fn truetype_outlines<'a>(
    face: &skrifa::FontRef<'a>,
    allow_alias: bool,
) -> Option<impl Fn(u16) -> Option<Outline> + use<'a>> {
    let loca = face.loca(None).ok()?;
    let glyf = face.glyf().ok()?;
    let metrics = face.hmtx().ok();
    Some(move |cid: u16| {
        let id = GlyphId::new(u32::from(cid));
        let glyph = match loca.get_glyf(id, &glyf).ok()?? {
            Glyph::Simple(glyph) => glyph,
            Glyph::Composite(composite) if allow_alias => {
                let other = simple_alias(&composite.components().next()?)?;
                if other == id {
                    return None;
                }
                let Glyph::Simple(simple) = loca.get_glyf(other, &glyf).ok()?? else {
                    return None;
                };
                simple
            }
            Glyph::Composite(_) => return None,
        };
        let mut shape = Outline {
            endpoints: glyph
                .end_pts_of_contours()
                .iter()
                .map(skrifa::raw::types::BigEndian::get)
                .collect(),
            advance: metrics
                .as_ref()
                .and_then(|m| m.advance(GlyphId::new(u32::from(cid)))),
            ..Outline::default()
        };
        for point in glyph.points() {
            shape.point(
                f32::from(point.x),
                f32::from(point.y),
                if point.on_curve {
                    1
                } else if point.cubic {
                    2
                } else {
                    0
                },
            );
        }
        if shape.points.len() != usize::from(glyph.end_pts_of_contours().last()?.get()) + 1 {
            return None;
        }
        Some(shape)
    })
}

// These faces have an established space slot. An empty loca range is
// positive evidence; a corrupt, absent or out-of-range record is not.
fn checked_space(
    face: &skrifa::FontRef<'_>,
    name: Option<&[u8]>,
    cid: u16,
    gid: u16,
) -> Option<char> {
    if cid != gid || !matches!(cid, 1 | 3 | 4 | 16_076) || gid >= face.maxp().ok()?.num_glyphs() {
        return None;
    }
    let em = face.head().ok()?.units_per_em();
    let id = GlyphId::new(u32::from(gid));
    let width = face.hmtx().ok()?.advance(id)?;
    let family = name.and_then(family_name).unwrap_or_default();
    let printed = (cid, em, width) == (3, 256, 128) && name.map(untagged) == Some(CP932_GOTHIC);
    if !printed && !space_metrics(family, cid, em, width) {
        return None;
    }
    let outline = face
        .loca(None)
        .ok()?
        .get_glyf(id, &face.glyf().ok()?)
        .ok()?;
    outline.is_none().then_some(' ')
}
// The advance of an established blank slot in a simple TrueType subset.
fn simple_space(family: &str, code: u8, gid: u16, em: u16) -> Option<u16> {
    match (family, code, gid) {
        ("MS-Gothic+1" | "MS-Mincho+2", 32, _) if em == 256 => Some(128),
        ("LinLibertine", 32, 3) => Some(512),
        ("Calibri", 33, 1) => Some(463),
        _ => None,
    }
}

fn space_metrics(family: &str, cid: u16, em: u16, width: u16) -> bool {
    matches!(
        (family, cid, em, width),
        ("Meiryo", 1, 2048, 696)
            | (
                "TimesNewRomanPSMT" | "TimesNewRomanPS-BoldMT" | "SymbolMT",
                3,
                2048,
                512
            )
            | (
                "ArialMT" | "Arial-BoldMT" | "AlbanyAMT" | "AlbanyAMT,Bold",
                3,
                2048,
                569
            )
            | ("Calibri", 3, 2048, 463)
            | ("Tahoma", 3, 2048, 640)
            | ("MT-Extra", 3, 1000, 310)
    ) || (cid == 4
        && em == 1000
        && width == 277
        && family.starts_with("Z@R")
        && family.contains(".tmp"))
        || (cid == 16_076 && em == 256 && width == 78 && family.starts_with("lroSVbN"))
}

fn equation(records: &[equation_data::Record], gid: u16, outline: &Outline) -> Option<char> {
    let index = records.binary_search_by_key(&gid, |record| record.0).ok()?;
    let (_, width, scalar, key) = records[index];
    if outline.advance? != width || outline.relative_hash()? != key {
        return None;
    }
    char::from_u32(scalar)
}

// Only unhinted outlines are compared. Instructions may follow the
// final component, but are never executed to establish a match.
fn translated_component(index: usize, component: &Component) -> Option<(i16, i16, bool)> {
    let allowed = CompositeGlyphFlags::ARGS_ARE_XY_VALUES
        | CompositeGlyphFlags::ARG_1_AND_2_ARE_WORDS
        | CompositeGlyphFlags::ROUND_XY_TO_GRID
        | CompositeGlyphFlags::MORE_COMPONENTS
        | CompositeGlyphFlags::WE_HAVE_INSTRUCTIONS
        | CompositeGlyphFlags::USE_MY_METRICS;
    let Anchor::Offset { x, y } = component.anchor else {
        return None;
    };
    let more = component
        .flags
        .contains(CompositeGlyphFlags::MORE_COMPONENTS);
    if index >= 2
        || !allowed.contains(component.flags)
        || !component
            .flags
            .contains(CompositeGlyphFlags::ARGS_ARE_XY_VALUES)
        || component.transform != Transform::default()
        || component.glyph.to_u32() == 0
        || (more
            && (index != 0
                || component
                    .flags
                    .contains(CompositeGlyphFlags::WE_HAVE_INSTRUCTIONS)))
    {
        return None;
    }
    Some((x, y, more))
}

// The reviewed keys use all the points relative to the first one.
// A simple font may compose an accent from two translated glyphs. Do
// not follow nested components, scale, or infer point attachments.
fn translated_symbol(
    face: &skrifa::FontRef<'_>,
    gid: u16,
    load: &impl Fn(u16) -> Option<Outline>,
) -> Option<Outline> {
    let id = GlyphId::new(u32::from(gid));
    let loca = face.loca(None).ok()?;
    let glyf = face.glyf().ok()?;
    let Glyph::Composite(composite) = loca.get_glyf(id, &glyf).ok()?? else {
        return None;
    };
    let mut shape = Outline {
        advance: Some(face.hmtx().ok()?.advance(id)?),
        ..Outline::default()
    };
    let mut inherited = false;
    for (index, component) in composite.components().enumerate() {
        let (x, y, more) = translated_component(index, &component)?;
        if !matches!(
            loca.get_glyf(component.glyph, &glyf),
            Ok(Some(Glyph::Simple(_)))
        ) {
            return None;
        }
        let part = load(u16::try_from(component.glyph.to_u32()).ok()?)?;
        if component
            .flags
            .contains(CompositeGlyphFlags::USE_MY_METRICS)
        {
            if inherited || part.advance != shape.advance {
                return None;
            }
            inherited = true;
        }
        let offset = u16::try_from(shape.points.len()).ok()?;
        if part.overflow || shape.points.len() + part.points.len() > 65535 {
            return None;
        }
        for end in part.endpoints {
            shape.endpoints.push(end.checked_add(offset)?);
        }
        shape.points.extend(
            part.points
                .into_iter()
                .map(|(px, py, tag)| (px + i32::from(x), py + i32::from(y), tag)),
        );
        if !more {
            return Some(shape);
        }
    }
    None
}

/// The two unscaled parts of a composite, the first at the origin and the
/// second within one em. Neither part is followed any further.
fn component_pair(face: &skrifa::FontRef<'_>, gid: u16) -> Option<[u32; 2]> {
    let loca = face.loca(None).ok()?;
    let glyf = face.glyf().ok()?;
    let em = i32::from(face.head().ok()?.units_per_em());
    let Glyph::Composite(composite) = loca.get_glyf(GlyphId::new(u32::from(gid)), &glyf).ok()??
    else {
        return None;
    };
    let mut components = composite.components();
    let parts = [components.next()?, components.next()?];
    if components.next().is_some() {
        return None;
    }
    for (index, part) in parts.iter().enumerate() {
        let Anchor::Offset { x, y } = part.anchor else {
            return None;
        };
        if part.transform != Transform::default()
            || part.glyph.to_u32() == 0
            || (index == 0 && (x, y) != (0, 0))
            || i32::from(x).abs() > em
            || i32::from(y).abs() > em
        {
            return None;
        }
    }
    Some(parts.map(|part| part.glyph.to_u32()))
}

/// A Devanagari vowel sign followed by a nasal mark. A map can keep both
/// signs but omit the glyph composed of them.
fn vowel_and_mark(parts: [Option<BfString>; 2]) -> Option<RecoveredText> {
    let [base, mark] = parts.map(|part| match part? {
        BfString::Char(ch) => Some(ch),
        BfString::String(text) => {
            let mut chars = text.chars();
            chars.next().filter(|_| chars.next().is_none())
        }
    });
    let (base, mark) = (base?, mark?);
    (('\u{93e}'..='\u{94c}').contains(&base) && matches!(mark, '\u{901}' | '\u{902}'))
        .then_some(RecoveredText::Pair(base, mark))
}

pub(super) enum SymbolCodes<'a> {
    Windows(u128),
    Roman(&'a [bool; 256]),
    /// The same exclusions as `Roman`, behind a Microsoft symbol map.
    Symbol(&'a [bool; 256]),
}
impl SymbolCodes<'_> {
    fn resolve(&self, code: u8, lookup: impl Fn(u32) -> Option<GlyphId>) -> Option<GlyphId> {
        let slot = u32::from(code);
        match self {
            Self::Windows(mask) if slot < 128 && mask & (1u128 << slot) != 0 => None,
            Self::Roman(covered) | Self::Symbol(covered) if covered[usize::from(code)] => None,
            Self::Windows(_) | Self::Symbol(_) => lookup(slot).or_else(|| lookup(0xf000 + slot)),
            Self::Roman(_) => lookup(slot),
        }
    }
}

pub(super) fn only_roman(face: &skrifa::FontRef<'_>) -> bool {
    face.cmap().is_ok_and(|map| matches!(map.encoding_records(),[rec] if rec.platform_id() as u16==1 && rec.encoding_id()==0))
}

/// Whether the program has the Macintosh Roman map of platform 1 or the
/// Microsoft symbol map of platform 3.
pub(super) fn has_byte_map(face: &skrifa::FontRef<'_>, platform: u16) -> bool {
    face.cmap().is_ok_and(|map| {
        map.encoding_records()
            .iter()
            .any(|rec| rec.platform_id() as u16 == platform && rec.encoding_id() == 0)
    })
}

/// The byte codes that a Macintosh cmap sends to a glyph with an outline.
pub(super) fn roman_ink(face: &skrifa::FontRef<'_>) -> Vec<u8> {
    let Ok(cmap) = face.cmap() else {
        return Vec::new();
    };
    let table = cmap
        .encoding_records()
        .iter()
        .position(|r| r.platform_id() as u16 == 1 && r.encoding_id() == 0)
        .and_then(|i| cmap.subtable(u16::try_from(i).ok()?).ok());
    let (Some(table), Ok(loca), Ok(glyf)) = (table, face.loca(None), face.glyf()) else {
        return Vec::new();
    };
    (0..=u8::MAX)
        .filter(|&code| {
            table
                .map_codepoint(u32::from(code))
                .filter(|gid| gid.to_u32() != 0)
                .is_some_and(|gid| matches!(loca.get_glyf(gid, &glyf), Ok(Some(_))))
        })
        .collect()
}

impl Review {
    // A simple TrueType subset without an explicit Encoding can mix
    // agreed Roman codes with individually identifiable symbols. A Windows
    // symbol charmap maps codes to glyphs, not directly to Unicode.
    pub(super) fn simple_symbols(
        &mut self,
        face: &skrifa::FontRef<'_>,
        family: &str,
        codes: &SymbolCodes<'_>,
        results: &mut HashMap<u32, String>,
        control: Option<&Control<'_>>,
    ) -> Result<()> {
        let Some(cmap) = face.cmap().ok() else {
            return Ok(());
        };
        let platform = match codes {
            SymbolCodes::Windows(_) | SymbolCodes::Symbol(_) => 3,
            SymbolCodes::Roman(_) => 1,
        };
        let Some(table) = cmap
            .encoding_records()
            .iter()
            .position(|r| r.platform_id() as u16 == platform && r.encoding_id() == 0)
            .and_then(|i| cmap.subtable(u16::try_from(i).ok()?).ok())
        else {
            return Ok(());
        };
        let Some(load) = truetype_outlines(face, true) else {
            return Ok(());
        };
        let Some(limit) = face.maxp().ok().map(|m| m.num_glyphs()) else {
            return Ok(());
        };
        for byte in 0..=u8::MAX {
            let Some(gid) = codes
                .resolve(byte, |code| table.map_codepoint(code))
                .and_then(|id| u16::try_from(id.to_u32()).ok())
                .filter(|&id| id != 0 && id < limit)
            else {
                continue;
            };
            let code = u32::from(byte);
            if self.glyphs >= 131_072 || self.points >= 8_000_000 {
                break;
            }
            if self.glyphs.is_multiple_of(64) {
                check_cancelled(control)?;
            }
            self.glyphs += 1;
            if let Some(shape) = load(gid).or_else(|| translated_symbol(face, gid, &load)) {
                self.points += shape.points.len();
                if self.points <= 8_000_000
                    && let Some(found) = shape.reviewed_text(code as u16, family)
                {
                    results.insert(code, found.into_string());
                }
            } else if let Ok(head) = face.head()
                && let Some(advance) = simple_space(family, byte, gid, head.units_per_em())
                && let Ok(loca) = face.loca(None)
                && let Ok(glyf) = face.glyf()
                && let Ok(hmtx) = face.hmtx()
                && hmtx.advance(GlyphId::new(u32::from(gid))) == Some(advance)
                && matches!(loca.get_glyf(GlyphId::new(u32::from(gid)), &glyf), Ok(None))
            {
                results.insert(code, " ".into());
            }
        }
        Ok(())
    }

    pub(super) fn needs_outlines(&self, parent: &Dict<'_>, child: &Dict<'_>) -> bool {
        // A Japanese profile checks its own two anchors and reviews only
        // the unassigned slots; do not decode or charge the same font twice.
        // A mapped or vertical font has no such profile.
        !self.codes.is_empty()
            && parent
                .get::<Name<'_>>(b"BaseFont")
                .as_deref()
                .and_then(family_name)
                .is_some_and(|name| {
                    !name.is_empty()
                        && (!has_identity_order(parent, child)
                            || !SIGNATURES.iter().any(|s| s.matches(name, false)))
                })
    }

    /// Verify the reviewed outlines of a CID-keyed CFF program that also has
    /// a map. The map can omit a slot or declare only a replacement for it.
    pub(super) fn recover_cff(
        &mut self,
        parent: &Dict<'_>,
        descriptor: &Dict<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<HashMap<u32, Recovered>> {
        let mut results = HashMap::new();
        let name = parent.get::<Name<'_>>(b"BaseFont");
        let Some(family) = name.as_deref().and_then(family_name) else {
            return Ok(results);
        };
        let Some(stream) = descriptor.get::<Stream<'_>>(b"FontFile3") else {
            return Ok(results);
        };
        if self.codes.is_empty()
            || stream.dict().get::<Name<'_>>(b"Subtype").as_deref() != Some(b"CIDFontType0C")
        {
            return Ok(results);
        }
        let Ok(bytes) = stream.decoded_data() else {
            return Ok(results);
        };
        if bytes.len() > exreader_core::document::MAX_RESOURCE_BYTES {
            return Ok(results);
        }
        let Ok(face) = CffFontRef::new_cff(&bytes, 0, None) else {
            return Ok(results);
        };
        if !face.is_cid() {
            return Ok(results);
        }
        for cid in self.codes.clone() {
            let Some(shape) = self.measure(control, || cff_outline(&face, cid))? else {
                continue;
            };
            let known = shape.reviewed_text(cid, family);
            let reviewed = known.is_some();
            if let Some(text) = known.or_else(|| shape.keyed_space(cid, family)) {
                results.insert(u32::from(cid), Recovered { text, reviewed });
            }
        }
        Ok(results)
    }

    /// Check the retained full-width ellipsis of a renamed `SimSun` subset.
    pub(super) fn ellipsis<'a>(
        &mut self,
        child: &Dict<'_>,
        descriptor: &Dict<'_>,
        face: impl FnOnce() -> Option<&'a skrifa::FontRef<'a>>,
        control: Option<&Control<'_>>,
    ) -> Result<Option<Recovered>> {
        if !self.codes.contains(&ELLIPSIS_CID) {
            return Ok(None);
        }
        let found = if child.get::<Name<'_>>(b"Subtype").as_deref() == Some(b"CIDFontType0") {
            let program = descriptor
                .get::<Stream<'_>>(b"FontFile3")
                .filter(|s| {
                    s.dict().get::<Name<'_>>(b"Subtype").as_deref() == Some(b"CIDFontType0C")
                })
                .and_then(|s| Some(s.decoded_data().ok()?.into_owned()))
                .filter(|data| data.len() <= exreader_core::document::MAX_RESOURCE_BYTES);
            self.measure(control, || {
                let face = CffFontRef::new_cff(program.as_deref()?, 0, None).ok()?;
                cff_outline(&face, ELLIPSIS_CID).filter(|_| face.is_cid())
            })?
            .is_some_and(|shape| shape.horizontal_ellipsis(1000.))
        } else {
            let gid = match child.get::<Object<'_>>(b"CIDToGIDMap") {
                None if !child.contains_key(b"CIDToGIDMap") => Some(ELLIPSIS_CID),
                Some(Object::Name(name)) if name.as_ref() == b"Identity" => Some(ELLIPSIS_CID),
                Some(Object::Stream(stream)) => stream.decoded_data().ok().and_then(|data| {
                    let at = usize::from(ELLIPSIS_CID) * 2;
                    let &[a, b] = data.get(at..at + 2)? else {
                        return None;
                    };
                    Some(u16::from_be_bytes([a, b]))
                }),
                _ => None,
            };
            let Some((gid, face)) = gid.filter(|gid| *gid != 0).zip(face()) else {
                return Ok(None);
            };
            let em = face
                .head()
                .map_or(0., |head| f64::from(head.units_per_em()));
            self.measure(control, || truetype_outlines(face, true)?(gid))?
                .is_some_and(|shape| shape.horizontal_ellipsis(em))
        };
        Ok(found.then_some(Recovered {
            text: RecoveredText::Scalar('…'),
            reviewed: false,
        }))
    }

    /// Verify unscaled Identity shapes before using CID-specific
    /// equation data. Only the latter is tied to a 2048-unit equation font.
    /// A partial ToUnicode map may have holes. At emission, a mapped character
    /// always wins over this table. Only a reviewed outline can resolve an
    /// explicit replacement character. Equation indices and blank slots cannot.
    pub(super) fn recover_cids(
        &mut self,
        parent: &Dict<'_>,
        child: &Dict<'_>,
        face: &skrifa::FontRef<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<HashMap<u32, Recovered>> {
        use skrifa::{MetadataProvider, string::StringId};
        let mut results = HashMap::new();
        let horizontal = match parent.get::<Name<'_>>(b"Encoding").as_deref() {
            Some(b"Identity-H") => true,
            Some(b"Identity-V") => false,
            _ => return Ok(results),
        };
        if self.codes.is_empty()
            || child.get::<Name<'_>>(b"Subtype").as_deref() != Some(b"CIDFontType2")
        {
            return Ok(results);
        }
        let name = parent.get::<Name<'_>>(b"BaseFont");
        let declared = name.as_deref().and_then(family_name);
        let mut family = declared;
        let program_name;
        if family.is_some_and(|n| n.starts_with("CIDFont+")) {
            program_name = face
                .localized_strings(StringId::POSTSCRIPT_NAME)
                .english_or_first()
                .map(|n| n.to_string());
            family = program_name.as_deref();
        }
        let records: &[equation_data::Record] =
            match (family, face.head().ok().map(|head| head.units_per_em())) {
                (Some("Cambria" | "CambriaMath" | "Cambria Math"), Some(2048)) if horizontal => {
                    equation_data::CAMBRIA
                }
                (Some("SymbolMT"), Some(2048)) if horizontal => equation_data::SYMBOL,
                _ => &[],
            };
        let map = match child.get::<Object<'_>>(b"CIDToGIDMap") {
            None if !child.contains_key(b"CIDToGIDMap") => None,
            Some(Object::Name(name)) if name.as_ref() == b"Identity" => None,
            Some(Object::Stream(stream)) => match stream.decoded_data() {
                Ok(data) if data.len() <= 131_072 && data.len().is_multiple_of(2) => {
                    Some(data.into_owned())
                }
                _ => return Ok(results),
            },
            _ => return Ok(results),
        };
        let Some(load) = truetype_outlines(face, true) else {
            return Ok(results);
        };
        // Component glyph indices are character codes only while neither
        // the encoding nor the glyph map renumbers them.
        let unicode = std::cell::LazyCell::new(|| {
            if !horizontal || map.is_some() {
                return None;
            }
            let stream = parent.get::<Stream<'_>>(b"ToUnicode")?;
            CMap::parse(&stream.decoded_data().ok()?, load_embedded)
        });
        for &cid in &self.codes {
            if self.glyphs >= 131_072 || self.points >= 8_000_000 {
                break;
            }
            if self.glyphs.is_multiple_of(64) {
                check_cancelled(control)?;
            }
            self.glyphs += 1;
            let gid = if let Some(map) = &map {
                let offset = usize::from(cid) * 2;
                let Some(&[a, b]) = map.get(offset..offset + 2) else {
                    continue;
                };
                u16::from_be_bytes([a, b])
            } else {
                cid
            };
            if gid == 0 {
                continue;
            }
            if let Some(space) = checked_space(face, name.as_deref(), cid, gid) {
                let space = Recovered {
                    text: RecoveredText::Scalar(space),
                    reviewed: false,
                };
                results.insert(u32::from(cid), space);
                continue;
            }
            let shape = load(gid).or_else(|| translated_symbol(face, gid, &load));
            let mut known = None;
            let mut found = None;
            if let Some(shape) = shape {
                self.points += shape.points.len();
                if self.points > 8_000_000 {
                    continue;
                }
                known = shape.reviewed_text(cid, declared.unwrap_or_default());
                found = known.or_else(|| equation(records, gid, &shape).map(RecoveredText::Scalar));
            }
            if let Some(text) = found.or_else(|| {
                let parts = component_pair(face, gid)?;
                vowel_and_mark(parts.map(|part| unicode.as_ref()?.lookup_bf_string(part)))
            }) {
                let reviewed = known.is_some();
                results.insert(u32::from(cid), Recovered { text, reviewed });
            }
        }
        Ok(results)
    }

    /// Resolve a conflicting single printable ASCII ToUnicode entry on a
    /// horizontal Identity-H embedded TrueType CID font when the verified
    /// family outline unambiguously names a different scalar.
    pub(super) fn recover_conflicts(
        &mut self,
        parent: &Dict<'_>,
        child: &Dict<'_>,
        face: &skrifa::FontRef<'_>,
        family: &str,
        control: Option<&Control<'_>>,
    ) -> Result<HashMap<u32, char>> {
        let mut results = HashMap::new();
        if self.ascii_codes.is_empty()
            || !parent.contains_key(b"ToUnicode")
            || parent.get::<Name<'_>>(b"Encoding").as_deref() != Some(b"Identity-H")
            || child.get::<Name<'_>>(b"Subtype").as_deref() != Some(b"CIDFontType2")
            || !known_family(family)
        {
            return Ok(results);
        }
        let map = match child.get::<Object<'_>>(b"CIDToGIDMap") {
            None if !child.contains_key(b"CIDToGIDMap") => None,
            Some(Object::Name(name)) if name.as_ref() == b"Identity" => None,
            Some(Object::Stream(stream)) => match stream.decoded_data() {
                Ok(data) if data.len() <= 131_072 && data.len().is_multiple_of(2) => {
                    Some(data.into_owned())
                }
                _ => return Ok(results),
            },
            _ => return Ok(results),
        };
        let Some(load) = truetype_outlines(face, true) else {
            return Ok(results);
        };
        for &cid in &self.ascii_codes {
            if self.glyphs >= 131_072 || self.points >= 8_000_000 {
                break;
            }
            if self.glyphs.is_multiple_of(64) {
                check_cancelled(control)?;
            }
            self.glyphs += 1;
            let gid = if let Some(map) = &map {
                let offset = usize::from(cid) * 2;
                let Some(&[a, b]) = map.get(offset..offset + 2) else {
                    continue;
                };
                u16::from_be_bytes([a, b])
            } else {
                cid
            };
            if gid == 0 {
                continue;
            }
            let Some(shape) = load(gid).or_else(|| translated_symbol(face, gid, &load)) else {
                continue;
            };
            self.points += shape.points.len();
            if self.points > 8_000_000 {
                continue;
            }
            if let Some(scalar) = shape.verified_family_scalar(family) {
                results.insert(u32::from(cid), scalar);
            }
        }
        Ok(results)
    }
}

pub(super) fn identify(
    parent: &Dict<'_>,
    child: &Dict<'_>,
    descriptor: &Dict<'_>,
    review: &mut Review,
    results: &mut HashMap<u32, String>,
    control: Option<&Control<'_>>,
) -> Result<Option<Profile>> {
    let name = parent.get::<Name<'_>>(b"BaseFont");
    let Some(family) = name
        .as_deref()
        .and_then(family_name)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let cff = match child.get::<Name<'_>>(b"Subtype").as_deref() {
        Some(b"CIDFontType0") => true,
        Some(b"CIDFontType2") => false,
        _ => return Ok(None),
    };
    let known = SIGNATURES.iter().any(|s| s.matches(family, cff));
    if (!known && (!cff || review.codes.is_empty())) || !has_identity_order(parent, child) {
        return Ok(None);
    }
    let Some(stream) = descriptor.get::<Stream<'_>>(if cff { b"FontFile3" } else { b"FontFile2" })
    else {
        return Ok(None);
    };
    let Ok(bytes) = stream.decoded_data() else {
        return Ok(None);
    };
    if bytes.len() > exreader_core::document::MAX_RESOURCE_BYTES {
        return Ok(None);
    }
    if cff {
        if stream.dict().get::<Name<'_>>(b"Subtype").as_deref() != Some(b"CIDFontType0C") {
            return Ok(None);
        }
        let Ok(face) = CffFontRef::new_cff(&bytes, 0, None) else {
            return Ok(None);
        };
        if !face.is_cid() {
            return Ok(None);
        }
        let load = |cid| cff_outline(&face, cid);
        // A CID-keyed CFF can supply independently verified individual
        // outlines even without the two anchors for a Japanese ordering.
        // In that case never infer a profile or use its remaining codes.
        let profile = recognize(family, true, |cid| load(cid)?.hash());
        review.inspect(profile, family, results, control, load)
    } else {
        let Some(face) = super::alternates::face(&bytes, family) else {
            return Ok(None);
        };
        let Some(load) = truetype_outlines(&face, false) else {
            return Ok(None);
        };
        if review.codes.contains(&3)
            && let Some(space) = checked_space(&face, name.as_deref(), 3, 3)
        {
            results.entry(3).or_insert_with(|| space.to_string());
        }
        let Some(profile) = recognize(family, false, |cid| load(cid)?.hash()) else {
            // Another revision of the family has its own glyph order. Only
            // the individually reviewed outlines apply to it.
            let Some(load) = truetype_outlines(&face, true) else {
                return Ok(None);
            };
            return review.inspect(None, family, results, control, |cid| {
                load(cid).or_else(|| translated_symbol(&face, cid, &load))
            });
        };
        review.inspect(Some(profile), family, results, control, load)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roman_outline_lookup_respects_mapped_slots_and_avoids_symbol_aliases() {
        let mut covered = [false; 256];
        covered[34] = true;
        let codes = SymbolCodes::Roman(&covered);
        assert_eq!(codes.resolve(34, |_| panic!("mapped slot")), None);
        assert_eq!(
            codes.resolve(33, |slot| (slot == 33).then(|| GlyphId::new(17))),
            Some(GlyphId::new(17))
        );
        let alias = |slot| (slot == 0xf021).then(|| GlyphId::new(18));
        assert_eq!(codes.resolve(33, alias), None);
        assert_eq!(
            SymbolCodes::Windows(0).resolve(33, alias),
            Some(GlyphId::new(18))
        );
    }

    #[test]
    fn translated_symbols_reject_scaled_or_unbounded_components() {
        let mut component = Component {
            glyph: GlyphId::new(42),
            flags: CompositeGlyphFlags::ARGS_ARE_XY_VALUES
                | CompositeGlyphFlags::WE_HAVE_INSTRUCTIONS,
            anchor: Anchor::Offset { x: 0, y: 56 },
            transform: Transform::default(),
        };
        assert_eq!(translated_component(0, &component), Some((0, 56, false)));
        assert_eq!(simple_alias(&component), None);
        component.flags |= CompositeGlyphFlags::MORE_COMPONENTS;
        assert_eq!(translated_component(0, &component), None);
        component.flags =
            CompositeGlyphFlags::ARGS_ARE_XY_VALUES | CompositeGlyphFlags::MORE_COMPONENTS;
        assert_eq!(translated_component(0, &component), Some((0, 56, true)));
        assert_eq!(translated_component(1, &component), None);
        component.flags |= CompositeGlyphFlags::WE_HAVE_A_SCALE;
        assert_eq!(translated_component(0, &component), None);
    }

    #[test]
    fn outline_aliases_require_a_single_stationary_component() {
        let mut component = Component {
            glyph: GlyphId::new(42),
            flags: CompositeGlyphFlags::ARGS_ARE_XY_VALUES,
            anchor: Anchor::Offset { x: 0, y: 0 },
            transform: Transform::default(),
        };
        assert_eq!(simple_alias(&component), Some(component.glyph));
        component.flags |= CompositeGlyphFlags::MORE_COMPONENTS;
        assert!(simple_alias(&component).is_none());
        component.flags =
            CompositeGlyphFlags::ARGS_ARE_XY_VALUES | CompositeGlyphFlags::USE_MY_METRICS;
        assert!(simple_alias(&component).is_none());
        component.flags = CompositeGlyphFlags::ARGS_ARE_XY_VALUES;
        component.anchor = Anchor::Offset { x: 0, y: 1 };
        assert!(simple_alias(&component).is_none());
    }

    #[test]
    fn a_space_slot_needs_the_declared_family_units_and_advance() {
        assert!(space_metrics("SymbolMT", 3, 2048, 512));
        assert!(!space_metrics("SymbolMT", 4, 2048, 512));
        assert!(!space_metrics("SymbolMT", 3, 2048, 513));
        assert!(!space_metrics("SymbolMT", 3, 1000, 512));
        assert!(!space_metrics("Symbol", 3, 2048, 512));
        assert_eq!(simple_space("LinLibertine", 32, 3, 1000), Some(512));
        assert_eq!(simple_space("LinLibertine", 32, 4, 1000), None);
        assert_eq!(simple_space("Calibri", 32, 1, 2048), None);
        assert_eq!(simple_space("MS-Gothic+1", 32, 9, 1000), None);
        assert_eq!(named_space("TT262oI00", 18, 4, 2048), Some(451));
        assert_eq!(named_space("TT262oI00", 9, 9, 2048), None);
        assert_eq!(named_space("Cambria", 5, 6, 2048), None);
    }

    #[test]
    fn an_ellipsis_needs_three_even_round_dots() {
        // Octagons of radius `r` in a 256-unit em.
        let dots = |centers: &[(f64, f64)], r: f64| {
            let mut shape = Outline::default();
            for &(x, y) in centers {
                for step in 0..8 {
                    let angle = f64::from(step) * std::f64::consts::FRAC_PI_4;
                    let point = (x + r * angle.cos(), y + r * angle.sin());
                    shape.point(point.0.round() as f32, point.1.round() as f32, 1);
                }
                shape.endpoints.push((shape.points.len() - 1) as u16);
            }
            shape
        };
        let even = [(46., 92.), (128., 92.), (210., 92.)];
        let reversed = [even[2], even[1], even[0]];
        assert!(dots(&even, 19.2).horizontal_ellipsis(256.));
        assert!(dots(&reversed, 19.2).horizontal_ellipsis(256.));
        assert!(!dots(&even, 19.2).horizontal_ellipsis(300.));
        assert!(!dots(&even, 30.).horizontal_ellipsis(256.));
        assert!(!dots(&even[..2], 19.2).horizontal_ellipsis(256.));
        let uneven = [even[0], (160., 92.), even[2]];
        assert!(!dots(&uneven, 19.2).horizontal_ellipsis(256.));
        let twice = [even[0], even[0], even[2]];
        assert!(!dots(&twice, 19.2).horizontal_ellipsis(256.));
        let raised = even.map(|(x, _)| (x, 128.));
        assert!(!dots(&raised, 19.2).horizontal_ellipsis(256.));
    }

    #[test]
    fn a_keyed_blank_requires_its_slot_family_and_advance() {
        let mut shape = Outline {
            advance: Some(296),
            ..Outline::default()
        };
        let family = "MicrosoftYaHei-GBK-EUC-H";
        assert_eq!(
            shape.keyed_space(3, family),
            Some(RecoveredText::Scalar(' '))
        );
        assert_eq!(shape.keyed_space(4, family), None);
        assert_eq!(shape.keyed_space(3, "MicrosoftYaHei"), None);
        shape.point(0., 0., 1);
        assert_eq!(shape.keyed_space(3, family), None);
    }

    #[test]
    fn only_a_vowel_sign_and_a_nasal_mark_compose() {
        let ch = |c| Some(BfString::Char(c));
        assert_eq!(
            vowel_and_mark([ch('\u{947}'), Some(BfString::String("\u{902}".to_owned()))]),
            Some(RecoveredText::Pair('\u{947}', '\u{902}'))
        );
        assert_eq!(
            RecoveredText::Pair('\u{947}', '\u{902}').into_string(),
            "\u{947}\u{902}"
        );
        for parts in [
            [ch('\u{902}'), ch('\u{947}')],
            [ch('\u{915}'), ch('\u{902}')],
            [ch('\u{947}'), ch('\u{903}')],
            [ch('\u{947}'), None],
            [ch('\u{947}'), Some(BfString::String("\u{902}x".to_owned()))],
        ] {
            assert_eq!(vowel_and_mark(parts), None);
        }
    }

    #[test]
    fn a_reviewed_equation_requires_family_width_and_fingerprint() {
        let key = 0x61a7_be1c_36ce_d0cd;
        assert_eq!(family_scalar(key, 801, "CambriaMath"), Some('˜'));
        assert_eq!(family_scalar(key, 801, "Cambria"), None);
        assert_eq!(family_scalar(key, 802, "CambriaMath"), None);
        assert_eq!(family_scalar(key ^ 1, 801, "CambriaMath"), None);
    }

    #[test]
    fn every_family_record_resolves_only_under_its_own_guards() {
        let records = equation_families::SHAPES;
        for &(key, width, family, scalar) in records {
            let family = equation_families::FAMILIES[usize::from(family)];
            let expected = char::from_u32(scalar);
            assert!(expected.is_some(), "{key:016x}");
            assert_eq!(family_scalar(key, width, family), expected, "{key:016x}");
            for other in ["", "Unlisted", &family[1..], &format!("{family}-Other")] {
                assert_eq!(family_scalar(key, width, other), None, "{key:016x}");
            }
            for near in [width.wrapping_sub(1), width + 1] {
                let listed = records.iter().any(|row| {
                    (row.0, row.1) == (key, near)
                        && equation_families::FAMILIES[usize::from(row.2)] == family
                });
                assert_eq!(family_scalar(key, near, family).is_some(), listed);
            }
        }
        // One outline can denote different characters in different families.
        let bar = 0xbfe3_8dfe_8c35_e8f8;
        assert_eq!(family_scalar(bar, 1500, "Cambria"), Some('\u{af}'));
        assert_eq!(family_scalar(bar, 1500, "CambriaMath"), Some('\u{23af}'));
        assert_eq!(family_scalar(bar, 1500, "Meiryo"), None);
    }

    #[test]
    fn every_verified_run_resolves_only_under_its_own_guards() {
        let records = equation_families::RUNS;
        for &(key, width, family, expected) in records {
            assert_eq!(family_run(key, width, family), Some(expected), "{key:016x}");
            assert_eq!(family_run(key ^ 1, width, family), None, "{key:016x}");
            for other in ["", "Unlisted", &family[1..], &format!("{family}-Other")] {
                assert_eq!(family_run(key, width, other), None, "{key:016x}");
            }
            for near in [width.wrapping_sub(1), width.wrapping_add(1)] {
                let listed = records
                    .iter()
                    .any(|row| (row.0, row.1, row.2) == (key, near, family));
                assert_eq!(family_run(key, near, family).is_some(), listed);
            }
        }
    }

    #[test]
    fn ascii_conflict_review_guards_family_deduplication_and_cancellation() {
        assert!(known_family("Meiryo"));
        assert!(known_family("CambriaMath"));
        assert!(!known_family(""));
        assert!(!known_family("Meiryo-Bold"));
        assert!(!known_family("Unlisted"));

        let review = Review::with_ascii([0, 5, 5].into_iter(), [0, 12, 12, 65536].into_iter());
        assert_eq!(review.codes, [5]);
        assert_eq!(review.ascii_codes, [12]);
        assert!(review.has_ascii());
        assert!(!Review::new([5].into_iter()).has_ascii());
    }

    #[test]
    fn a_cid_program_uses_the_family_guard_without_a_profile() {
        const STEP: u64 = 65599;
        // Solve the relative fingerprint for the second of two points and
        // the contour end, so that the outline has a listed Meiryo key.
        let first = STEP * STEP * 5 + 1;
        let mut rest = 0x0072_50c6_5c65_8693_u64
            .wrapping_sub(first.wrapping_mul(STEP * STEP * 5).wrapping_mul(STEP));
        let mut take = |unit: u64| {
            let value = rest / unit;
            rest %= unit;
            value
        };
        let x = i32::try_from(take(STEP * STEP * 5)).unwrap();
        let y = i32::try_from(take(STEP * 5)).unwrap();
        let tag = u8::try_from(take(STEP)).unwrap();
        let end = u16::try_from(take(1)).unwrap();
        let recover = |family: &str, advance: u16| {
            let mut review = Review::new([7].into_iter());
            let mut recovered = HashMap::new();
            review
                .inspect(None, family, &mut recovered, None, |_| {
                    Some(Outline {
                        points: vec![(0, 0, 1), (x, y, tag)],
                        endpoints: vec![end],
                        advance: Some(advance),
                        ..Outline::default()
                    })
                })
                .unwrap();
            recovered.remove(&7)
        };
        assert_eq!(recover("Meiryo", 2048).as_deref(), Some("\u{77e5}"));
        assert_eq!(recover("Meiryo", 2047), None);
        assert_eq!(recover("YuGothic-Regular", 2048), None);
        assert_eq!(recover("Meiryo-Bold", 2048), None);
    }

    #[test]
    fn equation_requires_the_slot_advance_and_relative_contour() {
        let mut shape = Outline {
            points: vec![(0, 0, 1), (120, 40, 0), (90, -80, 1)],
            endpoints: vec![2],
            advance: Some(200),
            ..Default::default()
        };
        let table = [(9, 200, 0x2032, shape.relative_hash().unwrap())];
        for (x, y, _) in &mut shape.points {
            *x += 10;
            *y -= 80;
        }
        assert_eq!(equation(&table, 9, &shape), Some('′'));
        assert_eq!(equation(&table, 10, &shape), None);
        shape.advance = Some(199);
        assert_eq!(equation(&table, 9, &shape), None);
        shape.advance = Some(200);
        shape.points[1].2 = 1;
        assert_eq!(equation(&table, 9, &shape), None);
    }

    #[test]
    fn an_index_name_requires_the_source_glyph_and_both_advances() {
        let &(gid, source, scalar, _) = equation_data::CAMBRIA
            .iter()
            .find(|row| row.0 > 9 && row.1 > 100)
            .unwrap();
        let width = f64::from(source) * 1000. / 2048.;
        let advance = width.round() as u16;
        let expected = char::from_u32(scalar);
        assert!(expected.is_some());
        let name = format!("g{gid}");
        assert_eq!(indexed_equation(&name, width, advance), expected);
        assert_eq!(indexed_equation(&name, width + 0.6, advance), None);
        assert_eq!(indexed_equation(&name, width, advance + 2), None);
        for other in [
            "g",
            "g65536",
            "g0",
            &format!("{gid}"),
            &format!("{name}.alt"),
        ] {
            assert_eq!(indexed_equation(other, width, advance), None, "{other}");
        }
    }

    #[test]
    fn a_program_name_must_lie_within_the_first_index() {
        let program = b"\x01\0\x04\x01\0\x01\x01\x01\x0fABCDEF+Cambria";
        assert_eq!(program_family(program), Some("Cambria"));
        for size in 0..program.len() {
            assert_eq!(program_family(&program[..size]), None);
        }
        assert_eq!(program_family(b"\x01\0\x04\x01\0\0"), None);
        assert_eq!(
            program_family(b"\x01\0\x04\x01\0\x01\x01\x05\x01Name"),
            None
        );
    }

    #[test]
    fn individual_review_does_not_infer_a_japanese_profile() {
        let mut review = Review::new([2146].into_iter());
        let mut recovered = HashMap::new();
        assert!(Profile::Modern.lookup(2146).is_some());
        let profile = review
            .inspect(None, "Meiryo", &mut recovered, None, |_| {
                Some(Outline::default())
            })
            .unwrap();
        assert!(profile.is_none());
        assert_eq!(review.glyphs, 1);
        assert!(recovered.is_empty());
    }

    #[test]
    fn review_is_bounded_and_cancellable() {
        let mut review = Review::new([0, 1, 1, 2, 65536].into_iter());
        assert_eq!(review.codes, [1, 2]);
        let mut recovered = HashMap::new();
        let control = Control::with_cancel(&|| true);
        let cancelled = review.inspect(
            Some(Profile::Legacy),
            "MS-Gothic",
            &mut recovered,
            Some(&control),
            |_| panic!("cancelled before load"),
        );
        assert!(cancelled.is_err());
        assert_eq!(review.glyphs, 0);
        review.points = 8_000_000;
        review
            .inspect(
                Some(Profile::Legacy),
                "MS-Gothic",
                &mut recovered,
                None,
                |_| panic!("point budget exhausted"),
            )
            .unwrap();
        assert_eq!(review.glyphs, 0);
        assert!(recovered.is_empty());
    }

    #[test]
    fn reviewed_records_check_width_and_nonzero_slot() {
        let &(key, width, slot, ch) = reviewed_data::REVIEWED.iter().find(|r| r.2 != 0).unwrap();
        assert_eq!(lookup_reviewed(key, width, slot), char::from_u32(ch));
        assert_eq!(lookup_reviewed(key, width + 1, slot), None);
        assert_eq!(lookup_reviewed(key, width, 0), None);
    }
    #[test]
    fn only_unmapped_horizontal_adobe_identity_is_eligible() {
        fn allowed(parent: &str, child: &str) -> bool {
            let content = format!("<< {parent} >> << {child} >> check");
            let mut entries = hayro_syntax::content::UntypedIter::new(content.as_bytes());
            let op = entries.next().unwrap();
            let mut args = op.operands();
            let (Some(Object::Dict(parent)), Some(Object::Dict(child))) =
                (args.next(), args.next())
            else {
                panic!("test must contain two PDF dictionaries")
            };
            has_identity_order(parent, child)
        }
        let parent = "/Encoding /Identity-H";
        let child = "/CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) >>";
        assert!(allowed(parent, child));
        assert!(allowed(parent, &format!("{child} /CIDToGIDMap /Identity")));
        assert!(!allowed("/Encoding /Identity-V", child));
        assert!(!allowed("/Encoding /Identity-H /ToUnicode << >>", child));
        assert!(!allowed(parent, &format!("{child} /CIDToGIDMap /Custom")));
        assert!(!allowed(parent, &child.replace("Adobe", "Other")));
        assert!(!allowed(parent, &child.replace("Identity", "Japan1")));
    }

    #[test]
    fn both_anchors_and_matching_format_are_required() {
        for s in SIGNATURES {
            let lookup = |cid| s.anchors.iter().find(|a| a.0 == cid).map(|a| a.1);
            assert_eq!(recognize(s.family, s.cff, lookup), Some(s.profile));
            let suffix = format!("{}-90ms-RKSJ-H", s.family);
            assert_eq!(recognize(&suffix, s.cff, lookup), Some(s.profile));
            assert_eq!(recognize(&format!("{}Ext", s.family), s.cff, lookup), None);
            assert_eq!(recognize(&suffix, !s.cff, lookup), None);
            assert_eq!(recognize(s.family, !s.cff, lookup), None);
            assert_eq!(recognize("Other", s.cff, lookup), None);
            for (skip, _) in s.anchors {
                assert_eq!(
                    recognize(&suffix, s.cff, |cid| lookup(cid).filter(|_| cid != skip)),
                    None
                );
                assert_eq!(
                    recognize(s.family, s.cff, |cid| lookup(cid).filter(|_| cid != skip)),
                    None
                );
            }
        }
        assert_eq!(Profile::Modern.lookup(2146), Some('の'));
        assert_eq!(Profile::Legacy.lookup(2025), Some('の'));
        assert_eq!(Profile::Modern.lookup(0), None);
        assert_eq!(Profile::Legacy.lookup(65536), None);
    }
}
