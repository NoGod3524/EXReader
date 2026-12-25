// SPDX-License-Identifier: MIT

//! Complete ISO 32000-1 PDF color space resolution and evaluation:
//! DeviceGray/RGB/CMYK (with Default* resource substitution), CalGray, CalRGB
//! (Bradford D50->D65 + diffuse black compensation + sRGB encoding), Lab,
//! Indexed, ICCBased (embedded profile, or the Alternate when it is unusable),
//! Separation (`/None` and `/All` registration), DeviceN (up to 32 colorants),
//! Pattern, and rendering intents.

#![allow(clippy::many_single_char_names)]

use std::collections::HashSet;

use exreader_core::error::{Control, Error, Result, check_cancelled};
use hayro_syntax::object::{Array, Dict, MaybeRef, Object, ObjectIdentifier, Stream};

use super::function::{EvalBudget, PdfFunction};
use super::profile::{Profile, Profiles};
use super::surface::byte;

/// Maximum DeviceN colorants supported (ISO 32000 + test contract).
pub(crate) const MAX_DEVICEN_COLORANTS: usize = 32;

/// PDF rendering intent (ISO 32000-1 8.6.5.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RenderingIntent {
    AbsoluteColorimetric,
    #[default]
    RelativeColorimetric,
    Saturation,
    Perceptual,
}

impl RenderingIntent {
    /// Strict parsing for ExtGState `/RI` and Image `/Intent` (unknown -> `EXR_FORMAT`).
    pub(crate) fn parse_strict(obj: &Object<'_>) -> Result<Self> {
        let Object::Name(name) = obj else {
            return Err(Error::format("PDF rendering intent must be a name"));
        };
        match name.as_ref() {
            b"AbsoluteColorimetric" => Ok(Self::AbsoluteColorimetric),
            b"RelativeColorimetric" => Ok(Self::RelativeColorimetric),
            b"Saturation" => Ok(Self::Saturation),
            b"Perceptual" => Ok(Self::Perceptual),
            _ => Err(Error::format("Unknown PDF rendering intent")),
        }
    }

    /// Operator `ri` parsing: must be a name (`EXR_FORMAT` otherwise), unknown
    /// names fall back to `RelativeColorimetric` (ISO 32000-1 8.6.5.8).
    pub(crate) fn parse_operator(obj: &Object<'_>) -> Result<Self> {
        let Object::Name(name) = obj else {
            return Err(Error::format("PDF ri operand must be a name"));
        };
        Ok(match name.as_ref() {
            b"AbsoluteColorimetric" => Self::AbsoluteColorimetric,
            b"Saturation" => Self::Saturation,
            b"Perceptual" => Self::Perceptual,
            _ => Self::RelativeColorimetric,
        })
    }
}

/// Evaluated paint color ready for the compositing device.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EvaluatedColor {
    /// Straight RGB in `[0, 1]`.
    pub rgb: [f64; 3],
    /// Optional native DeviceCMYK inks in `[0, 1]`.
    pub cmyk: Option<[f64; 4]>,
    /// True for Separation `/None` or all-`/None` DeviceN (does not mark page).
    pub is_none: bool,
}

impl EvaluatedColor {
    pub(crate) fn from_rgb(rgb: [f64; 3]) -> Self {
        Self {
            rgb: rgb.map(|v| v.clamp(0.0, 1.0)),
            cmyk: None,
            is_none: false,
        }
    }

    /// Only direct DeviceCMYK paint carries inks into a CMYK group. A tint
    /// transform, palette or profile describes a display color.
    fn converted(self) -> Self {
        Self { cmyk: None, ..self }
    }

    pub(crate) fn none() -> Self {
        Self {
            rgb: [0.0; 3],
            cmyk: None,
            is_none: true,
        }
    }

    pub(crate) fn to_rgba_u32(self, alpha: f64) -> u32 {
        // Device colors use ties-to-even at half-byte boundaries.
        // Opacity and converted native inks retain the normal alpha quantizer.
        let [r, g, b] = self.rgb.map(|v| {
            if self.cmyk.is_some() {
                return byte(v);
            }
            let scaled = v.clamp(0.0, 1.0) * 255.0;
            let midpoint = scaled.floor() + 0.5;
            if (scaled - midpoint).abs() <= f64::EPSILON * scaled {
                midpoint.round_ties_even() as u8
            } else {
                scaled.round() as u8
            }
        });
        u32::from_be_bytes([r, g, b, byte(alpha)])
    }
}

/// Parsed and validated PDF color space.
#[derive(Clone, Debug)]
pub(crate) enum ColorSpace {
    DeviceGray,
    DeviceRGB,
    DeviceCMYK,
    CalGray {
        white_point: [f64; 3],
        black_point: [f64; 3],
        gamma: f64,
    },
    CalRGB {
        white_point: [f64; 3],
        black_point: [f64; 3],
        gamma: [f64; 3],
        matrix: [f64; 9],
    },
    Lab {
        white_point: [f64; 3],
        black_point: [f64; 3],
        range: [f64; 4], // [amin, amax, bmin, bmax]
    },
    Indexed {
        base: Box<ColorSpace>,
        hival: u8,
        lookup: Vec<u8>,
    },
    IccBased {
        n: usize,
        range: Vec<(f64, f64)>,
        source: IccSource,
    },
    /// A `Default*` replacement. Samples keep the unit ranges and the initial
    /// color of the device space, and are clamped by the replacement.
    Default(Box<ColorSpace>),
    Separation {
        kind: SeparationKind,
        alternate: Box<ColorSpace>,
        transform: PdfFunction,
    },
    DeviceN {
        all_none: bool,
        num_components: usize,
        alternate: Box<ColorSpace>,
        transform: Option<PdfFunction>,
    },
    Pattern {
        base: Option<Box<ColorSpace>>,
    },
}

