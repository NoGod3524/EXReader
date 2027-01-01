// SPDX-License-Identifier: MIT
//! FreeType 2.15.0 false-serif overlap check for Latin autohinting.
//!
//! In FreeType's `af_latin_hint_edges` (`aflatin.c`), a serif edge whose
//! unhinted distance from its primary edge is `< 64 + 32` (1.5 px) is rejected
//! as a false serif (`delta = 1000; continue;`) whenever any intervening edge
//! between them overlaps their endpoint span. The skipped edge retains its
//! scaled position and cannot anchor or bound subsequent edges. `skrifa` 0.50
//! omits this check.
//!
//! This module applies the check only for mapped `ScriptGroup::Default`
//! autohinted outlines that pass a fast geometric pre-filter, verifying that
//! the `HintPlan` topology matches the drawn outline before rewriting the
//! affected axis.

use super::coverage::Outline;
use skrifa::{
    FontRef, GlyphId, HintEngine, MetadataProvider, ScalerFont,
    outline::{
        Target,
        autohint::{
            Axis, Dimension, Edge, EdgeAction, HintAction, HintPlan, PointAction, Scale,
            ScaleFlags, ScriptGroup, Segment, UnscaledStyleMetrics,
        },
    },
    raw::{
        TableProvider,
        tables::glyf::outline::{
            Outline as RawOutline, OutlineTables, PathContourStart, Unscaled, outline_to_path,
        },
        types::{F26Dot6, Fixed, Point},
    },
};

/// Re-hints `pen` when `skrifa`'s Latin autohinter snapped or interpolated an
/// edge that FreeType 2.15.0 skips via its `delta < 96` false-serif overlap
/// test. Returns `true` when `pen` was updated.
pub(super) fn fix_false_serif(
    font_set: &crate::text::FontSet,
    index: usize,
    base: &ScalerFont,
    glyph: GlyphId,
    pen: &mut Outline,
) -> bool {
    if base.hint_engine() != Some(HintEngine::Auto) || !base.is_hinted() || !pen.has_close_runs() {
        return false;
    }
    let Some(style) = font_set.auto_glyph_style(index, glyph) else {
        return false;
    };
    let Some(style_class) = style.style_class() else {
        return false;
    };
    if style_class.script.group != ScriptGroup::Default {
        return false;
    }
    let Ok(input) = font_set.face_input(index) else {
        return false;
    };
    let Ok(font_ref) = FontRef::from_index(&input.data, input.collection_index()) else {
        return false;
    };
    if font_ref.glyf().is_err() || font_ref.loca(None).is_err() {
        return false;
    }
    let Some(ppem) = base.ppem() else {
        return false;
    };
    let coords = base.font().normalized_coords();
    let Ok(plan) = HintPlan::new(&font_ref, coords, ppem, Target::default(), glyph, style) else {
        return false;
    };
    let Ok(tables) = OutlineTables::new(&font_ref) else {
        return false;
    };
    let upem = i32::from(tables.units_per_em.max(1));
    let mut raw = RawOutline::<Unscaled>::new();
    if raw.load(&tables.at(coords, &[]), glyph).is_err() {
        return false;
    }
    let unscaled = raw.points();
    let contours = raw.contours();
    let flags = raw.flags();
    if unscaled.is_empty() || contours.is_empty() {
        return false;
    }

    let font_style = font_ref.attributes().style;
    let base_scale = Scale::new(
        ppem,
        upem,
        font_style,
        Target::default(),
        ScriptGroup::Default,
    );
    // FreeType reads the scratch coordinate `v` left by the preceding pass.
    // Detection runs on both axes before fitting starts, so the last detection
    // leaves fx (vertical) or fy (horizontal). Horizontal IUP then writes ox
    // before vertical fitting. See af_latin_hints_apply and afhints.c.
    let h_fixed = plan.horizontal_axis().and_then(|axis| {
        adjusted_edge_positions(axis, plan.actions(), |pt| {
            let p = unscaled.get(usize::from(pt))?;
            Some(if plan.vertical_axis().is_some() {
                p.x
            } else {
                p.y
            })
        })
    });
    let v_fixed = plan.vertical_axis().and_then(|axis| {
        adjusted_edge_positions(axis, plan.actions(), |pt| {
            let p = unscaled.get(usize::from(pt))?;
            Some(if plan.horizontal_axis().is_some() {
                fixed_mul(p.x, base_scale.x_scale) + base_scale.x_delta
            } else {
                p.x
            })
        })
    });
    if h_fixed.is_none() && v_fixed.is_none() {
        return false;
    }

    let unscaled_metrics = UnscaledStyleMetrics::new(&font_ref, coords, style_class);
    let scaled_metrics = unscaled_metrics.scale(base_scale);
    let scale = scaled_metrics.scale;

    // Verify that `HintPlan` reproduces `pen` before applying the false-serif
    // adjustment, guarding against any Aot vs Jit corner-flatness difference.
    let Some(orig_points) = reconstruct_points(unscaled, contours, &plan, &scale, None, None)
    else {
        return false;
    };
    let mut check_pen = Outline::default();
    if !outline_to_path(
        &orig_points,
        flags,
        contours,
        PathContourStart::ScanBackward,
        &mut check_pen,
    ) || !pen.same_geometry(&check_pen)
    {
        return false;
    }

    let Some(fixed_points) = reconstruct_points(
        unscaled,
        contours,
        &plan,
        &scale,
        h_fixed.as_deref(),
        v_fixed.as_deref(),
    ) else {
        return false;
    };
    let mut next_pen = Outline::default();
    if !outline_to_path(
        &fixed_points,
        flags,
        contours,
        PathContourStart::ScanBackward,
        &mut next_pen,
    ) {
        return false;
    }
    pen.use_path(next_pen);
    true
}

