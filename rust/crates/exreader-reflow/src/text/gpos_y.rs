// SPDX-License-Identifier: MIT

//! OpenType GPOS horizontal `yAdvance` evaluation and active-lookup queries.
//!
//! HarfRust (following HarfBuzz) suppresses `Y_ADVANCE` / `Y_ADV_DEVICE` value
//! record components during horizontal shaping. The EXReader shaping ABI
//! retains raw `yAdvance` adjustments in horizontal runs. This module evaluates
//! only those `yAdvance` components over the shaped glyph stream using standard
//! OpenType GPOS/GDEF semantics when a face's GPOS table actually declares them.

use std::collections::BTreeSet;

use skrifa::raw::TableProvider as _;
use skrifa::raw::tables::gdef::Gdef;
use skrifa::raw::tables::gpos::{
    Gpos, PairPos, PositionLookup, PositionSubtables, SinglePos, ValueFormat, ValueRecord,
};
use skrifa::raw::tables::layout::{
    ChainedSequenceContext, Condition, CoverageTable, DeviceOrVariationIndex, LookupFlag,
    ScriptList, SequenceContext, SequenceLookupRecord,
};
use skrifa::raw::tables::variations::ItemVariationStore;
use skrifa::raw::types::F2Dot14;
use skrifa::{FontRef as SkrifaFontRef, GlyphId16, Tag};

use super::{ShapeFeature, ShapedGlyph, ot_tag, ot_tag_bytes};

const MAX_CONTEXT_DEPTH: usize = 8;

const DEFAULT_GPOS_FEATURES: [u32; 7] = [
    ot_tag(b'a', b'b', b'v', b'm'),
    ot_tag(b'b', b'l', b'w', b'm'),
    ot_tag(b'c', b'u', b'r', b's'),
    ot_tag(b'd', b'i', b's', b't'),
    ot_tag(b'k', b'e', b'r', b'n'),
    ot_tag(b'm', b'a', b'r', b'k'),
    ot_tag(b'm', b'k', b'm', b'k'),
];

/// Returns `true` if any GPOS SinglePos or PairPos subtable declares a
/// `Y_ADVANCE` or `Y_ADV_DEVICE` value format bit.
pub(super) fn table_has_y_advance(font: &SkrifaFontRef<'_>) -> bool {
    let Ok(gpos) = font.gpos() else {
        return false;
    };
    let Ok(lookups) = gpos.lookup_list() else {
        return false;
    };
    let y_mask = ValueFormat::Y_ADVANCE | ValueFormat::Y_ADVANCE_DEVICE;
    for lookup in lookups.lookups().iter().flatten() {
        let Ok(subtables) = lookup.subtables() else {
            continue;
        };
        if subtables_have_y_advance(&subtables, y_mask) {
            return true;
        }
    }
    false
}

fn subtables_have_y_advance(subtables: &PositionSubtables<'_>, y_mask: ValueFormat) -> bool {
    match subtables {
        PositionSubtables::Single(subs) => subs.iter().flatten().any(|sub| match sub {
            SinglePos::Format1(s) => s.value_format().intersects(y_mask),
            SinglePos::Format2(s) => s.value_format().intersects(y_mask),
        }),
        PositionSubtables::Pair(subs) => subs.iter().flatten().any(|sub| match sub {
            PairPos::Format1(p) => {
                p.value_format1().intersects(y_mask) || p.value_format2().intersects(y_mask)
            }
            PairPos::Format2(p) => {
                p.value_format1().intersects(y_mask) || p.value_format2().intersects(y_mask)
            }
        }),
        _ => false,
    }
}

/// Returns `true` if any active GPOS lookup for the given script/language/features
/// is a Cursive Attachment (LookupType 3) lookup.
pub(super) fn has_active_cursive(
    font: &SkrifaFontRef<'_>,
    script_tag: u32,
    language_tag: u32,
    features: &[ShapeFeature],
    norm_coords: &[i16],
) -> bool {
    let Ok(gpos) = font.gpos() else {
        return false;
    };
    let active = collect_active_lookups(&gpos, script_tag, language_tag, features, norm_coords);
    let Ok(lookup_list) = gpos.lookup_list() else {
        return false;
    };
    active.into_iter().any(|idx| {
        lookup_list
            .lookups()
            .get(usize::from(idx))
            .ok()
            .and_then(|l| l.subtables().ok())
            .is_some_and(|s| matches!(s, PositionSubtables::Cursive(_)))
    })
}

