// SPDX-License-Identifier: MIT
//! Selection boundaries for overlapping horizontal advances.
use super::TextRegion;

// Only exact alignment qualifies. Even a small skew changes the selection axis.
fn aligned(a: f64, b: f64) -> bool {
    a.partial_cmp(&b) == Some(std::cmp::Ordering::Equal)
}

fn horizontal(r: &TextRegion) -> bool {
    let q = r.quad;
    r.flags == 0 && aligned(q[0], q[6]) && aligned(q[1], q[3]) && q[5] > q[1]
}

fn overlaps(a: &[f64; 8], b: &[f64; 8]) -> bool {
    a[0] < a[2] && b[0] < b[2] && a[0] < b[2] && b[0] < a[2]
}

fn same_row(a: &[f64; 8], b: &[f64; 8]) -> bool {
    ((a[1] - b[1]) + (a[5] - b[5])).abs() < (a[5] - a[1]).min(b[5] - b[1])
}

fn shorten(r: &mut TextRegion, x: f64) {
    let edge = x.max(r.quad[0]);
    r.quad[2] = edge;
    r.quad[4] = edge;
}

pub(super) fn trim(previous: &mut [TextRegion], text: &str, next: &str, region: &TextRegion) {
    let Some((last, earlier)) = previous.split_last_mut() else {
        return;
    };
    if !horizontal(last) || !horizontal(region) {
        return;
    }
    let digit = matches!(next.as_bytes(), [b'0'..=b'9']);
    let separator = &text[last.end..];
    if !(separator.is_empty() || digit && separator == " ") {
        return;
    }
    let before = &text[last.start..last.end];
    let a = last.quad;
    let b = region.quad;
    // A number can be positioned over several spaces. Bound the backwards
    // scan to the preceding uninterrupted space run, including empty cells.
    if digit && before == " " {
        let mut end = last.end;
        for space in std::iter::once(last).chain(earlier.iter_mut().rev()) {
            if space.end != end || space.flags != 0 || &text[space.start..end] != " " {
                break;
            }
            if horizontal(space) && overlaps(&space.quad, &b) && same_row(&space.quad, &b) {
                shorten(space, b[0]);
            }
            end = space.start;
        }
        return;
    }
    if next == " "
        && before == " "
        && let Some(first) = earlier.last()
    {
        // Interior blank lines with matching leading describe caret positions.
        let f = first.quad;
        let h = b[5] - b[1];
        let gap = a[1] - b[1];
        if horizontal(first)
            && first.end == last.start
            && &text[first.start..first.end] == " "
            && aligned(a[0], b[0])
            && aligned(f[0], b[0])
            && (h..=3. * h).contains(&gap)
            && [(f[1] - a[1]) - gap, f[5] - f[1] - h, a[5] - a[1] - h]
                .iter()
                .all(|v| v.abs() <= h * 0.01)
        {
            shorten(last, b[0]);
        }
        return;
    }
    if !overlaps(&a, &b) {
        return;
    }
    if digit {
        if !same_row(&a, &b) {
            return;
        }
    } else if !aligned(a[1], b[1])
        || !aligned(a[5], b[5])
        || next.len() != 3
        || !matches!(
            next.chars().next(),
            Some(
                '\u{3041}'..='\u{30ff}'
                | '\u{3400}'..='\u{4dbf}'
                | '\u{4e00}'..='\u{9fff}'
                | '\u{ac00}'..='\u{d7a3}',
            )
        )
    {
        return;
    }
    let width = a[2] - a[0];
    let step = b[0] - a[0];
    let closing = matches!(
        before,
        "、" | "。"
            | "〉"
            | "》"
            | "」"
            | "』"
            | "】"
            | "）"
            | "，"
            | "．"
            | "］"
            | "｝"
            | "’"
            | "”"
    ) || digit && matches!(before, "：" | "；");
    if (before.len() == 1 && before.trim().is_empty())
        || (closing && step >= width * 0.25 && (digit || step <= width * 0.75))
    {
        shorten(last, b[0]);
    }
}
