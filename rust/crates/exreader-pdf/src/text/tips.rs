// SPDX-License-Identifier: MIT
//! Xy-pic draws an arrow tip as two rotated half strokes at one origin.
//! Combine a verified pair into the arrow that it depicts.
use super::{Affine, Point, TextRegion};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    First,
    Second,
}
impl Side {
    pub(super) fn named(family: &str) -> Option<Self> {
        match family {
            "XYATIP-Medium" => Some(Self::First),
            "XYBTIP-Medium" => Some(Self::Second),
            _ => None,
        }
    }
}

/// A half stroke and its direction toward the tip, in design units.
#[derive(Clone, Copy)]
pub(super) struct Stroke {
    pub(super) side: Side,
    direction: [f64; 2],
}
impl Stroke {
    /// The contour must start near the origin and extend by a fixed length.
    pub(super) fn measure(side: Side, points: &[(i32, i32, u8)]) -> Option<Self> {
        if !(12..=40).contains(&points.len()) {
            return None;
        }
        let mut far = 0.;
        let mut nearest = f64::INFINITY;
        let mut direction = [0.; 2];
        for &(x, y, _) in points {
            let (x, y) = (f64::from(x), f64::from(y));
            let distance = x.hypot(y);
            if distance > far {
                far = distance;
                direction = [-x, -y];
            }
            nearest = distance.min(nearest);
        }
        ((530.0..=560.).contains(&far) && nearest <= 30.).then_some(Self { side, direction })
    }

    /// Direction on the page in whole degrees, counterclockwise from right.
    pub(super) fn angle(&self, transform: Affine) -> Option<i32> {
        let linear = transform.with_translation((0., 0.).into());
        let tip = linear * Point::from((self.direction[0], self.direction[1]));
        if !tip.x.is_finite() || !tip.y.is_finite() || (tip.x == 0. && tip.y == 0.) {
            return None;
        }
        Some((360. + tip.y.atan2(tip.x).to_degrees()).round() as i32 % 360)
    }
}

#[derive(Default)]
pub(super) struct Overlay {
    first: Option<(usize, i32)>,
}
impl Overlay {
    /// Marked content must not be combined across its boundary.
    pub(super) fn reset(&mut self) {
        self.first = None;
    }

    /// Inspect the region appended last. An unpaired half stays unresolved.
    pub(super) fn push(
        &mut self,
        side: Side,
        angle: i32,
        text: &mut String,
        regions: &mut Vec<TextRegion>,
    ) {
        const ARROWS: [char; 8] = ['→', '↗', '↑', '↖', '←', '↙', '↓', '↘'];
        let Some(index) = regions.len().checked_sub(1) else {
            return;
        };
        let first = self.first.take();
        if side == Side::First {
            self.first = Some((index, angle));
            return;
        }
        let Some((start, base)) = first.filter(|(start, _)| start + 1 == index) else {
            return;
        };
        let (left, right) = (regions[start], regions[index]);
        let opening = (angle - base).rem_euclid(360);
        if right.start != left.end
            || right.flags != left.flags
            || (right.quad[0] - left.quad[0]).abs() >= 0.1
            || (right.quad[1] - left.quad[1]).abs() >= 0.1
            || !(30..=80).contains(&opening)
        {
            return;
        }
        // The arrow points along the bisector of both strokes.
        let sector = (base * 2 + opening + 45) / 90;
        text.truncate(left.start);
        text.push(ARROWS[sector as usize % 8]);
        regions.truncate(index);
        regions[start].end = text.len();
    }
}

#[cfg(test)]
mod tests {
    use super::{Affine, Overlay, Side, Stroke, TextRegion};

    fn pair(angles: [i32; 2], shift: f64, change: impl Fn(&mut Overlay, &mut String)) -> String {
        let mut overlay = Overlay::default();
        let mut text = String::new();
        let mut regions = Vec::new();
        for (i, side) in [Side::First, Side::Second].into_iter().enumerate() {
            if i == 1 {
                change(&mut overlay, &mut text);
            }
            let start = text.len();
            text.push('\u{fffd}');
            let x = shift * i as f64;
            regions.push(TextRegion {
                start,
                end: text.len(),
                flags: 0,
                quad: [x, 0., x, 0., x, 1., x, 1.],
            });
            overlay.push(side, angles[i], &mut text, &mut regions);
        }
        assert_eq!(regions.last().unwrap().end, text.len());
        text
    }

    #[test]
    fn a_tip_points_along_the_bisector_of_two_coincident_strokes() {
        let arrows = ["→", "↗", "↑", "↖", "←", "↙", "↓", "↘"];
        for (center, arrow) in (0..).step_by(45).zip(arrows) {
            let angles = [center - 27, center + 27].map(|v: i32| v.rem_euclid(360));
            assert_eq!(pair(angles, 0., |_, _| {}), arrow, "{center}");
        }
        for (angles, shift) in [
            ([0, 29], 0.),
            ([0, 81], 0.),
            ([54, 0], 0.),
            ([333, 27], 0.1),
        ] {
            assert_eq!(pair(angles, shift, |_, _| {}), "\u{fffd}\u{fffd}");
        }
        assert_eq!(pair([333, 27], 0., |o, _| o.reset()), "\u{fffd}\u{fffd}");
        assert_eq!(
            pair([333, 27], 0., |_, text| text.push(' ')),
            "\u{fffd} \u{fffd}"
        );
    }

    #[test]
    fn a_stroke_requires_its_length_and_origin() {
        let mut points = vec![(0, 0, 1); 11];
        points.push((-540, 0, 1));
        let stroke = Stroke::measure(Side::First, &points).unwrap();
        assert_eq!(stroke.angle(Affine::IDENTITY), Some(0));
        let turned = Affine::rotate(std::f64::consts::FRAC_PI_2);
        assert_eq!(stroke.angle(turned), Some(90));
        assert_eq!(stroke.angle(Affine::scale(0.)), None);
        points[11].0 = -561;
        assert!(Stroke::measure(Side::First, &points).is_none());
        points[11].0 = -540;
        assert!(Stroke::measure(Side::First, &points[1..]).is_none());
        for point in &mut points[..11] {
            point.0 = -31;
        }
        assert!(Stroke::measure(Side::First, &points).is_none());
    }
}
