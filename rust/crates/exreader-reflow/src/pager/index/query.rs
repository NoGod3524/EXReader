// SPDX-License-Identifier: MIT

//! Candidate selection in posting blocks and verification against the text.

use std::fs::File;
use std::ops::Range;

use exreader_core::error::{Control, Error, Limits, Result, check_cancelled};

use super::filter::{BlockFilters, Filter, features};
use super::text::{POLL_BYTES, PartText, TextWindow, WordHash, is_word, scalar_key, strip_accent};
use super::{BLOCK_BYTES, INDEX_IGNORE_DIACRITICS, POST_BYTES, Post, decode_post, read_at};
use crate::pager::content::{fold_latin1_char, is_combining_diacritic};
use crate::pager::{SEARCH_CASE_SENSITIVE, SEARCH_WHOLE_WORD};

/// Leading needle scalars checked against the postings of a block.
const PROBES: usize = 8;
/// Leading needle scalars checked against the block filters.
const FILTER_SCALARS: usize = 16;

/// Header of a posting block and its position in the file.
#[derive(Clone, Copy)]
pub(super) struct BlockHead {
    /// Offset of the first scalar in the block.
    pub(super) lo: usize,
    /// Offset of the last scalar in the block.
    pub(super) hi: usize,
    pub(super) count: usize,
    pub(super) posts_at: u64,
    pub(super) end: u64,
}

impl BlockHead {
    /// Read the block at `at`, which must end at or before `limit`.
    pub(super) fn read(file: &File, at: u64, limit: u64) -> Result<Option<Self>> {
        let posts_at = at + BLOCK_BYTES as u64;
        if posts_at > limit {
            return Ok(None);
        }
        let mut raw = [0; BLOCK_BYTES];
        read_at(file, at, &mut raw, "Cannot read index block")?;
        let [lo, hi, count] = super::decode_values(&raw);
        if count == 0
            || lo > hi
            || hi > Limits::MAX_TEXT as u64
            || count > (limit - posts_at) / POST_BYTES as u64
        {
            return Ok(None);
        }
        Ok(Some(Self {
            lo: lo as usize,
            hi: hi as usize,
            count: count as usize,
            posts_at,
            end: posts_at + count * POST_BYTES as u64,
        }))
    }
}

/// Validated needle and flags. Holds no storage proportional to the needle.
pub(super) struct Query<'a> {
    needle: &'a str,
    case_sensitive: bool,
    whole_word: bool,
    ignore_marks: bool,
    /// The C SDK uses positional posting offsets for all-CJK queries until
    /// a requested offset falls beyond the block containing the first hit.
    positional_cjk: bool,
    /// Hash of the needle when only complete word tokens can match.
    word: Option<u64>,
    /// Matching posting keys at all needle positions prove a match.
    exact: bool,
}

/// Result of comparing a candidate with the postings.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Evidence {
    Mismatch,
    /// The text has to be compared.
    Possible,
    Match,
}

/// Postings available for the block being searched.
pub(super) struct Block<'a> {
    pub(super) file: &'a File,
    pub(super) head: BlockHead,
    pub(super) posts: Posts<'a>,
}