/// Accumulate horizontal GPOS `y_advance` adjustments onto `glyphs` (in logical
/// order) for active lookups in `font`.
pub(super) fn apply_horizontal_y_advance(
    font: &SkrifaFontRef<'_>,
    script_tag: u32,
    language_tag: u32,
    features: &[ShapeFeature],
    norm_coords: &[i16],
    scale: f32,
    glyphs: &mut [ShapedGlyph],
) {
    if glyphs.is_empty() {
        return;
    }
    let Ok(gpos) = font.gpos() else {
        return;
    };
    let active = collect_active_lookups(&gpos, script_tag, language_tag, features, norm_coords);
    if active.is_empty() {
        return;
    }
    let Ok(lookup_list) = gpos.lookup_list() else {
        return;
    };
    let gdef = font.gdef().ok();
    let ivs = gdef
        .as_ref()
        .and_then(|g| g.item_var_store().transpose().ok().flatten());
    let f2dot14: Vec<F2Dot14> = norm_coords
        .iter()
        .copied()
        .map(F2Dot14::from_bits)
        .collect();
    let gids: Vec<GlyphId16> = glyphs
        .iter()
        .map(|g| GlyphId16::new(u16::try_from(g.glyph).unwrap_or(0)))
        .collect();
    let mut y_deltas = vec![0i32; glyphs.len()];

    let ctx = EvalCtx {
        lookups: &lookup_list,
        gdef: gdef.as_ref(),
        ivs: ivs.as_ref(),
        coords: &f2dot14,
        gids: &gids,
    };

    for lookup_idx in active {
        let Ok(lookup) = lookup_list.lookups().get(usize::from(lookup_idx)) else {
            continue;
        };
        let mut i = 0;
        while i < gids.len() {
            let advance = ctx.apply_lookup(&lookup, i, 0, &mut y_deltas);
            i += advance.max(1);
        }
    }

    for (glyph, delta) in glyphs.iter_mut().zip(y_deltas) {
        if delta != 0 {
            glyph.advance_y += delta as f32 * scale;
        }
    }
}

fn collect_active_lookups(
    gpos: &Gpos<'_>,
    script_tag: u32,
    language_tag: u32,
    user_features: &[ShapeFeature],
    norm_coords: &[i16],
) -> BTreeSet<u16> {
    let mut out = BTreeSet::new();
    let (Ok(script_list), Ok(feature_list)) = (gpos.script_list(), gpos.feature_list()) else {
        return out;
    };
    let Some(lang_sys) = resolve_lang_sys(&script_list, script_tag, language_tag) else {
        return out;
    };
    let f2dot14: Vec<F2Dot14> = norm_coords
        .iter()
        .copied()
        .map(F2Dot14::from_bits)
        .collect();
    let var_subst = gpos
        .feature_variations()
        .transpose()
        .ok()
        .flatten()
        .and_then(|fv| {
            let data = fv.offset_data();
            for rec in fv.feature_variation_records() {
                let matched = match rec.condition_set(data).transpose().ok().flatten() {
                    None => true,
                    Some(cs) => cs.conditions().iter().all(|c| {
                        let Ok(Condition::Format1AxisRange(range)) = c else {
                            return false;
                        };
                        let coord = f2dot14
                            .get(usize::from(range.axis_index()))
                            .copied()
                            .unwrap_or(F2Dot14::ZERO);
                        coord >= range.filter_range_min_value()
                            && coord <= range.filter_range_max_value()
                    }),
                };
                if matched {
                    return rec
                        .feature_table_substitution(data)
                        .transpose()
                        .ok()
                        .flatten();
                }
            }
            None
        });

    let resolve_feature_lookups = |feat_idx: u16, dst: &mut BTreeSet<u16>| {
        if let Some(ref subst) = var_subst {
            for rec in subst.substitutions() {
                if rec.feature_index() == feat_idx {
                    if let Ok(feat) = rec.alternate_feature(subst.offset_data()) {
                        for idx in feat.lookup_list_indices() {
                            dst.insert(idx.get());
                        }
                    }
                    return;
                }
            }
        }
        if let Some(rec) = feature_list.feature_records().get(usize::from(feat_idx))
            && let Ok(feat) = rec.feature(feature_list.offset_data())
        {
            for idx in feat.lookup_list_indices() {
                dst.insert(idx.get());
            }
        }
    };

    let req = lang_sys.required_feature_index();
    if req != 0xffff {
        resolve_feature_lookups(req, &mut out);
    }

    for feat_idx_be in lang_sys.feature_indices() {
        let feat_idx = feat_idx_be.get();
        let Some(rec) = feature_list.feature_records().get(usize::from(feat_idx)) else {
            continue;
        };
        let tag_u32 = u32::from_be_bytes(rec.feature_tag().into_bytes());
        let enabled = user_features
            .iter()
            .rev()
            .find(|f| f.tag == tag_u32)
            .map_or_else(
                || DEFAULT_GPOS_FEATURES.contains(&tag_u32),
                |f| f.value != 0,
            );
        if enabled {
            resolve_feature_lookups(feat_idx, &mut out);
        }
    }

    out
}

