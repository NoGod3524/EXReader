// SPDX-License-Identifier: MIT
//! Structural checks for OpenType variation data. The shaper tolerates a
//! missing delta or conditional substitution, but the SDK reports malformed
//! references as a font error. Validation runs once per immutable face.
use super::{SkrifaFontRef, Tag, read_be_u16, read_be_u32};

#[derive(Clone, Copy)]
pub(super) struct Bytes<'a>(pub(super) &'a [u8]);
impl Bytes<'_> {
    pub(super) fn word(self, p: usize) -> Option<usize> {
        Some(read_be_u16(self.0, p)? as usize)
    }
    fn long(self, p: usize) -> Option<usize> {
        Some(read_be_u32(self.0, p)? as usize)
    }
    pub(super) fn tail(self, p: usize) -> Option<Self> {
        self.0.get(p..).map(Self)
    }
    pub(super) fn at(self, p: usize) -> Option<Self> {
        self.tail(self.word(p)?)
    }
    pub(super) fn far(self, p: usize) -> Option<Self> {
        self.tail(self.long(p)?)
    }
}
fn store(gdef: Bytes<'_>, axes: usize, budget: &mut usize) -> Option<Vec<usize>> {
    if gdef.long(0)? < 0x10003 || gdef.long(14)? == 0 {
        return Some(vec![]);
    }
    let s = gdef.far(14)?;
    if s.word(0)? != 1 {
        return None;
    }
    let r = s.far(2)?;
    let regions = r.word(2)?;
    if r.word(0)? != axes {
        return None;
    }
    r.tail(4 + axes * regions * 6)?;
    let mut rows = Vec::new();
    for i in 0..s.word(6)? {
        let d = s.far(8 + 4 * i)?;
        let n = d.word(0)?;
        let format = d.word(2)?;
        let wide = format & 0x7fff;
        let count = d.word(4)?;
        if wide > count {
            return None;
        }
        *budget = budget.checked_sub(count + 1)?;
        for j in 0..count {
            if d.word(6 + 2 * j)? >= regions {
                return None;
            }
        }
        let stride = (count + wide) * if format >= 0x8000 { 2 } else { 1 };
        d.tail((6 + 2 * count).checked_add(n.checked_mul(stride)?)?)?;
        rows.push(n);
    }
    Some(rows)
}
fn conditionals(t: Bytes<'_>, axes: usize, budget: &mut usize) -> Option<()> {
    if t.long(0)? != 0x10001 || t.long(10)? == 0 {
        return Some(());
    }
    let features = t.at(6)?.word(0)?;
    let lookups = t.at(8)?.word(0)?;
    let variations = t.far(10)?;
    if variations.long(0)? != 0x10000 {
        return None;
    }
    let count = variations.long(4)?;
    *budget = budget.checked_sub(count)?;
    for i in 0..count {
        let offset = 8 + 8 * i;
        if variations.long(offset)? != 0 {
            let set = variations.far(offset)?;
            let record_count = set.word(0)?;
            *budget = budget.checked_sub(record_count)?;
            for j in 0..record_count {
                let c = set.far(2 + 4 * j)?;
                if c.word(0)? == 1
                    && (c.word(2)? >= axes
                        || read_be_u16(c.0, 4)?.cast_signed() > read_be_u16(c.0, 6)?.cast_signed())
                {
                    return None;
                }
            }
        }
        if variations.long(offset + 4)? != 0 {
            let sub = variations.far(offset + 4)?;
            let record_count = sub.word(4)?;
            *budget = budget.checked_sub(record_count)?;
            for j in 0..record_count {
                if sub.word(6 + 6 * j)? >= features {
                    return None;
                }
                let f = sub.far(8 + 6 * j)?;
                let m = f.word(2)?;
                *budget = budget.checked_sub(m)?;
                for k in 0..m {
                    if f.word(4 + 2 * k)? >= lookups {
                        return None;
                    }
                }
            }
        }
    }
    Some(())
}
fn single_positions(t: Bytes<'_>, rows: &[usize], budget: &mut usize) -> Option<()> {
    let list = t.at(8)?;
    for i in 0..list.word(0)? {
        let lookup = list.at(2 + 2 * i)?;
        if !matches!(lookup.word(0)?, 1 | 9) {
            continue;
        }
        let entries = lookup.word(4)?;
        *budget = budget.checked_sub(entries)?;
        for j in 0..entries {
            let mut sub = lookup.at(6 + 2 * j)?;
            if lookup.word(0)? == 9 {
                if sub.word(2)? != 1 {
                    continue;
                }
                sub = sub.far(4)?;
            }
            let mask = sub.word(4)?;
            if mask & 0xf0 == 0 {
                continue;
            }
            let (mut pos, n) = match sub.word(0)? {
                1 => (6, 1),
                2 => (8, sub.word(6)?),
                _ => return None,
            };
            *budget = budget.checked_sub(n)?;
            for _ in 0..n {
                pos += 2 * (mask & 15).count_ones() as usize;
                for _ in 0..(mask & 0xf0).count_ones() {
                    if sub.word(pos)? != 0 {
                        let dev = sub.at(pos)?;
                        if dev.word(4)? == 0x8000 {
                            let outer = dev.word(0)?;
                            let inner = dev.word(2)?;
                            if (outer, inner) != (65535, 65535) && inner >= *rows.get(outer)? {
                                return None;
                            }
                        }
                    }
                    pos += 2;
                }
            }
        }
    }
    Some(())
}
pub(super) fn validate(font: &SkrifaFontRef<'_>, axes: usize) -> Option<()> {
    let mut budget = 1_048_576;
    let data = |tag: &[u8; 4]| font.table_data(Tag::new(tag)).map(|v| Bytes(v.as_bytes()));
    let rows = if let Some(g) = data(b"GDEF") {
        store(g, axes, &mut budget)?
    } else {
        vec![]
    };
    if let Some(g) = data(b"GSUB") {
        conditionals(g, axes, &mut budget)?;
    }
    if let Some(g) = data(b"GPOS") {
        conditionals(g, axes, &mut budget)?;
        single_positions(g, &rows, &mut budget)?;
    }
    Some(())
}

