// SPDX-License-Identifier: MIT
//! Liang pattern matching with original UTF-8 boundary provenance. Expansion
//! during case folding never introduces a new source break or replacement edge.
use super::*;
use exreader_core::error::{Stage, poll_control};
use icu_casemap::CaseMapper;
use icu_locale_core::LanguageIdentifier;

const MAX_PATTERN: usize = 128;
fn malformed() -> Error {
    Error::format("Invalid hyphenation pattern or replacement")
}
fn limit() -> Error {
    Error::limit("Hyphenation dictionary or work limit exceeded")
}

pub(super) fn language(tag: &str) -> Result<String> {
    if !tag.is_empty()
        && (tag.len() > 255
            || tag.split('-').any(|part| {
                part.is_empty()
                    || part.len() > 8
                    || !part.bytes().all(|b| b.is_ascii_alphanumeric())
            }))
    {
        return Err(Error::argument("Invalid hyphenation language tag"));
    }
    Ok(tag.to_ascii_lowercase())
}

fn fold(s: &str, turkic: bool) -> String {
    if s.is_ascii() && !turkic {
        return s.to_ascii_lowercase();
    }
    let n = s.nfc().collect::<String>();
    let cm = CaseMapper::new();
    let folded = if turkic {
        cm.fold_turkic_string(&n)
    } else {
        cm.fold_string(&n)
    };
    folded.nfc().collect()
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
    if before.len() + after.len() > 512 || before.chars().count() + after.chars().count() > 128 {
        return Err(limit());
    }
    if before.chars().chain(after.chars()).any(char::is_control) {
        return Err(malformed());
    }
    Ok(())
}
pub(super) fn validate(word: &str, items: &mut [HyphenBreak]) -> Result<()> {
    if items.len() > 255 {
        return Err(limit());
    }
    items.sort_by_key(|b| b.point);
    let mut edges = vec![false; word.len() + 1];
    for (i, _) in grapheme_indices(word) {
        edges[i] = true;
    }
    edges[word.len()] = true;
    let mut prev = 0;
    let mut size = std::mem::size_of_val(items);
    for b in items {
        if b.point <= prev
            || b.point >= word.len()
            || b.start > b.point
            || b.point > b.end
            || b.end > word.len()
            || ![b.point, b.start, b.end].iter().all(|&i| edges[i])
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

#[derive(Debug)]
struct Rule {
    position: usize,
    weight: u8,
    rewrite: Option<Rewrite>,
}
#[derive(Debug)]
struct Rewrite {
    start: usize,
    end: usize,
    before: String,
    after: String,
}
#[derive(Default)]
struct Node {
    edges: BTreeMap<char, usize>,
    rules: Vec<Rule>,
}
#[derive(Default)]
struct Trie {
    nodes: Vec<Node>,
}
impl Trie {
    fn add(&mut self, token: &str, turkic: bool, mem: &mut usize, sdk_errors: bool) -> Result<()> {
        let (token, repl) = token
            .split_once('/')
            .map_or((token, None), |(a, b)| (a, Some(b)));
        if token.contains(['\\', '{', '}', '=']) {
            return Err(if sdk_errors {
                Error::unsupported("Raw TeX commands are unsupported")
            } else {
                malformed()
            });
        }
        if token.is_empty() {
            return Err(malformed());
        }
        let mut letters = String::new();
        let mut positions = Vec::new();
        let mut digit = false;
        for ch in token.chars() {
            if ch.is_ascii_digit() {
                if digit {
                    return Err(malformed());
                }
                digit = true;
                if ch != '0' {
                    positions.push((letters.len(), ch as u8 - b'0'));
                }
            } else {
                digit = false;
                letters.push(ch);
            }
        }
        if letters.is_empty() {
            return Err(malformed());
        }
        if letters.chars().count() > MAX_PATTERN {
            return Err(limit());
        }
        let normalized = fold(&letters, turkic);
        let mut node = 0;
        if self.nodes.is_empty() {
            self.nodes.push(Node::default());
            *mem += size_of::<Node>();
        }
        for ch in normalized.chars() {
            node = if let Some(&next) = self.nodes[node].edges.get(&ch) {
                next
            } else {
                if self.nodes[node].edges.len() >= 16384 {
                    return Err(limit());
                }
                let next = self.nodes.len();
                self.nodes[node].edges.insert(ch, next);
                self.nodes.push(Node::default());
                *mem += size_of::<Node>() + size_of::<(char, usize)>();
                next
            };
        }
        let boundary = |i: usize| -> Option<usize> {
            let left = fold(&letters[..i], turkic);
            if !normalized.starts_with(&left) {
                return None;
            }
            Some(left.chars().count())
        };
        let mut replacement = if let Some(spec) = repl {
            let mut parts = spec.split(',');
            let (before, after) = parts
                .next()
                .and_then(|v| v.split_once('='))
                .ok_or_else(malformed)?;
            if after.contains('=')
                || spec.contains('/')
                || positions.iter().filter(|(_, v)| v % 2 == 1).count() != 1
            {
                return Err(malformed());
            }
            check_text(before, after)?;
            let unanchored = letters.trim_matches('.');
            let mut offsets = unanchored
                .char_indices()
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            offsets.push(unanchored.len());
            let parse = |value: &str| value.parse::<usize>().map_err(|_| malformed());
            let (start, cut) = match (parts.next(), parts.next(), parts.next()) {
                (None, None, None) => (0, offsets.len() - 1),
                (Some(s), Some(c), None) => {
                    (parse(s)?.checked_sub(1).ok_or_else(malformed)?, parse(c)?)
                }
                _ => return Err(malformed()),
            };
            let shift = usize::from(letters.starts_with('.'));
            let first = shift + offsets.get(start).ok_or_else(malformed)?;
            let last = shift
                + offsets
                    .get(start.checked_add(cut).ok_or_else(malformed)?)
                    .ok_or_else(malformed)?;
            let at = positions
                .iter()
                .find(|(_, v)| v % 2 == 1)
                .ok_or_else(malformed)?
                .0;
            if first > at || at > last || boundary(at).is_none() {
                return Err(malformed());
            }
            *mem += before.len() + after.len() + 2;
            Some(Rewrite {
                start: boundary(first).ok_or_else(malformed)?,
                end: boundary(last).ok_or_else(malformed)?,
                before: before.to_owned(),
                after: after.to_owned(),
            })
        } else {
            None
        };
        for (at, weight) in positions {
            if let Some(position) = boundary(at) {
                self.nodes[node].rules.push(Rule {
                    position,
                    weight,
                    rewrite: if weight % 2 == 1 {
                        replacement.take()
                    } else {
                        None
                    },
                });
                *mem += size_of::<Rule>();
            }
        }
        Ok(())
    }
    fn matches(&self, word: &Segment, control: Option<&Control<'_>>) -> Result<Vec<Hit>> {
        if self.nodes.is_empty() {
            return Ok(Vec::new());
        }
        let mut text = Vec::with_capacity(word.text.len() + 2);
        text.push('.');
        text.extend_from_slice(&word.text);
        text.push('.');
        let mut hits: BTreeMap<usize, Hit> = BTreeMap::new();
        for start in 0..text.len() {
            if start % 16 == 0 {
                check_cancelled(control)?;
            }
            let mut node = 0;
            for ch in &text[start..] {
                let Some(&child) = self.nodes[node].edges.get(ch) else {
                    break;
                };
                node = child;
                let edge = |offset: usize| -> Option<usize> {
                    word.edges
                        .get((start + offset).checked_sub(1)?)
                        .copied()
                        .flatten()
                };
                for rule in &self.nodes[node].rules {
                    let Some(point) = edge(rule.position) else {
                        continue;
                    };
                    if point <= word.start || point >= word.end {
                        continue;
                    }
                    let mut item = Some(ordinary(point));
                    if let Some(repl) = &rule.rewrite {
                        let (Some(a), Some(b)) = (edge(repl.start), edge(repl.end)) else {
                            continue;
                        };
                        item = Some(HyphenBreak {
                            point,
                            start: a,
                            end: b,
                            before: repl.before.clone(),
                            after: repl.after.clone(),
                        });
                    }
                    let hit = hits.entry(point).or_insert(Hit {
                        point,
                        weight: 0,
                        item: None,
                    });
                    if rule.weight > hit.weight
                        || rule.weight == hit.weight && item.as_ref().is_some_and(plain)
                    {
                        hit.weight = rule.weight;
                        hit.item = item;
                    } else if rule.weight == hit.weight
                        && item != hit.item
                        && !hit.item.as_ref().is_some_and(plain)
                    {
                        hit.item = None;
                    }
                }
            }
        }
        Ok(hits.into_values().filter(|h| h.weight % 2 == 1).collect())
    }
}
struct Hit {
    point: usize,
    weight: u8,
    item: Option<HyphenBreak>,
}
struct Segment {
    text: Vec<char>,
    edges: Vec<Option<usize>>,
    start: usize,
    end: usize,
}
impl Segment {
    fn new(text: &str, start: usize, turkic: bool) -> Self {
        let mut part = Self {
            text: Vec::new(),
            edges: vec![Some(start)],
            start,
            end: start + text.len(),
        };
        for (i, g) in grapheme_indices(text) {
            part.text.extend(fold(g, turkic).chars());
            part.edges.resize(part.text.len() + 1, None);
            part.edges[part.text.len()] = Some(start + i + g.len());
        }
        part
    }
    fn child(&self, left: &Hit, right: &Hit, turkic: bool) -> Option<Self> {
        let edge = |pos| self.edges.iter().position(|p| *p == Some(pos));
        // Preserve a matching spelling on either side of the compound
        // boundary. A dictionary may repeat unchanged context in a rewrite,
        // even with a zero-width cut. Only changed letters are virtual.
        let mut prefix = fold(left.item.as_ref().map_or("", |b| &b.after), turkic)
            .chars()
            .collect::<Vec<_>>();
        let mut suffix = fold(right.item.as_ref().map_or("", |b| &b.before), turkic)
            .chars()
            .collect::<Vec<_>>();
        let first = if left.point == self.start {
            0
        } else {
            let start = edge(left.point)?;
            if !prefix.is_empty() && self.text[start..].starts_with(&prefix) {
                prefix.clear();
                start
            } else {
                edge(left.item.as_ref().map_or(left.point, |b| b.end))?
            }
        };
        let last = if right.point == self.end {
            self.text.len()
        } else {
            let end = edge(right.point)?;
            if !suffix.is_empty() && self.text[..end].ends_with(&suffix) {
                suffix.clear();
                end
            } else {
                edge(right.item.as_ref().map_or(right.point, |b| b.start))?
            }
        };
        if first >= last {
            return None;
        }
        let mut text = prefix;
        let mut edges = vec![None; text.len()];
        text.extend_from_slice(&self.text[first..last]);
        edges.extend_from_slice(&self.edges[first..=last]);
        text.extend(suffix);
        edges.resize(text.len() + 1, None);
        Some(Self {
            text,
            edges,
            start: left.point,
            end: right.point,
        })
    }
}

pub(super) struct PatternDict {
    pub(super) directional_rewrite: bool,
    minima: [usize; 4],
    rules: [Trie; 2],
    compound: bool,
    no_hyphen: Vec<Vec<char>>,
    turkic: bool,
}
impl PatternDict {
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
            minima: [2, 2, 0, 0],
            rules: Default::default(),
            compound: false,
            no_hyphen: Vec::new(),
            turkic,
        };
        *mem += size_of::<Self>() + key.len();
        let mut inner_minima = [3, 3];
        let mut offset = 0usize;
        for raw in input.patterns.trim_start_matches('\u{feff}').lines() {
            let line = raw.split(['%', '#']).next().unwrap_or_default().trim();
            offset += raw.len() + 1;
            if line.is_empty() || line.eq_ignore_ascii_case("utf-8") {
                continue;
            }
            if line.starts_with("UTF-") || line.starts_with("ISO") {
                return Err(Error::unsupported("Hyphenation dictionaries require UTF-8"));
            }
            let keyword = line.split_whitespace().next().unwrap();
            let value = line[keyword.len()..].trim();
            if let Some(i) = [
                "LEFTHYPHENMIN",
                "RIGHTHYPHENMIN",
                "COMPOUNDLEFTHYPHENMIN",
                "COMPOUNDRIGHTHYPHENMIN",
            ]
            .iter()
            .position(|&k| k == keyword)
            {
                let n = value.parse::<usize>().map_err(|_| malformed())?;
                if n > 64 {
                    return Err(malformed());
                }
                if !d.compound && n != 0 {
                    d.minima[i] = n;
                    if i < 2 {
                        inner_minima[i] = n;
                    }
                }
                continue;
            }
            if keyword == "NOHYPHEN" {
                if d.compound {
                    continue;
                }
                d.no_hyphen.clear();
                if value.is_empty() {
                    continue;
                }
                for v in value.split(',').map(str::trim) {
                    if v.is_empty() {
                        return Err(malformed());
                    }
                    if d.no_hyphen.len() >= 64 || v.chars().count() > 128 {
                        return Err(limit());
                    }
                    let pattern = fold(v, turkic).chars().collect::<Vec<_>>();
                    *mem += pattern.len() * size_of::<char>() + size_of::<Vec<char>>();
                    d.no_hyphen.push(pattern);
                }
                continue;
            }
            for token in line.split_whitespace() {
                if token == "NEXTLEVEL" {
                    if d.compound {
                        return Err(malformed());
                    }
                    d.compound = true;
                    continue;
                }
                if token.starts_with("COMPOUND") || token == "NEXTWORD" {
                    return Err(Error::unsupported("Unknown compound dictionary directive"));
                }
                poll_control(
                    control,
                    Stage::Read,
                    offset.min(input.patterns.len()) as u64,
                    input.patterns.len() as u64,
                )?;
                if let Some((_, rewrite)) = token.split_once('/') {
                    d.directional_rewrite |= !rewrite.is_ascii();
                }
                d.rules[usize::from(d.compound)].add(token, turkic, mem, sdk_errors)?;
                if *mem > budget {
                    return Err(limit());
                }
            }
        }
        if input.left_min > 0 {
            d.minima[0] = input.left_min as usize;
        }
        if input.right_min > 0 {
            d.minima[1] = input.right_min as usize;
        }
        if d.compound {
            for i in 0..2 {
                if d.minima[i + 2] == 0 {
                    d.minima[i + 2] = d.minima[i].min(2);
                }
            }
        } else {
            // SDK input minima override the outer word only. The implicit
            // separator layer takes its inner minima from the file before
            // those overrides are applied.
            for (i, minimum) in inner_minima.into_iter().enumerate() {
                if d.minima[i + 2] == 0 {
                    d.minima[i + 2] = if sdk_errors {
                        minimum
                    } else if d.minima[i] == 1 {
                        1
                    } else {
                        3
                    };
                }
            }
            d.rules.swap(0, 1);
        }
        if *mem > budget {
            return Err(limit());
        }
        Ok(d)
    }

    pub(super) fn query(
        &self,
        language: &str,
        word: &str,
        policy: HyphenCasePolicy,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<HyphenBreak>> {
        let full = Segment::new(word, 0, self.turkic);
        let mut blocked = vec![false; word.len() + 1];
        for pat in &self.no_hyphen {
            for (i, w) in full.text.windows(pat.len()).enumerate() {
                if w == pat.as_slice() {
                    for edge in [i, i + w.len()] {
                        if let Some(pos) = full.edges[edge] {
                            blocked[pos] = true;
                        }
                    }
                }
            }
        }
        let mut pending = Vec::new();
        if self.compound {
            pending.push(full);
        } else {
            let mut begin = 0;
            for (i, ch) in word.char_indices() {
                if matches!(ch, '\'' | '’' | '-' | '–') {
                    if begin < i {
                        pending.push(Segment::new(&word[begin..i], begin, self.turkic));
                    }
                    begin = i + ch.len_utf8();
                }
            }
            if begin < word.len() {
                pending.push(Segment::new(&word[begin..], begin, self.turkic));
            }
        }
        let mut out = Vec::new();
        let [left, right, cl, cr] = self.minima;
        let mut work = 0usize;
        while let Some(part) = pending.pop() {
            check_cancelled(control)?;
            work += part.text.len();
            if work > 512 * 1024 {
                return Err(limit());
            }
            let mut hits = self.rules[0].matches(&part, control)?;
            let internal = !hits.is_empty();
            if internal {
                let sentinel = |point| Hit {
                    point,
                    weight: 0,
                    item: None,
                };
                hits.insert(0, sentinel(part.start));
                hits.push(sentinel(part.end));
                for pair in hits.windows(2) {
                    if let Some(next) = part.child(&pair[0], &pair[1], self.turkic) {
                        pending.push(next);
                    }
                }
            } else {
                hits = self.rules[1].matches(&part, control)?;
            }
            for hit in hits {
                let Some(mut b) = hit.item else {
                    continue;
                };
                if blocked[b.point]
                    || grapheme_indices(&word[..b.point]).count() < left
                    || grapheme_indices(&word[b.point..]).count() < right
                {
                    continue;
                }
                if part.start != 0 && grapheme_indices(&word[part.start..b.point]).count() < cl {
                    continue;
                }
                if part.end != word.len() && grapheme_indices(&word[b.point..part.end]).count() < cr
                {
                    continue;
                }
                if !self.compound {
                    let lm = if part.start == 0 { left } else { left.max(cl) };
                    let rm = if part.end == word.len() {
                        right
                    } else {
                        right.max(cr)
                    };
                    if grapheme_indices(&word[part.start..b.point]).count() < lm
                        || grapheme_indices(&word[b.point..part.end]).count() < rm
                    {
                        continue;
                    }
                }
                if policy == HyphenCasePolicy::Word && !plain(&b) {
                    preserve_case(language, word, &mut b)?;
                }
                out.push(b);
            }
        }
        Ok(out)
    }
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