fn resolve_lang_sys<'a>(
    script_list: &ScriptList<'a>,
    script_tag: u32,
    language_tag: u32,
) -> Option<skrifa::raw::tables::layout::LangSys<'a>> {
    let mut candidates = Vec::with_capacity(3);
    if script_tag != 0 {
        candidates.push(Tag::new(&ot_tag_bytes(script_tag)));
    }
    candidates.push(Tag::new(b"DFLT"));
    candidates.push(Tag::new(b"latn"));

    let script = candidates
        .into_iter()
        .find_map(|tag| {
            script_list
                .script_records()
                .iter()
                .find(|r| r.script_tag() == tag)
                .and_then(|r| r.script(script_list.offset_data()).ok())
        })
        .or_else(|| {
            script_list
                .script_records()
                .first()
                .and_then(|r| r.script(script_list.offset_data()).ok())
        })?;

    if language_tag != 0 {
        let ltag = Tag::new(&ot_tag_bytes(language_tag));
        if let Some(ls) = script
            .lang_sys_records()
            .iter()
            .find(|r| r.lang_sys_tag() == ltag)
            .and_then(|r| r.lang_sys(script.offset_data()).ok())
        {
            return Some(ls);
        }
    }
    script.default_lang_sys().transpose().ok().flatten()
}

struct EvalCtx<'a> {
    lookups: &'a skrifa::raw::tables::gpos::PositionLookupList<'a>,
    gdef: Option<&'a Gdef<'a>>,
    ivs: Option<&'a ItemVariationStore<'a>>,
    coords: &'a [F2Dot14],
    gids: &'a [GlyphId16],
}

