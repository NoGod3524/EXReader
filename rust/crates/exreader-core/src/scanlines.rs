// SPDX-License-Identifier: MIT

//! Scan conversion common to fixed pages and vector font paints.

use crate::error::{Error, Limits, Result};

/// One directed edge in device space.
#[derive(Clone, Copy)]
pub struct RawEdge {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

#[derive(Clone, Copy)]
struct ScanEdge {
    x0: f64,
    y0: f64,
    dx: f64,
    dy: f64,
    min_y: f64,
    max_y: f64,
    winding: i32,
}

/// Integrate horizontal spans at vertical sample centres. Edges include
/// their low endpoint and exclude their high endpoint. This treats shared
/// vertices consistently regardless of the clipping boundary.
/// The bounds are [left, top, width, height] in device pixels. The row
/// callback can charge work or cancel before processing active edges.
pub fn coverage(
    [left, top, w, h]: [u32; 4],
    raw_edges: &[RawEdge],
    even_odd: bool,
    lines: u32,
    mut row_work: impl FnMut(usize) -> Result<()>,
) -> Result<Vec<u8>> {
    if w == 0 || h == 0 {
        return Ok(Vec::new());
    }
    if w.max(h) > Limits::MAX_BITMAP_DIM
        || u64::from(w) * u64::from(h) > Limits::MAX_BITMAP_BYTES as u64
        || raw_edges.len() > Limits::MAX_ITEMS
        || !(1..=64).contains(&lines)
    {
        return Err(Error::limit("Path mask exceeds raster limits"));
    }
    let step = 1.0 / f64::from(lines);
    let (width, height) = (w as usize, h as usize);
    let mut out = vec![0u8; width * height];
    let x_origin = f64::from(left);
    let x_end = x_origin + f64::from(w);
    let y_origin = f64::from(top);
    let y_end = y_origin + f64::from(h);

    let mut edges = Vec::with_capacity(raw_edges.len());
    for e in raw_edges {
        if (e.y0 - e.y1) == 0.0 {
            continue;
        }
        let (min_y, max_y, winding) = if e.y0 < e.y1 {
            (e.y0, e.y1, 1)
        } else {
            (e.y1, e.y0, -1)
        };
        if max_y <= y_origin || min_y >= y_end {
            continue;
        }
        edges.push(ScanEdge {
            x0: e.x0,
            y0: e.y0,
            dx: e.x1 - e.x0,
            dy: e.y1 - e.y0,
            min_y,
            max_y,
            winding,
        });
    }
    if edges.is_empty() {
        return Ok(out);
    }
    edges.sort_unstable_by(|a, b| a.min_y.total_cmp(&b.min_y));

    let mut next = 0usize;
    let mut active: Vec<usize> = Vec::new();
    let mut crossings: Vec<(f64, i32)> = Vec::new();
    let mut row_cov = vec![0.0f32; width];

    // A vertical band with no starts or ends has identical crossings
    // throughout. Copy only whole rows, so neither fractional boundary
    // nor a new contour can inherit the previous row's coverage.
    let mut repeat_until = y_origin;
    for y in 0..height {
        let y_abs = y_origin + y as f64;
        let row_end = y_abs + 1.0;
        if row_end <= repeat_until {
            row_work(active.len())?;
            let start = y * width;
            out.copy_within(start - width..start, start);
            continue;
        }
        let drop_y = y_abs + 0.5 * step;
        active.retain(|&i| edges[i].max_y > drop_y);
        while next < edges.len() && edges[next].min_y < row_end {
            if edges[next].max_y > drop_y {
                active.push(next);
            }
            next += 1;
        }
        if active.is_empty() {
            continue;
        }
        row_work(active.len())?;
        let next_start = edges.get(next).map_or(y_end, |edge| edge.min_y);
        if row_end < next_start {
            repeat_until = next_start;
            for &i in &active {
                let edge = edges[i];
                if edge.dx != 0.0 || edge.min_y > y_abs {
                    repeat_until = row_end;
                    break;
                }
                repeat_until = repeat_until.min(edge.max_y);
            }
        }
        let mut touched = false;
        for sample in 0..lines {
            let scan = y_abs + (f64::from(sample) + 0.5) * step;
            crossings.clear();
            for &i in &active {
                let e = &edges[i];
                if scan >= e.min_y && scan < e.max_y {
                    let cx = if e.dx == 0.0 {
                        e.x0
                    } else {
                        e.x0 + (scan - e.y0) / e.dy * e.dx
                    };
                    crossings.push((cx, e.winding));
                }
            }
            if crossings.len() < 2 {
                continue;
            }
            crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut at = 0usize;
            let mut prev_x = 0.0f64;
            let mut winding = 0i32;
            while at < crossings.len() {
                let cur_x = crossings[at].0;
                let inside = winding != 0;
                if inside {
                    let l = prev_x.max(x_origin);
                    let r = cur_x.min(x_end);
                    if r > l {
                        if !touched {
                            row_cov.fill(0.0);
                            touched = true;
                        }
                        let lx = l - x_origin;
                        let rx = r - x_origin;
                        let first = lx.floor() as usize;
                        let last = rx.ceil() as usize - 1;
                        if first == last {
                            row_cov[first] += (r - l) as f32;
                        } else {
                            row_cov[first] += (x_origin + (first + 1) as f64 - l) as f32;
                            for c in &mut row_cov[first + 1..last] {
                                *c += 1.0;
                            }
                            row_cov[last] += (r - (x_origin + last as f64)) as f32;
                        }
                    }
                }
                let mut delta = 0i32;
                while at < crossings.len() && crossings[at].0.total_cmp(&cur_x).is_eq() {
                    delta += if even_odd { 1 } else { crossings[at].1 };
                    at += 1;
                }
                winding = if even_odd {
                    (winding + delta) & 1
                } else {
                    winding + delta
                };
                prev_x = cur_x;
            }
        }
        if touched {
            let row_out = &mut out[y * width..(y + 1) * width];
            for (dst, &cov) in row_out.iter_mut().zip(&row_cov) {
                if cov >= lines as f32 {
                    *dst = 255;
                } else if cov > 0.0 {
                    *dst = (f64::from(cov * 255.0) * step).round() as u8;
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vertical(x: f64, y0: f64, y1: f64) -> RawEdge {
        RawEdge {
            x0: x,
            x1: x,
            y0,
            y1,
        }
    }

    #[test]
    fn repeated_rows_stop_at_fractional_edges_and_retain_costs() {
        let edges = [
            vertical(4.25, 10.5, 20.5),
            vertical(9.75, 20.5, 10.5),
            vertical(6., 14.375, 17.625),
            vertical(8., 17.625, 14.375),
        ];
        for samples in [4, 64] {
            for even_odd in [true, false] {
                let mut visits = Vec::new();
                let whole = coverage([4, 10, 6, 12], &edges, even_odd, samples, |n| {
                    visits.push(n);
                    Ok(())
                })
                .unwrap();
                let mut individual = Vec::new();
                let mut costs = Vec::new();
                for row in 10..22 {
                    individual.extend(
                        coverage([4, row, 6, 1], &edges, even_odd, samples, |n| {
                            costs.push(n);
                            Ok(())
                        })
                        .unwrap(),
                    );
                }
                assert_eq!(whole, individual);
                assert_eq!(visits, costs);
                assert_eq!(&whole[12..18], &[191, 255, 255, 255, 255, 191]);
                assert_eq!(whole[6 * 6 + 2], if even_odd { 0 } else { 255 });
                assert_eq!(&whole[66..], &[0; 6]);
            }
        }
    }

    #[test]
    fn cancellation_is_observed_inside_a_repeated_band() {
        let edges = [vertical(0., 0., 64.), vertical(4., 64., 0.)];
        let mut rows = 0;
        let result = coverage([0, 0, 4, 64], &edges, false, 4, |_| {
            rows += 1;
            if rows == 3 {
                Err(Error::limit("row budget"))
            } else {
                Ok(())
            }
        });
        assert!(result.is_err());
        assert_eq!(rows, 3);
    }
}