/// Source of the postings.
pub(super) enum Posts<'a> {
    /// The complete block.
    All(&'a [[u8; POST_BYTES]]),
    /// Consecutive postings that include all those of the anchor.
    Pages(&'a [[u8; POST_BYTES]], Anchor),
    /// The block exceeds the workspace and is read from the file.
    Disk,
}

/// Token whose postings lead to the candidates.
#[derive(Clone)]
pub(super) struct Anchor {
    key: u64,
    /// Distance from the candidate start to the token.
    shift: usize,
    /// Postings to read.
    pub(super) range: Range<usize>,
}

impl Block<'_> {
    fn count(&self) -> usize {
        match &self.posts {
            Posts::All(posts) | Posts::Pages(posts, _) => posts.len(),
            Posts::Disk => self.head.count,
        }
    }

    fn post(&self, index: usize) -> Result<Post> {
        if let Posts::All(posts) | Posts::Pages(posts, _) = &self.posts {
            return Ok(decode_post(&posts[index]));
        }
        let mut raw = [0; POST_BYTES];
        let at = self.head.posts_at + (index * POST_BYTES) as u64;
        read_at(self.file, at, &mut raw, "Cannot read index postings")?;
        Ok(decode_post(&raw))
    }

    /// Index of the first posting not ordered before `(key, offset)`.
    fn lower(&self, key: u64, offset: usize) -> Result<usize> {
        let (mut lo, mut hi) = (0, self.count());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.post(mid)? < (key, offset as u64) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        Ok(lo)
    }

    /// Postings of `key` at or after text offset `from`.
    fn run(&self, key: u64, from: usize) -> Result<Range<usize>> {
        Ok(self.lower(key, from)?..self.lower(key, usize::MAX)?)
    }

    fn contains(&self, key: u64, offset: usize) -> Result<bool> {
        let index = self.lower(key, offset)?;
        Ok(index < self.count() && self.post(index)? == (key, offset as u64))
    }
}

/// Matches of one block in ascending order.
pub(super) struct Matches {
    /// Postings that lead to candidates, and their distance from the start.
    run: Range<usize>,
    shift: usize,
    /// Remaining starts whose anchor can lie in the next block.
    tail: Range<usize>,
    /// Compare candidates with the postings before the text.
    probe: bool,
    steps: usize,
}

impl<'a> Query<'a> {
    pub(super) fn new(needle: &'a str, flags: u32, sdk: bool) -> Result<Self> {
        if needle.is_empty() {
            return Err(Error::argument("Empty search needle"));
        }
        if needle.len() > Limits::MAX_QUERY {
            return Err(Error::limit("Search needle exceeds 1 MiB"));
        }
        if flags & !(SEARCH_CASE_SENSITIVE | SEARCH_WHOLE_WORD | INDEX_IGNORE_DIACRITICS) != 0 {
            return Err(Error::argument("Unknown index search flags"));
        }
        let whole_word = flags & SEARCH_WHOLE_WORD != 0;
        let ignore_marks = flags & INDEX_IGNORE_DIACRITICS != 0;
        // Classify the original query. Even an ignored leading mark switches
        // the SDK to its ordinary text comparison.
        let positional_cjk = sdk
            && ignore_marks
            && needle
                .chars()
                .all(exreader_core::document::is_projection_cjk);
        let word = (whole_word && needle.chars().all(is_word)).then(|| {
            let mut hash = WordHash::new();
            needle.chars().for_each(|c| hash.push(c));
            hash.finish()
        });
        let needle = if ignore_marks {
            needle.trim_start_matches(is_combining_diacritic)
        } else {
            needle
        };
        if needle.is_empty() {
            return Err(Error::argument("Search needle contains only ignored marks"));
        }
        // Keys fold ASCII letters and Latin-1. All other scalars have their own key.
        let own_key = |c: char| {
            if c.is_ascii() {
                !c.is_ascii_alphabetic()
            } else {
                u32::from(c) > 0xff
            }
        };
        let ends_in_word = needle.starts_with(is_word) || needle.ends_with(is_word);
        let exact = !(ignore_marks || whole_word && ends_in_word)
            && needle.chars().nth(PROBES).is_none()
            && needle.chars().all(own_key);
        Ok(Self {
            needle,
            case_sensitive: flags & SEARCH_CASE_SENSITIVE != 0,
            whole_word,
            ignore_marks,
            positional_cjk,
            word,
            exact,
        })
    }

    fn fold(&self, ch: char) -> char {
        let ch = if self.ignore_marks {
            strip_accent(ch)
        } else {
            ch
        };
        if self.case_sensitive {
            ch
        } else {
            fold_latin1_char(ch)
        }
    }