/// State at the start of the last pass in `af_latin_hint_edges`. The flags
/// exposed by HintPlan are from the *end* of that pass.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EdgeFit {
    Aligned,
    Skip,
    Serif(usize),
    Interpolate,
}

fn adjusted_edge_positions(
    axis: &Axis,
    actions: &[HintAction],
    v_of: impl Fn(u16) -> Option<i32>,
) -> Option<Vec<i32>> {
    let edges = axis.edges();
    if edges.len() < 3 || !edges.iter().any(|e| e.serif_index().is_some()) {
        return None;
    }
    let mut fit = vec![EdgeFit::Aligned; edges.len()];
    let mut anchor = None;
    for action in actions {
        let HintAction::Edge(hint) = action else {
            continue;
        };
        if hint.dimension != axis.dimension() {
            continue;
        }
        let i = usize::from(hint.edge_index);
        match hint.action {
            // A blue can be set via a linked edge. In that case the edge
            // which triggered the action is the anchor, not the blue itself.
            EdgeAction::BlueAnchor => anchor = Some(usize::from(hint.edge2_index?)),
            EdgeAction::Anchor => anchor = Some(i),
            EdgeAction::Serif
            | EdgeAction::SerifAnchor
            | EdgeAction::SerifLink1
            | EdgeAction::SerifLink2 => {
                let edge = edges.get(i)?;
                let mut step = EdgeFit::Interpolate;
                if let Some(primary) = edge.serif_index().map(usize::from) {
                    let base = edges.get(primary)?;
                    if overlaps_intervening_edge(
                        (i, edge.scaled_position()),
                        (primary, base.scaled_position()),
                        |idx| edge_v_bounds(edges[idx], axis.segments(), &v_of),
                    )? {
                        step = EdgeFit::Skip;
                    } else if hint.action == EdgeAction::Serif {
                        step = EdgeFit::Serif(primary);
                    }
                }
                fit[i] = step;
            }
            _ => {}
        }
    }
    if !fit.contains(&EdgeFit::Skip) {
        return None;
    }

    let scaled: Vec<_> = edges.iter().map(Edge::scaled_position).collect();
    let mut positions: Vec<_> = edges.iter().map(Edge::position).collect();
    replay_remaining_edges(&scaled, &mut positions, &fit, anchor)?;
    edges
        .iter()
        .zip(&positions)
        .any(|(edge, &pos)| edge.position() != pos)
        .then_some(positions)
}

