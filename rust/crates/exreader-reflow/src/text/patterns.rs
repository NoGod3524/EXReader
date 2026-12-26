// SPDX-License-Identifier: MIT
//! Liang pattern matching with original UTF-8 boundary provenance. Expansion
//! during case folding never introduces a new source break or replacement edge.
use super::*;
use exreader_core::error::{Stage, poll_control};
use icu_casemap::{CaseMapper, CaseMapperBorrowed};
use icu_locale_core::LanguageIdentifier;
use unicode_normalization::char::{canonical_combining_class, compose, decompose_canonical};

const EDGE: u32 = 0x11_0000;
const WORD_SCALARS: usize = 256;
const MAX_PATTERN: usize = 128;
const MAX_PATTERNS: usize = 262_144;
const MAX_TRIE_NODES: usize = 1024 * 1024;
const MAX_NOHYPHEN: usize = 64;
const WORK_LIMIT: usize = 64 * 1024 * 1024;
const COMPOUND_BYTES: usize = 1024 * 1024;

fn malformed() -> Error {
    Error::format("Invalid hyphenation pattern or replacement")
}
fn limit() -> Error {
    Error::limit("Hyphenation dictionary or work limit exceeded")
}

fn is_discretionary_control(ch: char) -> bool {
    let cp = ch as u32;
    cp < 32 || (0x7f..=0x9f).contains(&cp) || cp == 0x2028 || cp == 0x2029
}

struct Work<'a, 'c> {
    control: Option<&'a Control<'c>>,
    done: usize,
}
impl Work<'_, '_> {
    fn step(&mut self, count: usize) -> Result<()> {
        if count > WORK_LIMIT - self.done {
            return Err(Error::limit("Hyphenation work limit exceeded"));
        }
        if self.done / 1024 != (self.done + count) / 1024 {
            check_cancelled(self.control)?;
        }
        self.done += count;
        Ok(())
    }
}

pub(super) fn language(tag: &str) -> Result<String> {
    if tag.len() > 255 {
        return Err(Error::argument("Invalid hyphenation language tag"));
    }
    if !tag.is_empty() {
        for (idx, part) in tag.split('-').enumerate() {
            if part.is_empty() {
                return Err(Error::argument("Invalid hyphenation language tag"));
            }
            let valid = if idx == 0 {
                part.bytes().all(|b| b.is_ascii_alphabetic())
            } else {
                part.bytes().all(|b| b.is_ascii_alphanumeric())
            };
            if !valid {
                return Err(Error::argument("Invalid hyphenation language tag"));
            }
        }
    }
    Ok(tag.to_ascii_lowercase())
}

#[derive(Clone, Copy)]
struct NormalScalar {
    cp: char,
    first: usize,
    last: usize,
}

fn normalize_nfc(input: &[NormalScalar], work: &mut Work<'_, '_>) -> Result<Vec<NormalScalar>> {
    if input.len() > 4096 {
        return Err(Error::limit(
            "Canonical normalization scalar limit exceeded",
        ));
    }
    check_cancelled(work.control)?;
    let mut out = Vec::with_capacity(input.len());
    let mut parts = Vec::with_capacity(4);
    for &item in input {
        parts.clear();
        decompose_canonical(item.cp, |c| parts.push(c));
        if out.len() + parts.len() > 16384 {
            return Err(Error::limit(
                "Canonical normalization output buffer exceeded",
            ));
        }
        for &cp in &parts {
            let cc = canonical_combining_class(cp);
            let mut k = out.len();
            out.push(NormalScalar {
                cp,
                first: item.first,
                last: item.last,
            });
            while k > 0 && cc != 0 && canonical_combining_class(out[k - 1].cp) > cc {
                work.step(1)?;
                out.swap(k, k - 1);
                k -= 1;
            }
            work.step(1)?;
        }
    }
    let mut n = 0usize;
    let mut starter: Option<usize> = None;
    let mut last_cc = 0u8;
    for i in 0..out.len() {
        let cur = out[i];
        let cc = canonical_combining_class(cur.cp);
        let composed = starter.and_then(|s| {
            if last_cc == 0 || last_cc < cc {
                compose(out[s].cp, cur.cp)
            } else {
                None
            }
        });
        if let Some(ch) = composed {
            let s = starter.unwrap();
            out[s].cp = ch;
            out[s].first = out[s].first.min(cur.first);
            out[s].last = out[s].last.max(cur.last);
        } else {
            if cc == 0 {
                starter = Some(n);
            }
            out[n] = cur;
            n += 1;
            last_cc = cc;
        }
        work.step(1)?;
    }
    out.truncate(n);
    check_cancelled(work.control)?;
    Ok(out)
}

fn fold_char(
    cm: CaseMapperBorrowed<'_>,
    ch: char,
    turkic: bool,
    out: &mut Vec<NormalScalar>,
    first: usize,
    last: usize,
) {
    if ch.is_ascii() {
        let folded = if turkic && ch == 'I' {
            '\u{0131}'
        } else {
            ch.to_ascii_lowercase()
        };
        out.push(NormalScalar {
            cp: folded,
            first,
            last,
        });
        return;
    }
    if turkic && ch == '\u{0130}' {
        out.push(NormalScalar {
            cp: 'i',
            first,
            last,
        });
        return;
    }
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    let folded = if turkic {
        cm.fold_turkic_string(s)
    } else {
        cm.fold_string(s)
    };
    for c in folded.chars() {
        out.push(NormalScalar { cp: c, first, last });
    }
}

fn canonical_mapped(
    input: &[NormalScalar],
    turkic: bool,
    work: &mut Work<'_, '_>,
) -> Result<Vec<NormalScalar>> {
    if input.iter().all(|s| s.cp.is_ascii()) {
        let mut out = Vec::with_capacity(input.len());
        for &s in input {
            let cp = if turkic && s.cp == 'I' {
                '\u{0131}'
            } else {
                s.cp.to_ascii_lowercase()
            };
            out.push(NormalScalar {
                cp,
                first: s.first,
                last: s.last,
            });
        }
        work.step(input.len())?;
        return Ok(out);
    }
    let nfc1 = normalize_nfc(input, work)?;
    let cm = CaseMapper::new();
    let mut folded = Vec::with_capacity(nfc1.len());
    for s in nfc1 {
        fold_char(cm, s.cp, turkic, &mut folded, s.first, s.last);
        if folded.len() > 16384 {
            return Err(Error::limit("Canonical folding scalar limit exceeded"));
        }
    }
    normalize_nfc(&folded, work)
}