/// Normalize GSUB/GPOS v1.1 `FeatureVariations` tables for an immutable face at
/// `norm_coords` when HarfRust's built-in evaluator would diverge from OpenType:
/// 1. Any `FeatureVariationRecord` containing an unknown `Condition` format
///    (`!= 1`) must evaluate to `false` and fall through to later records.
/// 2. At all-zero default coordinates, a matching `FeatureVariationRecord`
///    (such as one with a `NULL` ConditionSet) must still apply its
///    `FeatureTableSubstitution`.
///
/// Returns `Some(patched_sfnt)` only when rewriting is required; otherwise `None`.
pub(super) fn normalize_feature_variations(
    sfnt: &[u8],
    collection_index: u32,
    norm_coords: &[i16],
) -> Option<Vec<u8>> {
    let font = SkrifaFontRef::from_index(sfnt, collection_index).ok()?;
    let all_zero = norm_coords.iter().all(|&c| c == 0);
    let mut actions: Vec<([u8; 4], FeatureVarPatch)> = Vec::new();

    for tag in [*b"GSUB", *b"GPOS"] {
        let Some(table) = font.table_data(Tag::new(&tag)) else {
            continue;
        };
        if let Some(patch) = plan_table_patch(Bytes(table.as_bytes()), norm_coords, all_zero) {
            actions.push((tag, patch));
        }
    }
    if actions.is_empty() {
        return None;
    }

    let mut out = sfnt.to_vec();
    let table_dir = sfnt_table_directory(&out, collection_index)?;
    for (tag, patch) in actions {
        let (offset, length) = find_table_range(&out, table_dir, tag)?;
        let table_slice = out.get_mut(offset..offset + length)?;
        apply_table_patch(table_slice, patch)?;
    }
    Some(out)
}

enum FeatureVarPatch {
    CompactRecords {
        fv_offset: usize,
        kept_records: Vec<[u8; 8]>,
    },
    BakeSubstitutions {
        feature_list_offset: usize,
        substitutions: Vec<(usize, u16)>,
    },
}