/// A skipped edge is never marked done. Even if its coordinate did not
/// change, later edges may now have a different anchor or interpolation span.
fn replay_remaining_edges(
    scaled: &[i32],
    positions: &mut [i32],
    fit: &[EdgeFit],
    mut anchor: Option<usize>,
) -> Option<()> {
    // Reset every pending edge before a serif can reference a later one.
    for (i, &step) in fit.iter().enumerate() {
        if step != EdgeFit::Aligned {
            positions[i] = scaled[i];
        }
    }
    let mut aligned = fit
        .iter()
        .enumerate()
        .filter_map(|(i, &step)| (step == EdgeFit::Aligned).then_some(i));
    let mut after = aligned.next();
    let mut before: Option<usize> = None;
    for (i, &step) in fit.iter().enumerate() {
        let pos = scaled[i];
        match step {
            EdgeFit::Aligned => after = aligned.next(),
            EdgeFit::Skip => continue,
            EdgeFit::Serif(base) => {
                let delta = pos.checked_sub(*scaled.get(base)?)?;
                positions[i] = positions[base].checked_add(delta)?;
            }
            EdgeFit::Interpolate => {
                positions[i] = if let Some(origin) = anchor {
                    if let (Some(b), Some(a)) = (before, after) {
                        let span = scaled[a].checked_sub(scaled[b])?;
                        if span == 0 {
                            positions[b]
                        } else {
                            positions[b].checked_add(fixed_mul_div(
                                pos.checked_sub(scaled[b])?,
                                positions[a].checked_sub(positions[b])?,
                                span,
                            ))?
                        }
                    } else {
                        // Outside the fitted span, round the offset relative
                        // to the original anchor to half-pixel steps.
                        let delta = pos.checked_sub(*scaled.get(origin)?)?;
                        positions[origin].checked_add(delta.checked_add(16)? & !31)?
                    }
                } else {
                    anchor = Some(i);
                    pix_round(pos)
                };
            }
        }
        before = Some(i);
    }
    Some(())
}

/// FreeType tests the closed span of the two outer edges. The scan goes
/// forward in edge order from the lower scaled coordinate to the higher.
fn overlaps_intervening_edge(
    edge: (usize, i32),
    primary: (usize, i32),
    bounds: impl Fn(usize) -> Option<(i32, i32)>,
) -> Option<bool> {
    if edge.1.abs_diff(primary.1) >= 64 + 32 {
        return Some(false);
    }
    let (bottom, top) = if primary.1 < edge.1 {
        (primary.0, edge.0)
    } else {
        (edge.0, primary.0)
    };
    if top <= bottom + 1 {
        return Some(false);
    }
    let (lo1, hi1) = bounds(bottom)?;
    let (lo2, hi2) = bounds(top)?;
    let (lo, hi) = (lo1.min(lo2), hi1.max(hi2));
    for i in bottom + 1..top {
        let (min, max) = bounds(i)?;
        if min <= hi && max >= lo {
            return Some(true);
        }
    }
    Some(false)
}

fn edge_v_bounds(
    edge: Edge,
    segments: &[Segment],
    v_of: &impl Fn(u16) -> Option<i32>,
) -> Option<(i32, i32)> {
    let (first_ix, last_ix) = edge.segment_indices();
    let first_seg = segments.get(usize::from(first_ix))?;
    let last_seg = segments.get(usize::from(last_ix))?;
    let (f0, f1) = first_seg.point_indices();
    let (l0, l1) = last_seg.point_indices();
    let vals = [v_of(f0)?, v_of(f1)?, v_of(l0)?, v_of(l1)?];
    let min = vals[0].min(vals[1]).min(vals[2]).min(vals[3]);
    let max = vals[0].max(vals[1]).max(vals[2]).max(vals[3]);
    Some((min, max))
}

