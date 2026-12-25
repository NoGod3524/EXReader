// SPDX-License-Identifier: MIT

//! Lightweight pure-Rust OpenType shaping (`GSUB`, `GPOS`, `GDEF`, and legacy
//! `kern`) for synthesized PDF annotation and widget appearances.
//!
//! Operates directly on `skrifa::FontRef` (via `skrifa::raw`) without adding
//! external shaping dependencies. Handles script/language resolution, default
//! Latin/Greek/Cyrillic/general substitution and positioning features
//! (`rvrn`, `ccmp`, `locl`, `rlig`, `rclt`, `calt`, `liga`, `clig`, `kern`,
//! `dist`, `abvm`, `blwm`, `mark`, `mkmk`), GDEF lookup filtering, and
//! TrueType `kern` Format 0 fallback, with bounded recursion and work budgets.

use std::collections::BTreeSet;

use skrifa::instance::{LocationRef, Size};
use skrifa::raw::TableProvider as _;
use skrifa::raw::tables::gdef::Gdef;
use skrifa::raw::tables::gpos::{
    AnchorTable, Gpos, MarkArray, MarkBasePos, MarkBasePosFormat1, MarkLigPos, MarkLigPosFormat1,
    MarkMarkPos, MarkMarkPosFormat1, PairPos, PositionLookup, PositionLookupList,
    PositionSubtables, SinglePos, ValueRecord,
};
use skrifa::raw::tables::gsub::{
    Gsub, LigatureSubst, LigatureSubstFormat1, MultipleSubst, MultipleSubstFormat1, SingleSubst,
    SubstitutionLookup, SubstitutionLookupList, SubstitutionSubtables,
};
use skrifa::raw::tables::layout::{
    ChainedSequenceContext, CoverageTable, FeatureList, LookupFlag, ScriptList, SequenceContext,
    SequenceLookupRecord,
};
use skrifa::raw::types::BigEndian;
use skrifa::{FontRef, GlyphId, GlyphId16, MetadataProvider, Tag};

const MAX_CONTEXT_DEPTH: usize = 8;
const MAX_WORK: usize = 250_000;
const MAX_GLYPHS: usize = 65_536;

const GSUB_FEATURES: &[Tag] = &[
    Tag::new(b"rvrn"),
    Tag::new(b"ccmp"),
    Tag::new(b"locl"),
    Tag::new(b"rlig"),
    Tag::new(b"rclt"),
    Tag::new(b"calt"),
    Tag::new(b"liga"),
    Tag::new(b"clig"),
];

const GPOS_FEATURES: &[Tag] = &[
    Tag::new(b"kern"),
    Tag::new(b"dist"),
    Tag::new(b"abvm"),
    Tag::new(b"blwm"),
    Tag::new(b"mark"),
    Tag::new(b"mkmk"),
];

/// One shaped glyph in em-relative units (`design_units / units_per_em`).
#[derive(Clone, Copy, Debug)]
pub(super) struct ShapedGlyph {
    pub(super) glyph_id: GlyphId,
    /// Byte offset in the input string where this glyph's cluster starts.
    pub(super) cluster: usize,
    /// Horizontal advance in em units (multiply by font size for points).
    pub(super) advance_x: f64,
    /// Horizontal placement offset in em units.
    pub(super) offset_x: f64,
    /// Vertical placement offset in em units.
    pub(super) offset_y: f64,
    /// True for default-ignorable / hidden control characters.
    pub(super) hidden: bool,
}

#[derive(Clone, Copy)]
struct Item {
    gid: GlyphId16,
    cluster: usize,
    hidden: bool,
    ligature_id: u32,
    ligature_comp: u16,
    adv_x: f64,
    off_x: f64,
    off_y: f64,
    parent: Option<usize>,
    anchor_x: f64,
    anchor_y: f64,
    resolved: u8,
}

/// Shape a single logical run of text (no line breaks) using `face`.
pub(super) fn shape_run(face: &FontRef<'_>, text: &str) -> Vec<ShapedGlyph> {
    if text.is_empty() {
        return Vec::new();
    }
    let Ok(head) = face.head() else {
        return Vec::new();
    };
    let upem = f64::from(head.units_per_em());
    if upem <= 0.0 {
        return Vec::new();
    }

    let cmap = face.charmap();
    let mut items = Vec::with_capacity(text.len());
    let mut script_tag = None;
    for (cluster, ch) in text.char_indices() {
        if items.len() >= MAX_GLYPHS {
            break;
        }
        if script_tag.is_none() {
            script_tag = detect_script(ch);
        }
        let gid = cmap
            .map(ch)
            .and_then(|g| u16::try_from(g.to_u32()).ok())
            .map_or(GlyphId16::NOTDEF, GlyphId16::new);
        items.push(Item {
            gid,
            cluster,
            hidden: is_hidden_char(ch),
            ligature_id: 0,
            ligature_comp: 0,
            adv_x: 0.0,
            off_x: 0.0,
            off_y: 0.0,
            parent: None,
            anchor_x: 0.0,
            anchor_y: 0.0,
            resolved: 0,
        });
    }
    if items.is_empty() {
        return Vec::new();
    }

    let script = script_tag.unwrap_or(Tag::new(b"DFLT"));
    let gdef = face.gdef().ok();
    let mut work = 0usize;

    if let Ok(gsub) = face.gsub() {
        apply_gsub(&gsub, gdef.as_ref(), script, &mut items, &mut work);
    }

    let metrics = face.glyph_metrics(Size::unscaled(), LocationRef::default());
    for item in &mut items {
        if item.hidden {
            item.adv_x = 0.0;
        } else {
            let gclass = glyph_class(gdef.as_ref(), item.gid);
            if gclass == 3 {
                item.adv_x = 0.0;
            } else {
                // The annotation painter measures at 100 ppem with grid-
                // fitted advances. Fit the base metrics before applying GPOS,
                // whose adjustments remain fractional. Keep design units here
                // so mark attachments and line wrapping use the same spacing.
                let advance = f64::from(
                    metrics
                        .advance_width(GlyphId::from(item.gid))
                        .unwrap_or(0.0),
                );
                item.adv_x = (advance * 100.0 / upem).round() * upem / 100.0;
            }
        }
    }

    let mut has_gpos_kern = false;
    if let Ok(gpos) = face.gpos() {
        has_gpos_kern = apply_gpos(&gpos, gdef.as_ref(), script, &mut items, &mut work);
    }

    if !has_gpos_kern {
        apply_legacy_kern(face, gdef.as_ref(), &mut items);
    }

    // Resolve mark-to-base / mark-to-ligature / mark-to-mark attachments.
    let mut pen_x = vec![0.0; items.len()];
    for i in 1..items.len() {
        pen_x[i] = pen_x[i - 1] + items[i - 1].adv_x;
    }
    for i in 0..items.len() {
        resolve_attachment(&mut items, i, 0, &pen_x);
    }

    let inv_upem = 1.0 / upem;
    items
        .into_iter()
        .map(|it| ShapedGlyph {
            glyph_id: GlyphId::from(it.gid),
            cluster: it.cluster,
            advance_x: it.adv_x * inv_upem,
            offset_x: it.off_x * inv_upem,
            offset_y: it.off_y * inv_upem,
            hidden: it.hidden,
        })
        .collect()
}

