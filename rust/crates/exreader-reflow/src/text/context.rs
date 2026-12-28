// SPDX-License-Identifier: MIT
//! Contextual lookups used to classify Indic consonants.
//!
//! An Indic shaper finds the base of a syllable by asking whether `blwf` and
//! related features would substitute a virama and consonant pair. HarfRust
//! does not match `SequenceContextFormat3` subtables in that query, so a final
//! Bengali Ra became the base instead of a Ra-phala. The subtables have an
//! exact `SequenceContextFormat1` equivalent, which the query does match.
use std::collections::BTreeSet;

use skrifa::raw::tables::layout::CoverageTable;
use skrifa::raw::{FontData, FontRead as _};

use super::variation::{Bytes, sfnt_table_directory, table_record};
use super::{SkrifaFontRef, Tag};

/// Features queried by the shaper before it reorders a syllable.
const QUERIED_FEATURES: [&[u8; 4]; 5] = [b"rphf", b"pref", b"blwf", b"pstf", b"vatu"];
/// Longest glyph sequence in such a query.
const MAX_INPUT: usize = 3;
/// Expanded rules per subtable. Larger subtables are left unchanged.
const MAX_RULES: usize = 1024;
const MAX_SUBTABLES: usize = 4096;
const CONTEXT: usize = 5;
const EXTENSION: usize = 7;

/// A subtable position in GSUB and the data that replaces it.
struct Replacement {
    at: usize,
    data: Vec<u8>,
}

/// Return a copy of `sfnt` in which the queried features no longer depend on
/// `SequenceContextFormat3`, or `None` when the font needs no change.
pub(super) fn normalize_queried_contexts(sfnt: &[u8], collection_index: u32) -> Option<Vec<u8>> {
    let font = SkrifaFontRef::from_index(sfnt, collection_index).ok()?;
    let table = font.table_data(Tag::new(b"GSUB"))?;
    let gsub = Bytes(table.as_bytes());
    let queried = queried_lookups(gsub)?;
    if queried.is_empty() {
        return None;
    }

    let list_at = gsub.word(8)?;
    let list = gsub.tail(list_at)?;
    let mut out = gsub.0.to_vec();
    let mut changed = false;
    for &index in &queried {
        if index >= list.word(0)? {
            continue;
        }
        let lookup_at = list_at + list.word(2 + 2 * index)?;
        let Some(replacements) = plan_lookup(gsub, lookup_at) else {
            continue;
        };
        if replacements.is_empty() || shares_subtable(gsub, list_at, lookup_at, &replacements)? {
            continue;
        }
        // Subtable offsets have 16 bits. An extension record reaches the end
        // of the table, and fits in the header of the subtable it replaces.
        out.get_mut(lookup_at..lookup_at + 2)?
            .copy_from_slice(&(EXTENSION as u16).to_be_bytes());
        for Replacement { at, data } in replacements {
            out.resize(out.len().next_multiple_of(4), 0);
            let distance = u32::try_from(out.len() - at).ok()?;
            let record = out.get_mut(at..at + 8)?;
            record[..2].copy_from_slice(&1u16.to_be_bytes());
            record[2..4].copy_from_slice(&(CONTEXT as u16).to_be_bytes());
            record[4..].copy_from_slice(&distance.to_be_bytes());
            out.extend_from_slice(&data);
        }
        changed = true;
    }
    changed.then(|| replace_gsub(sfnt, collection_index, &out))?
}

fn queried_lookups(gsub: Bytes<'_>) -> Option<BTreeSet<usize>> {
    let features = gsub.at(6)?;
    let mut lookups = BTreeSet::new();
    for i in 0..features.word(0)? {
        let record = 2 + 6 * i;
        let tag = features.0.get(record..record + 4)?;
        if !QUERIED_FEATURES.iter().any(|t| t.as_slice() == tag) {
            continue;
        }
        let feature = features.at(record + 4)?;
        for j in 0..feature.word(2)? {
            lookups.insert(feature.word(4 + 2 * j)?);
        }
    }
    Some(lookups)
}

/// Plan the replacement of every subtable of one lookup. A lookup has a single
/// type, so mixed formats are left alone (`None`).
fn plan_lookup(gsub: Bytes<'_>, lookup_at: usize) -> Option<Vec<Replacement>> {
    let lookup = gsub.tail(lookup_at)?;
    let kind = lookup.word(0)?;
    if !matches!(kind, CONTEXT | EXTENSION) {
        return None;
    }
    let count = lookup.word(4)?;
    if count > MAX_SUBTABLES {
        return None;
    }
    (0..count)
        .map(|i| {
            let at = lookup_at + lookup.word(6 + 2 * i)?;
            let mut subtable = gsub.tail(at)?;
            if kind == EXTENSION {
                if subtable.word(2)? != CONTEXT {
                    return None;
                }
                subtable = subtable.far(4)?;
            }
            Some(Replacement {
                at,
                data: expand_format3(subtable)?,
            })
        })
        .collect()
}

/// Whether another lookup also points at one of the replaced subtables.
fn shares_subtable(
    gsub: Bytes<'_>,
    list_at: usize,
    lookup_at: usize,
    replacements: &[Replacement],
) -> Option<bool> {
    let list = gsub.tail(list_at)?;
    for i in 0..list.word(0)? {
        let other_at = list_at + list.word(2 + 2 * i)?;
        if other_at == lookup_at {
            continue;
        }
        let other = gsub.tail(other_at)?;
        for j in 0..other.word(4)? {
            let at = other_at + other.word(6 + 2 * j)?;
            if replacements.iter().any(|r| r.at == at) {
                return Some(true);
            }
        }
    }
    Some(false)
}

