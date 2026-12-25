// SPDX-License-Identifier: MIT
//! Infer text for anonymous Type 3 subsets only after checking the full
//! encoding, advances and charproc geometry. This never affects painting.
use super::{Array, Dict, Name, Object, Point, Stream, UntypedIter};
use std::collections::HashMap;

mod actuarial;
mod bitmap;
mod plots;

type Names = HashMap<u32, String>;
type Mapping = HashMap<u32, String>;
pub(super) fn supplement(
    dict: &Dict<'_>,
    matrix: [f64; 6],
    bbox: [f64; 4],
    names: &Names,
    mapping: &mut Mapping,
) {
    let [sx, shear_y, shear_x, sy, tx, ty] = matrix;
    if dict.contains_key(b"BaseFont")
        || names.is_empty()
        || [shear_y, shear_x, tx, ty].iter().any(|v| *v != 0.)
    {
        return;
    }
    let Some(procs) = dict.get::<Dict<'_>>(b"CharProcs") else {
        return;
    };
    let Some(values) = dict.get::<Array<'_>>(b"Widths") else {
        return;
    };
    let first = dict.get::<f64>(b"FirstChar").unwrap_or(0.) as u32;
    let widths: Vec<_> = values
        .iter::<f64>()
        .take(256)
        .map(|v| v * sx * 1000.)
        .collect();
    let advance = |code: u32| {
        code.checked_sub(first)
            .and_then(|i| widths.get(i as usize))
            .copied()
            .unwrap_or(0.)
    };
    let last = dict.get::<f64>(b"LastChar").unwrap_or(0.) as u32;
    let count = last.saturating_sub(first).saturating_add(1).min(256);
    let coverage = super::fonts::program_coverage(dict);
    let explicit = dict.contains_key(b"ToUnicode");
    let mut programs = Programs {
        procs: &procs,
        names,
        frame: Frame::new(sx, sy),
        single: count == 1,
        remaining: 1024 * 1024,
        known: HashMap::new(),
    };
    let mut codes: Vec<_> = names.keys().copied().filter(|code| *code < 256).collect();
    codes.sort_unstable();
    for code in codes {
        // Only an unresolved slot is open to review. A map with ranges or
        // several values has its complete coverage, not just the entries here.
        let placeholder = mapping.get(&code).map(|text| text == "\u{fffd}");
        let covered = coverage.map_or(explicit, |slots| slots[code as usize]);
        if placeholder == Some(false)
            || (covered && placeholder.is_none())
            || !generated_name(&names[&code], code, covered)
        {
            continue;
        }
        if let Some(ch) = programs.character(code, first..first + count.min(32)) {
            mapping.insert(code, ch.to_string());
        }
    }
    let roman = (0.005..=0.020).contains(&sx)
        && (sx - sy).abs() < 1e-8
        && !dict
            .get::<Dict<'_>>(b"Encoding")
            .is_some_and(|d| d.contains_key(b"BaseEncoding"))
        && names.iter().all(|(&code, n)| n == &format!("x{code:02X}"))
        && {
            let mut digits = 0;
            let mut letters = 0;
            let mut previous = None;
            for &code in names.keys() {
                if (code as u8).is_ascii_digit() {
                    let w = advance(code);
                    if !(440.0..=620.0).contains(&w)
                        || previous.is_some_and(|v: f64| (v - w).abs() > 1.)
                    {
                        return;
                    }
                    previous = Some(w);
                    digits += 1;
                }
                letters += usize::from((code as u8).is_ascii_alphabetic());
            }
            digits >= 3
                || (letters >= 8
                    && (230.0..=350.).contains(&advance(105))
                    && (450.0..=590.).contains(&advance(97)))
        };
    let math = !dict.contains_key(b"ToUnicode")
        && (0.002..=0.025).contains(&sx)
        && sx.to_bits() == sy.to_bits()
        && names
            .values()
            .all(|name| name == ".notdef" || procs.contains_key(name.as_bytes()))
        && (600.0..=760.).contains(&(bbox[3] * sy * 1000.))
        && (-260.0..=10.).contains(&(bbox[1] * sy * 1000.))
        && dict.get::<Name<'_>>(b"Name").is_some_and(|v| {
            v.as_str().strip_prefix('F').is_some_and(|digits| {
                (1..=9).contains(&digits.len()) && digits.bytes().all(|v| v.is_ascii_digit())
            })
        })
        && math_widths(names, &widths, first, sx);
    let bitmap = if sx.to_bits() == 1_f64.to_bits()
        && sy.to_bits() == (-1_f64).to_bits()
        && dict
            .get::<Dict<'_>>(b"Encoding")
            .and_then(|enc| enc.get::<Name<'_>>(b"BaseEncoding"))
            .as_deref()
            == Some(b"WinAnsiEncoding")
        && let Some(design) = bitmap::classify(names, advance)
        && let Some(coverage) = coverage
    {
        Some((design, coverage))
    } else {
        None
    };
    if !roman && !math && bitmap.is_none() {
        return;
    }
    let mut remaining = 1024 * 1024;
    for (&code, name) in names {
        if mapping.get(&code).is_some_and(|s| s != "\u{fffd}") || advance(code) <= 0. {
            continue;
        }
        let Some(stream) = procs.get::<Stream<'_>>(name.as_bytes()) else {
            continue;
        };
        let Ok(data) = stream.decoded_data() else {
            continue;
        };
        if data.len() > 32768 || data.len() > remaining {
            continue;
        }
        remaining -= data.len();
        let result = if let Some((design, coverage)) = &bitmap {
            if *coverage.get(code as usize).unwrap_or(&true) {
                continue;
            }
            design.decode(code as u8, &data)
        } else {
            stencil_scalar(code as u8, &data, math)
        };
        if let Some(ch) = result {
            mapping.insert(code, ch.to_string());
        }
    }
}