fn reconstruct_points(
    unscaled: &[Point<i32>],
    contours: &[u16],
    plan: &HintPlan,
    scale: &Scale,
    h_override: Option<&[i32]>,
    v_override: Option<&[i32]>,
) -> Option<Vec<Point<F26Dot6>>> {
    let n = unscaled.len();
    let mut xs = vec![0i32; n];
    let mut ys = vec![0i32; n];
    let mut oxs = vec![0i32; n];
    let mut oys = vec![0i32; n];
    for (i, p) in unscaled.iter().enumerate() {
        let ox = fixed_mul(p.x, scale.x_scale) + scale.x_delta;
        let oy = fixed_mul(p.y, scale.y_scale) + scale.y_delta;
        oxs[i] = ox;
        xs[i] = ox;
        oys[i] = oy;
        ys[i] = oy;
    }

    if let Some(axis) = plan.horizontal_axis() {
        let default_pos: Vec<i32> = axis.edges().iter().map(Edge::position).collect();
        let positions = h_override.unwrap_or(&default_pos);
        align_axis(
            axis,
            positions,
            plan.actions(),
            unscaled,
            contours,
            &oxs,
            &mut xs,
        )?;
        // Apply FreeType horizontal edge-metric origin shift (`afloader.c:422`).
        let edges = axis.edges();
        if edges.len() > 1 && !scale.flags.contains(ScaleFlags::NO_ADVANCE) {
            let left = edges.first()?;
            let left_pos = positions[0];
            let old_lsb = left.scaled_position();
            let mut pp1x_uh = left_pos - old_lsb;
            if old_lsb < 24 {
                pp1x_uh -= 8;
            }
            let mut pp1x = pix_round(pp1x_uh);
            if pp1x >= left_pos && old_lsb > 0 {
                pp1x -= 64;
            }
            if pp1x != 0 {
                for x in &mut xs {
                    *x -= pp1x;
                }
            }
        }
    }

    if let Some(axis) = plan.vertical_axis() {
        let default_pos: Vec<i32> = axis.edges().iter().map(Edge::position).collect();
        let positions = v_override.unwrap_or(&default_pos);
        align_axis(
            axis,
            positions,
            plan.actions(),
            unscaled,
            contours,
            &oys,
            &mut ys,
        )?;
    }

    Some(
        xs.into_iter()
            .zip(ys)
            .map(|(x, y)| Point::new(F26Dot6::from_bits(x), F26Dot6::from_bits(y)))
            .collect(),
    )
}