fn plan_table_patch(
    table: Bytes<'_>,
    norm_coords: &[i16],
    all_zero: bool,
) -> Option<FeatureVarPatch> {
    if table.long(0)? != 0x10001 {
        return None;
    }
    let fv_offset = table.long(10)?;
    if fv_offset == 0 {
        return None;
    }
    let fv = table.tail(fv_offset)?;
    if fv.long(0)? != 0x10000 {
        return None;
    }
    let count = fv.long(4)?;

    let mut has_unknown_condition = false;
    let mut kept_records = Vec::with_capacity(count);
    let mut matched_subst_offset: Option<usize> = None;

    for i in 0..count {
        let rec_off = 8 + 8 * i;
        let cond_off = fv.long(rec_off)?;
        let subst_off = fv.long(rec_off + 4)?;
        let mut record_unknown = false;
        let mut record_matches = true;

        if cond_off != 0 {
            let set = fv.tail(cond_off)?;
            let cond_count = set.word(0)?;
            for j in 0..cond_count {
                let cond = set.far(2 + 4 * j)?;
                if cond.word(0)? != 1 {
                    record_unknown = true;
                    record_matches = false;
                } else if record_matches {
                    let axis = cond.word(2)?;
                    let min = read_be_u16(cond.0, 4)?.cast_signed();
                    let max = read_be_u16(cond.0, 6)?.cast_signed();
                    let coord = norm_coords.get(axis).copied().unwrap_or(0);
                    if coord < min || coord > max {
                        record_matches = false;
                    }
                }
            }
        }

        if record_unknown {
            has_unknown_condition = true;
        } else {
            let mut raw = [0u8; 8];
            raw.copy_from_slice(fv.0.get(rec_off..rec_off + 8)?);
            kept_records.push(raw);
        }

        if matched_subst_offset.is_none() && record_matches {
            matched_subst_offset = Some(subst_off);
        }
    }

    // At default (all-zero) coordinates, HarfRust clears its coordinate slice
    // and skips FeatureVariations completely. Bake the matched substitution
    // directly into FeatureList when offsets fit in u16.
    if all_zero
        && let Some(subst_off) = matched_subst_offset
        && subst_off != 0
    {
        let feature_list_offset = table.word(6)?;
        let subst = fv.tail(subst_off)?;
        let subst_count = subst.word(4)?;
        let mut substitutions = Vec::with_capacity(subst_count);
        for j in 0..subst_count {
            let feat_idx = subst.word(6 + 6 * j)?;
            let alt_rel = subst.long(8 + 6 * j)?;
            let alt_abs = fv_offset.checked_add(subst_off)?.checked_add(alt_rel)?;
            let rel_to_feature_list = alt_abs.checked_sub(feature_list_offset)?;
            let rel_u16 = u16::try_from(rel_to_feature_list).ok()?;
            substitutions.push((feat_idx, rel_u16));
        }
        return Some(FeatureVarPatch::BakeSubstitutions {
            feature_list_offset,
            substitutions,
        });
    }

    if has_unknown_condition {
        return Some(FeatureVarPatch::CompactRecords {
            fv_offset,
            kept_records,
        });
    }
    None
}

fn apply_table_patch(table: &mut [u8], patch: FeatureVarPatch) -> Option<()> {
    match patch {
        FeatureVarPatch::CompactRecords {
            fv_offset,
            kept_records,
        } => {
            let count_bytes = (kept_records.len() as u32).to_be_bytes();
            table
                .get_mut(fv_offset + 4..fv_offset + 8)?
                .copy_from_slice(&count_bytes);
            for (i, rec) in kept_records.iter().enumerate() {
                let start = fv_offset + 8 + i * 8;
                table.get_mut(start..start + 8)?.copy_from_slice(rec);
            }
            Some(())
        }
        FeatureVarPatch::BakeSubstitutions {
            feature_list_offset,
            substitutions,
        } => {
            for (feat_idx, rel_u16) in substitutions {
                let off_pos = feature_list_offset + 2 + feat_idx * 6 + 4;
                table
                    .get_mut(off_pos..off_pos + 2)?
                    .copy_from_slice(&rel_u16.to_be_bytes());
            }
            table.get_mut(10..14)?.copy_from_slice(&0u32.to_be_bytes());
            Some(())
        }
    }
}

pub(super) fn sfnt_table_directory(sfnt: &[u8], collection_index: u32) -> Option<usize> {
    if sfnt.starts_with(b"ttcf") {
        let count = read_be_u32(sfnt, 8)?;
        if collection_index >= count {
            return None;
        }
        Some(read_be_u32(sfnt, 12 + collection_index as usize * 4)? as usize)
    } else if collection_index == 0 {
        Some(0)
    } else {
        None
    }
}

/// Position of the directory record for `tag`.
pub(super) fn table_record(sfnt: &[u8], dir_offset: usize, tag: [u8; 4]) -> Option<usize> {
    let num_tables = usize::from(read_be_u16(sfnt, dir_offset + 4)?);
    (0..num_tables)
        .map(|i| dir_offset + 12 + i * 16)
        .find(|&rec| sfnt.get(rec..rec + 4) == Some(tag.as_slice()))
}

fn find_table_range(sfnt: &[u8], dir_offset: usize, tag: [u8; 4]) -> Option<(usize, usize)> {
    let rec = table_record(sfnt, dir_offset, tag)?;
    let offset = read_be_u32(sfnt, rec + 8)? as usize;
    let length = read_be_u32(sfnt, rec + 12)? as usize;
    (offset.checked_add(length)? <= sfnt.len()).then_some((offset, length))
}