/// What converts the clipped components of an ICCBased space.
#[derive(Clone, Debug)]
pub(crate) enum IccSource {
    Profile(Profile),
    Alternate(Box<ColorSpace>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeparationKind {
    Spot,
    All,
    None,
}

/// State shared by the nested lookups of one color space.
struct Scope<'p> {
    /// Resource names and `Default*` selections being expanded.
    active: HashSet<Vec<u8>>,
    profiles: &'p mut Profiles,
}

impl<'p> Scope<'p> {
    fn new(profiles: &'p mut Profiles) -> Self {
        Self {
            active: HashSet::new(),
            profiles,
        }
    }
}

impl ColorSpace {
    /// Resolve a color space name (from `cs`/`CS`, inline `/CS`, or `/ColorSpace` resource).
    pub(crate) fn from_name(
        name: &[u8],
        resources: &Dict<'_>,
        profiles: &mut Profiles,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let scope = &mut Scope::new(profiles);
        Self::resolve_name(name, resources, scope, 0, false, control)
    }

    /// Resolve a color space object (Name or Array) in the given resource dictionary.
    pub(crate) fn from_object(
        obj: &Object<'_>,
        resources: &Dict<'_>,
        profiles: &mut Profiles,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let scope = &mut Scope::new(profiles);
        Self::resolve_obj(obj, resources, scope, 0, false, control)
    }

    /// Resolve an inline image `/CS` entry (supports abbreviations `/G`, `/RGB`, `/CMYK`, `/I`).
    pub(crate) fn from_inline(
        obj: &Object<'_>,
        resources: &Dict<'_>,
        profiles: &mut Profiles,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let scope = &mut Scope::new(profiles);
        Self::resolve_obj(obj, resources, scope, 0, true, control)
    }