fn align_axis(
    axis: &Axis,
    positions: &[i32],
    actions: &[HintAction],
    unscaled: &[Point<i32>],
    contours: &[u16],
    orig: &[i32],
    cur: &mut [i32],
) -> Option<()> {
    let dim = axis.dimension();
    let edges = axis.edges();
    let segments = axis.segments();
    let n = cur.len();
    let mut touched = vec![false; n];

    // Map each point to its next point in contour order.
    let mut next_pt: Vec<_> = (1..=n).collect();
    let mut start = 0usize;
    for &end in contours {
        let end = usize::from(end);
        if end < start || end >= n {
            return None;
        }
        next_pt[end] = start;
        start = end + 1;
    }
    if start != n {
        return None;
    }

    // Pass 1: align edge points (for ScriptGroup::Default, always snaps).
    for seg in segments {
        let Some(edge_ix) = seg.edge_index() else {
            continue;
        };
        let pos = *positions.get(usize::from(edge_ix))?;
        let (first_ix, last_ix) = seg.point_indices();
        let mut pt = usize::from(first_ix);
        let last = usize::from(last_ix);
        let mut steps = 0usize;
        loop {
            if pt >= n || steps > n {
                return None;
            }
            cur[pt] = pos;
            touched[pt] = true;
            if pt == last {
                break;
            }
            pt = next_pt[pt];
            steps += 1;
        }
    }

    // Pass 2: align strong points using recorded `HintPlan` point actions.
    let mut edge_scales = vec![0i32; edges.len()];
    for action in actions {
        let HintAction::Point(ph) = action else {
            continue;
        };
        if ph.dimension != dim {
            continue;
        }
        let pt = usize::from(ph.point_index);
        if pt >= n || touched[pt] {
            continue;
        }
        let u = if dim == Dimension::Vertical {
            unscaled[pt].y
        } else {
            unscaled[pt].x
        };
        let ou = orig[pt];
        let new_val = match ph.action {
            PointAction::IpBefore => {
                let e = edges.first()?;
                positions[0] - (e.scaled_position() - ou)
            }
            PointAction::IpAfter => {
                let last = edges.len().checked_sub(1)?;
                let e = &edges[last];
                positions[last] + (ou - e.scaled_position())
            }
            PointAction::IpOn => {
                let e_ix = usize::from(ph.edge_index?);
                *positions.get(e_ix)?
            }
            PointAction::IpBetween => {
                let b_ix = usize::from(ph.edge_index?);
                let a_ix = usize::from(ph.edge2_index?);
                let eb = edges.get(b_ix)?;
                let ea = edges.get(a_ix)?;
                let bp = *positions.get(b_ix)?;
                let ap = *positions.get(a_ix)?;
                let bf = i32::from(eb.original_position());
                let af = i32::from(ea.original_position());
                if edge_scales[b_ix] == 0 {
                    edge_scales[b_ix] = fixed_div(ap - bp, af - bf);
                }
                bp + fixed_mul(u - bf, edge_scales[b_ix])
            }
        };
        cur[pt] = new_val;
        touched[pt] = true;
    }

    // Pass 3: align weak points (IUP per contour).
    let mut c_start = 0usize;
    for &c_end in contours {
        let c_end = usize::from(c_end);
        let len = c_end - c_start + 1;
        let Some(first_rel) = (0..len).position(|i| touched[c_start + i]) else {
            c_start = c_end + 1;
            continue;
        };
        let last_rel = len - 1;
        let mut idx = first_rel;
        let mut last_touched;
        'outer: loop {
            while idx < last_rel && touched[c_start + idx + 1] {
                idx += 1;
            }
            last_touched = idx;
            idx += 1;
            loop {
                if idx > last_rel {
                    break 'outer;
                }
                if touched[c_start + idx] {
                    break;
                }
                idx += 1;
            }
            iup_interp(
                &orig[c_start..=c_end],
                &mut cur[c_start..=c_end],
                last_touched + 1,
                idx - 1,
                last_touched,
                idx,
            );
        }
        if last_touched == first_rel {
            iup_shift(&orig[c_start..=c_end], &mut cur[c_start..=c_end], first_rel);
        } else {
            if last_touched < last_rel {
                iup_interp(
                    &orig[c_start..=c_end],
                    &mut cur[c_start..=c_end],
                    last_touched + 1,
                    last_rel,
                    last_touched,
                    first_rel,
                );
            }
            if first_rel > 0 {
                iup_interp(
                    &orig[c_start..=c_end],
                    &mut cur[c_start..=c_end],
                    0,
                    first_rel - 1,
                    last_touched,
                    first_rel,
                );
            }
        }
        c_start = c_end + 1;
    }
    Some(())
}

fn iup_shift(orig: &[i32], cur: &mut [i32], ref_ix: usize) {
    let delta = cur[ref_ix] - orig[ref_ix];
    if delta == 0 {
        return;
    }
    for i in 0..cur.len() {
        if i != ref_ix {
            cur[i] = orig[i] + delta;
        }
    }
}

fn iup_interp(orig: &[i32], cur: &mut [i32], p1: usize, p2: usize, ref1: usize, ref2: usize) {
    if p1 > p2 {
        return;
    }
    let (mut u1, mut v1) = (cur[ref1], orig[ref1]);
    let (mut u2, mut v2) = (cur[ref2], orig[ref2]);
    if v1 > v2 {
        std::mem::swap(&mut u1, &mut u2);
        std::mem::swap(&mut v1, &mut v2);
    }
    let d1 = u1 - v1;
    let d2 = u2 - v2;
    if u1 == u2 || v1 == v2 {
        for i in p1..=p2 {
            let v = orig[i];
            cur[i] = if v <= v1 {
                v + d1
            } else if v >= v2 {
                v + d2
            } else {
                u1
            };
        }
    } else {
        let scale = fixed_div(u2 - u1, v2 - v1);
        for i in p1..=p2 {
            let v = orig[i];
            cur[i] = if v <= v1 {
                v + d1
            } else if v >= v2 {
                v + d2
            } else {
                u1 + fixed_mul(v - v1, scale)
            };
        }
    }
}