fn canonical_fold(
    input: &[char],
    turkic: bool,
    work: &mut Work<'_, '_>,
) -> Result<Vec<NormalScalar>> {
    if input.iter().all(char::is_ascii) {
        let mut out = Vec::with_capacity(input.len());
        for (i, &ch) in input.iter().enumerate() {
            let cp = if turkic && ch == 'I' {
                '\u{0131}'
            } else {
                ch.to_ascii_lowercase()
            };
            out.push(NormalScalar {
                cp,
                first: i,
                last: i + 1,
            });
        }
        work.step(input.len())?;
        return Ok(out);
    }
    let scratch: Vec<NormalScalar> = input
        .iter()
        .enumerate()
        .map(|(i, &cp)| NormalScalar {
            cp,
            first: i,
            last: i + 1,
        })
        .collect();
    canonical_mapped(&scratch, turkic, work)
}

/// A boundary survives only if every output on each side came exclusively from
/// that original side.
fn mapped_boundaries(items: &[NormalScalar], originals: usize) -> Vec<Option<usize>> {
    let mut map = vec![None; originals + 1];
    let mut suffix = vec![originals; items.len() + 1];
    for i in (0..items.len()).rev() {
        suffix[i] = items[i].first.min(suffix[i + 1]);
    }
    let mut high = 0usize;
    for i in 0..=items.len() {
        if high == suffix[i] && high <= originals {
            map[high] = Some(i);
        }
        if i < items.len() {
            high = high.max(items[i].last);
        }
    }
    map
}

fn ordinary(point: usize) -> HyphenBreak {
    HyphenBreak {
        point,
        start: point,
        end: point,
        before: String::new(),
        after: String::new(),
    }
}

fn plain(b: &HyphenBreak) -> bool {
    b.start == b.point && b.end == b.point && b.before.is_empty() && b.after.is_empty()
}

pub(super) fn check_text(before: &str, after: &str) -> Result<()> {
    if before.len() + after.len() > 512 {
        return Err(Error::limit("Discretionary text exceeds 512 bytes"));
    }
    if before.chars().count() + after.chars().count() > 128 {
        return Err(Error::limit("Discretionary text exceeds 128 scalars"));
    }
    if before
        .chars()
        .chain(after.chars())
        .any(is_discretionary_control)
    {
        return Err(Error::format("Control character in discretionary text"));
    }
    Ok(())
}