fn resolve_attachment(items: &mut [Item], at: usize, depth: usize, pen_x: &[f64]) {
    if depth >= MAX_CONTEXT_DEPTH || items[at].resolved == 2 {
        return;
    }
    let Some(parent) = items[at].parent else {
        items[at].resolved = 2;
        return;
    };
    if items[at].resolved == 1 || parent >= items.len() {
        items[at].resolved = 2;
        return;
    }
    items[at].resolved = 1;
    resolve_attachment(items, parent, depth + 1, pen_x);
    let p_off_x = items[parent].off_x;
    let p_off_y = items[parent].off_y;
    items[at].off_x += p_off_x + items[at].anchor_x + (pen_x[parent] - pen_x[at]);
    items[at].off_y += p_off_y + items[at].anchor_y;
    items[at].resolved = 2;
}

fn is_hidden_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x00AD
            | 0x034F
            | 0x061C
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xE0100..=0xE01EF
    )
}

fn detect_script(ch: char) -> Option<Tag> {
    let cp = ch as u32;
    match cp {
        0x0041..=0x005A | 0x0061..=0x007A | 0x00C0..=0x024F | 0x1E00..=0x1EFF | 0x2C60..=0x2C7F => {
            Some(Tag::new(b"latn"))
        }
        0x0370..=0x03FF | 0x1F00..=0x1FFF => Some(Tag::new(b"grek")),
        0x0400..=0x052F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F => Some(Tag::new(b"cyrl")),
        0x0590..=0x05FF => Some(Tag::new(b"hebr")),
        0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF => Some(Tag::new(b"arab")),
        0x0900..=0x097F => Some(Tag::new(b"dev2")),
        _ => None,
    }
}

fn glyph_class(gdef: Option<&Gdef<'_>>, gid: GlyphId16) -> u32 {
    gdef.and_then(|g| g.glyph_class_def().transpose().ok().flatten())
        .map_or(0, |cd| cd.get(gid))
}

fn is_ignored(
    gdef: Option<&Gdef<'_>>,
    item: &Item,
    flag: LookupFlag,
    mark_filter_set: Option<u16>,
) -> bool {
    if item.hidden {
        return true;
    }
    let Some(gdef) = gdef else {
        return false;
    };
    let gclass = glyph_class(Some(gdef), item.gid);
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
                .map_or(0, |cd| cd.get(item.gid));
            if mclass != u32::from(attach_type) {
                return true;
            }
        }
        if flag.contains(LookupFlag::USE_MARK_FILTERING_SET)
            && let Some(set_idx) = mark_filter_set
            && let Some(sets) = gdef.mark_glyph_sets_def().transpose().ok().flatten()
            && let Ok(cov) = sets.coverages().get(usize::from(set_idx))
            && cov.get(item.gid).is_none()
        {
            return true;
        }
    }
    false
}

fn next_non_ignored(
    items: &[Item],
    gdef: Option<&Gdef<'_>>,
    from: usize,
    flag: LookupFlag,
    filter_set: Option<u16>,
) -> Option<usize> {
    let mut i = from + 1;
    while i < items.len() {
        if !is_ignored(gdef, &items[i], flag, filter_set) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn prev_non_ignored(
    items: &[Item],
    gdef: Option<&Gdef<'_>>,
    from: usize,
    flag: LookupFlag,
    filter_set: Option<u16>,
) -> Option<usize> {
    let mut i = from;
    while i > 0 {
        i -= 1;
        if !is_ignored(gdef, &items[i], flag, filter_set) {
            return Some(i);
        }
    }
    None
}

fn resolve_lang_sys<'a>(
    script_list: &ScriptList<'a>,
    script_tag: Tag,
) -> Option<skrifa::raw::tables::layout::LangSys<'a>> {
    let candidates = [script_tag, Tag::new(b"DFLT"), Tag::new(b"latn")];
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
    script.default_lang_sys().transpose().ok().flatten()
}

fn collect_lookups(
    script_list: &ScriptList<'_>,
    feature_list: &FeatureList<'_>,
    script: Tag,
    enabled_tags: &[Tag],
) -> (BTreeSet<u16>, bool) {
    let mut out = BTreeSet::new();
    let mut has_kern = false;
    let Some(lang_sys) = resolve_lang_sys(script_list, script) else {
        return (out, false);
    };

    let mut add_feature = |feat_idx: u16| {
        if let Some(rec) = feature_list.feature_records().get(usize::from(feat_idx))
            && let Ok(feat) = rec.feature(feature_list.offset_data())
        {
            for idx in feat.lookup_list_indices() {
                out.insert(idx.get());
            }
        }
    };

    let req = lang_sys.required_feature_index();
    if req != 0xffff {
        add_feature(req);
    }

    let kern_tag = Tag::new(b"kern");
    for feat_idx_be in lang_sys.feature_indices() {
        let feat_idx = feat_idx_be.get();
        let Some(rec) = feature_list.feature_records().get(usize::from(feat_idx)) else {
            continue;
        };
        let tag = rec.feature_tag();
        if enabled_tags.contains(&tag) {
            if tag == kern_tag {
                has_kern = true;
            }
            add_feature(feat_idx);
        }
    }

    (out, has_kern)
}

fn collect_input_positions(
    items: &[Item],
    gdef: Option<&Gdef<'_>>,
    at: usize,
    count: usize,
    flag: LookupFlag,
    filter_set: Option<u16>,
) -> Option<Vec<usize>> {
    let mut positions = Vec::with_capacity(count);
    positions.push(at);
    let mut cur = at;
    for _ in 1..count {
        cur = next_non_ignored(items, gdef, cur, flag, filter_set)?;
        positions.push(cur);
    }
    Some(positions)
}

fn match_backtrack_gids(
    items: &[Item],
    gdef: Option<&Gdef<'_>>,
    at: usize,
    backtrack: &[BigEndian<GlyphId16>],
    flag: LookupFlag,
    filter_set: Option<u16>,
) -> bool {
    let mut cur = at;
    for want in backtrack {
        let Some(prev) = prev_non_ignored(items, gdef, cur, flag, filter_set) else {
            return false;
        };
        if items[prev].gid != want.get() {
            return false;
        }
        cur = prev;
    }
    true
}

fn match_lookahead_gids(
    items: &[Item],
    gdef: Option<&Gdef<'_>>,
    last: usize,
    lookahead: &[BigEndian<GlyphId16>],
    flag: LookupFlag,
    filter_set: Option<u16>,
) -> bool {
    let mut cur = last;
    for want in lookahead {
        let Some(next) = next_non_ignored(items, gdef, cur, flag, filter_set) else {
            return false;
        };
        if items[next].gid != want.get() {
            return false;
        }
        cur = next;
    }
    true
}

