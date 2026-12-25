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

/// Restrict review to page CIDs with no decoded text. Keep a single page
/// budget across fonts and nested forms, without retaining font programs.
#[derive(Default)]
pub(super) struct Review {
    codes: Vec<u16>,
    missing_bytes: [u64; 4],
    glyphs: usize,
    points: usize,
}

impl Review {
    pub(super) fn new(values: impl Iterator<Item = u32>) -> Self {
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
        let mut missing_bytes = [0; 4];
        if !seen.is_empty() {
            missing_bytes.copy_from_slice(&seen[..4]);
        }
        Self {
            codes,
            missing_bytes,
            ..Self::default()
        }
    }

    pub(super) fn needs_byte(&self, code: u32) -> bool {
        code < 256 && self.missing_bytes[(code / 64) as usize] & (1u64 << (code % 64)) != 0
    }

    /// Verify an explicit replacement character against the embedded
    /// Type 1 charstring. A glyph name alone cannot displace a CMap.
    pub(super) fn type1_symbol(
        &mut self,
        font: &skrifa::raw::ps::type1::Type1Font,
        code: u8,
        family: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Option<char>> {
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
    ) -> Result<Option<char>> {
        if self.glyphs >= 131_072 || self.points >= 8_000_000 {
            return Ok(None);
        }
        if self.glyphs.is_multiple_of(64) {
            check_cancelled(control)?;
        }
        self.glyphs += 1;
        let mut shape = Outline::default();
        shape.advance = font
            .draw(gid, None, &mut shape)
            .ok()
            .flatten()
            .filter(|width| width.fract() == 0. && (0.0..=65535.).contains(width))
            .map(|width| width as u16);
        self.points += shape.points.len();
        Ok(if self.points <= 8_000_000 {
            shape.reviewed_for(u16::from(code), family)
        } else {
            None
        })
    }

    fn inspect(
        &mut self,
        profile: Option<Profile>,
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
                && let Some(scalar) = outline.reviewed(cid)
            {
                results
                    .entry(u32::from(cid))
                    .or_insert_with(|| scalar.to_string());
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
    records[start..]
        .iter()
        .take_while(|row| row.0 == key)
        .find(|row| row.1 == width && row.2 == family)
        .and_then(|row| char::from_u32(row.3))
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
    fn reviewed(&self, cid: u16) -> Option<char> {
        lookup_reviewed(self.relative_hash()?, self.advance?, cid)
    }
    fn reviewed_for(&self, cid: u16, family: &str) -> Option<char> {
        let key = self.relative_hash()?;
        let width = self.advance?;
        lookup_reviewed(key, width, cid).or_else(|| family_scalar(key, width, family))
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
    let gid = face.charset()?.glyph_id(Sid::new(cid))?;
    let subfont = face.subfont(face.subfont_index(gid)?, &[]).ok()?;
    let mut shape = Outline::default();
    shape.advance = face
        .draw(&subfont, gid, &[], None, &mut shape)
        .ok()?
        .filter(|w| w.fract() == 0. && (0.0..=65535.).contains(w))
        .map(|w| w as u16);
    Some(shape)
}

// Profiles identify the glyph order, not merely the font family.
// Both independent anchors must exist in the embedded subset.
use super::{Dict, Name, Object, Stream};
use hayro_interpret::hayro_cmap::{BfString, CMap, CMapName, load_embedded};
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

fn family_name(raw: &[u8]) -> Option<&str> {
    let name = if raw.get(6) == Some(&b'+') && raw[..6].iter().all(u8::is_ascii_uppercase) {
        &raw[7..]
    } else {
        raw
    };
    match name {
        b"\x82\x6c\x82\x72\x83\x53\x83\x56\x83\x62\x83\x4e" => Some("MS-Gothic"),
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
    has_order(parent, child, b"Japan1")
}

fn has_identity_order(parent: &Dict<'_>, child: &Dict<'_>) -> bool {
    if parent.contains_key(b"ToUnicode")
        || parent.get::<Name<'_>>(b"Encoding").as_deref() != Some(b"Identity-H")
        || (child.contains_key(b"CIDToGIDMap")
            && child.get::<Name<'_>>(b"CIDToGIDMap").as_deref() != Some(b"Identity"))
    {
        return false;
    }
    has_order(parent, child, b"Identity")
}

fn has_order(parent: &Dict<'_>, child: &Dict<'_>, ordering: &[u8]) -> bool {
    let scope = if child.contains_key(b"CIDSystemInfo") {
        child
    } else {
        parent
    };
    let Some(info) = scope.get::<Dict<'_>>(b"CIDSystemInfo") else {
        return false;
    };
    matches!(info.get::<Object<'_>>(b"Registry"),Some(Object::String(v)) if v.as_bytes()==b"Adobe")
        && matches!(info.get::<Object<'_>>(b"Ordering"),Some(Object::String(v)) if v.as_bytes()==ordering)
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
fn checked_space(face: &skrifa::FontRef<'_>, family: &str, cid: u16, gid: u16) -> Option<char> {
    if cid != gid || !matches!(cid, 1 | 3 | 4 | 16_076) || gid >= face.maxp().ok()?.num_glyphs() {
        return None;
    }
    let em = face.head().ok()?.units_per_em();
    let id = GlyphId::new(u32::from(gid));
    let width = face.hmtx().ok()?.advance(id)?;
    if !space_metrics(family, cid, em, width) {
        return None;
    }
    let outline = face
        .loca(None)
        .ok()?
        .get_glyf(id, &face.glyf().ok()?)
        .ok()?;
    outline.is_none().then_some(' ')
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

pub(super) enum SymbolCodes<'a> {
    Windows(u128),
    Roman(&'a [bool; 256]),
}
impl SymbolCodes<'_> {
    fn resolve(&self, code: u8, lookup: impl Fn(u32) -> Option<GlyphId>) -> Option<GlyphId> {
        let slot = u32::from(code);
        match self {
            Self::Windows(mask) if slot < 128 && mask & (1u128 << slot) != 0 => None,
            Self::Windows(_) => lookup(slot).or_else(|| lookup(0xf000 + slot)),
            Self::Roman(covered) if covered[usize::from(code)] => None,
            Self::Roman(_) => lookup(slot),
        }
    }
}

pub(super) fn only_roman(face: &skrifa::FontRef<'_>) -> bool {
    face.cmap().is_ok_and(|map| matches!(map.encoding_records(),[rec] if rec.platform_id() as u16==1 && rec.encoding_id()==0))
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
            SymbolCodes::Windows(_) => 3,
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
                    && let Some(scalar) = shape.reviewed_for(code as u16, family)
                {
                    results.insert(code, scalar.to_string());
                }
            } else if code == 32
                && matches!(family, "MS-Gothic+1" | "MS-Mincho+2")
                && face.head().is_ok_and(|head| head.units_per_em() == 256)
                && let Ok(loca) = face.loca(None)
                && let Ok(glyf) = face.glyf()
                && let Ok(hmtx) = face.hmtx()
                && hmtx.advance(GlyphId::new(u32::from(gid))) == Some(128)
                && matches!(loca.get_glyf(GlyphId::new(u32::from(gid)), &glyf), Ok(None))
            {
                results.insert(code, " ".into());
            }
        }
        Ok(())
    }

    pub(super) fn needs_outlines(&self, parent: &Dict<'_>) -> bool {
        // A Japanese profile checks its own two anchors and reviews only
        // the unassigned slots; do not decode or charge the same font twice.
        !self.codes.is_empty()
            && parent
                .get::<Name<'_>>(b"BaseFont")
                .as_deref()
                .and_then(family_name)
                .is_some_and(|name| {
                    !name.is_empty() && !SIGNATURES.iter().any(|s| s.matches(name, false))
                })
    }

    /// Verify unscaled horizontal Identity shapes before using CID-specific
    /// equation data. Only the latter is tied to a 2048-unit equation font.
    /// A partial ToUnicode map may have holes. At emission, a mapped character
    /// (even an explicit replacement character) always wins over this table.
    pub(super) fn recover_cids(
        &mut self,
        parent: &Dict<'_>,
        child: &Dict<'_>,
        face: &skrifa::FontRef<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<HashMap<u32, char>> {
        use skrifa::{MetadataProvider, string::StringId};
        let mut results = HashMap::new();
        if self.codes.is_empty()
            || parent.get::<Name<'_>>(b"Encoding").as_deref() != Some(b"Identity-H")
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
                (Some("Cambria" | "CambriaMath" | "Cambria Math"), Some(2048)) => {
                    equation_data::CAMBRIA
                }
                (Some("SymbolMT"), Some(2048)) => equation_data::SYMBOL,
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
            if let Some(space) = checked_space(face, declared.unwrap_or_default(), cid, gid) {
                results.insert(u32::from(cid), space);
                continue;
            }
            let Some(shape) = load(gid) else { continue };
            self.points += shape.points.len();
            if self.points <= 8_000_000
                && let Some(scalar) = shape
                    .reviewed_for(cid, declared.unwrap_or_default())
                    .or_else(|| equation(records, gid, &shape))
            {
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
        review.inspect(profile, results, control, load)
    } else {
        let Some(face) = super::alternates::face(&bytes, family) else {
            return Ok(None);
        };
        let Some(load) = truetype_outlines(&face, false) else {
            return Ok(None);
        };
        let Some(profile) = recognize(family, false, |cid| load(cid)?.hash()) else {
            return Ok(None);
        };
        review.inspect(Some(profile), results, control, load)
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
    fn individual_review_does_not_infer_a_japanese_profile() {
        let mut review = Review::new([2146].into_iter());
        let mut recovered = HashMap::new();
        assert!(Profile::Modern.lookup(2146).is_some());
        let profile = review
            .inspect(None, &mut recovered, None, |_| Some(Outline::default()))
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
            &mut recovered,
            Some(&control),
            |_| panic!("cancelled before load"),
        );
        assert!(cancelled.is_err());
        assert_eq!(review.glyphs, 0);
        review.points = 8_000_000;
        review
            .inspect(Some(Profile::Legacy), &mut recovered, None, |_| {
                panic!("point budget exhausted")
            })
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