/// Encode a `SequenceContextFormat3` subtable as `SequenceContextFormat1`.
fn expand_format3(subtable: Bytes<'_>) -> Option<Vec<u8>> {
    if subtable.word(0)? != 3 {
        return None;
    }
    let inputs = subtable.word(2)?;
    let actions = subtable.word(4)?;
    if !(2..=MAX_INPUT).contains(&inputs) {
        return None;
    }
    let first = coverage(subtable.at(6)?)?;
    let mut sequences: Vec<Vec<u16>> = vec![Vec::new()];
    for i in 1..inputs {
        let glyphs = coverage(subtable.at(6 + 2 * i)?)?;
        if sequences.len().checked_mul(glyphs.len())? > MAX_RULES {
            return None;
        }
        sequences = sequences
            .iter()
            .flat_map(|prefix| {
                glyphs.iter().map(|&glyph| {
                    let mut sequence = prefix.clone();
                    sequence.push(glyph);
                    sequence
                })
            })
            .collect();
    }
    let records_at = 6 + 2 * inputs;
    let records = subtable.0.get(records_at..records_at + 4 * actions)?;

    // Every first glyph shares one rule set, stored after the coverage table.
    let coverage_at = 6 + 2 * first.len();
    let rules_at = coverage_at + 4 + 2 * first.len();
    let rule_len = 4 + 2 * (inputs - 1) + records.len();
    let mut words = vec![1, coverage_at, first.len()];
    words.extend(std::iter::repeat_n(rules_at, first.len()));
    words.extend([1, first.len()]);
    words.extend(first.iter().copied().map(usize::from));
    words.push(sequences.len());
    words.extend((0..sequences.len()).map(|i| 2 + 2 * sequences.len() + i * rule_len));
    let mut out = Vec::with_capacity(2 * words.len() + sequences.len() * rule_len);
    push_words(&mut out, words)?;
    for sequence in sequences {
        push_words(&mut out, [inputs, actions])?;
        push_words(&mut out, sequence.into_iter().map(usize::from))?;
        out.extend_from_slice(records);
    }
    Some(out)
}

fn push_words(out: &mut Vec<u8>, words: impl IntoIterator<Item = usize>) -> Option<()> {
    for word in words {
        out.extend_from_slice(&u16::try_from(word).ok()?.to_be_bytes());
    }
    Some(())
}

fn coverage(table: Bytes<'_>) -> Option<Vec<u16>> {
    // The reader iterates over the complete part of a damaged table.
    let record = match table.word(0)? {
        1 => 2,
        2 => 6,
        _ => return None,
    };
    table.0.get(..4 + record * table.word(2)?)?;
    let coverage = CoverageTable::read(FontData::new(table.0)).ok()?;
    let glyphs: Vec<u16> = coverage
        .iter()
        .take(MAX_RULES + 1)
        .map(|glyph| glyph.to_u32() as u16)
        .collect();
    (glyphs.len() <= MAX_RULES).then_some(glyphs)
}

/// Append `gsub` to a copy of the font and point its table record there.
fn replace_gsub(sfnt: &[u8], collection_index: u32, gsub: &[u8]) -> Option<Vec<u8>> {
    let directory = sfnt_table_directory(sfnt, collection_index)?;
    let record = table_record(sfnt, directory, *b"GSUB")?;
    let offset = sfnt.len().next_multiple_of(4);
    let mut out = Vec::with_capacity(offset + gsub.len());
    out.extend_from_slice(sfnt);
    out.resize(offset, 0);
    out.extend_from_slice(gsub);
    let range = out.get_mut(record + 8..record + 16)?;
    range[..4].copy_from_slice(&u32::try_from(offset).ok()?.to_be_bytes());
    range[4..].copy_from_slice(&u32::try_from(gsub.len()).ok()?.to_be_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(values: &[u16]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    /// One coverage per input glyph, with an action on the first position.
    fn format3() -> Vec<u8> {
        words(&[
            3, 2, 1, 14, 20, 0, 33, // header, coverage offsets and action
            1, 1, 70, // virama
            2, 1, 90, 91, 0, // consonant range
        ])
    }

    #[test]
    fn expands_coverages_to_equivalent_rules() {
        let out = expand_format3(Bytes(&format3())).unwrap();
        assert_eq!(
            out,
            words(&[
                1, 8, 1, 14, // header with one rule set
                1, 1, 70, // coverage
                2, 6, 16, // rule offsets
                2, 1, 90, 0, 33, // first rule
                2, 1, 91, 0, 33, // second rule
            ])
        );
    }

    #[test]
    fn leaves_other_and_damaged_subtables_unchanged() {
        let mut other = format3();
        other[1] = 2;
        assert!(expand_format3(Bytes(&other)).is_none());
        let good = format3();
        for len in 0..good.len() {
            assert!(expand_format3(Bytes(&good[..len])).is_none(), "{len}");
        }
        // A coverage of every glyph would expand past the rule limit.
        let mut large = format3();
        large[24..28].copy_from_slice(&[0, 0, 0xff, 0xff]);
        assert!(expand_format3(Bytes(&large)).is_none());
    }
}