    // Suppress only the default currently being expanded. Other device
    // spaces in alternates and palettes still inherit their own defaults.
    fn device(
        self,
        key: &[u8],
        resources: &Dict<'_>,
        scope: &mut Scope<'_>,
        depth: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let Some(obj) = resources
            .get::<Dict<'_>>(b"ColorSpace")
            .and_then(|d| d.get::<Object<'_>>(key))
            .filter(|obj| !matches!(obj, Object::Null(_)))
        else {
            return Ok(self);
        };
        let mut marker = vec![0];
        marker.extend_from_slice(key);
        if !scope.active.insert(marker.clone()) {
            return Ok(self);
        }
        let resolved = Self::resolve_obj(&obj, resources, scope, depth + 1, false, control);
        scope.active.remove(&marker);
        let result = resolved?;
        if result.num_components() != self.num_components()
            || matches!(
                result,
                Self::Indexed { .. } | Self::Lab { .. } | Self::Pattern { .. }
            )
        {
            return Err(Error::format("Invalid PDF default color space"));
        }
        Ok(match result {
            Self::DeviceGray | Self::DeviceRGB | Self::DeviceCMYK => result,
            _ => Self::Default(Box::new(result)),
        })
    }

    /// The space that converts samples, without its `Default*` selection.
    fn effective(&self) -> &Self {
        match self {
            Self::Default(space) => space,
            space => space,
        }
    }

    pub(crate) fn device_gray(
        resources: &Dict<'_>,
        profiles: &mut Profiles,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Self::from_name(b"DeviceGray", resources, profiles, control)
    }
    pub(crate) fn device_rgb(
        resources: &Dict<'_>,
        profiles: &mut Profiles,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Self::from_name(b"DeviceRGB", resources, profiles, control)
    }
    pub(crate) fn device_cmyk(
        resources: &Dict<'_>,
        profiles: &mut Profiles,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        Self::from_name(b"DeviceCMYK", resources, profiles, control)
    }
    fn resolve_name(
        name: &[u8],
        resources: &Dict<'_>,
        scope: &mut Scope<'_>,
        depth: usize,
        inline: bool,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        if depth > 16 {
            return Err(Error::format("PDF ColorSpace nesting limit exceeded"));
        }
        let mapped = if inline {
            match name {
                b"G" => b"DeviceGray".as_slice(),
                b"RGB" => b"DeviceRGB".as_slice(),
                b"CMYK" => b"DeviceCMYK".as_slice(),
                _ => name,
            }
        } else {
            name
        };
        match mapped {
            b"DeviceGray" => {
                return Self::DeviceGray.device(b"DefaultGray", resources, scope, depth, control);
            }
            b"DeviceRGB" => {
                return Self::DeviceRGB.device(b"DefaultRGB", resources, scope, depth, control);
            }
            b"DeviceCMYK" => {
                return Self::DeviceCMYK.device(b"DefaultCMYK", resources, scope, depth, control);
            }
            b"Pattern" => return Ok(Self::Pattern { base: None }),
            _ => {}
        }
        let key = name.to_vec();
        if !scope.active.insert(key.clone()) {
            return Err(Error::format("Cyclic PDF ColorSpace resource alias"));
        }
        let res = (|| {
            let cs_dict = resources
                .get::<Dict<'_>>(b"ColorSpace")
                .ok_or_else(|| Error::format("Missing PDF ColorSpace resources"))?;
            let obj = cs_dict
                .get::<Object<'_>>(name)
                .ok_or_else(|| Error::format("Unknown PDF ColorSpace name"))?;
            Self::resolve_obj(&obj, resources, scope, depth + 1, inline, control)
        })();
        scope.active.remove(&key);
        res
    }

    fn resolve_obj(
        obj: &Object<'_>,
        resources: &Dict<'_>,
        scope: &mut Scope<'_>,
        depth: usize,
        inline: bool,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        check_cancelled(control)?;
        if depth > 16 {
            return Err(Error::format("PDF ColorSpace nesting limit exceeded"));
        }
        match obj {
            Object::Name(n) => {
                Self::resolve_name(n.as_ref(), resources, scope, depth, inline, control)
            }
            Object::Array(arr) => {
                Self::resolve_array(arr, resources, scope, depth, inline, control)
            }
            _ => Err(Error::format("Invalid PDF ColorSpace object")),
        }
    }

    fn resolve_array(
        arr: &Array<'_>,
        resources: &Dict<'_>,
        scope: &mut Scope<'_>,
        depth: usize,
        inline: bool,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let items: Vec<Object<'_>> = arr.iter::<Object<'_>>().collect();
        // Indirect tint transforms take part in function cycle detection.
        // Profile streams are opened once per object.
        let item_id = |index| {
            arr.raw_iter().nth(index).and_then(|raw| match raw {
                MaybeRef::Ref(r) => Some(ObjectIdentifier::from(r)),
                MaybeRef::NotRef(_) => None,
            })
        };
        let Some(Object::Name(family_name)) = items.first() else {
            return Err(Error::format("PDF ColorSpace array must start with a name"));
        };
        let family = if inline && family_name.as_ref() == b"I" {
            b"Indexed".as_slice()
        } else {
            family_name.as_ref()
        };
        match family {
            b"DeviceGray" if items.len() == 1 => {
                Self::DeviceGray.device(b"DefaultGray", resources, scope, depth, control)
            }
            b"DeviceRGB" if items.len() == 1 => {
                Self::DeviceRGB.device(b"DefaultRGB", resources, scope, depth, control)
            }
            b"DeviceCMYK" if items.len() == 1 => {
                Self::DeviceCMYK.device(b"DefaultCMYK", resources, scope, depth, control)
            }
            b"Pattern" => {
                if items.len() == 1 {
                    return Ok(Self::Pattern { base: None });
                }
                if items.len() != 2 {
                    return Err(Error::format("Invalid Pattern color space array"));
                }
                let base =
                    Self::resolve_obj(&items[1], resources, scope, depth + 1, inline, control)?;
                if matches!(base, Self::Pattern { .. }) {
                    return Err(Error::format("Pattern base space cannot be Pattern"));
                }
                Ok(Self::Pattern {
                    base: Some(Box::new(base)),
                })
            }
            b"CalGray" => {
                if items.len() != 2 {
                    return Err(Error::format("Invalid CalGray array length"));
                }
                let Object::Dict(d) = &items[1] else {
                    return Err(Error::format("CalGray parameter must be a dictionary"));
                };
                let white_point = parse_white_point(d)?;
                let black_point = parse_black_point(d, white_point)?;
                let gamma = match d.get::<Object<'_>>(b"Gamma") {
                    None => 1.0,
                    Some(Object::Number(n)) => {
                        let g = n.as_f64();
                        if !g.is_finite() || g <= 0.0 {
                            return Err(Error::format("Invalid CalGray Gamma"));
                        }
                        g
                    }
                    Some(_) => return Err(Error::format("Invalid CalGray Gamma")),
                };
                Ok(Self::CalGray {
                    white_point,
                    black_point,
                    gamma,
                })
            }
            b"CalRGB" => {
                if items.len() != 2 {
                    return Err(Error::format("Invalid CalRGB array length"));
                }
                let Object::Dict(d) = &items[1] else {
                    return Err(Error::format("CalRGB parameter must be a dictionary"));
                };
                let white_point = parse_white_point(d)?;
                let black_point = parse_black_point(d, white_point)?;
                let gamma = match d.get::<Object<'_>>(b"Gamma") {
                    None => [1.0; 3],
                    Some(Object::Array(a)) => {
                        let g = parse_fixed_floats::<3>(&a)?;
                        if g.iter().any(|&v| v <= 0.0) {
                            return Err(Error::format("Invalid CalRGB Gamma"));
                        }
                        g
                    }
                    Some(_) => return Err(Error::format("Invalid CalRGB Gamma")),
                };
                let matrix = match d.get::<Object<'_>>(b"Matrix") {
                    None => [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                    Some(Object::Array(a)) => parse_fixed_floats::<9>(&a)?,
                    Some(_) => return Err(Error::format("Invalid CalRGB Matrix")),
                };
                Ok(Self::CalRGB {
                    white_point,
                    black_point,
                    gamma,
                    matrix,
                })
            }
            b"Lab" => {
                if items.len() != 2 {
                    return Err(Error::format("Invalid Lab array length"));
                }
                let Object::Dict(d) = &items[1] else {
                    return Err(Error::format("Lab parameter must be a dictionary"));
                };
                let white_point = parse_white_point(d)?;
                let black_point = parse_black_point(d, white_point)?;
                let range = match d.get::<Object<'_>>(b"Range") {
                    None => [-100.0, 100.0, -100.0, 100.0],
                    Some(Object::Array(a)) => {
                        let r = parse_fixed_floats::<4>(&a)?;
                        if r[0] > r[1] || r[2] > r[3] {
                            return Err(Error::format("Inverted Lab Range"));
                        }
                        r
                    }
                    Some(_) => return Err(Error::format("Invalid Lab Range")),
                };
                Ok(Self::Lab {
                    white_point,
                    black_point,
                    range,
                })
            }
            b"Indexed" => {
                if items.len() != 4 {
                    return Err(Error::format("Invalid Indexed color space array"));
                }
                let base =
                    Self::resolve_obj(&items[1], resources, scope, depth + 1, inline, control)?;
                if matches!(
                    base.effective(),
                    Self::Indexed { .. } | Self::Pattern { .. }
                ) {
                    return Err(Error::format("Invalid Indexed base color space"));
                }
                let hival = match &items[2] {
                    Object::Number(n) => {
                        let v = n.as_f64();
                        if !v.is_finite() || v.fract() != 0.0 || !(0.0..=255.0).contains(&v) {
                            return Err(Error::format("Indexed hival out of range"));
                        }
                        v as u8
                    }
                    _ => return Err(Error::format("Invalid Indexed hival")),
                };
                let lookup = match &items[3] {
                    Object::String(s) => s.as_bytes().to_vec(),
                    Object::Stream(s) => s
                        .decoded()
                        .map_err(|_| Error::format("Failed to decode Indexed lookup stream"))?
                        .into_owned(),
                    _ => return Err(Error::format("Invalid Indexed lookup table")),
                };
                let needed = (usize::from(hival) + 1) * base.num_components();
                if lookup.len() < needed {
                    return Err(Error::format("Truncated Indexed lookup table"));
                }
                Ok(Self::Indexed {
                    base: Box::new(base),
                    hival,
                    lookup,
                })
            }
            b"ICCBased" => {
                if items.len() != 2 {
                    return Err(Error::format("Invalid ICCBased array length"));
                }
                let Object::Stream(stream) = &items[1] else {
                    return Err(Error::format("ICCBased parameter must be a stream"));
                };
                Self::parse_icc(stream, item_id(1), resources, scope, depth, control)
            }
            b"Separation" => {
                if items.len() != 4 {
                    return Err(Error::format("Invalid Separation color space array"));
                }
                let Object::Name(colorant) = &items[1] else {
                    return Err(Error::format("Separation colorant must be a name"));
                };
                let kind = match colorant.as_ref() {
                    b"All" => SeparationKind::All,
                    b"None" => SeparationKind::None,
                    _ => SeparationKind::Spot,
                };
                let alternate =
                    Self::resolve_obj(&items[2], resources, scope, depth + 1, inline, control)?;
                if matches!(
                    alternate.effective(),
                    Self::Pattern { .. }
                        | Self::Indexed { .. }
                        | Self::Separation { .. }
                        | Self::DeviceN { .. }
                ) {
                    return Err(Error::format("Invalid Separation alternate color space"));
                }
                let transform = PdfFunction::from_object(&items[3], item_id(3), control)?;
                if transform.num_inputs() != 1
                    || transform.num_outputs() != alternate.num_components()
                {
                    return Err(Error::format("Separation tint transform arity mismatch"));
                }
                Ok(Self::Separation {
                    kind,
                    alternate: Box::new(alternate),
                    transform,
                })
            }
            b"DeviceN" => {
                if items.len() != 4 && items.len() != 5 {
                    return Err(Error::format("Invalid DeviceN color space array"));
                }
                let Object::Array(names_arr) = &items[1] else {
                    return Err(Error::format("DeviceN colorants must be an array"));
                };
                let mut count = 0usize;
                let mut all_none = true;
                let mut unique = HashSet::new();
                for obj in names_arr.iter::<Object<'_>>() {
                    count += 1;
                    if count > MAX_DEVICEN_COLORANTS {
                        return Err(Error::limit("DeviceN colorant count exceeds 32"));
                    }
                    let Object::Name(name) = obj else {
                        return Err(Error::format("DeviceN colorant must be a name"));
                    };
                    let bytes = name.as_ref();
                    if bytes == b"All" {
                        return Err(Error::format("DeviceN cannot contain /All colorant"));
                    }
                    if bytes != b"None" {
                        all_none = false;
                        if !unique.insert(bytes.to_vec()) {
                            return Err(Error::format("Duplicate colorant in DeviceN"));
                        }
                    }
                }
                if count == 0 {
                    return Err(Error::format("Empty DeviceN colorant array"));
                }
                if items.len() == 5 && !matches!(items[4], Object::Dict(_)) {
                    return Err(Error::format("DeviceN attributes must be a dictionary"));
                }
                let alternate =
                    Self::resolve_obj(&items[2], resources, scope, depth + 1, inline, control)?;
                if matches!(
                    alternate.effective(),
                    Self::Pattern { .. }
                        | Self::Indexed { .. }
                        | Self::Separation { .. }
                        | Self::DeviceN { .. }
                ) {
                    return Err(Error::format("Invalid DeviceN alternate color space"));
                }
                let transform = if all_none {
                    None
                } else {
                    let f = PdfFunction::from_object(&items[3], item_id(3), control)?;
                    if f.num_inputs() != count || f.num_outputs() != alternate.num_components() {
                        return Err(Error::format("DeviceN tint transform arity mismatch"));
                    }
                    Some(f)
                };
                Ok(Self::DeviceN {
                    all_none,
                    num_components: count,
                    alternate: Box::new(alternate),
                    transform,
                })
            }
            _ => Err(Error::format("Unknown PDF ColorSpace family")),
        }
    }

    fn parse_icc(
        stream: &Stream<'_>,
        id: Option<ObjectIdentifier>,
        resources: &Dict<'_>,
        scope: &mut Scope<'_>,
        depth: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Self> {
        let dict = stream.dict();
        let n = match dict.get::<Object<'_>>(b"N") {
            Some(Object::Number(num)) => [1u8, 3, 4]
                .into_iter()
                .find(|&n| (num.as_f64() - f64::from(n)).abs() < f64::EPSILON)
                .map(usize::from)
                .ok_or_else(|| Error::format("ICCBased /N must be 1, 3, or 4"))?,
            _ => return Err(Error::format("Missing ICCBased /N")),
        };
        let range = match dict.get::<Object<'_>>(b"Range") {
            None => vec![(0.0, 1.0); n],
            Some(Object::Array(a)) => {
                let mut vals = Vec::new();
                for obj in a.iter::<Object<'_>>() {
                    let Object::Number(num) = obj else {
                        return Err(Error::format("Non-numeric ICCBased Range"));
                    };
                    let v = num.as_f64();
                    if !v.is_finite() {
                        return Err(Error::format("Non-finite ICCBased Range"));
                    }
                    vals.push(v);
                }
                if vals.len() != 2 * n {
                    return Err(Error::format("ICCBased Range length mismatch"));
                }
                let mut pairs = Vec::with_capacity(n);
                for &[lo, hi] in vals.as_chunks::<2>().0 {
                    if lo > hi {
                        return Err(Error::format("Inverted ICCBased Range"));
                    }
                    pairs.push((lo, hi));
                }
                pairs
            }
            Some(_) => return Err(Error::format("Invalid ICCBased Range")),
        };
        // A usable profile takes precedence over any Alternate, even a bad one.
        if let Some(profile) = scope.profiles.open(stream, id, n, control)? {
            return Ok(Self::IccBased {
                n,
                range,
                source: IccSource::Profile(profile),
            });
        }
        let alternate = match dict.get::<Object<'_>>(b"Alternate") {
            None | Some(Object::Null(_)) => match n {
                1 => Self::DeviceGray,
                3 => Self::DeviceRGB,
                4 => Self::DeviceCMYK,
                _ => unreachable!(),
            },
            Some(alt_obj) => {
                let alt = Self::resolve_obj(&alt_obj, resources, scope, depth + 1, false, control)?;
                if matches!(alt, Self::Pattern { .. }) {
                    return Err(Error::format("Invalid ICCBased Alternate color space"));
                }
                if alt.num_components() != n {
                    return Err(Error::format("ICCBased Alternate component count mismatch"));
                }
                alt
            }
        };
        Ok(Self::IccBased {
            n,
            range,
            source: IccSource::Alternate(Box::new(alternate)),
        })
    }

    /// Number of numeric color components expected by `sc`/`scn` and images.
    pub(crate) fn num_components(&self) -> usize {
        match self {
            Self::DeviceGray
            | Self::CalGray { .. }
            | Self::Indexed { .. }
            | Self::Separation { .. } => 1,
            Self::DeviceRGB | Self::CalRGB { .. } | Self::Lab { .. } => 3,
            Self::DeviceCMYK => 4,
            Self::IccBased { n, .. } => *n,
            Self::Default(space) => space.num_components(),
            Self::DeviceN { num_components, .. } => *num_components,
            Self::Pattern { base } => base.as_ref().map_or(0, |b| b.num_components()),
        }
    }

    /// Whether samples are native DeviceCMYK inks. ICCBased CMYK is not, with
    /// or without a usable profile.
    pub(crate) fn is_native_cmyk(&self) -> bool {
        matches!(self, Self::DeviceCMYK)
    }

    /// Default initial color components upon selecting this color space (`cs`/`CS`).
    pub(crate) fn default_components(&self) -> Vec<f64> {
        match self {
            Self::DeviceGray | Self::CalGray { .. } | Self::Indexed { .. } => vec![0.0],
            Self::DeviceRGB | Self::CalRGB { .. } => vec![0.0, 0.0, 0.0],
            Self::DeviceCMYK => vec![0.0, 0.0, 0.0, 1.0],
            Self::Lab { range, .. } => vec![
                0.0,
                0.0f64.clamp(range[0], range[1]),
                0.0f64.clamp(range[2], range[3]),
            ],
            Self::IccBased { range, .. } => {
                range.iter().map(|&(lo, hi)| 0.0f64.clamp(lo, hi)).collect()
            }
            Self::Default(space) => {
                let mut initial = vec![0.0; space.num_components()];
                if let [_, _, _, black] = initial.as_mut_slice() {
                    *black = 1.0;
                }
                initial
            }
            Self::Separation { .. } => vec![1.0],
            Self::DeviceN { num_components, .. } => vec![1.0; *num_components],
            Self::Pattern { base } => base
                .as_ref()
                .map_or_else(Vec::new, |b| b.default_components()),
        }
    }

    /// Default `/Decode` array ranges for images in this color space (ISO 32000-1 Table 90).
    pub(crate) fn default_image_decode(&self, bpc: u32) -> Vec<(f64, f64)> {
        match self {
            Self::DeviceGray | Self::CalGray { .. } | Self::Separation { .. } => vec![(0.0, 1.0)],
            Self::DeviceRGB | Self::CalRGB { .. } => vec![(0.0, 1.0); 3],
            Self::DeviceCMYK => vec![(0.0, 1.0); 4],
            Self::Lab { range, .. } => {
                vec![(0.0, 100.0), (range[0], range[1]), (range[2], range[3])]
            }
            Self::Indexed { .. } => {
                let max = ((1u64 << bpc) - 1) as f64;
                vec![(0.0, max)]
            }
            Self::IccBased { range, .. } => range.clone(),
            Self::Default(space) => vec![(0.0, 1.0); space.num_components()],
            Self::DeviceN { num_components, .. } => vec![(0.0, 1.0); *num_components],
            Self::Pattern { .. } => Vec::new(),
        }
    }

    /// Component ranges used for Indexed palette byte mapping (0..255 -> [d0, d1]).
    pub(crate) fn indexed_base_ranges(&self) -> Vec<(f64, f64)> {
        match self {
            Self::Lab { range, .. } => {
                vec![(0.0, 100.0), (range[0], range[1]), (range[2], range[3])]
            }
            Self::IccBased { range, .. } => range.clone(),
            _ => vec![(0.0, 1.0); self.num_components()],
        }
    }

    /// Evaluate color components to RGB (and optional native DeviceCMYK inks).
    /// Only profile conversions depend on the rendering intent.
    pub(crate) fn eval(
        &self,
        components: &[f64],
        intent: RenderingIntent,
        budget: &mut EvalBudget<'_>,
    ) -> Result<EvaluatedColor> {
        match self {
            Self::DeviceGray => {
                let g = components.first().copied().unwrap_or(0.0).clamp(0.0, 1.0);
                Ok(EvaluatedColor::from_rgb([g, g, g]))
            }
            Self::DeviceRGB => {
                let r = components.first().copied().unwrap_or(0.0);
                let g = components.get(1).copied().unwrap_or(0.0);
                let b = components.get(2).copied().unwrap_or(0.0);
                Ok(EvaluatedColor::from_rgb([r, g, b]))
            }
            Self::DeviceCMYK => {
                let c = components.first().copied().unwrap_or(0.0);
                let m = components.get(1).copied().unwrap_or(0.0);
                let y = components.get(2).copied().unwrap_or(0.0);
                let k = components.get(3).copied().unwrap_or(0.0);
                let inks = [c, m, y, k].map(|v| v.clamp(0.0, 1.0));
                Ok(EvaluatedColor {
                    rgb: budget.profiles.device_cmyk(inks, intent)?,
                    cmyk: Some(inks),
                    is_none: false,
                })
            }
            Self::CalGray {
                white_point,
                black_point,
                gamma,
            } => {
                let a = components.first().copied().unwrap_or(0.0).clamp(0.0, 1.0);
                let l_raw = a.powf(*gamma);
                let yb = black_point[1];
                let yw = white_point[1];
                let l = if yb > 0.0 && yw > yb {
                    ((l_raw - yb) / (yw - yb)).clamp(0.0, 1.0)
                } else {
                    l_raw.clamp(0.0, 1.0)
                };
                let s = linear_to_srgb(l);
                Ok(EvaluatedColor::from_rgb([s, s, s]))
            }
            Self::CalRGB {
                white_point,
                black_point,
                gamma,
                matrix,
            } => {
                let a = components
                    .first()
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0)
                    .powf(gamma[0]);
                let b = components
                    .get(1)
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0)
                    .powf(gamma[1]);
                let c = components
                    .get(2)
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0)
                    .powf(gamma[2]);
                let mut x = matrix[0] * a + matrix[3] * b + matrix[6] * c;
                let mut y = matrix[1] * a + matrix[4] * b + matrix[7] * c;
                let mut z = matrix[2] * a + matrix[5] * b + matrix[8] * c;
                if black_point.iter().any(|&v| v > 0.0) {
                    x = ((x - black_point[0]) / (white_point[0] - black_point[0])) * white_point[0];
                    y = ((y - black_point[1]) / (white_point[1] - black_point[1])) * white_point[1];
                    z = ((z - black_point[2]) / (white_point[2] - black_point[2])) * white_point[2];
                }
                let rgb = xyz_to_srgb([x, y, z], *white_point);
                Ok(EvaluatedColor::from_rgb(rgb))
            }
            Self::Lab {
                white_point,
                black_point,
                range,
            } => {
                let l = components.first().copied().unwrap_or(0.0).clamp(0.0, 100.0);
                let a = components
                    .get(1)
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(range[0], range[1]);
                let b = components
                    .get(2)
                    .copied()
                    .unwrap_or(0.0)
                    .clamp(range[2], range[3]);
                let m = (l + 16.0) / 116.0;
                let lx = m + a / 500.0;
                let nz = m - b / 200.0;
                let g = |v: f64| {
                    if v >= 6.0 / 29.0 {
                        v * v * v
                    } else {
                        (108.0 / 841.0) * (v - 4.0 / 29.0)
                    }
                };
                let mut x = white_point[0] * g(lx);
                let mut y = white_point[1] * g(m);
                let mut z = white_point[2] * g(nz);
                if black_point.iter().any(|&v| v > 0.0) {
                    x = ((x - black_point[0]) / (white_point[0] - black_point[0])) * white_point[0];
                    y = ((y - black_point[1]) / (white_point[1] - black_point[1])) * white_point[1];
                    z = ((z - black_point[2]) / (white_point[2] - black_point[2])) * white_point[2];
                }
                let rgb = xyz_to_srgb([x, y, z], *white_point);
                Ok(EvaluatedColor::from_rgb(rgb))
            }
            Self::Indexed {
                base,
                hival,
                lookup,
            } => {
                let raw = components.first().copied().unwrap_or(0.0);
                let idx = (raw + 0.5).floor().clamp(0.0, f64::from(*hival)) as usize;
                let base_n = base.num_components();
                let ranges = base.indexed_base_ranges();
                let start = idx * base_n;
                let mut base_comp = [0.0f64; 32];
                for i in 0..base_n {
                    let byte_val = f64::from(lookup[start + i]) / 255.0;
                    let (r0, r1) = ranges[i];
                    base_comp[i] = r0 + byte_val * (r1 - r0);
                }
                Ok(base.eval(&base_comp[..base_n], intent, budget)?.converted())
            }
            Self::Default(space) => {
                let mut unit = [0.0f64; 4];
                for (slot, v) in unit.iter_mut().zip(components) {
                    *slot = v.clamp(0.0, 1.0);
                }
                let n = space.num_components();
                Ok(space.eval(&unit[..n], intent, budget)?.converted())
            }
            Self::IccBased { n, range, source } => {
                let mut clipped = [0.0f64; 4];
                for i in 0..*n {
                    let v = components.get(i).copied().unwrap_or(0.0);
                    let (lo, hi) = range[i];
                    clipped[i] = v.clamp(lo, hi);
                }
                match source {
                    IccSource::Profile(profile) => budget
                        .profiles
                        .convert(profile, &clipped[..*n], intent)
                        .map(EvaluatedColor::from_rgb),
                    IccSource::Alternate(space) => {
                        Ok(space.eval(&clipped[..*n], intent, budget)?.converted())
                    }
                }
            }
            Self::Separation {
                kind,
                alternate,
                transform,
            } => match kind {
                SeparationKind::None => Ok(EvaluatedColor::none()),
                SeparationKind::All => {
                    let tint = components.first().copied().unwrap_or(1.0).clamp(0.0, 1.0);
                    let g = 1.0 - tint;
                    Ok(EvaluatedColor::from_rgb([g, g, g]))
                }
                SeparationKind::Spot => {
                    let tint = components.first().copied().unwrap_or(1.0);
                    let alt_n = alternate.num_components();
                    let mut alt_out = [0.0f64; 32];
                    transform.eval(&[tint], &mut alt_out[..alt_n], budget)?;
                    Ok(alternate
                        .eval(&alt_out[..alt_n], intent, budget)?
                        .converted())
                }
            },
            Self::DeviceN {
                all_none,
                num_components,
                alternate,
                transform,
            } => {
                if *all_none {
                    return Ok(EvaluatedColor::none());
                }
                let Some(transform) = transform else {
                    return Ok(EvaluatedColor::none());
                };
                let alt_n = alternate.num_components();
                let mut alt_out = [0.0f64; 32];
                let mut inp = [0.0f64; MAX_DEVICEN_COLORANTS];
                for (i, slot) in inp[..*num_components].iter_mut().enumerate() {
                    *slot = components.get(i).copied().unwrap_or(1.0);
                }
                transform.eval(&inp[..*num_components], &mut alt_out[..alt_n], budget)?;
                Ok(alternate
                    .eval(&alt_out[..alt_n], intent, budget)?
                    .converted())
            }
            Self::Pattern { base } => {
                if let Some(b) = base {
                    b.eval(components, intent, budget)
                } else {
                    Ok(EvaluatedColor::from_rgb([0.0, 0.0, 0.0]))
                }
            }
        }
    }
}

