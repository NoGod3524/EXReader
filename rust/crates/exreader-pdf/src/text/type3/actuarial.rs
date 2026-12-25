// SPDX-License-Identifier: MIT
//! Verify the actuarial angle of a one-glyph stencil subset by decoding its
//! mask. The bar spans the cell and only the right stem continues below it.
use crate::renderer::ccitt::{CcittParams, decode};

fn field<'a>(text: &'a str, key: &str) -> Option<(u32, &'a str)> {
    let rest = text.strip_prefix(key)?;
    let end = rest.find(|c: char| !c.is_ascii_digit())?;
    (end <= 3)
        .then(|| rest[..end].parse().ok())
        .flatten()
        .map(|value| (value, &rest[end..]))
}

pub(super) fn matches(data: &[u8]) -> bool {
    inspect(data).unwrap_or(false)
}

fn inspect(data: &[u8]) -> Option<bool> {
    if !(64..=8192).contains(&data.len()) {
        return None;
    }
    let marker = data.windows(4).take(188).position(|w| w == b"\nID ")?;
    let head = std::str::from_utf8(&data[..marker]).ok()?;
    let (_, image) = head.split_once(" cm\nBI\n/IM true\n")?;
    let (columns, rest) = field(image, "/W ")?;
    let (rows, _) = field(rest, "\n/H ")?;
    if !image.contains("/BPC 1\n/D[1\n0]\n/F/CCF\n/DP<</K -1\n")
        || !(8..=48).contains(&columns)
        || !(3 * columns..=6 * columns).contains(&rows)
    {
        return None;
    }
    let params = CcittParams {
        k: -1,
        columns,
        rows,
        ..CcittParams::default()
    };
    let mask = decode(&data[marker + 4..], &params, rows, false, None).ok()?;
    Some(is_angle(&mask, columns as usize, rows as usize))
}

/// Each row of `mask` must contain a single run of ink that reaches the
/// right edge. The inverted `/D` array of the stencil paints the set bits.
fn is_angle(mask: &[u8], width: usize, height: usize) -> bool {
    let stride = width.div_ceil(8);
    if mask.len() != stride * height {
        return false;
    }
    let mut cap = 0;
    let mut stem = None;
    for row in mask.chunks_exact(stride) {
        let bit = |x: usize| row[x / 8] & (128 >> (x % 8)) != 0;
        let left = (0..width).find(|&x| bit(x)).unwrap_or(width);
        if left == 0 && stem.is_none() {
            cap += 1;
        } else if left > width / 2 && left < width && stem.is_none_or(|x| x == left) {
            stem = Some(left);
        } else {
            return false;
        }
        if !(left..width).all(bit) {
            return false;
        }
    }
    cap > 0 && cap <= height / 6 && stem.is_some()
}

#[cfg(test)]
mod tests {
    use super::{is_angle, matches};

    fn mask(rows: &[&str]) -> Vec<u8> {
        rows.iter()
            .map(|row| {
                row.bytes()
                    .fold(0, |byte, c| byte << 1 | u8::from(c == b'#'))
            })
            .collect()
    }

    #[test]
    fn an_angle_has_a_short_cap_and_one_straight_right_stem() {
        let mut rows = vec!["......##"; 24];
        rows[0] = "########";
        assert!(is_angle(&mask(&rows), 8, 24));
        assert!(!is_angle(&mask(&rows[1..]), 8, 23));
        assert!(!is_angle(&mask(&rows), 8, 23));
        for (row, ink) in [
            (5, ".....###"),
            (5, "........"),
            (5, "#.....##"),
            (23, "########"),
        ] {
            let mut bad = rows.clone();
            bad[row] = ink;
            assert!(!is_angle(&mask(&bad), 8, 24), "{row} {ink}");
        }
        let mut thick = rows.clone();
        thick[..5].fill("########");
        assert!(!is_angle(&mask(&thick), 8, 24));
        let left = vec!["##......"; 24];
        assert!(!is_angle(&mask(&left), 8, 24));
    }

    #[test]
    fn a_truncated_or_foreign_stencil_is_rejected() {
        let head = "0.3 0 0 -1 0.3 0 d1\nq\n0.3 0 0 -1 0 1 cm\nBI\n/IM true\n/W 12\n/H 48\n/BPC 1\n/D[1\n0]\n/F/CCF\n/DP<</K -1\n/Columns 12>>\nID ";
        assert!(!matches(head.as_bytes()));
        assert!(!matches(&[head.as_bytes(), b"\nEI Q\n"].concat()));
        assert!(!matches(head.replace("/W 12", "/W 9999").as_bytes()));
    }
}