    /// Whether no match can start in the block with filter `index`. `part_end`
    /// is the file position following the last block of the part.
    pub(super) fn excludes(&self, filters: &BlockFilters, index: usize, part_end: u64) -> bool {
        let Some(filter) = filters.get(index) else {
            return false;
        };
        // A match can continue in the next block, whose filter then has to be
        // consulted. The leading scalars end there if it holds enough of them.
        let end = filter.head.end;
        let last = end == part_end;
        let next = filters.get(index + 1).filter(|n| {
            !last
                && n.head.posts_at == end + BLOCK_BYTES as u64
                && n.scalars >= FILTER_SCALARS
                && !(self.ignore_marks && n.marks)
        });
        // The first feature is always assigned to the block of the match itself.
        let anchored = !self.ignore_marks && !self.needle.starts_with(is_combining_diacritic);
        let missing = |feature: Option<u64>, first: bool| {
            feature.is_some_and(|f| {
                !filter.may_contain(f)
                    && (last || first && anchored || next.is_some_and(|n| !n.may_contain(f)))
            })
        };
        let (mut older, mut old) = (None, None);
        for (i, key) in self
            .needle
            .chars()
            .take(FILTER_SCALARS)
            .filter(|&c| !is_combining_diacritic(c))
            .map(scalar_key)
            .enumerate()
        {
            let [triple, pair] = features(older, old, key);
            if missing(triple, i == 2) || missing(pair, i == 1) {
                return true;
            }
            older = old.replace(key);
        }
        false
    }

    /// Leading needle scalars that can serve as an anchor. The distances are
    /// fixed because folding keeps the encoded length, unless marks are ignored.
    fn anchors(&self) -> impl Iterator<Item = (usize, u64)> {
        let count = if self.ignore_marks || self.word.is_some() {
            1
        } else {
            PROBES
        };
        self.needle
            .char_indices()
            .take(count)
            .map(|(shift, ch)| (shift, self.word.unwrap_or_else(|| scalar_key(ch))))
    }

    /// Anchor with the fewest postings to read.
    pub(super) fn anchor(&self, filter: &Filter) -> Option<Anchor> {
        self.anchors()
            .map(|(shift, key)| Anchor {
                key,
                shift,
                range: filter.postings(key),
            })
            .min_by_key(|anchor| anchor.range.len())
    }

    /// Prepare the candidates of `block` that start at or after `from`.
    pub(super) fn matches(&self, block: &Block<'_>, from: usize) -> Result<Matches> {
        let from = from.max(block.head.lo);
        let mut found = None;
        let mut probe = false;
        if let Posts::Pages(_, anchor) = &block.posts {
            found = Some((block.run(anchor.key, from + anchor.shift)?, anchor.shift));
        } else {
            probe = self.word.is_none()
                && !(self.ignore_marks && block.lower(0x300, 0)? < block.lower(0x370, 0)?);
            // Every further anchor costs reads if the postings are on disk.
            let count = match block.posts {
                Posts::Disk => 1,
                _ => PROBES,
            };
            for (shift, key) in self.anchors().take(count) {
                let run = block.run(key, from + shift)?;
                if found
                    .as_ref()
                    .is_none_or(|(best, _)| run.len() < best.len())
                {
                    found = Some((run, shift));
                }
            }
        }
        let (run, shift) = found.unwrap_or_default();
        let end = block.head.hi + 1;
        Ok(Matches {
            run,
            shift,
            tail: end.saturating_sub(shift).max(from)..end,
            probe,
            steps: 0,
        })
    }