/// A slot name that a producer generated instead of naming a character.
/// An explicit replacement destination requires the plain decimal code.
fn generated_name(name: &str, code: u32, mapped: bool) -> bool {
    let decimal = code.to_string();
    name == decimal
        || (!mapped
            && (name.strip_prefix('a') == Some(&decimal)
                || (code == 49 && name == "x31")
                || name.starts_with("uni000000")
                || matches!(name, "i255" | "D7")
                || name.starts_with(|c: char| c.is_ascii_digit())))
}

/// Orientation of a glyph space with one em or 1/1000 em units.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Frame {
    Upright,
    Reflected,
    Other,
}
impl Frame {
    fn new(sx: f64, sy: f64) -> Self {
        if (sx - 1.).abs() < 1e-8 && (sy + 1.).abs() < 1e-8 {
            Self::Reflected
        } else if sx.to_bits() == sy.to_bits()
            && ((sx - 1.).abs() < 1e-8 || (sx * 1000. - 1.).abs() < 1e-6)
        {
            Self::Upright
        } else {
            Self::Other
        }
    }
}

/// Measured glyph programs of one subset, within one work budget.
struct Programs<'a, 'b> {
    procs: &'a Dict<'b>,
    names: &'a Names,
    frame: Frame,
    single: bool,
    remaining: usize,
    known: HashMap<u32, Option<char>>,
}
impl Programs<'_, '_> {
    /// A blank program alone does not establish a word separator. Require
    /// two different printable ASCII matches among the first slots.
    fn character(&mut self, code: u32, slots: std::ops::Range<u32>) -> Option<char> {
        let ch = self.measure(code)?;
        if ch != ' ' {
            return Some(ch);
        }
        let mut anchor = None;
        for other in slots.filter(|&other| other != code) {
            if let Some(letter) = self.measure(other).filter(char::is_ascii_graphic) {
                if anchor.is_some_and(|previous| previous != letter) {
                    return Some(' ');
                }
                anchor = Some(letter);
            }
        }
        None
    }

    fn measure(&mut self, code: u32) -> Option<char> {
        if let Some(&known) = self.known.get(&code) {
            return known;
        }
        let result = self.inspect(code);
        self.known.insert(code, result);
        result
    }

    fn inspect(&mut self, code: u32) -> Option<char> {
        let name = self.names.get(&code)?;
        let stream = self.procs.get::<Stream<'_>>(name.as_bytes())?;
        let data = stream.decoded_data().ok()?;
        if data.is_empty() || data.len() > 8192 {
            return None;
        }
        self.remaining = self.remaining.checked_sub(data.len())?;
        plots::stencil(&data).or_else(|| match self.frame {
            Frame::Upright => plots::upright(&data),
            Frame::Reflected if code == 115 && self.single => {
                actuarial::matches(&data).then_some('\u{2309}')
            }
            Frame::Reflected => vector_scalar(&data),
            Frame::Other => None,
        })
    }
}