fn fixed_mul(a: i32, b: i32) -> i32 {
    (Fixed::from_bits(a) * Fixed::from_bits(b)).to_bits()
}

fn fixed_div(a: i32, b: i32) -> i32 {
    (Fixed::from_bits(a) / Fixed::from_bits(b)).to_bits()
}

fn fixed_mul_div(a: i32, b: i32, c: i32) -> i32 {
    Fixed::from_bits(a)
        .mul_div(Fixed::from_bits(b), Fixed::from_bits(c))
        .to_bits()
}

fn pix_round(x: i32) -> i32 {
    (x.wrapping_add(32)) & !63
}

#[cfg(test)]
mod tests {
    use super::{
        EdgeFit::{Aligned, Interpolate, Serif, Skip},
        overlaps_intervening_edge, replay_remaining_edges,
    };

    #[test]
    fn overlap_includes_touching_endpoints_but_excludes_one_and_a_half_pixels() {
        let spans = [(10, 20), (0, 10), (28, 34)];
        let bounds = |i: usize| spans.get(i).copied();
        assert_eq!(
            overlaps_intervening_edge((0, -7), (2, 88), bounds),
            Some(true)
        );
        assert_eq!(
            overlaps_intervening_edge((2, 88), (0, -7), bounds),
            Some(true)
        );
        assert_eq!(
            overlaps_intervening_edge((0, -7), (2, 89), bounds),
            Some(false)
        );
        let disjoint = [(10, 20), (0, 9), (28, 34)];
        assert_eq!(
            overlaps_intervening_edge((0, -7), (2, 88), |i| disjoint.get(i).copied()),
            Some(false)
        );
    }

    #[test]
    fn only_scan_between_distinct_edges_in_forward_order() {
        for (edge, primary) in [((0, 0), (0, 0)), ((1, 24), (0, 0)), ((0, 48), (2, 0))] {
            assert_eq!(
                overlaps_intervening_edge(edge, primary, |_| None),
                Some(false)
            );
        }
        assert_eq!(overlaps_intervening_edge((0, 0), (2, 48), |_| None), None);
    }

    #[test]
    fn unchanged_false_serif_cannot_bound_the_next_interpolation() {
        let scaled = [0, 30, 60, 90, 120];
        let mut fitted = [0, 30, 63, 96, 128];
        let steps = [Aligned, Skip, Interpolate, Interpolate, Aligned];
        replay_remaining_edges(&scaled, &mut fitted, &steps, Some(0)).unwrap();
        assert_eq!(fitted, [0, 30, 64, 96, 128]);
    }

    #[test]
    fn skipping_the_anchor_realigns_later_edges_and_their_serifs() {
        let scaled = [3, 47, 83, 111, 139];
        let mut fitted = [0, 32, 64, 92, 128];
        let steps = [Skip, Interpolate, Interpolate, Serif(2), Interpolate];
        replay_remaining_edges(&scaled, &mut fitted, &steps, None).unwrap();
        assert_eq!(fitted, [3, 64, 96, 124, 160]);
    }

    #[test]
    fn outside_the_fitted_span_round_relative_to_the_actual_stem_anchor() {
        let scaled = [-40, 0, 57, 116, 141];
        let mut fitted = [-32, 0, 64, 128, 160];
        let steps = [Interpolate, Aligned, Aligned, Skip, Interpolate];
        replay_remaining_edges(&scaled, &mut fitted, &steps, Some(2)).unwrap();
        assert_eq!(fitted, [-32, 0, 64, 116, 160]);
    }
}