impl EvalCtx<'_> {
    fn is_ignored(&self, gid: GlyphId16, flag: LookupFlag, mark_filter_set: Option<u16>) -> bool {
        let Some(gdef) = self.gdef else {
            return false;
        };
        let gclass = gdef
            .glyph_class_def()
            .transpose()
            .ok()
            .flatten()
            .map_or(0, |cd| cd.get(gid));
        if flag.contains(LookupFlag::IGNORE_BASE_GLYPHS) && gclass == 1 {
            return true;
        }
        if flag.contains(LookupFlag::IGNORE_LIGATURES) && gclass == 2 {
            return true;
        }
        if flag.contains(LookupFlag::IGNORE_MARKS) && gclass == 3 {
            return true;
        }
        if gclass == 3 {
            let attach_type = flag.to_bits() >> 8;
            if attach_type != 0 {
                let mclass = gdef
                    .mark_attach_class_def()
                    .transpose()
                    .ok()
                    .flatten()
                    .map_or(0, |cd| cd.get(gid));
                if mclass != attach_type {
                    return true;
                }
            }
            if flag.contains(LookupFlag::USE_MARK_FILTERING_SET)
                && let Some(set_idx) = mark_filter_set
                && let Some(sets) = gdef.mark_glyph_sets_def().transpose().ok().flatten()
                && let Ok(cov) = sets.coverages().get(usize::from(set_idx))
                && cov.get(gid).is_none()
            {
                return true;
            }
        }
        false
    }

    fn next_non_ignored(
        &self,
        from: usize,
        flag: LookupFlag,
        mark_filter_set: Option<u16>,
    ) -> Option<usize> {
        let mut i = from + 1;
        while i < self.gids.len() {
            if !self.is_ignored(self.gids[i], flag, mark_filter_set) {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    fn prev_non_ignored(
        &self,
        from: usize,
        flag: LookupFlag,
        mark_filter_set: Option<u16>,
    ) -> Option<usize> {
        let mut i = from;
        while i > 0 {
            i -= 1;
            if !self.is_ignored(self.gids[i], flag, mark_filter_set) {
                return Some(i);
            }
        }
        None
    }

    fn y_advance_delta(&self, record: &ValueRecord, table_data: skrifa::raw::FontData<'_>) -> i32 {
        let mut total = i32::from(record.y_advance.map_or(0, |v| v.get()));
        if let Some(Ok(DeviceOrVariationIndex::VariationIndex(vi))) =
            record.y_advance_device(table_data)
            && let Some(ivs) = self.ivs
        {
            let outer = vi.delta_set_outer_index();
            let inner = vi.delta_set_inner_index();
            if (outer, inner) != (0xffff, 0xffff)
                && let Ok(delta) = ivs.compute_delta(
                    skrifa::raw::tables::variations::DeltaSetIndex { outer, inner },
                    self.coords,
                )
            {
                total += delta;
            }
        }
        total
    }

    fn apply_lookup(
        &self,
        lookup: &PositionLookup<'_>,
        at: usize,
        depth: usize,
        y_deltas: &mut [i32],
    ) -> usize {
        if depth >= MAX_CONTEXT_DEPTH || at >= self.gids.len() {
            return 1;
        }
        let flag = lookup.lookup_flag();
        let filter_set = lookup.mark_filtering_set();
        if self.is_ignored(self.gids[at], flag, filter_set) {
            return 1;
        }
        let Ok(subtables) = lookup.subtables() else {
            return 1;
        };
        match subtables {
            PositionSubtables::Single(subs) => {
                for sub in subs.iter().flatten() {
                    if self.apply_single(&sub, at, y_deltas) {
                        return 1;
                    }
                }
                1
            }
            PositionSubtables::Pair(subs) => {
                for sub in subs.iter().flatten() {
                    if let Some(step) = self.apply_pair(&sub, at, flag, filter_set, y_deltas) {
                        return step;
                    }
                }
                1
            }
            PositionSubtables::Contextual(subs) => {
                for sub in subs.iter().flatten() {
                    if self.apply_context(&sub, at, flag, filter_set, depth, y_deltas) {
                        return 1;
                    }
                }
                1
            }
            PositionSubtables::ChainContextual(subs) => {
                for sub in subs.iter().flatten() {
                    if self.apply_chained_context(&sub, at, flag, filter_set, depth, y_deltas) {
                        return 1;
                    }
                }
                1
            }
            _ => 1,
        }
    }

    fn apply_single(&self, sub: &SinglePos<'_>, at: usize, y_deltas: &mut [i32]) -> bool {
        let gid = self.gids[at];
        match sub {
            SinglePos::Format1(s) => {
                if s.coverage().ok().and_then(|c| c.get(gid)).is_none() {
                    return false;
                }
                let rec = s.value_record();
                y_deltas[at] += self.y_advance_delta(&rec, s.offset_data());
                true
            }
            SinglePos::Format2(s) => {
                let Some(cov_idx) = s.coverage().ok().and_then(|c| c.get(gid)) else {
                    return false;
                };
                let Ok(rec) = s.value_records().get(usize::from(cov_idx)) else {
                    return false;
                };
                y_deltas[at] += self.y_advance_delta(&rec, s.offset_data());
                true
            }
        }
    }

    fn apply_pair(
        &self,
        sub: &PairPos<'_>,
        at: usize,
        flag: LookupFlag,
        filter_set: Option<u16>,
        y_deltas: &mut [i32],
    ) -> Option<usize> {
        let other = self.next_non_ignored(at, flag, filter_set)?;
        let g1 = self.gids[at];
        let g2 = self.gids[other];
        match sub {
            PairPos::Format1(p) => {
                let cov_idx = p.coverage().ok()?.get(g1)?;
                let pair_set = p.pair_sets().get(usize::from(cov_idx)).ok()?;
                let pair_data = pair_set.offset_data();
                for rec in pair_set.pair_value_records().iter().flatten() {
                    if rec.second_glyph() == g2 {
                        y_deltas[at] += self.y_advance_delta(rec.value_record1(), pair_data);
                        y_deltas[other] += self.y_advance_delta(rec.value_record2(), pair_data);
                        return Some(if p.value_format2().is_empty() {
                            1
                        } else {
                            other - at + 1
                        });
                    }
                }
                None
            }
            PairPos::Format2(p) => {
                let _ = p.coverage().ok()?.get(g1)?;
                let c1 = usize::from(p.class_def1().ok()?.get(g1));
                let c2 = usize::from(p.class_def2().ok()?.get(g2));
                let class1 = p.class1_records().get(c1).ok()?;
                let class2 = class1.class2_records().get(c2).ok()?;
                let table_data = p.offset_data();
                y_deltas[at] += self.y_advance_delta(class2.value_record1(), table_data);
                y_deltas[other] += self.y_advance_delta(class2.value_record2(), table_data);
                Some(if p.value_format2().is_empty() {
                    1
                } else {
                    other - at + 1
                })
            }
        }
    }

    fn collect_input_positions(
        &self,
        at: usize,
        count: usize,
        flag: LookupFlag,
        filter_set: Option<u16>,
    ) -> Option<Vec<usize>> {
        let mut positions = Vec::with_capacity(count);
        positions.push(at);
        let mut cur = at;
        for _ in 1..count {
            cur = self.next_non_ignored(cur, flag, filter_set)?;
            positions.push(cur);
        }
        Some(positions)
    }

    fn apply_seq_lookups(
        &self,
        records: &[SequenceLookupRecord],
        input_positions: &[usize],
        depth: usize,
        y_deltas: &mut [i32],
    ) {
        for rec in records {
            let seq_idx = usize::from(rec.sequence_index());
            let lookup_idx = usize::from(rec.lookup_list_index());
            if let Some(&pos) = input_positions.get(seq_idx)
                && let Ok(nested) = self.lookups.lookups().get(lookup_idx)
            {
                self.apply_lookup(&nested, pos, depth + 1, y_deltas);
            }
        }
    }

    fn apply_context(
        &self,
        sub: &SequenceContext<'_>,
        at: usize,
        flag: LookupFlag,
        filter_set: Option<u16>,
        depth: usize,
        y_deltas: &mut [i32],
    ) -> bool {
        let gid = self.gids[at];
        match sub {
            SequenceContext::Format1(c) => {
                let Some(cov_idx) = c.coverage().ok().and_then(|cov| cov.get(gid)) else {
                    return false;
                };
                let Ok(Some(rule_set)) = c.seq_rule_sets().get(usize::from(cov_idx)).transpose()
                else {
                    return false;
                };
                for rule in rule_set.seq_rules().iter().flatten() {
                    let input_seq = rule.input_sequence();
                    let Some(positions) =
                        self.collect_input_positions(at, input_seq.len() + 1, flag, filter_set)
                    else {
                        continue;
                    };
                    if input_seq
                        .iter()
                        .zip(&positions[1..])
                        .all(|(want, &pos)| self.gids[pos] == want.get())
                    {
                        self.apply_seq_lookups(
                            rule.seq_lookup_records(),
                            &positions,
                            depth,
                            y_deltas,
                        );
                        return true;
                    }
                }
                false
            }
            SequenceContext::Format2(c) => {
                if c.coverage().ok().and_then(|cov| cov.get(gid)).is_none() {
                    return false;
                }
                let Ok(cd) = c.class_def() else {
                    return false;
                };
                let first_class = usize::from(cd.get(gid));
                let Ok(Some(rule_set)) = c.class_seq_rule_sets().get(first_class).transpose()
                else {
                    return false;
                };
                for rule in rule_set.class_seq_rules().iter().flatten() {
                    let input_seq = rule.input_sequence();
                    let Some(positions) =
                        self.collect_input_positions(at, input_seq.len() + 1, flag, filter_set)
                    else {
                        continue;
                    };
                    if input_seq
                        .iter()
                        .zip(&positions[1..])
                        .all(|(want, &pos)| cd.get(self.gids[pos]) == want.get())
                    {
                        self.apply_seq_lookups(
                            rule.seq_lookup_records(),
                            &positions,
                            depth,
                            y_deltas,
                        );
                        return true;
                    }
                }
                false
            }
            SequenceContext::Format3(c) => {
                let covs = c.coverages();
                let Some(positions) =
                    self.collect_input_positions(at, covs.len(), flag, filter_set)
                else {
                    return false;
                };
                for (cov_res, &pos) in covs.iter().zip(&positions) {
                    let Ok(cov) = cov_res else {
                        return false;
                    };
                    if cov.get(self.gids[pos]).is_none() {
                        return false;
                    }
                }
                self.apply_seq_lookups(c.seq_lookup_records(), &positions, depth, y_deltas);
                true
            }
        }
    }

    fn match_backtrack_gids(
        &self,
        at: usize,
        backtrack: &[skrifa::raw::types::BigEndian<GlyphId16>],
        flag: LookupFlag,
        filter_set: Option<u16>,
    ) -> bool {
        let mut cur = at;
        for want in backtrack {
            let Some(prev) = self.prev_non_ignored(cur, flag, filter_set) else {
                return false;
            };
            if self.gids[prev] != want.get() {
                return false;
            }
            cur = prev;
        }
        true
    }

    fn match_lookahead_gids(
        &self,
        last: usize,
        lookahead: &[skrifa::raw::types::BigEndian<GlyphId16>],
        flag: LookupFlag,
        filter_set: Option<u16>,
    ) -> bool {
        let mut cur = last;
        for want in lookahead {
            let Some(next) = self.next_non_ignored(cur, flag, filter_set) else {
                return false;
            };
            if self.gids[next] != want.get() {
                return false;
            }
            cur = next;
        }
        true
    }

    fn match_backtrack_covs<'a>(
        &self,
        at: usize,
        covs: impl Iterator<Item = Result<CoverageTable<'a>, skrifa::raw::ReadError>>,
        flag: LookupFlag,
        filter_set: Option<u16>,
    ) -> bool {
        let mut cur = at;
        for cov_res in covs {
            let Ok(cov) = cov_res else {
                return false;
            };
            let Some(prev) = self.prev_non_ignored(cur, flag, filter_set) else {
                return false;
            };
            if cov.get(self.gids[prev]).is_none() {
                return false;
            }
            cur = prev;
        }
        true
    }

    fn match_lookahead_covs<'a>(
        &self,
        last: usize,
        covs: impl Iterator<Item = Result<CoverageTable<'a>, skrifa::raw::ReadError>>,
        flag: LookupFlag,
        filter_set: Option<u16>,
    ) -> bool {
        let mut cur = last;
        for cov_res in covs {
            let Ok(cov) = cov_res else {
                return false;
            };
            let Some(next) = self.next_non_ignored(cur, flag, filter_set) else {
                return false;
            };
            if cov.get(self.gids[next]).is_none() {
                return false;
            }
            cur = next;
        }
        true
    }

    fn apply_chained_context(
        &self,
        sub: &ChainedSequenceContext<'_>,
        at: usize,
        flag: LookupFlag,
        filter_set: Option<u16>,
        depth: usize,
        y_deltas: &mut [i32],
    ) -> bool {
        let gid = self.gids[at];
        match sub {
            ChainedSequenceContext::Format1(c) => {
                let Some(cov_idx) = c.coverage().ok().and_then(|cov| cov.get(gid)) else {
                    return false;
                };
                let Ok(Some(rule_set)) = c
                    .chained_seq_rule_sets()
                    .get(usize::from(cov_idx))
                    .transpose()
                else {
                    return false;
                };
                for rule in rule_set.chained_seq_rules().iter().flatten() {
                    let input_seq = rule.input_sequence();
                    let Some(positions) =
                        self.collect_input_positions(at, input_seq.len() + 1, flag, filter_set)
                    else {
                        continue;
                    };
                    if !input_seq
                        .iter()
                        .zip(&positions[1..])
                        .all(|(want, &pos)| self.gids[pos] == want.get())
                    {
                        continue;
                    }
                    let last = *positions.last().unwrap_or(&at);
                    if self.match_backtrack_gids(at, rule.backtrack_sequence(), flag, filter_set)
                        && self.match_lookahead_gids(
                            last,
                            rule.lookahead_sequence(),
                            flag,
                            filter_set,
                        )
                    {
                        self.apply_seq_lookups(
                            rule.seq_lookup_records(),
                            &positions,
                            depth,
                            y_deltas,
                        );
                        return true;
                    }
                }
                false
            }
            ChainedSequenceContext::Format2(c) => {
                if c.coverage().ok().and_then(|cov| cov.get(gid)).is_none() {
                    return false;
                }
                let (Ok(back_cd), Ok(in_cd), Ok(look_cd)) = (
                    c.backtrack_class_def(),
                    c.input_class_def(),
                    c.lookahead_class_def(),
                ) else {
                    return false;
                };
                let first_class = usize::from(in_cd.get(gid));
                let Ok(Some(rule_set)) =
                    c.chained_class_seq_rule_sets().get(first_class).transpose()
                else {
                    return false;
                };
                for rule in rule_set.chained_class_seq_rules().iter().flatten() {
                    let input_seq = rule.input_sequence();
                    let Some(positions) =
                        self.collect_input_positions(at, input_seq.len() + 1, flag, filter_set)
                    else {
                        continue;
                    };
                    if !input_seq
                        .iter()
                        .zip(&positions[1..])
                        .all(|(want, &pos)| in_cd.get(self.gids[pos]) == want.get())
                    {
                        continue;
                    }
                    let mut cur = at;
                    let mut back_ok = true;
                    for want in rule.backtrack_sequence() {
                        let Some(prev) = self.prev_non_ignored(cur, flag, filter_set) else {
                            back_ok = false;
                            break;
                        };
                        if back_cd.get(self.gids[prev]) != want.get() {
                            back_ok = false;
                            break;
                        }
                        cur = prev;
                    }
                    if !back_ok {
                        continue;
                    }
                    let mut cur = *positions.last().unwrap_or(&at);
                    let mut look_ok = true;
                    for want in rule.lookahead_sequence() {
                        let Some(next) = self.next_non_ignored(cur, flag, filter_set) else {
                            look_ok = false;
                            break;
                        };
                        if look_cd.get(self.gids[next]) != want.get() {
                            look_ok = false;
                            break;
                        }
                        cur = next;
                    }
                    if look_ok {
                        self.apply_seq_lookups(
                            rule.seq_lookup_records(),
                            &positions,
                            depth,
                            y_deltas,
                        );
                        return true;
                    }
                }
                false
            }
            ChainedSequenceContext::Format3(c) => {
                let in_covs = c.input_coverages();
                let Some(positions) =
                    self.collect_input_positions(at, in_covs.len(), flag, filter_set)
                else {
                    return false;
                };
                for (cov_res, &pos) in in_covs.iter().zip(&positions) {
                    let Ok(cov) = cov_res else {
                        return false;
                    };
                    if cov.get(self.gids[pos]).is_none() {
                        return false;
                    }
                }
                let last = *positions.last().unwrap_or(&at);
                if !self.match_backtrack_covs(at, c.backtrack_coverages().iter(), flag, filter_set)
                    || !self.match_lookahead_covs(
                        last,
                        c.lookahead_coverages().iter(),
                        flag,
                        filter_set,
                    )
                {
                    return false;
                }
                self.apply_seq_lookups(c.seq_lookup_records(), &positions, depth, y_deltas);
                true
            }
        }
    }
}
