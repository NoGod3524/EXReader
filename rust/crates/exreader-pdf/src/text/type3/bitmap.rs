// SPDX-License-Identifier: MIT
//! Anonymous Type 3 equation and listing stencils. The same name encoding
//! is shared by several designs, so identify it with the advance vector
//! before interpreting a slot.
use super::Names;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Design {
    Listing,
    Operators,
    Extensions,
}

pub(super) fn classify(names: &Names, width: impl Fn(u32) -> f64) -> Option<Design> {
    let slots = |codes: &[u32]| {
        codes
            .iter()
            .all(|code| names.get(code).is_some_and(|n| n != ".notdef"))
    };
    let mut count = 0;
    for (&code, name) in names {
        if name == ".notdef" {
            continue;
        }
        let code = u8::try_from(code).ok()?;
        let expected = [
            b'A' + code / 36,
            b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"[usize::from(code % 36)],
        ];
        if name.as_bytes() != expected {
            return None;
        }
        count += 1;
    }
    if count >= 3
        && slots(&[1, 50, 209])
        && width(209) > width(1)
        && width(1) > width(50)
        && width(50) > 0.
    {
        return Some(Design::Operators);
    }
    if count < 6 {
        return None;
    }
    if slots(&[31, 49, 58, 65, 69, 73, 84, 88])
        && width(31) > 0.
        && names
            .keys()
            .all(|&code| width(code).to_bits() == width(31).to_bits())
    {
        return Some(Design::Listing);
    }
    if slots(&[1, 4, 63, 66, 124]) && width(1) > width(4) && width(63) > width(66) {
        return Some(Design::Operators);
    }
    if slots(&[97, 98, 187])
        && width(97).to_bits() == width(98).to_bits()
        && width(98) > width(187)
        && (slots(&[99, 179]) || slots(&[34, 35, 36, 39]))
    {
        return Some(Design::Extensions);
    }
    None
}

fn dimensions(data: &[u8]) -> Option<(usize, usize)> {
    if !(64..=32768).contains(&data.len()) {
        return None;
    }
    let end = data.windows(4).take(188).position(|w| w == b"\nID ")?;
    let head = std::str::from_utf8(&data[..end]).ok()?;
    let (_, body) = head.split_once(" d1\nq")?;
    let (_, image) = body.split_once(" cm\nBI\n")?;
    let (_, dimensions) = image.split_once("/W ")?;
    let (width, remaining) = dimensions.split_once("\n/H ")?;
    let (height, _) = remaining.split_once('\n')?;
    let w = width.parse::<usize>().ok()?;
    let h = height.parse::<usize>().ok()?;
    if !(1..=512).contains(&w)
        || !(1..=512).contains(&h)
        || !image.lines().any(|s| s == "/IM true")
        || !image.lines().any(|s| s == "/BPC 1")
    {
        return None;
    }
    // A compressed mask need not occupy stride * rows bytes. Check that
    // the inline image terminates and the graphics state is restored.
    let payload = data.get(end + 4..)?;
    let body = payload
        .strip_suffix(b"\nEI Q\n")
        .or_else(|| payload.strip_suffix(b"\nEI\nQ\n"))?;
    (!body.is_empty()).then_some((w, h))
}

impl Design {
    pub(super) fn decode(self, code: u8, data: &[u8]) -> Option<char> {
        let (w, h) = dimensions(data)?;
        match self {
            Self::Listing if code == 31 && w < h && h < 2 * w => Some('0'),
            Self::Listing if code.is_ascii_graphic() => Some(char::from(code)),
            Self::Listing => None,
            Self::Extensions => Some(match code {
                7 if h > 8 * w => '|',
                34 | 35 => '{',
                36..=39 => ['⎧', '⎩', '⎨', '⎪'][usize::from(code - 36)],
                44..=46 => ['⎫', '⎭', '⎬'][usize::from(code - 44)],
                97..=101 => '√',
                102 => '⎷',
                103 => '⏐',
                179 | 187 => '∫',
                182 | 190 => '∮',
                _ => return None,
            }),
            Self::Operators => Some(match code {
                1 if w > 6 * h => '−',
                221 if w > 6 * h => '⎯',
                48 if w.abs_diff(h) <= 2 => '°',
                4 if w == h => '⋅',
                124 if h > 6 * w => '|',
                2 => '×',
                5 => '∘',
                6 => '∗',
                8 => '±',
                9 => '∓',
                18 => '∼',
                19 => '≈',
                33 => '≪',
                49 => '′',
                50 => '″',
                51 => '‴',
                52 => '⁗',
                56 => '∞',
                63 => '√',
                66 => '∂',
                116 => '{',
                117 => '}',
                160 => '<',
                161 => '>',
                164 | 168 => '≤',
                165 | 169 => '≥',
                208 => '←',
                209 => '→',
                216 => '↔',
                240 => '⇐',
                241 => '⇒',
                244 => '⇔',
                _ => return None,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_advances_and_complete_mask_are_independent_checks() {
        let mut names = Names::from([(1, "A1".into()), (50, "BE".into()), (209, "FT".into())]);
        let width = |code| match code {
            1 => 500.,
            50 => 200.,
            209 => 700.,
            _ => 0.,
        };
        let bitmap =
            b"10 0 0 0 8 1 d1\nq 8 0 0 1 0 0 cm\nBI\n/IM true\n/W 8\n/H 1\n/BPC 1\nID \xff\nEI Q\n";
        let design = classify(&names, width).unwrap();
        assert_eq!(design.decode(1, bitmap), Some('−'));
        assert_eq!(design.decode(4, bitmap), None);
        assert_eq!(design.decode(1, &bitmap[..bitmap.len() - 3]), None);
        assert!(classify(&names, |_| 500.).is_none());
        names.insert(50, "XX".to_owned());
        assert!(classify(&names, width).is_none());
    }
}