fn match_backtrack_classes(
    items: &[Item],
    gdef: Option<&Gdef<'_>>,
    at: usize,
    backtrack: &[BigEndian<u16>],
    cd: &skrifa::raw::tables::layout::ClassDef<'_>,
    flag: LookupFlag,
    filter_set: Option<u16>,
) -> bool {
    let mut cur = at;
    for want in backtrack {
        let Some(prev) = prev_non_ignored(items, gdef, cur, flag, filter_set) else {
            return false;
        };
        if cd.get(items[prev].gid) != u32::from(want.get()) {
            return false;
        }
        cur = prev;
    }
    true
}

fn match_lookahead_classes(
    items: &[Item],
    gdef: Option<&Gdef<'_>>,
    last: usize,
    lookahead: &[BigEndian<u16>],
    cd: &skrifa::raw::tables::layout::ClassDef<'_>,
    flag: LookupFlag,
    filter_set: Option<u16>,
) -> bool {
    let mut cur = last;
    for want in lookahead {
        let Some(next) = next_non_ignored(items, gdef, cur, flag, filter_set) else {
            return false;
        };
        if cd.get(items[next].gid) != u32::from(want.get()) {
            return false;
        }
        cur = next;
    }
    true
}

fn match_backtrack_covs<'a>(
    items: &[Item],
    gdef: Option<&Gdef<'_>>,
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
        let Some(prev) = prev_non_ignored(items, gdef, cur, flag, filter_set) else {
            return false;
        };
        if cov.get(items[prev].gid).is_none() {
            return false;
        }
        cur = prev;
    }
    true
}

fn match_lookahead_covs<'a>(
    items: &[Item],
    gdef: Option<&Gdef<'_>>,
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
        let Some(next) = next_non_ignored(items, gdef, cur, flag, filter_set) else {
            return false;
        };
        if cov.get(items[next].gid).is_none() {
            return false;
        }
        cur = next;
    }
    true
}

// ---------------------------------------------------------------------------
// GSUB
// ---------------------------------------------------------------------------

struct GsubCtx<'a> {
    lookups: &'a SubstitutionLookupList<'a>,
    gdef: Option<&'a Gdef<'a>>,
    next_lig_id: u32,
}

fn apply_gsub(
    gsub: &Gsub<'_>,
    gdef: Option<&Gdef<'_>>,
    script: Tag,
    items: &mut Vec<Item>,
    work: &mut usize,
) {
    let (Ok(sl), Ok(fl), Ok(ll)) = (gsub.script_list(), gsub.feature_list(), gsub.lookup_list())
    else {
        return;
    };
    let (active, _) = collect_lookups(&sl, &fl, script, GSUB_FEATURES);
    if active.is_empty() {
        return;
    }
    let mut ctx = GsubCtx {
        lookups: &ll,
        gdef,
        next_lig_id: 0,
    };
    for idx in active {
        if *work >= MAX_WORK {
            return;
        }
        let Ok(lookup) = ll.lookups().get(usize::from(idx)) else {
            continue;
        };
        let mut i = 0;
        while i < items.len() && *work < MAX_WORK {
            *work += 1;
            let step = ctx.apply_lookup(&lookup, i, 0, items, work);
            i += step.max(1);
        }
    }
}

