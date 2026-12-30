// SPDX-License-Identifier: MIT
//! Use the shared device-space pen for straight SVG strokes.

use super::{limit, malformed};
use crate::graphics::{DrawStyle, LineCap, LineJoin, PathSegment, PathVerb};
use exreader_core::error::{Limits, Result};
use exreader_core::stroke::{Cap, Join, Stroke};

const MAX_SEGMENTS: usize = 65_536;

/// Return an outline in device space for a polyline or polygon. Curves
/// keep the canvas's normal stroke handling.
pub(super) fn outline(
    segments: &[PathSegment],
    matrix: [f64; 6],
    style: &DrawStyle,
) -> Result<Option<Vec<PathSegment>>> {
    if segments.len() > MAX_SEGMENTS {
        return Err(limit());
    }
    let line = style.line;
    if !matrix.into_iter().all(|v| v.abs() <= Limits::MAX_COORD)
        || !(0. ..=Limits::MAX_COORD).contains(&line.width)
        || !(1. ..=Limits::MAX_COORD).contains(&line.miter_limit)
    {
        return Err(malformed());
    }
    let closed = segments.last().is_some_and(|s| s.verb == PathVerb::Close);
    let points = &segments[..segments.len() - usize::from(closed)];
    let Some((start, rest)) = points.split_first() else {
        return Ok(Some(Vec::new()));
    };
    if start.verb != PathVerb::Move
        || rest.iter().any(|s| s.verb != PathVerb::Line)
        || line.width == 0.
        || !style.dashes.is_empty()
        || style.stroke_matrix.is_some()
    {
        return Ok(None);
    }
    let [xx, yx, xy, yy, _, _] = matrix;
    if xx * yy - yx * xy == 0. {
        return Err(malformed());
    }
    let cap = match line.cap {
        LineCap::Butt => Cap::Butt,
        LineCap::Round => Cap::Round,
        LineCap::Square => Cap::Square,
    };
    let join = match line.join {
        LineJoin::Miter => Join::Miter,
        LineJoin::Round => Join::Round,
        LineJoin::Bevel => Join::Bevel,
    };
    let points: Vec<_> = points
        .iter()
        .map(|s| [s.points[0].x, s.points[0].y])
        .collect();
    if !points
        .iter()
        .flatten()
        .all(|v| v.abs() <= Limits::MAX_COORD)
    {
        return Err(malformed());
    }
    let mut path = Vec::new();
    Stroke::new(matrix, line.width, line.miter_limit)?
        .with_style(cap, join)
        .with_vertex_limit(MAX_SEGMENTS)
        .subpath(&points, closed, |polygon| {
            path.push(PathSegment::move_to(polygon[0][0], polygon[0][1]));
            path.extend(
                polygon[1..]
                    .iter()
                    .map(|&[x, y]| PathSegment::line_to(x, y)),
            );
            path.push(PathSegment::close());
        })?;
    if path.len() > MAX_SEGMENTS {
        return Err(limit());
    }
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::{DRAW_STROKE, PathStroke};

    fn style(width: f64, cap: LineCap) -> DrawStyle {
        DrawStyle {
            flags: DRAW_STROKE,
            line: PathStroke {
                width,
                cap,
                join: LineJoin::Round,
                ..PathStroke::default()
            },
            ..DrawStyle::default()
        }
    }

    #[test]
    fn svg_stroke_tessellation_follows_device_scale() {
        let zigzag = [
            PathSegment::move_to(100., 900.),
            PathSegment::line_to(300., 300.),
            PathSegment::line_to(500., 900.),
            PathSegment::line_to(700., 300.),
            PathSegment::line_to(900., 900.),
        ];
        let line = [
            PathSegment::move_to(100., 500.),
            PathSegment::line_to(900., 500.),
        ];
        for (scale, join_len, cap_len) in [(0.014, 6, 8), (0.024, 7, 9)] {
            let matrix = [scale, 0., 0., scale, 0., 0.];
            let path = outline(&zigzag, matrix, &style(100., LineCap::Butt))
                .unwrap()
                .unwrap();
            assert_eq!(path.len(), 4 * 5 + 3 * join_len);
            let path = outline(&line, matrix, &style(120., LineCap::Round))
                .unwrap()
                .unwrap();
            assert_eq!(path.len(), 5 + 2 * cap_len);
            assert_eq!(path[0], PathSegment::move_to(scale * 100., scale * 440.));
            assert_eq!(path[5], PathSegment::move_to(scale * 100., scale * 500.));
            assert_eq!(
                path[5 + cap_len],
                PathSegment::move_to(scale * 900., scale * 500.)
            );
        }
    }

    #[test]
    fn repeated_points_and_limits() {
        let dot = [PathSegment::move_to(0., 0.), PathSegment::line_to(0., 0.)];
        let identity = [1., 0., 0., 1., 0., 0.];
        let round = style(1., LineCap::Round);
        let circle = outline(&dot, identity, &round).unwrap().unwrap();
        assert_eq!(circle.first(), Some(&PathSegment::move_to(0.5, 0.)));
        assert_eq!(circle.last(), Some(&PathSegment::close()));
        assert_eq!(
            outline(&dot, identity, &style(1., LineCap::Butt)).unwrap(),
            Some(Vec::new())
        );
        assert!(outline(&dot, [f64::NAN; 6], &round).is_err());
        let huge = [1000., 0., 0., 1000., 0., 0.];
        assert!(outline(&dot, huge, &style(200_000., LineCap::Round)).is_err());
    }
}
