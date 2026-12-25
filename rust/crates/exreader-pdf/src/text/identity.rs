// SPDX-License-Identifier: MIT
//! Recover untagged Japanese Identity text only after outline verification.
use skrifa::{
    GlyphId,
    raw::{
        model::glyph::outline::PathSink,
        ps::{Sid, cff::CffFontRef},
    },
};

#[derive(Default)]
struct Outline {
    points: Vec<(i32, i32, u8)>,
    contours: usize,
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
    fn hash(&self) -> Option<u64> {
        if self.overflow || self.points.is_empty() || self.contours == 0 {
            return None;
        }
        Some(
            self.points
                .iter()
                .fold(self.contours as u64, |hash, &(x, y, tag)| {
                    [x, y]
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
        self.contours += 1;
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
    }
}
fn cff_hash(face: &CffFontRef<'_>, cid: u16) -> Option<u64> {
    let gid = face.charset()?.glyph_id(Sid::new(cid))?;
    let subfont = face.subfont(face.subfont_index(gid)?, &[]).ok()?;
    let mut shape = Outline::default();
    face.draw(&subfont, gid, &[], None, &mut shape).ok()?;
    shape.hash()
}

// Profiles identify the glyph order, not merely the font family.
// Both independent anchors must exist in the embedded subset.
use super::{Dict, Name, Object, Stream};
use hayro_interpret::hayro_cmap::{BfString, CMap, CMapName, load_embedded};
use skrifa::raw::{TableProvider, tables::glyf::Glyph};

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

fn recognize(
    family: &str,
    cff: bool,
    mut fingerprint: impl FnMut(u16) -> Option<u64>,
) -> Option<Profile> {
    SIGNATURES
        .iter()
        .find(|s| {
            s.cff == cff
                && s.family == family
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

pub(super) fn identify(
    parent: &Dict<'_>,
    child: &Dict<'_>,
    descriptor: &Dict<'_>,
) -> Option<Profile> {
    let name = parent.get::<Name<'_>>(b"BaseFont")?;
    let name = family_name(name.as_ref())?;
    let family = name.strip_suffix("-Identity-H").unwrap_or(name);
    let cff = match child.get::<Name<'_>>(b"Subtype").as_deref()? {
        b"CIDFontType0" => true,
        b"CIDFontType2" => false,
        _ => return None,
    };
    if !SIGNATURES
        .iter()
        .any(|s| s.cff == cff && s.family == family)
        || !has_identity_order(parent, child)
    {
        return None;
    }
    let stream = descriptor.get::<Stream<'_>>(if cff { b"FontFile3" } else { b"FontFile2" })?;
    let bytes = stream.decoded_data().ok()?;
    if bytes.len() > exreader_core::document::MAX_RESOURCE_BYTES {
        return None;
    }
    if cff {
        if stream.dict().get::<Name<'_>>(b"Subtype").as_deref() != Some(b"CIDFontType0C") {
            return None;
        }
        let face = CffFontRef::new_cff(&bytes, 0, None).ok()?;
        if !face.is_cid() {
            return None;
        }
        recognize(family, true, |cid| cff_hash(&face, cid))
    } else {
        let face = super::alternates::face(&bytes, family)?;
        let loca = face.loca(None).ok()?;
        let glyf = face.glyf().ok()?;
        recognize(family, false, |cid| {
            let Glyph::Simple(glyph) =
                loca.get_glyf(GlyphId::new(u32::from(cid)), &glyf).ok()??
            else {
                return None;
            };
            let mut shape = Outline {
                contours: glyph.end_pts_of_contours().len(),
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
            shape.hash()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert_eq!(recognize(s.family, !s.cff, lookup), None);
            assert_eq!(recognize("Other", s.cff, lookup), None);
            for (skip, _) in s.anchors {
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