fn math_widths(names: &Names, widths: &[f64], first: u32, scale: f64) -> bool {
    // Computer Modern double-struck optical-size metrics, in tenths of a PDF unit.
    const DIGITS: [u16; 8] = [7917, 7176, 6726, 6320, 6157, 6028, 5845, 5390];
    const CAPS: [u16; 26] = [
        8528, 8111, 8250, 8667, 7833, 7556, 8875, 8528, 4639, 6167, 8806, 7278, 10194, 8528, 8806,
        7833, 8806, 8389, 6583, 8250, 8528, 8528, 11306, 8528, 8528, 7139,
    ];
    // pdfTeX resets a sparse encoding to .notdef immediately after
    // a named slot. Such entries describe holes only at zero advance.
    if names.iter().any(|(&code, name)| {
        name != ".notdef"
            && code
                .checked_sub(first)
                .is_none_or(|i| i as usize >= widths.len())
    }) {
        return false;
    }
    let mut design = None;
    for (i, &width) in widths.iter().enumerate() {
        let code = first.saturating_add(i as u32);
        let Some(name) = names.get(&code).filter(|name| name.as_str() != ".notdef") else {
            if width != 0. {
                return false;
            }
            continue;
        };
        if name != &format!("a{code}") {
            return false;
        }
        let near = |w: u16| (width - f64::from(w) / 10.).abs() <= 0.06 + 5. * scale;
        let Ok(code) = u8::try_from(code) else {
            return false;
        };
        let slot = match code {
            b'1' | b'2' => DIGITS.iter().copied().position(near),
            b'I' if (width - 516.).abs() < 0.2 => Some(2),
            b'A'..=b'Z' if near(CAPS[code as usize - 65]) => Some(5),
            _ => None,
        };
        if slot.is_none() || (design.is_some() && slot != design) {
            return false;
        }
        design = slot;
    }
    design.is_some()
}

fn stencil_scalar(code: u8, data: &[u8], math: bool) -> Option<char> {
    let marker = data.windows(4).take(192).position(|s| s == b"\nID ")?;
    let head = std::str::from_utf8(&data[..marker]).ok()?;
    let (_, rest) = head.split_once(" d1\nq")?;
    let (_, rest) = rest.split_once(" cm\nBI\n/W ")?;
    let (width, rest) = rest.split_once("\n/H ")?;
    let (height, rest) = rest.split_once('\n')?;
    let w = width.parse::<usize>().ok()?;
    let h = height.parse::<usize>().ok()?;
    if !(1..=512).contains(&w) || !(1..=512).contains(&h) || !rest.starts_with("/IM true\n/BPC 1") {
        return None;
    }
    let stride = w.div_ceil(8);
    let pixels = data.get(marker + 4..marker + 4 + stride * h)?;
    if !math {
        return match code {
            21 if w > 8 * h => Some('\u{2013}'),
            16 => Some('\u{201c}'),
            17 => Some('\u{201d}'),
            27 => Some('\u{fb00}'),
            28 => Some('\u{fb01}'),
            c if c.is_ascii_alphanumeric() || b"%&()+,-.:;=?@[]".contains(&c) => Some(c.into()),
            _ => None,
        };
    }
    if w < 8
        || h < 20
        || rest != "/IM true\n/BPC 1\n/D [1 0]"
        || data.get(marker + 4 + stride * h..)? != b"\nEI\nQ\n"
    {
        return None;
    }
    if matches!(code, b'1' | b'I') {
        for y in h / 3..2 * h / 3 {
            let mut stems = 0;
            let mut previous = false;
            for x in 0..w {
                let ink = pixels[y * stride + x / 8] & (128 >> (x % 8)) != 0;
                stems += usize::from(ink && !previous);
                previous = ink;
            }
            if stems != 2 {
                return None;
            }
        }
    }
    match code {
        b'1' | b'2' => char::from_u32(0x0001_d7d8 + u32::from(code - b'0')),
        b'C' => Some('\u{2102}'),
        b'H' => Some('\u{210d}'),
        b'N' => Some('\u{2115}'),
        b'P' => Some('\u{2119}'),
        b'Q' => Some('\u{211a}'),
        b'R' => Some('\u{211d}'),
        b'Z' => Some('\u{2124}'),
        b'A'..=b'Z' => char::from_u32(0x0001_d538 + u32::from(code - b'A')),
        _ => None,
    }
}