    /// Compare a candidate with the postings of the leading needle scalars.
    fn evidence(&self, block: &Block<'_>, start: usize) -> Result<Evidence> {
        if !self.ignore_marks {
            for (shift, ch) in self.needle.char_indices().take(PROBES) {
                if start + shift > block.head.hi {
                    return Ok(Evidence::Possible);
                }
                if !block.contains(scalar_key(ch), start + shift)? {
                    return Ok(Evidence::Mismatch);
                }
            }
            return Ok(if self.exact {
                Evidence::Match
            } else {
                Evidence::Possible
            });
        }
        // An accented letter is one byte longer than its base letter.
        let mut at = start;
        let mut widths = 0..=0;
        for ch in self
            .needle
            .chars()
            .filter(|&c| !is_combining_diacritic(c))
            .take(PROBES)
        {
            let key = scalar_key(ch);
            let mut found = None;
            for width in widths {
                if at + width > block.head.hi {
                    return Ok(Evidence::Possible);
                }
                if block.contains(key, at + width)? {
                    found = Some(at + width);
                    break;
                }
            }
            let Some(next) = found else {
                return Ok(Evidence::Mismatch);
            };
            at = next;
            let base = strip_accent(ch);
            widths = if base.is_ascii_alphabetic() {
                1..=2
            } else {
                base.len_utf8()..=base.len_utf8()
            };
        }
        Ok(Evidence::Possible)
    }

    /// Compare the text at `start` and return the matched length.
    fn verify(
        &self,
        text: &mut TextWindow<'_>,
        start: usize,
        block_hi: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Option<usize>> {
        if !text.is_boundary(start)? {
            return Ok(None);
        }
        let before = if self.whole_word {
            text.char_before(start)?
        } else {
            None
        };
        let skipped = |c: char| self.ignore_marks && is_combining_diacritic(c);
        let mut at = start;
        let mut next_poll = start + POLL_BYTES;
        let mut positional = self.positional_cjk;
        let (mut first, mut last) = (None, None);
        for want in self.needle.chars().filter(|&c| !skipped(c)) {
            if at >= next_poll {
                check_cancelled(control)?;
                next_poll = at + POLL_BYTES;
            }
            // The prefix compared so far contains only exact CJK scalars.
            // Its UTF-8 byte length is the corresponding posting displacement.
            positional &= at <= block_hi;
            let got = loop {
                let Some(ch) = text.char_at(at)? else {
                    return Ok(None);
                };
                at += ch.len_utf8();
                if positional || !skipped(ch) {
                    break ch;
                }
            };
            if self.fold(got) != self.fold(want) {
                return Ok(None);
            }
            first.get_or_insert(got);
            last = Some(got);
        }
        if self.ignore_marks && !positional {
            while let Some(mark) = text.char_at(at)?.filter(|&c| skipped(c)) {
                at += mark.len_utf8();
            }
        }
        if self.whole_word {
            let joined =
                |a: Option<char>, b: Option<char>| a.is_some_and(is_word) && b.is_some_and(is_word);
            if joined(before, first) || joined(last, text.char_at(at)?) {
                return Ok(None);
            }
        }
        Ok(Some(at - start))
    }
}

impl Matches {
    /// Offset and length of the next match.
    pub(super) fn next(
        &mut self,
        query: &Query<'_>,
        block: &Block<'_>,
        text: &mut TextWindow<'_>,
        control: Option<&Control<'_>>,
    ) -> Result<Option<(usize, usize)>> {
        loop {
            let (start, probe) = if let Some(index) = self.run.next() {
                (block.post(index)?.1 as usize - self.shift, self.probe)
            } else if let Some(start) = self.tail.next() {
                (start, false)
            } else {
                return Ok(None);
            };
            self.steps += 1;
            if self.steps.is_multiple_of(64) {
                check_cancelled(control)?;
            }
            let evidence = if probe {
                query.evidence(block, start)?
            } else {
                Evidence::Possible
            };
            let length = match evidence {
                Evidence::Mismatch => None,
                Evidence::Match => Some(query.needle.len()),
                Evidence::Possible => query.verify(text, start, block.head.hi, control)?,
            };
            if let Some(length) = length {
                return Ok(Some((start, length)));
            }
        }
    }
}
