// SPDX-License-Identifier: MIT
//! Collapse a contiguous, independently verified mathematical underbrace.
use super::TextRegion;

#[derive(Clone, Copy)]
pub(super) enum Piece {
    Left,
    Extender,
    Cusp,
    Right,
}
impl Piece {
    pub(super) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "dcurlyleft" => Self::Left,
            "udcurlymod" => Self::Extender,
            "dcurlymid" => Self::Cusp,
            "dcurlyright" => Self::Right,
            _ => return None,
        })
    }
}

#[derive(Default)]
pub(super) struct Assembly {
    first: Option<usize>,
    middle: bool,
}

impl Assembly {
    pub(super) fn reset(&mut self) {
        self.first = None;
    }
    pub(super) fn push(&mut self, piece: Piece, text: &mut String, regions: &mut Vec<TextRegion>) {
        let Some(index) = regions.len().checked_sub(1) else {
            return;
        };
        let first = self.first.take();
        if matches!(piece, Piece::Left) {
            self.first = Some(index);
            self.middle = false;
            return;
        }
        let Some(start) = first else {
            return;
        };
        if index <= start
            || index - start >= 512
            || regions[index].start != regions[index - 1].end
            || regions[index].flags != regions[start].flags
        {
            return;
        }
        match piece {
            Piece::Extender => self.first = Some(start),
            Piece::Cusp if !self.middle => {
                self.first = Some(start);
                self.middle = true;
            }
            Piece::Right if self.middle => {
                let right = regions[index];
                let left = &mut regions[start];
                left.quad[2..6].copy_from_slice(&right.quad[2..6]);
                text.truncate(left.end);
                regions.truncate(start + 1);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Assembly, Piece, TextRegion};
    fn assemble(
        items: &[Piece],
        boundary: Option<usize>,
        space: Option<usize>,
    ) -> (String, Vec<TextRegion>) {
        let mut a = Assembly::default();
        let mut text = String::new();
        let mut regions = Vec::new();
        for (i, part) in items.iter().enumerate() {
            if Some(i) == boundary {
                a.reset();
            }
            if Some(i) == space {
                text.push(' ');
            }
            let start = text.len();
            text.push(if matches!(part, Piece::Extender) {
                '\u{23af}'
            } else {
                '\u{23df}'
            });
            let x = i as f64;
            regions.push(TextRegion {
                start,
                end: text.len(),
                flags: 0,
                quad: [x, 0., x + 1., 0., x + 1., 1., x, 1.],
            });
            a.push(*part, &mut text, &mut regions);
        }
        (text, regions)
    }
    #[test]
    fn complete_underbrace_joins_only_within_one_mark_and_one_run() {
        use Piece::{Cusp, Extender, Left, Right};
        let full = [Left, Extender, Cusp, Extender, Right];
        let (text, regions) = assemble(&full, None, None);
        assert_eq!(text, "\u{23df}");
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].quad, [0., 0., 5., 0., 5., 1., 0., 1.]);
        assert_eq!(assemble(&full, Some(2), None).1.len(), 5);
        assert_eq!(assemble(&full, None, Some(1)).1.len(), 5);
        assert_eq!(assemble(&[Left, Cusp, Cusp, Right], None, None).1.len(), 4);
        let mut long = vec![Extender; 513];
        long[0] = Left;
        long[1] = Cusp;
        long[512] = Right;
        assert_eq!(assemble(&long, None, None).1.len(), 513);
    }
}