fn parse_fixed_floats<const N: usize>(arr: &Array<'_>) -> Result<[f64; N]> {
    let mut out = [0.0f64; N];
    let mut count = 0usize;
    for obj in arr.iter::<Object<'_>>() {
        let Object::Number(n) = obj else {
            return Err(Error::format("Non-numeric CIE color parameter"));
        };
        let v = n.as_f64();
        if !v.is_finite() {
            return Err(Error::format("Non-finite CIE color parameter"));
        }
        if count >= N {
            return Err(Error::format("Too many CIE color parameters"));
        }
        out[count] = v;
        count += 1;
    }
    if count != N {
        return Err(Error::format("Wrong CIE color parameter count"));
    }
    Ok(out)
}

fn parse_white_point(dict: &Dict<'_>) -> Result<[f64; 3]> {
    let arr = dict
        .get::<Array<'_>>(b"WhitePoint")
        .ok_or_else(|| Error::format("Missing CIE WhitePoint"))?;
    let wp = parse_fixed_floats::<3>(&arr)?;
    if wp[0] <= 0.0 || (wp[1] - 1.0).abs() > 1e-6 || wp[2] <= 0.0 {
        return Err(Error::format("Invalid CIE WhitePoint"));
    }
    Ok(wp)
}

fn parse_black_point(dict: &Dict<'_>, wp: [f64; 3]) -> Result<[f64; 3]> {
    match dict.get::<Object<'_>>(b"BlackPoint") {
        None => Ok([0.0; 3]),
        Some(Object::Array(a)) => {
            let bp = parse_fixed_floats::<3>(&a)?;
            if bp.iter().any(|&v| v < 0.0) || bp[0] >= wp[0] || bp[1] >= wp[1] || bp[2] >= wp[2] {
                return Err(Error::format("Invalid CIE BlackPoint"));
            }
            Ok(bp)
        }
        Some(_) => Err(Error::format("Invalid CIE BlackPoint")),
    }
}