impl GsubCtx<'_> {
    fn apply_lookup(
        &mut self,
        lookup: &SubstitutionLookup<'_>,
        at: usize,
        depth: usize,
        items: &mut Vec<Item>,
        work: &mut usize,
    ) -> usize {
        if depth >= MAX_CONTEXT_DEPTH || at >= items.len() || *work >= MAX_WORK {
            return 1;
        }
        let flag = lookup.lookup_flag();
        let filter_set = lookup.mark_filtering_set();
        if is_ignored(self.gdef, &items[at], flag, filter_set) {
            return 1;
        }
        let Ok(subtables) = lookup.subtables() else {
            return 1;
        };
        match subtables {
            SubstitutionSubtables::Single(subs) => {
                for sub in subs.iter().flatten() {
                    if apply_single_subst(&sub, &mut items[at]) {
                        return 1;
                    }
                }
                1
            }
            SubstitutionSubtables::Multiple(subs) => {
                for sub in subs.iter().flatten() {
                    if let MultipleSubst::Format1(s) = sub
                        && let Some(step) = apply_multiple_subst(&s, at, items)
                    {
                        return step;
                    }
                }
                1
            }
            SubstitutionSubtables::Ligature(subs) => {
                for sub in subs.iter().flatten() {
                    if let LigatureSubst::Format1(s) = sub
                        && self.apply_ligature_subst(&s, at, flag, filter_set, items)
                    {
                        return 1;
                    }
                }
                1
            }
            SubstitutionSubtables::Contextual(subs) => {
                for sub in subs.iter().flatten() {
                    if let Some(step) =
                        self.apply_context_subst(&sub, at, flag, filter_set, depth, items, work)
                    {
                        return step;
                    }
                }
                1
            }
            SubstitutionSubtables::ChainContextual(subs) => {
                for sub in subs.iter().flatten() {
                    if let Some(step) =
                        self.apply_chained_subst(&sub, at, flag, filter_set, depth, items, work)
                    {
                        return step;
                    }
                }
                1
            }
            _ => 1,
        }
    }

    fn apply_ligature_subst(
        &mut self,
        sub: &LigatureSubstFormat1<'_>,
        at: usize,
        flag: LookupFlag,
        filter_set: Option<u16>,
        items: &mut Vec<Item>,
    ) -> bool {
        let gid = items[at].gid;
        let Some(cov_idx) = sub.coverage().ok().and_then(|c| c.get(gid)) else {
            return false;
        };
        let Ok(lig_set) = sub.ligature_sets().get(cov_idx as usize) else {
            return false;
        };
        for lig in lig_set.ligatures().iter().flatten() {
            let comps = lig.component_glyph_ids();
            let mut positions = Vec::with_capacity(comps.len() + 1);
            positions.push(at);
            let mut cur = at;
            let mut matched = true;
            for want in comps {
                let Some(next) = next_non_ignored(items, self.gdef, cur, flag, filter_set) else {
                    matched = false;
                    break;
                };
                if items[next].gid != want.get() {
                    matched = false;
                    break;
                }
                positions.push(next);
                cur = next;
            }
            if !matched {
                continue;
            }
            self.next_lig_id = self.next_lig_id.saturating_add(1);
            let lig_id = self.next_lig_id;
            let total_comps = u16::try_from(positions.len()).unwrap_or(u16::MAX);
            items[at].gid = lig.ligature_glyph();
            items[at].ligature_id = lig_id;
            items[at].ligature_comp = total_comps;

            // Remove matched component positions (from back to front) and tag
            // any intervening marks with their component index and ligature id.
            let last_pos = *positions.last().unwrap_or(&at);
            let cluster = items[at].cluster;
            let mut comp_idx = 0u16;
            let mut next_comp_pos_i = 1usize;
            for (j, item) in items.iter_mut().enumerate().take(last_pos + 1).skip(at + 1) {
                if next_comp_pos_i < positions.len() && j == positions[next_comp_pos_i] {
                    comp_idx = comp_idx.saturating_add(1);
                    next_comp_pos_i += 1;
                } else {
                    item.ligature_id = lig_id;
                    item.ligature_comp = comp_idx;
                    item.cluster = cluster;
                }
            }
            for &pos in positions[1..].iter().rev() {
                items.remove(pos);
            }
            return true;
        }
        false
    }

    fn apply_seq_subst_lookups(
        &mut self,
        records: &[SequenceLookupRecord],
        input_positions: &[usize],
        depth: usize,
        items: &mut Vec<Item>,
        work: &mut usize,
    ) {
        // Track position shifts when nested lookups insert or remove items.
        let mut positions = input_positions.to_vec();
        for rec in records {
            if *work >= MAX_WORK {
                return;
            }
            let seq_idx = usize::from(rec.sequence_index());
            let lookup_idx = usize::from(rec.lookup_list_index());
            let Some(&pos) = positions.get(seq_idx) else {
                continue;
            };
            if pos >= items.len() {
                continue;
            }
            let Ok(nested) = self.lookups.lookups().get(lookup_idx) else {
                continue;
            };
            let before_len = items.len();
            *work += 1;
            self.apply_lookup(&nested, pos, depth + 1, items, work);
            let after_len = items.len();
            if after_len != before_len {
                let delta = after_len.cast_signed() - before_len.cast_signed();
                for p in &mut positions {
                    if *p > pos {
                        *p = ((*p).cast_signed() + delta).max(0) as usize;
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_context_subst(
        &mut self,
        sub: &SequenceContext<'_>,
        at: usize,
        flag: LookupFlag,
        filter_set: Option<u16>,
        depth: usize,
        items: &mut Vec<Item>,
        work: &mut usize,
    ) -> Option<usize> {
        let gid = items[at].gid;
        match sub {
            SequenceContext::Format1(c) => {
                let cov_idx = c.coverage().ok()?.get(gid)?;
                let rule_set = c.seq_rule_sets().get(cov_idx as usize).transpose().ok()??;
                for rule in rule_set.seq_rules().iter().flatten() {
                    let input_seq = rule.input_sequence();
                    let Some(positions) = collect_input_positions(
                        items,
                        self.gdef,
                        at,
                        input_seq.len() + 1,
                        flag,
                        filter_set,
                    ) else {
                        continue;
                    };
                    if input_seq
                        .iter()
                        .zip(&positions[1..])
                        .all(|(want, &pos)| items[pos].gid == want.get())
                    {
                        let span = positions.last().copied().unwrap_or(at) - at + 1;
                        self.apply_seq_subst_lookups(
                            rule.seq_lookup_records(),
                            &positions,
                            depth,
                            items,
                            work,
                        );
                        return Some(span.max(1));
                    }
                }
                None
            }
            SequenceContext::Format2(c) => {
                c.coverage().ok()?.get(gid)?;
                let cd = c.class_def().ok()?;
                let rule_set = c
                    .class_seq_rule_sets()
                    .get(cd.get(gid) as usize)
                    .transpose()
                    .ok()??;
                for rule in rule_set.class_seq_rules().iter().flatten() {
                    let input_seq = rule.input_sequence();
                    let Some(positions) = collect_input_positions(
                        items,
                        self.gdef,
                        at,
                        input_seq.len() + 1,
                        flag,
                        filter_set,
                    ) else {
                        continue;
                    };
                    if input_seq
                        .iter()
                        .zip(&positions[1..])
                        .all(|(want, &pos)| cd.get(items[pos].gid) == u32::from(want.get()))
                    {
                        let span = positions.last().copied().unwrap_or(at) - at + 1;
                        self.apply_seq_subst_lookups(
                            rule.seq_lookup_records(),
                            &positions,
                            depth,
                            items,
                            work,
                        );
                        return Some(span.max(1));
                    }
                }
                None
            }
            SequenceContext::Format3(c) => {
                let covs = c.coverages();
                let positions =
                    collect_input_positions(items, self.gdef, at, covs.len(), flag, filter_set)?;
                for (cov_res, &pos) in covs.iter().zip(&positions) {
                    let cov = cov_res.ok()?;
                    cov.get(items[pos].gid)?;
                }
                let span = positions.last().copied().unwrap_or(at) - at + 1;
                self.apply_seq_subst_lookups(
                    c.seq_lookup_records(),
                    &positions,
                    depth,
                    items,
                    work,
                );
                Some(span.max(1))
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_chained_subst(
        &mut self,
        sub: &ChainedSequenceContext<'_>,
        at: usize,
        flag: LookupFlag,
        filter_set: Option<u16>,
        depth: usize,
        items: &mut Vec<Item>,
        work: &mut usize,
    ) -> Option<usize> {
        let gid = items[at].gid;
        match sub {
            ChainedSequenceContext::Format1(c) => {
                let cov_idx = c.coverage().ok()?.get(gid)?;
                let rule_set = c
                    .chained_seq_rule_sets()
                    .get(cov_idx as usize)
                    .transpose()
                    .ok()??;
                for rule in rule_set.chained_seq_rules().iter().flatten() {
                    let input_seq = rule.input_sequence();
                    let Some(positions) = collect_input_positions(
                        items,
                        self.gdef,
                        at,
                        input_seq.len() + 1,
                        flag,
                        filter_set,
                    ) else {
                        continue;
                    };
                    if !input_seq
                        .iter()
                        .zip(&positions[1..])
                        .all(|(want, &pos)| items[pos].gid == want.get())
                    {
                        continue;
                    }
                    let last = *positions.last().unwrap_or(&at);
                    if match_backtrack_gids(
                        items,
                        self.gdef,
                        at,
                        rule.backtrack_sequence(),
                        flag,
                        filter_set,
                    ) && match_lookahead_gids(
                        items,
                        self.gdef,
                        last,
                        rule.lookahead_sequence(),
                        flag,
                        filter_set,
                    ) {
                        let span = last - at + 1;
                        self.apply_seq_subst_lookups(
                            rule.seq_lookup_records(),
                            &positions,
                            depth,
                            items,
                            work,
                        );
                        return Some(span.max(1));
                    }
                }
                None
            }
            ChainedSequenceContext::Format2(c) => {
                c.coverage().ok()?.get(gid)?;
                let icd = c.input_class_def().ok()?;
                let bcd = c.backtrack_class_def().ok()?;
                let lcd = c.lookahead_class_def().ok()?;
                let rule_set = c
                    .chained_class_seq_rule_sets()
                    .get(icd.get(gid) as usize)
                    .transpose()
                    .ok()??;
                for rule in rule_set.chained_class_seq_rules().iter().flatten() {
                    let input_seq = rule.input_sequence();
                    let Some(positions) = collect_input_positions(
                        items,
                        self.gdef,
                        at,
                        input_seq.len() + 1,
                        flag,
                        filter_set,
                    ) else {
                        continue;
                    };
                    if !input_seq
                        .iter()
                        .zip(&positions[1..])
                        .all(|(want, &pos)| icd.get(items[pos].gid) == u32::from(want.get()))
                    {
                        continue;
                    }
                    let last = *positions.last().unwrap_or(&at);
                    if match_backtrack_classes(
                        items,
                        self.gdef,
                        at,
                        rule.backtrack_sequence(),
                        &bcd,
                        flag,
                        filter_set,
                    ) && match_lookahead_classes(
                        items,
                        self.gdef,
                        last,
                        rule.lookahead_sequence(),
                        &lcd,
                        flag,
                        filter_set,
                    ) {
                        let span = last - at + 1;
                        self.apply_seq_subst_lookups(
                            rule.seq_lookup_records(),
                            &positions,
                            depth,
                            items,
                            work,
                        );
                        return Some(span.max(1));
                    }
                }
                None
            }
            ChainedSequenceContext::Format3(c) => {
                let icovs = c.input_coverages();
                let positions =
                    collect_input_positions(items, self.gdef, at, icovs.len(), flag, filter_set)?;
                for (cov_res, &pos) in icovs.iter().zip(&positions) {
                    let cov = cov_res.ok()?;
                    cov.get(items[pos].gid)?;
                }
                let last = *positions.last().unwrap_or(&at);
                if !match_backtrack_covs(
                    items,
                    self.gdef,
                    at,
                    c.backtrack_coverages().iter(),
                    flag,
                    filter_set,
                ) || !match_lookahead_covs(
                    items,
                    self.gdef,
                    last,
                    c.lookahead_coverages().iter(),
                    flag,
                    filter_set,
                ) {
                    return None;
                }
                let span = last - at + 1;
                self.apply_seq_subst_lookups(
                    c.seq_lookup_records(),
                    &positions,
                    depth,
                    items,
                    work,
                );
                Some(span.max(1))
            }
            _ => None,
        }
    }
}

fn apply_single_subst(sub: &SingleSubst<'_>, item: &mut Item) -> bool {
    match sub {
        SingleSubst::Format1(s) => {
            if s.coverage().ok().and_then(|c| c.get(item.gid)).is_none() {
                return false;
            }
            let next = (i32::from(item.gid.to_u16()) + i32::from(s.delta_glyph_id())) as u16;
            item.gid = GlyphId16::new(next);
            true
        }
        SingleSubst::Format2(s) => {
            let Some(cov_idx) = s.coverage().ok().and_then(|c| c.get(item.gid)) else {
                return false;
            };
            let Some(rep) = s.substitute_glyph_ids().get(cov_idx as usize) else {
                return false;
            };
            item.gid = rep.get();
            true
        }
        _ => false,
    }
}

fn apply_multiple_subst(
    sub: &MultipleSubstFormat1<'_>,
    at: usize,
    items: &mut Vec<Item>,
) -> Option<usize> {
    let cov_idx = sub.coverage().ok()?.get(items[at].gid)?;
    let seq = sub.sequences().get(cov_idx as usize).ok()?;
    let gids = seq.substitute_glyph_ids();
    if gids.is_empty() || items.len() + gids.len() > MAX_GLYPHS {
        return None;
    }
    let template = items[at];
    items[at].gid = gids[0].get();
    for (k, g) in gids[1..].iter().enumerate() {
        let mut inserted = template;
        inserted.gid = g.get();
        items.insert(at + 1 + k, inserted);
    }
    Some(gids.len())
}

// ---------------------------------------------------------------------------
// GPOS
// ---------------------------------------------------------------------------

struct GposCtx<'a> {
    lookups: &'a PositionLookupList<'a>,
    gdef: Option<&'a Gdef<'a>>,
}

fn apply_gpos(
    gpos: &Gpos<'_>,
    gdef: Option<&Gdef<'_>>,
    script: Tag,
    items: &mut [Item],
    work: &mut usize,
) -> bool {
    let (Ok(sl), Ok(fl), Ok(ll)) = (gpos.script_list(), gpos.feature_list(), gpos.lookup_list())
    else {
        return false;
    };
    let (active, has_kern) = collect_lookups(&sl, &fl, script, GPOS_FEATURES);
    if active.is_empty() {
        return has_kern;
    }
    let ctx = GposCtx { lookups: &ll, gdef };
    for idx in active {
        if *work >= MAX_WORK {
            break;
        }
        let Ok(lookup) = ll.lookups().get(usize::from(idx)) else {
            continue;
        };
        let mut i = 0;
        while i < items.len() && *work < MAX_WORK {
            *work += 1;
            let step = ctx.apply_lookup(&lookup, i, 0, items, work);
            i += step.max(1);
        }
    }
    has_kern
}

fn apply_value_record(item: &mut Item, rec: &ValueRecord<'_>) {
    if let Some(v) = rec.x_placement() {
        item.off_x += f64::from(v);
    }
    if let Some(v) = rec.y_placement() {
        item.off_y += f64::from(v);
    }
    if let Some(v) = rec.x_advance() {
        item.adv_x += f64::from(v);
    }
}

fn anchor_coords(anchor: &AnchorTable<'_>) -> (f64, f64) {
    match anchor {
        AnchorTable::Format1(a) => (f64::from(a.x_coordinate()), f64::from(a.y_coordinate())),
        AnchorTable::Format2(a) => (f64::from(a.x_coordinate()), f64::from(a.y_coordinate())),
        AnchorTable::Format3(a) => (f64::from(a.x_coordinate()), f64::from(a.y_coordinate())),
    }
}

fn mark_class_and_anchor(marks: &MarkArray<'_>, mark_idx: u32) -> Option<(usize, (f64, f64))> {
    let rec = marks.mark_records().get(mark_idx as usize)?;
    let anchor = rec.mark_anchor(marks.offset_data()).ok()?;
    Some((usize::from(rec.mark_class()), anchor_coords(&anchor)))
}

impl GposCtx<'_> {
    fn apply_lookup(
        &self,
        lookup: &PositionLookup<'_>,
        at: usize,
        depth: usize,
        items: &mut [Item],
        work: &mut usize,
    ) -> usize {
        if depth >= MAX_CONTEXT_DEPTH || at >= items.len() || *work >= MAX_WORK {
            return 1;
        }
        let flag = lookup.lookup_flag();
        let filter_set = lookup.mark_filtering_set();
        if is_ignored(self.gdef, &items[at], flag, filter_set) {
            return 1;
        }
        let Ok(subtables) = lookup.subtables() else {
            return 1;
        };
        match subtables {
            PositionSubtables::Single(subs) => {
                for sub in subs.iter().flatten() {
                    if apply_single_pos(&sub, &mut items[at]) {
                        return 1;
                    }
                }
                1
            }
            PositionSubtables::Pair(subs) => {
                for sub in subs.iter().flatten() {
                    if let Some(step) = self.apply_pair_pos(&sub, at, flag, filter_set, items) {
                        return step;
                    }
                }
                1
            }
            PositionSubtables::MarkToBase(subs) => {
                for sub in subs.iter().flatten() {
                    if let MarkBasePos::Format1(s) = sub
                        && self.apply_mark_base(&s, at, items)
                    {
                        return 1;
                    }
                }
                1
            }
            PositionSubtables::MarkToLig(subs) => {
                for sub in subs.iter().flatten() {
                    if let MarkLigPos::Format1(s) = sub
                        && self.apply_mark_lig(&s, at, items)
                    {
                        return 1;
                    }
                }
                1
            }
            PositionSubtables::MarkToMark(subs) => {
                for sub in subs.iter().flatten() {
                    if let MarkMarkPos::Format1(s) = sub
                        && self.apply_mark_mark(&s, at, flag, filter_set, items)
                    {
                        return 1;
                    }
                }
                1
            }
            PositionSubtables::Contextual(subs) => {
                for sub in subs.iter().flatten() {
                    if self.apply_context_pos(&sub, at, flag, filter_set, depth, items, work) {
                        return 1;
                    }
                }
                1
            }
            PositionSubtables::ChainContextual(subs) => {
                for sub in subs.iter().flatten() {
                    if self.apply_chained_pos(&sub, at, flag, filter_set, depth, items, work) {
                        return 1;
                    }
                }
                1
            }
            _ => 1,
        }
    }

    fn apply_pair_pos(
        &self,
        sub: &PairPos<'_>,
        at: usize,
        flag: LookupFlag,
        filter_set: Option<u16>,
        items: &mut [Item],
    ) -> Option<usize> {
        let other = next_non_ignored(items, self.gdef, at, flag, filter_set)?;
        let g1 = items[at].gid;
        let g2 = items[other].gid;
        match sub {
            PairPos::Format1(p) => {
                let cov_idx = p.coverage().ok()?.get(g1)?;
                let pair_set = p.pair_sets().get(cov_idx as usize).ok()?;
                for rec in pair_set.pair_value_records().iter().flatten() {
                    if rec.second_glyph() == g2 {
                        apply_value_record(&mut items[at], rec.value_record1());
                        apply_value_record(&mut items[other], rec.value_record2());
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
                p.coverage().ok()?.get(g1)?;
                let c1 = p.class_def1().ok()?.get(g1) as usize;
                let c2 = p.class_def2().ok()?.get(g2) as usize;
                let class1 = p.class1_records().get(c1).ok()?;
                let class2 = class1.class2_records().get(c2).ok()?;
                apply_value_record(&mut items[at], class2.value_record1());
                apply_value_record(&mut items[other], class2.value_record2());
                Some(if p.value_format2().is_empty() {
                    1
                } else {
                    other - at + 1
                })
            }
            _ => None,
        }
    }

    fn apply_mark_base(&self, sub: &MarkBasePosFormat1<'_>, at: usize, items: &mut [Item]) -> bool {
        let Some(mark_idx) = sub.mark_coverage().ok().and_then(|c| c.get(items[at].gid)) else {
            return false;
        };
        let mut base = at;
        while base > 0 {
            base -= 1;
            if !items[base].hidden && glyph_class(self.gdef, items[base].gid) != 3 {
                break;
            }
            if base == 0 {
                return false;
            }
        }
        if base == at || items[base].hidden || glyph_class(self.gdef, items[base].gid) == 3 {
            return false;
        }
        let Some(base_idx) = sub
            .base_coverage()
            .ok()
            .and_then(|c| c.get(items[base].gid))
        else {
            return false;
        };
        let (Ok(marks), Ok(bases)) = (sub.mark_array(), sub.base_array()) else {
            return false;
        };
        let Some((mark_class, (mx, my))) = mark_class_and_anchor(&marks, mark_idx) else {
            return false;
        };
        let Ok(base_rec) = bases.base_records().get(base_idx as usize) else {
            return false;
        };
        let Ok(Some(base_anchor)) = base_rec
            .base_anchors(bases.offset_data())
            .get(mark_class)
            .transpose()
        else {
            return false;
        };
        let (bx, by) = anchor_coords(&base_anchor);
        items[at].parent = Some(base);
        items[at].anchor_x = bx - mx;
        items[at].anchor_y = by - my;
        true
    }

    fn apply_mark_lig(&self, sub: &MarkLigPosFormat1<'_>, at: usize, items: &mut [Item]) -> bool {
        let Some(mark_idx) = sub.mark_coverage().ok().and_then(|c| c.get(items[at].gid)) else {
            return false;
        };
        let mut base = at;
        while base > 0 {
            base -= 1;
            if !items[base].hidden && glyph_class(self.gdef, items[base].gid) != 3 {
                break;
            }
            if base == 0 {
                return false;
            }
        }
        if base == at || items[base].hidden || glyph_class(self.gdef, items[base].gid) == 3 {
            return false;
        }
        let Some(lig_idx) = sub
            .ligature_coverage()
            .ok()
            .and_then(|c| c.get(items[base].gid))
        else {
            return false;
        };
        let (Ok(marks), Ok(ligs)) = (sub.mark_array(), sub.ligature_array()) else {
            return false;
        };
        let Some((mark_class, (mx, my))) = mark_class_and_anchor(&marks, mark_idx) else {
            return false;
        };
        let Ok(lig_attach) = ligs.ligature_attaches().get(lig_idx as usize) else {
            return false;
        };
        let comp_count = lig_attach.component_count();
        if comp_count == 0 {
            return false;
        }
        let comp = if items[at].ligature_id != 0 && items[at].ligature_id == items[base].ligature_id
        {
            usize::from(items[at].ligature_comp).min(usize::from(comp_count - 1))
        } else {
            usize::from(comp_count - 1)
        };
        let Ok(comp_rec) = lig_attach.component_records().get(comp) else {
            return false;
        };
        let Ok(Some(lig_anchor)) = comp_rec
            .ligature_anchors(lig_attach.offset_data())
            .get(mark_class)
            .transpose()
        else {
            return false;
        };
        let (bx, by) = anchor_coords(&lig_anchor);
        items[at].parent = Some(base);
        items[at].anchor_x = bx - mx;
        items[at].anchor_y = by - my;
        true
    }

    fn apply_mark_mark(
        &self,
        sub: &MarkMarkPosFormat1<'_>,
        at: usize,
        flag: LookupFlag,
        filter_set: Option<u16>,
        items: &mut [Item],
    ) -> bool {
        let Some(mark1_idx) = sub.mark1_coverage().ok().and_then(|c| c.get(items[at].gid)) else {
            return false;
        };
        let Some(prev) = prev_non_ignored(items, self.gdef, at, flag, filter_set) else {
            return false;
        };
        if items[at].ligature_id != 0
            && items[prev].ligature_id == items[at].ligature_id
            && items[prev].ligature_comp != items[at].ligature_comp
        {
            return false;
        }
        let Some(mark2_idx) = sub
            .mark2_coverage()
            .ok()
            .and_then(|c| c.get(items[prev].gid))
        else {
            return false;
        };
        let (Ok(marks1), Ok(marks2)) = (sub.mark1_array(), sub.mark2_array()) else {
            return false;
        };
        let Some((mark_class, (m1x, m1y))) = mark_class_and_anchor(&marks1, mark1_idx) else {
            return false;
        };
        let Ok(m2_rec) = marks2.mark2_records().get(mark2_idx as usize) else {
            return false;
        };
        let Ok(Some(m2_anchor)) = m2_rec
            .mark2_anchors(marks2.offset_data())
            .get(mark_class)
            .transpose()
        else {
            return false;
        };
        let (m2x, m2y) = anchor_coords(&m2_anchor);
        items[at].parent = Some(prev);
        items[at].anchor_x = m2x - m1x;
        items[at].anchor_y = m2y - m1y;
        true
    }

    fn apply_seq_pos_lookups(
        &self,
        records: &[SequenceLookupRecord],
        input_positions: &[usize],
        depth: usize,
        items: &mut [Item],
        work: &mut usize,
    ) {
        for rec in records {
            if *work >= MAX_WORK {
                return;
            }
            let seq_idx = usize::from(rec.sequence_index());
            let lookup_idx = usize::from(rec.lookup_list_index());
            if let Some(&pos) = input_positions.get(seq_idx)
                && let Ok(nested) = self.lookups.lookups().get(lookup_idx)
            {
                *work += 1;
                self.apply_lookup(&nested, pos, depth + 1, items, work);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_context_pos(
        &self,
        sub: &SequenceContext<'_>,
        at: usize,
        flag: LookupFlag,
        filter_set: Option<u16>,
        depth: usize,
        items: &mut [Item],
        work: &mut usize,
    ) -> bool {
        let gid = items[at].gid;
        match sub {
            SequenceContext::Format1(c) => {
                let Some(cov_idx) = c.coverage().ok().and_then(|cov| cov.get(gid)) else {
                    return false;
                };
                let Ok(Some(rule_set)) = c.seq_rule_sets().get(cov_idx as usize).transpose() else {
                    return false;
                };
                for rule in rule_set.seq_rules().iter().flatten() {
                    let input_seq = rule.input_sequence();
                    let Some(positions) = collect_input_positions(
                        items,
                        self.gdef,
                        at,
                        input_seq.len() + 1,
                        flag,
                        filter_set,
                    ) else {
                        continue;
                    };
                    if input_seq
                        .iter()
                        .zip(&positions[1..])
                        .all(|(want, &pos)| items[pos].gid == want.get())
                    {
                        self.apply_seq_pos_lookups(
                            rule.seq_lookup_records(),
                            &positions,
                            depth,
                            items,
                            work,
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
                let Ok(Some(rule_set)) = c
                    .class_seq_rule_sets()
                    .get(cd.get(gid) as usize)
                    .transpose()
                else {
                    return false;
                };
                for rule in rule_set.class_seq_rules().iter().flatten() {
                    let input_seq = rule.input_sequence();
                    let Some(positions) = collect_input_positions(
                        items,
                        self.gdef,
                        at,
                        input_seq.len() + 1,
                        flag,
                        filter_set,
                    ) else {
                        continue;
                    };
                    if input_seq
                        .iter()
                        .zip(&positions[1..])
                        .all(|(want, &pos)| cd.get(items[pos].gid) == u32::from(want.get()))
                    {
                        self.apply_seq_pos_lookups(
                            rule.seq_lookup_records(),
                            &positions,
                            depth,
                            items,
                            work,
                        );
                        return true;
                    }
                }
                false
            }
            SequenceContext::Format3(c) => {
                let covs = c.coverages();
                let Some(positions) =
                    collect_input_positions(items, self.gdef, at, covs.len(), flag, filter_set)
                else {
                    return false;
                };
                for (cov_res, &pos) in covs.iter().zip(&positions) {
                    let Ok(cov) = cov_res else {
                        return false;
                    };
                    if cov.get(items[pos].gid).is_none() {
                        return false;
                    }
                }
                self.apply_seq_pos_lookups(c.seq_lookup_records(), &positions, depth, items, work);
                true
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_chained_pos(
        &self,
        sub: &ChainedSequenceContext<'_>,
        at: usize,
        flag: LookupFlag,
        filter_set: Option<u16>,
        depth: usize,
        items: &mut [Item],
        work: &mut usize,
    ) -> bool {
        let gid = items[at].gid;
        match sub {
            ChainedSequenceContext::Format1(c) => {
                let Some(cov_idx) = c.coverage().ok().and_then(|cov| cov.get(gid)) else {
                    return false;
                };
                let Ok(Some(rule_set)) =
                    c.chained_seq_rule_sets().get(cov_idx as usize).transpose()
                else {
                    return false;
                };
                for rule in rule_set.chained_seq_rules().iter().flatten() {
                    let input_seq = rule.input_sequence();
                    let Some(positions) = collect_input_positions(
                        items,
                        self.gdef,
                        at,
                        input_seq.len() + 1,
                        flag,
                        filter_set,
                    ) else {
                        continue;
                    };
                    if !input_seq
                        .iter()
                        .zip(&positions[1..])
                        .all(|(want, &pos)| items[pos].gid == want.get())
                    {
                        continue;
                    }
                    let last = *positions.last().unwrap_or(&at);
                    if match_backtrack_gids(
                        items,
                        self.gdef,
                        at,
                        rule.backtrack_sequence(),
                        flag,
                        filter_set,
                    ) && match_lookahead_gids(
                        items,
                        self.gdef,
                        last,
                        rule.lookahead_sequence(),
                        flag,
                        filter_set,
                    ) {
                        self.apply_seq_pos_lookups(
                            rule.seq_lookup_records(),
                            &positions,
                            depth,
                            items,
                            work,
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
                let (Ok(icd), Ok(bcd), Ok(lcd)) = (
                    c.input_class_def(),
                    c.backtrack_class_def(),
                    c.lookahead_class_def(),
                ) else {
                    return false;
                };
                let Ok(Some(rule_set)) = c
                    .chained_class_seq_rule_sets()
                    .get(icd.get(gid) as usize)
                    .transpose()
                else {
                    return false;
                };
                for rule in rule_set.chained_class_seq_rules().iter().flatten() {
                    let input_seq = rule.input_sequence();
                    let Some(positions) = collect_input_positions(
                        items,
                        self.gdef,
                        at,
                        input_seq.len() + 1,
                        flag,
                        filter_set,
                    ) else {
                        continue;
                    };
                    if !input_seq
                        .iter()
                        .zip(&positions[1..])
                        .all(|(want, &pos)| icd.get(items[pos].gid) == u32::from(want.get()))
                    {
                        continue;
                    }
                    let last = *positions.last().unwrap_or(&at);
                    if match_backtrack_classes(
                        items,
                        self.gdef,
                        at,
                        rule.backtrack_sequence(),
                        &bcd,
                        flag,
                        filter_set,
                    ) && match_lookahead_classes(
                        items,
                        self.gdef,
                        last,
                        rule.lookahead_sequence(),
                        &lcd,
                        flag,
                        filter_set,
                    ) {
                        self.apply_seq_pos_lookups(
                            rule.seq_lookup_records(),
                            &positions,
                            depth,
                            items,
                            work,
                        );
                        return true;
                    }
                }
                false
            }
            ChainedSequenceContext::Format3(c) => {
                let icovs = c.input_coverages();
                let Some(positions) =
                    collect_input_positions(items, self.gdef, at, icovs.len(), flag, filter_set)
                else {
                    return false;
                };
                for (cov_res, &pos) in icovs.iter().zip(&positions) {
                    let Ok(cov) = cov_res else {
                        return false;
                    };
                    if cov.get(items[pos].gid).is_none() {
                        return false;
                    }
                }
                let last = *positions.last().unwrap_or(&at);
                if !match_backtrack_covs(
                    items,
                    self.gdef,
                    at,
                    c.backtrack_coverages().iter(),
                    flag,
                    filter_set,
                ) || !match_lookahead_covs(
                    items,
                    self.gdef,
                    last,
                    c.lookahead_coverages().iter(),
                    flag,
                    filter_set,
                ) {
                    return false;
                }
                self.apply_seq_pos_lookups(c.seq_lookup_records(), &positions, depth, items, work);
                true
            }
            _ => false,
        }
    }
}

fn apply_single_pos(sub: &SinglePos<'_>, item: &mut Item) -> bool {
    match sub {
        SinglePos::Format1(s) => {
            if s.coverage().ok().and_then(|c| c.get(item.gid)).is_none() {
                return false;
            }
            apply_value_record(item, &s.value_record());
            true
        }
        SinglePos::Format2(s) => {
            let Some(cov_idx) = s.coverage().ok().and_then(|c| c.get(item.gid)) else {
                return false;
            };
            let Ok(rec) = s.value_records().get(cov_idx as usize) else {
                return false;
            };
            apply_value_record(item, &rec);
            true
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Legacy TrueType `kern` Format 0 fallback
// ---------------------------------------------------------------------------

fn apply_legacy_kern(face: &FontRef<'_>, gdef: Option<&Gdef<'_>>, items: &mut [Item]) {
    let Some(data) = face.table_data(Tag::new(b"kern")) else {
        return;
    };
    let bytes = data.as_bytes();
    if bytes.len() < 4 {
        return;
    }
    let version = u16::from_be_bytes([bytes[0], bytes[1]]);
    let (mut off, n_tables) = if version == 0 {
        (
            4usize,
            usize::from(u16::from_be_bytes([bytes[2], bytes[3]])),
        )
    } else if version == 1 && bytes.len() >= 8 {
        (
            8usize,
            u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize,
        )
    } else {
        return;
    };

    for _ in 0..n_tables.min(32) {
        let (sub_len, format, horizontal, cross_stream, pairs_off) = if version == 0 {
            if off + 6 > bytes.len() {
                break;
            }
            let len = usize::from(u16::from_be_bytes([bytes[off + 2], bytes[off + 3]]));
            let cov = u16::from_be_bytes([bytes[off + 4], bytes[off + 5]]);
            (len, (cov >> 8) as u8, cov & 1 != 0, cov & 4 != 0, off + 6)
        } else {
            if off + 8 > bytes.len() {
                break;
            }
            let len =
                u32::from_be_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
                    as usize;
            let cov = u16::from_be_bytes([bytes[off + 4], bytes[off + 5]]);
            (
                len,
                (cov & 0xff) as u8,
                cov & 0x8000 == 0,
                cov & 0x4000 != 0,
                off + 8,
            )
        };
        if sub_len < 6 || off + sub_len > bytes.len() {
            break;
        }
        if format == 0 && horizontal && !cross_stream && pairs_off + 8 <= off + sub_len {
            let n_pairs = usize::from(u16::from_be_bytes([bytes[pairs_off], bytes[pairs_off + 1]]));
            let table_start = pairs_off + 8;
            let max_pairs = (off + sub_len).saturating_sub(table_start) / 6;
            let n_pairs = n_pairs.min(max_pairs);
            let pairs = &bytes[table_start..table_start + n_pairs * 6];
            let mut prev: Option<usize> = None;
            for i in 0..items.len() {
                if items[i].hidden || glyph_class(gdef, items[i].gid) == 3 {
                    continue;
                }
                if let Some(p) = prev {
                    let key =
                        (u32::from(items[p].gid.to_u16()) << 16) | u32::from(items[i].gid.to_u16());
                    if let Some(delta) = lookup_kern_pair(pairs, n_pairs, key) {
                        items[p].adv_x += f64::from(delta);
                    }
                }
                prev = Some(i);
            }
        }
        off += sub_len;
    }
}

fn lookup_kern_pair(pairs: &[u8], n_pairs: usize, key: u32) -> Option<i16> {
    let (mut lo, mut hi) = (0usize, n_pairs);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let base = mid * 6;
        let cur = u32::from_be_bytes([
            pairs[base],
            pairs[base + 1],
            pairs[base + 2],
            pairs[base + 3],
        ]);
        match cur.cmp(&key) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => {
                return Some(i16::from_be_bytes([pairs[base + 4], pairs[base + 5]]));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotation_grid_fits_advances_before_pair_positioning() {
        // Public exr_shape, default options with the 100 ppem size used by
        // annotations. The widths include pair adjustments for re, ex and AV.
        let font = include_bytes!("../../../../../bindings/assets/NotoSans-Regular.ttf");
        let face = FontRef::from_index(font, 0).unwrap();
        let samples: &[(&str, &[u8])] = &[
            ("abcdef", &[56, 62, 48, 62, 56, 34]),
            ("AVATAR", &[60, 56, 57, 49, 64, 62]),
            ("Free text", &[52, 39, 56, 56, 26, 36, 54, 53, 36]),
            ("2nd line", &[57, 62, 62, 26, 26, 26, 62, 56]),
        ];
        for &(text, expected) in samples {
            let glyphs = shape_run(&face, text);
            assert_eq!(glyphs.len(), expected.len(), "{text}");
            for (glyph, &width) in glyphs.iter().zip(expected) {
                let advance = glyph.advance_x * 100.0;
                assert!(
                    (advance - f64::from(width)).abs() < 1e-9,
                    "{text} at {}: {advance} vs {width}",
                    glyph.cluster
                );
            }
        }
    }
}