pub(super) fn validate(word: &str, boundaries: &[u8], items: &mut [HyphenBreak]) -> Result<()> {
    if items.len() > 255 {
        return Err(limit());
    }
    items.sort_by_key(|b| b.point);
    let edge = |i: usize| i == 0 || i == word.len() || (boundaries[i] & BOUNDARY_GRAPHEME) != 0;
    let mut prev = 0;
    let mut size = std::mem::size_of_val(items);
    for b in items {
        if b.point <= prev
            || b.point >= word.len()
            || b.start > b.point
            || b.point > b.end
            || b.end > word.len()
            || !edge(b.point)
            || !edge(b.start)
            || !edge(b.end)
        {
            return Err(malformed());
        }
        check_text(&b.before, &b.after)?;
        size += b.before.len() + b.after.len() + 2;
        prev = b.point;
    }
    if size > 256 * 1024 {
        return Err(limit());
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Rewrite {
    first: usize,
    last: usize,
    before: String,
    after: String,
}

impl Rewrite {
    fn text_bytes(&self) -> usize {
        self.before.len() + self.after.len() + 2
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum NodeChange {
    Rewrite(Rewrite),
    Conflict,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Choice<'a> {
    Plain,
    Rewrite {
        first: usize,
        last: usize,
        before: &'a str,
        after: &'a str,
    },
    Conflict,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ResolvedChoice {
    Plain,
    Rewrite {
        first: usize,
        last: usize,
        before: String,
        after: String,
    },
    Conflict,
}

#[derive(Default)]
struct Node {
    edges: Vec<(u32, u32)>,
    values: Vec<u8>,
    changes: Vec<(u16, NodeChange)>,
}

#[derive(Default)]
struct Trie {
    nodes: Vec<Node>,
    has_changes: bool,
}

fn parse_change(spec: &str, letters: &[char], weights: &[u8]) -> Result<(usize, Rewrite)> {
    let count = letters.len();
    let base = usize::from(count > 0 && letters[0] == '.');
    let end = count - usize::from(count > 0 && letters[count - 1] == '.');
    if end < base {
        return Err(Error::format("Discretionary pattern has no source letters"));
    }
    let bytes = spec.as_bytes();
    let mut equal = None;
    let mut comma = bytes.len();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b',' {
            comma = i;
            break;
        }
        if b == b'=' {
            if equal.is_some() {
                return Err(Error::format("Multiple discretionary separators"));
            }
            equal = Some(i);
        }
    }
    let equal = equal.ok_or_else(|| Error::format("Missing discretionary separator"))?;
    let (start, cut) = if comma < bytes.len() {
        let mut values = [0usize; 2];
        let mut field = 0usize;
        let mut digits = 0usize;
        for &b in &bytes[comma + 1..] {
            if b == b',' && field == 0 && digits > 0 {
                field = 1;
                digits = 0;
                continue;
            }
            if !b.is_ascii_digit() || values[field] > 128 {
                return Err(Error::format("Invalid discretionary range number"));
            }
            values[field] = values[field] * 10 + usize::from(b - b'0');
            digits += 1;
        }
        if field == 0 || digits == 0 || values[0] == 0 || values[0] > 129 || values[1] > 128 {
            return Err(Error::format("Invalid discretionary range"));
        }
        (values[0], values[1])
    } else {
        (1, end - base)
    };
    let first = base + start - 1;
    if first > end || cut > end - first {
        return Err(Error::format("Discretionary range outside pattern"));
    }
    let last = first + cut;
    let mut point = None;
    for (i, &w) in weights.iter().enumerate().take(last + 1).skip(first) {
        if (w & 1) != 0 {
            if point.is_some() {
                return Err(Error::format("Multiple odd weights in discretionary range"));
            }
            point = Some(i);
        }
    }
    let point = point.ok_or_else(|| Error::format("No odd weight in discretionary range"))?;
    let before = &spec[..equal];
    let after = &spec[equal + 1..comma];
    check_text(before, after)?;
    Ok((
        point,
        Rewrite {
            first,
            last,
            before: before.to_owned(),
            after: after.to_owned(),
        },
    ))
}

impl Trie {
    fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        token: &str,
        turkic: bool,
        total_nodes: &mut usize,
        work: &mut Work<'_, '_>,
        mem: &mut usize,
        budget: usize,
        sdk_errors: bool,
    ) -> Result<bool> {
        let (raw, repl) = token
            .split_once('/')
            .map_or((token, None), |(a, b)| (a, Some(b)));
        let mut letters = Vec::with_capacity(raw.len().min(MAX_PATTERN));
        let mut original = [0u8; MAX_PATTERN + 1];
        let mut digit = false;
        for ch in raw.chars() {
            if ch.is_ascii_digit() {
                if digit {
                    return Err(Error::format("Adjacent hyphenation weights"));
                }
                original[letters.len()] = ch as u8 - b'0';
                digit = true;
                continue;
            }
            digit = false;
            if matches!(ch, '\\' | '{' | '}' | '=') {
                return Err(if sdk_errors {
                    Error::unsupported("Raw TeX commands are unsupported")
                } else {
                    malformed()
                });
            }
            if (ch as u32) < 0x20 || ch as u32 == 0x7f || letters.len() == MAX_PATTERN {
                return Err(Error::limit("Invalid or overlong hyphenation pattern"));
            }
            letters.push(ch);
        }
        if letters.is_empty() {
            return Err(Error::format("Hyphenation pattern has no letters"));
        }
        let mut change = if let Some(spec) = repl {
            Some(parse_change(spec, &letters, &original[..=letters.len()])?)
        } else {
            None
        };
        let normalized = canonical_fold(&letters, turkic, work)?;
        let n = normalized.len();
        let map = mapped_boundaries(&normalized, letters.len());
        let mut scores = vec![0u8; n + 1];
        for (i, &w) in original[..=letters.len()].iter().enumerate() {
            if let Some(m) = map[i]
                && w > scores[m]
            {
                scores[m] = w;
            }
        }
        let mut non_ascii_rewrite = false;
        if let Some((ref mut point, ref mut rw)) = change {
            let (Some(mp), Some(mf), Some(ml)) = (map[*point], map[rw.first], map[rw.last]) else {
                return Err(Error::format(
                    "Discretionary range cuts a canonical source span",
                ));
            };
            *point = mp;
            rw.first = mf;
            rw.last = ml;
            non_ascii_rewrite = !rw.before.is_ascii() || !rw.after.is_ascii();
        }
        if self.nodes.is_empty() {
            if *total_nodes >= MAX_TRIE_NODES {
                return Err(Error::limit(
                    "Hyphenation dictionary exceeds one million trie nodes",
                ));
            }
            *total_nodes += 1;
            self.nodes.push(Node::default());
            *mem += size_of::<Node>();
            if *mem > budget {
                return Err(Error::limit("Hyphenation dictionary byte budget exceeded"));
            }
        }
        let mut node = 0usize;
        for s in &normalized {
            let key = if s.cp == '.' { EDGE } else { s.cp as u32 };
            let edges = &self.nodes[node].edges;
            match edges.binary_search_by_key(&key, |&(k, _)| k) {
                Ok(idx) => {
                    work.step(idx + 1)?;
                    node = edges[idx].1 as usize;
                }
                Err(idx) => {
                    if *total_nodes >= MAX_TRIE_NODES {
                        return Err(Error::limit(
                            "Hyphenation dictionary exceeds one million trie nodes",
                        ));
                    }
                    work.step(idx + 1)?;
                    let next = self.nodes.len();
                    *total_nodes += 1;
                    self.nodes[node].edges.insert(idx, (key, next as u32));
                    self.nodes.push(Node::default());
                    *mem += size_of::<Node>() + size_of::<(u32, u32)>();
                    if *mem > budget {
                        return Err(Error::limit("Hyphenation dictionary byte budget exceeded"));
                    }
                    node = next;
                }
            }
        }
        let target = &mut self.nodes[node];
        if change.is_some() || !target.changes.is_empty() {
            let change_pos = change.as_ref().map(|(p, _)| *p);
            for (i, &score) in scores.iter().enumerate() {
                let old = target.values.get(i).copied().unwrap_or(0);
                if score == 0 || score < old {
                    continue;
                }
                let replacing = change_pos == Some(i);
                let existing_idx = target
                    .changes
                    .iter()
                    .position(|(p, _)| usize::from(*p) == i);
                if !replacing {
                    if let Some(idx) = existing_idx {
                        if let NodeChange::Rewrite(rw) = &target.changes[idx].1 {
                            *mem -= rw.text_bytes();
                        }
                        target.changes.remove(idx);
                        *mem -= size_of::<(u16, NodeChange)>();
                    }
                    continue;
                }
                let (_, rw) = change.take().unwrap();
                if score == old {
                    if let Some(idx) = existing_idx
                        && let NodeChange::Rewrite(existing_rw) = &target.changes[idx].1
                        && *existing_rw != rw
                    {
                        *mem -= existing_rw.text_bytes();
                        target.changes[idx].1 = NodeChange::Conflict;
                    }
                    continue;
                }
                let added_bytes = rw.text_bytes();
                if let Some(idx) = existing_idx {
                    let old_bytes = match &target.changes[idx].1 {
                        NodeChange::Rewrite(old_rw) => old_rw.text_bytes(),
                        NodeChange::Conflict => 0,
                    };
                    let next_mem = *mem - old_bytes + added_bytes;
                    if next_mem > budget {
                        return Err(Error::limit(
                            "Discretionary dictionary byte budget exceeded",
                        ));
                    }
                    *mem = next_mem;
                    target.changes[idx].1 = NodeChange::Rewrite(rw);
                } else {
                    let delta = size_of::<(u16, NodeChange)>() + added_bytes;
                    if delta > budget.saturating_sub(*mem) {
                        return Err(Error::limit(
                            "Discretionary dictionary byte budget exceeded",
                        ));
                    }
                    *mem += delta;
                    target.changes.push((i as u16, NodeChange::Rewrite(rw)));
                }
                self.has_changes = true;
            }
        }
        if target.values.is_empty() {
            if scores.len() > budget.saturating_sub(*mem) {
                return Err(Error::limit("Hyphenation dictionary byte budget exceeded"));
            }
            *mem += scores.len();
            target.values = scores;
        } else {
            for (v, &s) in target.values.iter_mut().zip(&scores) {
                if s > *v {
                    *v = s;
                }
            }
        }
        work.step(n + 1)?;
        Ok(non_ascii_rewrite)
    }

    fn overlay<'a>(
        &'a self,
        word: &[u32],
        track_choices: bool,
        work: &mut Work<'_, '_>,
    ) -> Result<(Vec<u8>, Vec<Choice<'a>>)> {
        let len = word.len();
        let mut scores = vec![0u8; len + 3];
        let mut choices = if track_choices {
            vec![Choice::Plain; len + 3]
        } else {
            Vec::new()
        };
        if self.nodes.is_empty() {
            return Ok((scores, choices));
        }
        for i in 0..len + 2 {
            let mut node = 0usize;
            for j in i..len + 2 {
                let cp = if j == 0 || j == len + 1 {
                    EDGE
                } else {
                    word[j - 1]
                };
                let edges = &self.nodes[node].edges;
                let mut lo = 0usize;
                let mut hi = edges.len();
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    if edges[mid].0 < cp {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                    work.step(1)?;
                }
                if lo == edges.len() || edges[lo].0 != cp {
                    break;
                }
                node = edges[lo].1 as usize;
                let current = &self.nodes[node];
                if !current.values.is_empty() {
                    let values = &current.values;
                    if track_choices {
                        for (k, &value) in values.iter().enumerate() {
                            if value == 0 || value < scores[i + k] {
                                continue;
                            }
                            let mut candidate = Choice::Plain;
                            if (value & 1) != 0 && !current.changes.is_empty() {
                                for (pt, ch) in &current.changes {
                                    work.step(1)?;
                                    if usize::from(*pt) == k {
                                        candidate = match ch {
                                            NodeChange::Conflict => Choice::Conflict,
                                            NodeChange::Rewrite(rw) => {
                                                if i + rw.first >= 1 && i + rw.last <= len + 1 {
                                                    Choice::Rewrite {
                                                        first: i + rw.first - 1,
                                                        last: i + rw.last - 1,
                                                        before: &rw.before,
                                                        after: &rw.after,
                                                    }
                                                } else {
                                                    Choice::Plain
                                                }
                                            }
                                        };
                                        break;
                                    }
                                }
                            }
                            if value > scores[i + k] {
                                scores[i + k] = value;
                                choices[i + k] = candidate;
                            } else if (value & 1) != 0 && value == scores[i + k] {
                                choices[i + k] = match (&choices[i + k], candidate) {
                                    (Choice::Plain, _) | (_, Choice::Plain) => Choice::Plain,
                                    (Choice::Conflict, _) | (_, Choice::Conflict) => {
                                        Choice::Conflict
                                    }
                                    (
                                        Choice::Rewrite {
                                            first: f1,
                                            last: l1,
                                            before: b1,
                                            after: a1,
                                        },
                                        Choice::Rewrite {
                                            first: f2,
                                            last: l2,
                                            before: b2,
                                            after: a2,
                                        },
                                    ) => {
                                        if *f1 == f2 && *l1 == l2 && *b1 == b2 && *a1 == a2 {
                                            Choice::Rewrite {
                                                first: f2,
                                                last: l2,
                                                before: b2,
                                                after: a2,
                                            }
                                        } else {
                                            Choice::Conflict
                                        }
                                    }
                                };
                            }
                        }
                    } else {
                        for (k, &value) in values.iter().enumerate() {
                            if value > scores[i + k] {
                                scores[i + k] = value;
                            }
                        }
                    }
                    work.step(values.len())?;
                }
            }
        }
        Ok((scores, choices))
    }
}

#[derive(Default)]
struct Level {
    trie: Trie,
    left: usize,
    right: usize,
    compound_left: usize,
    compound_right: usize,
    nohyphen: Vec<Vec<u32>>,
}

impl Level {
    fn clear_nohyphen(&mut self, mem: &mut usize) {
        for seq in self.nohyphen.drain(..) {
            *mem -= seq.len() * size_of::<u32>() + size_of::<Vec<u32>>();
        }
    }

    fn set_nohyphen(
        &mut self,
        spec: &str,
        turkic: bool,
        work: &mut Work<'_, '_>,
        mem: &mut usize,
        budget: usize,
    ) -> Result<()> {
        self.clear_nohyphen(mem);
        for item in spec.split(',') {
            if item.is_empty() {
                return Err(Error::format("Empty NOHYPHEN sequence"));
            }
            if self.nohyphen.len() == MAX_NOHYPHEN {
                return Err(Error::limit("NOHYPHEN exceeds 64 sequences"));
            }
            let mut scalars = Vec::with_capacity(item.len().min(MAX_PATTERN));
            for ch in item.chars() {
                let cp = ch as u32;
                if cp < 32 || cp == 127 {
                    return Err(Error::format("Control character in NOHYPHEN"));
                }
                if scalars.len() == MAX_PATTERN {
                    return Err(Error::limit("NOHYPHEN sequence exceeds 128 scalars"));
                }
                scalars.push(ch);
            }
            let normalized = canonical_fold(&scalars, turkic, work)?;
            let seq: Vec<u32> = normalized.into_iter().map(|s| s.cp as u32).collect();
            let delta = seq.len() * size_of::<u32>() + size_of::<Vec<u32>>();
            if delta > budget.saturating_sub(*mem) {
                return Err(Error::limit("NOHYPHEN byte budget exceeded"));
            }
            *mem += delta;
            self.nohyphen.push(seq);
        }
        Ok(())
    }
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

fn next_token(bytes: &[u8], at: &mut usize) -> Option<(usize, usize)> {
    while *at < bytes.len() {
        let b = bytes[*at];
        if is_space(b) {
            *at += 1;
            continue;
        }
        if b == b'%' || b == b'#' {
            while *at < bytes.len() && bytes[*at] != b'\n' {
                *at += 1;
            }
            continue;
        }
        break;
    }
    if *at == bytes.len() {
        return None;
    }
    let first = *at;
    while *at < bytes.len() && !is_space(bytes[*at]) && bytes[*at] != b'%' && bytes[*at] != b'#' {
        *at += 1;
    }
    Some((first, *at))
}

pub(super) struct PatternDict {
    pub(super) directional_rewrite: bool,
    left_override: usize,
    right_override: usize,
    explicit_levels: bool,
    levels: [Level; 2],
    turkic: bool,
}

impl PatternDict {
    pub(super) fn rewrites(&self) -> bool {
        self.levels.iter().any(|level| level.trie.has_changes)
    }

    pub(super) fn parse(
        input: &HyphenPatternInput,
        key: &str,
        control: Option<&Control<'_>>,
        mem: &mut usize,
        budget: usize,
        sdk_errors: bool,
    ) -> Result<Self> {
        let turkic = matches!(key.split('-').next(), Some("tr" | "az"));
        let mut d = Self {
            directional_rewrite: false,
            left_override: input.left_min as usize,
            right_override: input.right_min as usize,
            explicit_levels: false,
            levels: Default::default(),
            turkic,
        };
        let base_mem = size_of::<Self>() + key.len();
        if base_mem > budget.saturating_sub(*mem) {
            return Err(Error::limit("Hyphenation dictionary byte budget exceeded"));
        }
        *mem += base_mem;
        let text = &input.patterns;
        let bytes = text.as_bytes();
        let mut at = if bytes.starts_with(b"\xef\xbb\xbf") {
            3
        } else {
            0
        };
        let mut level = 0usize;
        let mut header = true;
        let mut patterns = 0usize;
        let mut total_nodes = 0usize;
        let mut work = Work { control, done: 0 };
        while let Some((first, end)) = next_token(bytes, &mut at) {
            poll_control(control, Stage::Read, at as u64, bytes.len() as u64)?;
            let tok = &text[first..end];
            if header && tok == "UTF-8" {
                header = false;
                continue;
            }
            if header
                && (tok.starts_with("UTF-")
                    || tok.starts_with("ISO8859")
                    || tok == "KOI8-R"
                    || tok == "KOI8-U")
            {
                return Err(Error::unsupported(
                    "Only UTF-8 hyphenation dictionaries are supported",
                ));
            }
            header = false;
            if let Some(field) = [
                "LEFTHYPHENMIN",
                "RIGHTHYPHENMIN",
                "COMPOUNDLEFTHYPHENMIN",
                "COMPOUNDRIGHTHYPHENMIN",
            ]
            .iter()
            .position(|&k| k == tok)
            {
                let Some((vf, ve)) = next_token(bytes, &mut at) else {
                    return Err(Error::format("Missing or invalid HYPHENMIN value"));
                };
                let val = &text[vf..ve];
                if val.len() > 2 {
                    return Err(Error::format("Missing or invalid HYPHENMIN value"));
                }
                let mut number = 0usize;
                for b in val.bytes() {
                    if !b.is_ascii_digit() {
                        return Err(Error::format("Invalid HYPHENMIN number"));
                    }
                    number = number * 10 + usize::from(b - b'0');
                }
                if number > 64 {
                    return Err(Error::limit("Hyphenation edge minimum exceeds 64"));
                }
                let cur = &mut d.levels[level];
                match field {
                    0 => cur.left = number,
                    1 => cur.right = number,
                    2 => cur.compound_left = number,
                    _ => cur.compound_right = number,
                }
                continue;
            }
            if tok == "NEXTLEVEL" {
                if level != 0 {
                    return Err(Error::format("Only two hyphenation levels are supported"));
                }
                level = 1;
                continue;
            }
            if tok == "NOHYPHEN" {
                let mut next = at;
                while next < bytes.len() && matches!(bytes[next], b' ' | b'\t') {
                    next += 1;
                }
                if next == bytes.len() || matches!(bytes[next], b'\r' | b'\n' | b'%' | b'#') {
                    d.levels[level].clear_nohyphen(mem);
                    continue;
                }
                let (nf, ne) = next_token(bytes, &mut at).unwrap();
                d.levels[level].set_nohyphen(&text[nf..ne], turkic, &mut work, mem, budget)?;
                continue;
            }
            if tok.starts_with("COMPOUND") || tok == "NEXTWORD" {
                return Err(Error::unsupported("Unknown compound dictionary directive"));
            }
            patterns += 1;
            if patterns > MAX_PATTERNS {
                return Err(Error::limit("More than 262144 hyphenation patterns"));
            }
            match d.levels[level].trie.add(
                tok,
                turkic,
                &mut total_nodes,
                &mut work,
                mem,
                budget,
                sdk_errors,
            ) {
                Ok(non_ascii) => d.directional_rewrite |= non_ascii,
                Err(err) => {
                    return Err(Error::new(
                        err.status,
                        format!("Pattern at byte {first}: {}", err.message),
                    ));
                }
            }
        }
        d.explicit_levels = level != 0;
        if !d.explicit_levels {
            d.levels.swap(0, 1);
            d.levels[0] = Level::default();
            d.levels[0].left = d.levels[1].left;
            d.levels[0].right = d.levels[1].right;
            d.levels[0].compound_left = if d.levels[1].compound_left != 0 {
                d.levels[1].compound_left
            } else if d.levels[1].left != 0 {
                d.levels[1].left
            } else if !sdk_errors && input.left_min == 1 {
                1
            } else {
                3
            };
            d.levels[0].compound_right = if d.levels[1].compound_right != 0 {
                d.levels[1].compound_right
            } else if d.levels[1].right != 0 {
                d.levels[1].right
            } else if !sdk_errors && input.right_min == 1 {
                1
            } else {
                3
            };
            for sep in ["1-1", "1'1", "1\u{2013}1", "1\u{2019}1"] {
                d.levels[0].trie.add(
                    sep,
                    turkic,
                    &mut total_nodes,
                    &mut work,
                    mem,
                    budget,
                    sdk_errors,
                )?;
            }
            d.levels[0].set_nohyphen("-,',\u{2013},\u{2019}", turkic, &mut work, mem, budget)?;
        }
        Ok(d)
    }

    pub(super) fn query(
        &self,
        language: &str,
        word: &str,
        boundaries: &[u8],
        policy: HyphenCasePolicy,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<HyphenBreak>> {
        let mut scalars = Vec::with_capacity(word.len().min(WORD_SCALARS));
        let mut offsets = Vec::with_capacity(word.len().min(WORD_SCALARS) + 1);
        for (i, ch) in word.char_indices() {
            offsets.push(i);
            scalars.push(ch);
        }
        offsets.push(word.len());
        let count = scalars.len();
        let mut graphemes = vec![0usize; count + 1];
        for i in 0..count {
            graphemes[i + 1] =
                graphemes[i] + usize::from((boundaries[offsets[i]] & BOUNDARY_GRAPHEME) != 0);
        }
        let root = &self.levels[0];
        let left = if self.left_override != 0 {
            self.left_override
        } else if root.left != 0 {
            root.left
        } else {
            2
        };
        let right = if self.right_override != 0 {
            self.right_override
        } else if root.right != 0 {
            root.right
        } else {
            2
        };
        let mut work = Work { control, done: 0 };
        if self.explicit_levels && root.trie.has_changes {
            self.query_compound(
                language, word, &scalars, &offsets, boundaries, &graphemes, left, right, policy,
                &mut work,
            )
        } else {
            self.query_match(
                language, word, &scalars, &offsets, boundaries, &graphemes, left, right, policy,
                &mut work,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn query_match(
        &self,
        language: &str,
        word_str: &str,
        scalars: &[char],
        offsets: &[usize],
        boundaries: &[u8],
        graphemes: &[usize],
        left: usize,
        right: usize,
        policy: HyphenCasePolicy,
        work: &mut Work<'_, '_>,
    ) -> Result<Vec<HyphenBreak>> {
        let count = scalars.len();
        let root = &self.levels[0];
        let normalized = canonical_fold(scalars, self.turkic, work)?;
        let n = normalized.len();
        let folded_at = mapped_boundaries(&normalized, count);
        let mut word = Vec::with_capacity(n);
        let mut has_separator = false;
        for s in &normalized {
            let cp = s.cp as u32;
            word.push(cp);
            has_separator |= matches!(s.cp, '-' | '\'' | '\u{2013}' | '\u{2019}');
        }
        let mut selected = vec![false; count + 1];
        let mut chosen = vec![ResolvedChoice::Plain; count + 1];
        let track_leaf = self.levels[1].trie.has_changes;
        if (!self.explicit_levels && !has_separator)
            || (root.trie.is_empty() && root.nohyphen.is_empty())
        {
            let (scores, choices) = self.levels[1].trie.overlay(&word, track_leaf, work)?;
            for i in 1..count {
                if let Some(fi) = folded_at[i]
                    && graphemes[i] >= left
                    && graphemes[count] - graphemes[i] >= right
                    && (scores[fi + 1] & 1) != 0
                {
                    selected[i] = true;
                    if track_leaf {
                        chosen[i] = resolve_choice_from_folded(&folded_at, &choices[fi + 1], 0);
                    }
                }
            }
            return publish_selected(
                language, word_str, offsets, count, boundaries, graphemes, left, right, policy,
                &selected, &chosen,
            );
        }
        let mut original_at = vec![None; n + 1];
        for i in 0..=count {
            if let Some(fi) = folded_at[i]
                && (boundaries[offsets[i]] & BOUNDARY_GRAPHEME) != 0
            {
                original_at[fi] = Some(i);
            }
        }
        original_at[0] = Some(0);
        original_at[n] = Some(count);
        let mut pending = Vec::with_capacity(16);
        pending.push((0usize, n));
        while let Some((first, last)) = pending.pop() {
            let (scores, _) = root.trie.overlay(&word[first..last], false, work)?;
            let mut begin = first;
            let mut split = false;
            for i in first + 1..last {
                if let Some(orig) = original_at[i]
                    && (scores[i - first + 1] & 1) != 0
                {
                    if pending.len() == WORD_SCALARS {
                        return Err(Error::limit("Compound part work queue exceeded"));
                    }
                    selected[orig] = true;
                    chosen[orig] = ResolvedChoice::Plain;
                    pending.push((begin, i));
                    begin = i;
                    split = true;
                }
            }
            if split {
                if pending.len() == WORD_SCALARS {
                    return Err(Error::limit("Compound part work queue exceeded"));
                }
                pending.push((begin, last));
                continue;
            }
            let (scores, choices) =
                self.levels[1]
                    .trie
                    .overlay(&word[first..last], track_leaf, work)?;
            let first_orig = original_at[first].unwrap();
            let last_orig = original_at[last].unwrap();
            for i in first + 1..last {
                if let Some(orig) = original_at[i]
                    && (scores[i - first + 1] & 1) != 0
                    && (first == 0 || graphemes[orig] - graphemes[first_orig] >= root.compound_left)
                    && (last == n || graphemes[last_orig] - graphemes[orig] >= root.compound_right)
                {
                    selected[orig] = true;
                    if track_leaf {
                        chosen[orig] =
                            resolve_choice_from_folded(&folded_at, &choices[i - first + 1], first);
                    }
                }
            }
        }
        apply_nohyphen(&root.nohyphen, &word, &original_at, &mut selected, work)?;
        publish_selected(
            language, word_str, offsets, count, boundaries, graphemes, left, right, policy,
            &selected, &chosen,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn query_compound(
        &self,
        language: &str,
        word_str: &str,
        source: &[char],
        offsets: &[usize],
        boundaries: &[u8],
        graphemes: &[usize],
        left: usize,
        right: usize,
        policy: HyphenCasePolicy,
        work: &mut Work<'_, '_>,
    ) -> Result<Vec<HyphenBreak>> {
        struct Tail {
            start: usize,
            text: String,
        }
        #[derive(Clone, Copy)]
        struct Part {
            first: usize,
            last: usize,
            tail: Option<usize>,
        }
        struct View {
            word: Vec<u32>,
            original_at: Vec<Option<usize>>,
        }
        let build_view = |part: Part, tails: &[Tail], work: &mut Work<'_, '_>| -> Result<View> {
            let prefix = part
                .tail
                .map_or(part.last, |ti| tails[ti].start)
                .max(part.first);
            let mut scratch = Vec::with_capacity(part.last.saturating_sub(part.first) + 8);
            for (i, &cp) in source.iter().enumerate().take(prefix).skip(part.first) {
                scratch.push(NormalScalar {
                    cp,
                    first: i,
                    last: i + 1,
                });
            }
            if let Some(ti) = part.tail {
                for cp in tails[ti].text.chars() {
                    scratch.push(NormalScalar {
                        cp,
                        first: prefix,
                        last: part.last,
                    });
                }
            }
            let mapped = canonical_mapped(&scratch, self.turkic, work)?;
            let mut folded = mapped_boundaries(&mapped, part.last);
            folded[part.first] = Some(0);
            folded[part.last] = Some(mapped.len());
            let mut original_at = vec![None; mapped.len() + 1];
            for i in part.first..=part.last {
                if let Some(fi) = folded[i]
                    && (i == part.first
                        || i == part.last
                        || (boundaries[offsets[i]] & BOUNDARY_GRAPHEME) != 0)
                {
                    original_at[fi] = Some(i);
                }
            }
            let mut word = Vec::with_capacity(mapped.len());
            let mut folded_str = String::with_capacity(mapped.len());
            for s in &mapped {
                word.push(s.cp as u32);
                folded_str.push(s.cp);
            }
            if !folded_str.is_empty() {
                let mut g_edges = vec![false; mapped.len() + 1];
                let mut byte_to_char = vec![usize::MAX; folded_str.len() + 1];
                for (ci, (bi, _)) in folded_str.char_indices().enumerate() {
                    byte_to_char[bi] = ci;
                }
                byte_to_char[folded_str.len()] = mapped.len();
                for bi in GraphemeClusterSegmenter::new().segment_str(&folded_str) {
                    let ci = byte_to_char[bi];
                    if ci <= mapped.len() {
                        g_edges[ci] = true;
                    }
                }
                for (ci, slot) in original_at.iter_mut().enumerate().take(mapped.len()) {
                    if !g_edges[ci] {
                        *slot = None;
                    }
                }
            }
            original_at[0] = Some(part.first);
            original_at[mapped.len()] = Some(part.last);
            work.step(mapped.len() + 1)?;
            Ok(View { word, original_at })
        };

        let count = source.len();
        let root = &self.levels[0];
        let track_leaf = self.levels[1].trie.has_changes;
        let mut selected = vec![false; count + 1];
        let mut chosen = vec![ResolvedChoice::Plain; count + 1];
        let mut pending = Vec::with_capacity(16);
        let mut tails: Vec<Tail> = Vec::new();
        let mut heap_bytes = 0usize;
        pending.push(Part {
            first: 0,
            last: count,
            tail: None,
        });
        while let Some(part) = pending.pop() {
            let view = build_view(part, &tails, work)?;
            let vlen = view.word.len();
            let (scores, choices) = root.trie.overlay(&view.word, true, work)?;
            let mut cuts: Vec<(usize, ResolvedChoice)> = Vec::new();
            for i in 1..vlen {
                if let Some(point) = view.original_at[i]
                    && (scores[i + 1] & 1) != 0
                {
                    if point <= part.first || point >= part.last {
                        continue;
                    }
                    let choice = resolve_compound_choice(&view.original_at, &choices[i + 1], point);
                    selected[point] = true;
                    chosen[point] = choice.clone();
                    cuts.push((point, choice));
                }
            }
            if cuts.is_empty() {
                let (scores, choices) =
                    self.levels[1].trie.overlay(&view.word, track_leaf, work)?;
                for i in 1..vlen {
                    if let Some(point) = view.original_at[i]
                        && (scores[i + 1] & 1) != 0
                    {
                        if point <= part.first || point >= part.last {
                            continue;
                        }
                        if (part.first == 0
                            || graphemes[point] - graphemes[part.first] >= root.compound_left)
                            && (part.last == count
                                || graphemes[part.last] - graphemes[point] >= root.compound_right)
                        {
                            selected[point] = true;
                            chosen[point] = if track_leaf {
                                resolve_compound_choice(&view.original_at, &choices[i + 1], point)
                            } else {
                                ResolvedChoice::Plain
                            };
                        }
                    }
                }
                continue;
            }
            let mut begin = part.first;
            for (point, choice) in cuts {
                let mut tail = None;
                if let ResolvedChoice::Rewrite {
                    first,
                    last,
                    before,
                    after,
                } = choice
                {
                    let cased_before = if policy == HyphenCasePolicy::Word
                        && (first != point
                            || last != point
                            || !before.is_empty()
                            || !after.is_empty())
                    {
                        preserve_case_before(
                            language,
                            word_str,
                            offsets[first],
                            offsets[last],
                            &before,
                            &after,
                        )?
                    } else {
                        before
                    };
                    let same =
                        compound_same(source, first, point, &cased_before, self.turkic, work)?;
                    if !same {
                        let bytes = size_of::<Tail>() + cased_before.len();
                        if tails.len() == WORD_SCALARS || bytes > COMPOUND_BYTES - heap_bytes {
                            return Err(Error::limit("Compound context byte budget exceeded"));
                        }
                        let ti = tails.len();
                        tails.push(Tail {
                            start: first.max(begin),
                            text: cased_before,
                        });
                        heap_bytes += bytes;
                        tail = Some(ti);
                    }
                }
                if pending.len() == WORD_SCALARS {
                    return Err(Error::limit("Compound part work queue exceeded"));
                }
                pending.push(Part {
                    first: begin,
                    last: point,
                    tail,
                });
                begin = point;
            }
            if pending.len() == WORD_SCALARS {
                return Err(Error::limit("Compound part work queue exceeded"));
            }
            pending.push(Part {
                first: begin,
                last: part.last,
                tail: part.tail,
            });
        }
        if !root.nohyphen.is_empty() {
            let view = build_view(
                Part {
                    first: 0,
                    last: count,
                    tail: None,
                },
                &tails,
                work,
            )?;
            apply_nohyphen(
                &root.nohyphen,
                &view.word,
                &view.original_at,
                &mut selected,
                work,
            )?;
        }
        publish_selected(
            language, word_str, offsets, count, boundaries, graphemes, left, right, policy,
            &selected, &chosen,
        )
    }
}

fn resolve_choice_from_folded(
    folded_at: &[Option<usize>],
    choice: &Choice<'_>,
    part_offset: usize,
) -> ResolvedChoice {
    match choice {
        Choice::Plain => ResolvedChoice::Plain,
        Choice::Conflict => ResolvedChoice::Conflict,
        Choice::Rewrite {
            first,
            last,
            before,
            after,
        } => {
            let target_first = part_offset + *first;
            let target_last = part_offset + *last;
            let orig_first = folded_at.iter().position(|&f| f == Some(target_first));
            let orig_last = folded_at.iter().position(|&f| f == Some(target_last));
            match (orig_first, orig_last) {
                (Some(of), Some(ol)) => ResolvedChoice::Rewrite {
                    first: of,
                    last: ol,
                    before: (*before).to_owned(),
                    after: (*after).to_owned(),
                },
                _ => ResolvedChoice::Conflict,
            }
        }
    }
}

fn resolve_compound_choice(
    original_at: &[Option<usize>],
    choice: &Choice<'_>,
    point: usize,
) -> ResolvedChoice {
    match choice {
        Choice::Plain => ResolvedChoice::Plain,
        Choice::Conflict => ResolvedChoice::Conflict,
        Choice::Rewrite {
            first,
            last,
            before,
            after,
        } => {
            let Some(Some(of)) = original_at.get(*first) else {
                return ResolvedChoice::Conflict;
            };
            let Some(Some(ol)) = original_at.get(*last) else {
                return ResolvedChoice::Conflict;
            };
            if *of > point || *ol < point {
                return ResolvedChoice::Conflict;
            }
            ResolvedChoice::Rewrite {
                first: *of,
                last: *ol,
                before: (*before).to_owned(),
                after: (*after).to_owned(),
            }
        }
    }
}

fn compound_same(
    source: &[char],
    first: usize,
    last: usize,
    text: &str,
    turkic: bool,
    work: &mut Work<'_, '_>,
) -> Result<bool> {
    let text_chars: Vec<char> = text.chars().collect();
    let expected = canonical_fold(&text_chars, turkic, work)?;
    let actual = canonical_fold(&source[first..last], turkic, work)?;
    if expected.len() != actual.len() {
        return Ok(false);
    }
    Ok(expected.iter().zip(&actual).all(|(a, b)| a.cp == b.cp))
}

fn apply_nohyphen(
    nohyphen: &[Vec<u32>],
    word: &[u32],
    original_at: &[Option<usize>],
    selected: &mut [bool],
    work: &mut Work<'_, '_>,
) -> Result<()> {
    for seq in nohyphen {
        if seq.len() > word.len() {
            continue;
        }
        for j in 0..=word.len() - seq.len() {
            let mut k = 0;
            while k < seq.len() && word[j + k] == seq[k] {
                k += 1;
            }
            work.step(k + 1)?;
            if k == seq.len() {
                if let Some(orig) = original_at[j] {
                    selected[orig] = false;
                }
                if let Some(orig) = original_at[j + k] {
                    selected[orig] = false;
                }
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn publish_selected(
    language: &str,
    word: &str,
    offsets: &[usize],
    count: usize,
    boundaries: &[u8],
    graphemes: &[usize],
    left: usize,
    right: usize,
    policy: HyphenCasePolicy,
    selected: &[bool],
    chosen: &[ResolvedChoice],
) -> Result<Vec<HyphenBreak>> {
    let mut out = Vec::new();
    for i in 1..count {
        if !selected[i] || graphemes[i] < left || graphemes[count] - graphemes[i] < right {
            continue;
        }
        let pt = offsets[i];
        if (boundaries[pt] & BOUNDARY_GRAPHEME) == 0 || (boundaries[pt] & BOUNDARY_GLUE) != 0 {
            continue;
        }
        match &chosen[i] {
            ResolvedChoice::Plain => out.push(ordinary(pt)),
            ResolvedChoice::Conflict => {}
            ResolvedChoice::Rewrite {
                first,
                last,
                before,
                after,
            } => {
                if *first > i
                    || *last < i
                    || *last > count
                    || (*first > 0 && (boundaries[offsets[*first]] & BOUNDARY_GRAPHEME) == 0)
                    || (*last < count && (boundaries[offsets[*last]] & BOUNDARY_GRAPHEME) == 0)
                {
                    continue;
                }
                let mut item = HyphenBreak {
                    point: pt,
                    start: offsets[*first],
                    end: offsets[*last],
                    before: before.clone(),
                    after: after.clone(),
                };
                if policy == HyphenCasePolicy::Word && !plain(&item) {
                    preserve_case(language, word, &mut item)?;
                }
                out.push(item);
            }
        }
    }
    Ok(out)
}

fn preserve_case_before(
    language: &str,
    word: &str,
    start: usize,
    end: usize,
    before: &str,
    after: &str,
) -> Result<String> {
    let cased = |ch: &char| ch.is_lowercase() || ch.is_uppercase();
    let mut chars = word.chars().filter(cased);
    let Some(first) = chars.next() else {
        return Ok(before.to_owned());
    };
    let upper = first.is_uppercase() && chars.clone().all(char::is_uppercase);
    if !upper && !chars.all(char::is_lowercase) {
        return Ok(before.to_owned());
    }
    let title = !upper && first.is_uppercase();
    let lang = language
        .split('-')
        .next()
        .unwrap_or("und")
        .parse::<LanguageIdentifier>()
        .unwrap_or(icu_locale_core::langid!("und"));
    let cm = CaseMapper::new();
    let prefix = word[..start].chars().any(|ch| cased(&ch));
    let suffix = word[end..].chars().any(|ch| cased(&ch));
    let mut context = String::new();
    if prefix {
        context.push('a');
    }
    context.push_str(before);
    context.push('\u{034f}');
    context.push_str(after);
    if suffix {
        context.push('a');
    }
    let changed = if upper {
        cm.uppercase_to_string(&context, &lang)
    } else if title {
        cm.titlecase_segment_with_only_case_data_to_string(
            &context,
            &lang,
            icu_casemap::options::TitlecaseOptions::default(),
        )
    } else {
        cm.lowercase_to_string(&context, &lang)
    };
    let body = &changed[usize::from(prefix)..changed.len() - usize::from(suffix)];
    let (cased_before, _) = body.split_once('\u{034f}').ok_or_else(malformed)?;
    if cased_before.len() > 1536 || cased_before.chars().count() > 384 {
        return Err(Error::limit(
            "Cased compound stem exceeds 1536 bytes / 384 scalars",
        ));
    }
    Ok(cased_before.to_owned())
}

fn preserve_case(language: &str, word: &str, b: &mut HyphenBreak) -> Result<()> {
    let cased = |ch: &char| ch.is_lowercase() || ch.is_uppercase();
    let mut chars = word.chars().filter(cased);
    let Some(first) = chars.next() else {
        return Ok(());
    };
    let upper = first.is_uppercase() && chars.clone().all(char::is_uppercase);
    if !upper && !chars.all(char::is_lowercase) {
        return Ok(());
    }
    let title = !upper && first.is_uppercase();
    let lang = language
        .split('-')
        .next()
        .unwrap_or("und")
        .parse::<LanguageIdentifier>()
        .unwrap_or(icu_locale_core::langid!("und"));
    let cm = CaseMapper::new();
    // Include neighboring letters as context so final sigma and dotted I
    // follow the changed spelling. A case-ignorable delimiter tracks the split.
    let prefix = word[..b.start].chars().any(|ch| cased(&ch));
    if title && !prefix {
        for (_, g) in grapheme_indices(&word[b.end..]) {
            let inserted = b.before.chars().chain(b.after.chars()).any(|ch| cased(&ch));
            b.after.push_str(g);
            b.end += g.len();
            if g.chars().any(|ch| cased(&ch)) {
                if !inserted
                    || word[..b.start].chars().all(|ch| !cased(&ch))
                        && word[b.end - g.len()..b.end].chars().any(char::is_uppercase)
                {
                    break;
                }
                b.after.truncate(b.after.len() - g.len());
                b.end -= g.len();
                break;
            }
        }
    }
    let suffix = word[b.end..].chars().any(|ch| cased(&ch));
    let mut context = String::new();
    if prefix {
        context.push('a');
    }
    context.push_str(&b.before);
    context.push('\u{034f}');
    context.push_str(&b.after);
    if suffix {
        context.push('a');
    }
    let changed = if upper {
        cm.uppercase_to_string(&context, &lang)
    } else if title {
        cm.titlecase_segment_with_only_case_data_to_string(
            &context,
            &lang,
            icu_casemap::options::TitlecaseOptions::default(),
        )
    } else {
        cm.lowercase_to_string(&context, &lang)
    };
    let body = &changed[usize::from(prefix)..changed.len() - usize::from(suffix)];
    let (before, after) = body.split_once('\u{034f}').ok_or_else(malformed)?;
    check_text(before, after)?;
    b.before = before.to_owned();
    b.after = after.to_owned();
    Ok(())
}