fn vector_scalar(data: &[u8]) -> Option<char> {
    use hayro_interpret::kurbo::{CubicBez, ParamCurve};
    let mut iter = UntypedIter::new(data);
    let mut width = 0.;
    let mut phase = 0;
    let mut polygon: Vec<Point> = Vec::new();
    let mut rings = Vec::new();
    let mut count = 0;
    while let Some(op) = iter.next() {
        let mut values = [0.; 6];
        let mut size = 0;
        for (i, arg) in op.operands().enumerate() {
            let Object::Number(n) = arg else { return None };
            let value = n.as_f64();
            if value.abs() > 2. || !value.is_finite() {
                return None;
            }
            *values.get_mut(i)? = if i % 2 == 0 { value } else { -value };
            size += 1;
        }
        let kind = &**op.operator;
        if matches!(kind, b"m" | b"f" | b"h") && phase == 2 {
            if polygon.is_empty() && kind == b"h" {
                return None;
            }
            if polygon.len() > 1 {
                polygon.push(polygon[0]);
                rings.push(std::mem::take(&mut polygon));
            } else {
                polygon.clear();
            }
        }
        match (phase, kind, &values[..size]) {
            (0, b"d1", [w, 0., x, y, right, bottom]) if *w > 0. && x <= right && y >= bottom => {
                width = *w;
                phase = 1;
            }
            (1, b"q", []) => phase = 2,
            (2, b"m", [x, y]) => polygon.push(Point::new(*x, *y)),
            (2, b"l", [x, y]) if !polygon.is_empty() => polygon.push(Point::new(*x, *y)),
            (2, b"c", [x, y, x1, y1, x2, y2]) => {
                let curve = CubicBez::new(
                    *polygon.last()?,
                    Point::new(*x, *y),
                    Point::new(*x1, *y1),
                    Point::new(*x2, *y2),
                );
                polygon.extend((1..=8).map(|i| curve.eval(f64::from(i) / 8.)));
                count += 7;
            }
            (2, b"h", []) => {}
            (2, b"re", [x, y, w, h]) if polygon.is_empty() => {
                rings.push(vec![
                    Point::new(*x, *y),
                    Point::new(x + w, *y),
                    Point::new(x + w, y + h),
                    Point::new(*x, y + h),
                    Point::new(*x, *y),
                ]);
                count += 3;
            }
            (2, b"f", []) if !rings.is_empty() => phase = 3,
            (3, b"Q", []) => phase = 4,
            (2, b"Q", []) if polygon.is_empty() && rings.is_empty() => phase = 4,
            _ => return None,
        }
        count += 1;
        if count > 2048 {
            return None;
        }
    }
    if phase != 4 {
        return None;
    }
    if rings.is_empty() && (width * 1000. - 318.).abs() < 0.5 {
        return Some(' ');
    }
    let mut bounds = hayro_interpret::kurbo::Rect::from_points(
        *rings.first()?.first()?,
        *rings.first()?.first()?,
    );
    let mut length = 0.;
    let mut area = 0.;
    let mut moment = hayro_interpret::kurbo::Vec2::ZERO;
    for ring in &rings {
        for edge in ring.windows(2) {
            let (a, b) = (edge[0], edge[1]);
            bounds = bounds.union_pt(b);
            let cross = a.to_vec2().cross(b.to_vec2());
            length += a.distance(b);
            area += cross;
            moment += (a.to_vec2() + b.to_vec2()) * cross;
        }
    }
    if area.abs() < 0.0001 {
        return None;
    }
    let center = moment / (3. * area);
    let profile = [
        width,
        bounds.x0,
        bounds.y0,
        bounds.x1,
        bounds.y1,
        length,
        area.abs() * 0.5,
        center.x,
        center.y,
    ];
    let tolerance = [1., 3., 3., 3., 3., 12., 3., 5., 5.];
    let mut result = None;
    for row in &super::type3_metrics::PROFILES {
        if rings.len() != row[1] as usize
            || profile
                .iter()
                .zip(&row[2..])
                .zip(tolerance)
                .any(|((&value, &target), limit)| {
                    (value * 1000. - f64::from(target)).abs() > limit + 0.5
                })
        {
            continue;
        }
        let ch = char::from_u32(row[0] as u32)?;
        if result.is_some_and(|c| c != ch) {
            return None;
        }
        result = Some(ch);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{Names, generated_name, math_widths};

    #[test]
    fn only_generated_names_open_a_slot_to_review() {
        for (name, code, mapped, expected) in [
            ("7", 7, true, true),
            ("7", 7, false, true),
            ("8", 7, true, false),
            ("8", 7, false, true),
            ("a7", 7, true, false),
            ("a7", 7, false, true),
            ("a8", 7, false, false),
            ("x31", 49, false, true),
            ("x31", 50, false, false),
            ("i255", 6, false, true),
            ("i255", 6, true, false),
            ("uni000000ef", 185, false, true),
            ("seven", 55, false, false),
        ] {
            assert_eq!(generated_name(name, code, mapped), expected, "{name}");
        }
    }

    #[test]
    fn sparse_blackboard_slots_require_zero_advance_and_complete_widths() {
        let mut names = Names::from([
            (78, "a78".into()),
            (79, ".notdef".into()),
            (82, "a82".into()),
        ]);
        let mut widths = [852.8, 0., 0., 0., 838.9];
        assert!(math_widths(&names, &widths, 78, 0.012));
        widths[1] = 1.;
        assert!(!math_widths(&names, &widths, 78, 0.012));
        widths[1] = 0.;
        widths[4] = 844.;
        assert!(!math_widths(&names, &widths, 78, 0.012));
        widths[4] = 838.9;
        names.insert(90, "a90".into());
        assert!(!math_widths(&names, &widths, 78, 0.012));
    }
}