#[inline]
pub(crate) fn linear_to_srgb(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    if u <= 0.003_130_8 {
        12.92 * u
    } else {
        1.055 * u.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
pub(crate) fn srgb_to_linear(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    if u <= 0.04045 {
        u / 12.92
    } else {
        ((u + 0.055) / 1.055).powf(2.4)
    }
}

/// Convert CIE XYZ relative to `src_white` to sRGB using Bradford chromatic adaptation to D65.
fn xyz_to_srgb(xyz: [f64; 3], src_white: [f64; 3]) -> [f64; 3] {
    const D65: [f64; 3] = [0.95047, 1.0, 1.08883];
    // Bradford cone response matrix M_BFD and its inverse.
    const M: [[f64; 3]; 3] = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    const M_INV: [[f64; 3]; 3] = [
        [0.986_992_9, -0.147_054_3, 0.159_962_7],
        [0.432_305_3, 0.518_360_3, 0.049_291_2],
        [-0.008_528_7, 0.040_042_8, 0.968_486_7],
    ];
    let mul3 = |mat: &[[f64; 3]; 3], v: [f64; 3]| -> [f64; 3] {
        [
            mat[0][0] * v[0] + mat[0][1] * v[1] + mat[0][2] * v[2],
            mat[1][0] * v[0] + mat[1][1] * v[1] + mat[1][2] * v[2],
            mat[2][0] * v[0] + mat[2][1] * v[1] + mat[2][2] * v[2],
        ]
    };
    let adapted = if (src_white[0] - D65[0]).abs() < 1e-4
        && (src_white[1] - D65[1]).abs() < 1e-4
        && (src_white[2] - D65[2]).abs() < 1e-4
    {
        xyz
    } else {
        let src_cone = mul3(&M, src_white);
        let dst_cone = mul3(&M, D65);
        let c = mul3(&M, xyz);
        let scaled = [
            c[0] * (dst_cone[0] / src_cone[0]),
            c[1] * (dst_cone[1] / src_cone[1]),
            c[2] * (dst_cone[2] / src_cone[2]),
        ];
        mul3(&M_INV, scaled)
    };
    // D65 XYZ -> linear sRGB
    let lr = 3.240_454_2 * adapted[0] - 1.537_138_5 * adapted[1] - 0.498_531_4 * adapted[2];
    let lg = -0.969_266_0 * adapted[0] + 1.876_010_8 * adapted[1] + 0.041_556_0 * adapted[2];
    let lb = 0.055_643_4 * adapted[0] - 0.204_025_9 * adapted[1] + 1.057_225_2 * adapted[2];
    [linear_to_srgb(lr), linear_to_srgb(lg), linear_to_srgb(lb)]
}

/// Parse a transparency group `/CS` entry into `GroupSpace`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GroupSpace {
    Inherit,
    Gray,
    Rgb,
    Cmyk,
}

impl GroupSpace {
    pub(crate) fn from_dict(group_dict: &Dict<'_>, resources: &Dict<'_>) -> Result<Self> {
        let Some(cs_obj) = group_dict.get::<Object<'_>>(b"CS") else {
            return Ok(Self::Inherit);
        };
        let resolve_name = |name: &[u8]| -> Result<Self> {
            match name {
                b"DeviceGray" => Ok(Self::Gray),
                b"DeviceRGB" => Ok(Self::Rgb),
                b"DeviceCMYK" => Ok(Self::Cmyk),
                _ => {
                    if let Some(cs_dict) = resources.get::<Dict<'_>>(b"ColorSpace")
                        && let Some(resolved) = cs_dict.get::<Object<'_>>(name)
                    {
                        return Self::from_obj(&resolved);
                    }
                    Err(Error::unsupported(
                        "Unsupported transparency group ColorSpace",
                    ))
                }
            }
        };
        match &cs_obj {
            Object::Name(n) => resolve_name(n.as_ref()),
            other => Self::from_obj(other),
        }
    }

    fn from_obj(obj: &Object<'_>) -> Result<Self> {
        match obj {
            Object::Name(n) => match n.as_ref() {
                b"DeviceGray" => Ok(Self::Gray),
                b"DeviceRGB" => Ok(Self::Rgb),
                b"DeviceCMYK" => Ok(Self::Cmyk),
                _ => Err(Error::unsupported(
                    "Unsupported transparency group ColorSpace",
                )),
            },
            Object::Array(a) => {
                let mut iter = a.iter::<Object<'_>>();
                match iter.next() {
                    Some(Object::Name(n))
                        if matches!(n.as_ref(), b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK") =>
                    {
                        match n.as_ref() {
                            b"DeviceGray" => Ok(Self::Gray),
                            b"DeviceRGB" => Ok(Self::Rgb),
                            b"DeviceCMYK" => Ok(Self::Cmyk),
                            _ => unreachable!(),
                        }
                    }
                    Some(Object::Name(n)) if n.as_ref() == b"ICCBased" => {
                        if let Some(Object::Stream(s)) = iter.next() {
                            match s.dict().get::<i32>(b"N") {
                                Some(1) => Ok(Self::Gray),
                                Some(3) => Ok(Self::Rgb),
                                Some(4) => Ok(Self::Cmyk),
                                _ => Err(Error::format("Invalid ICCBased group /N")),
                            }
                        } else {
                            Err(Error::format("Invalid ICCBased group ColorSpace"))
                        }
                    }
                    Some(Object::Name(_)) => Err(Error::unsupported(
                        "Unsupported transparency group ColorSpace",
                    )),
                    _ => Err(Error::format("Invalid transparency group ColorSpace")),
                }
            }
            _ => Err(Error::format("Invalid transparency group ColorSpace")),
        }
    }
}

/// Convert linear-luminance sRGB RGB to DeviceGray sRGB luminance (matches `test_pdf_groupcs.c` line 77).
pub(crate) fn rgb_to_gray_srgb(rgb: [f64; 3]) -> f64 {
    let l = 0.2126 * srgb_to_linear(rgb[0])
        + 0.7152 * srgb_to_linear(rgb[1])
        + 0.0722 * srgb_to_linear(rgb[2]);
    linear_to_srgb(l)
}
