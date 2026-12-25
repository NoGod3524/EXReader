// SPDX-License-Identifier: MIT

//! Publication search snapshot cache, content anchors, cross-part range
//! expansion, and EPUB CFI conversion for [`super::Publication`].

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use exreader_core::anchor::Anchor;
use exreader_core::cfi::{Cfi, CfiPoint};
use exreader_core::document::{Document, is_projection_cjk, is_projection_space, local_name};
use exreader_core::error::{Control, Error, Limits, Result, Stage, check_cancelled};
use exreader_core::fixed::{AnchorMatch, AnchorState};
use unicode_segmentation::UnicodeSegmentation;

use crate::layout::TextPosition;
use crate::pager::{
    Publication, RangeUnit, SEARCH_CASE_SENSITIVE, SEARCH_WHOLE_WORD, SearchResult,
};

/// Maximum resident bytes in the lazy publication search text snapshot cache (16 MiB).
const SEARCH_CACHE_BUDGET: usize = 16 * 1024 * 1024;
/// Maximum serialized CFI length in bytes.
const CFI_MAX: usize = 65_536;

/// Half-open UTF-8 text range across publication parts (`exr_text_range`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextRange {
    /// Inclusive start position.
    pub start: TextPosition,
    /// Exclusive end position.
    pub end: TextPosition,
}

/// Stable part-local content endpoint (`exr_content_endpoint`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentEndpoint {
    /// Part ID from the publication directory (may be empty).
    pub part_id: String,
    /// Part path from the publication directory.
    pub part_path: String,
    /// 64-bit FNV-1a hash of the part's normalized UTF-8 text.
    pub text_revision: u64,
    /// Byte length of the part's normalized UTF-8 text.
    pub text_size: usize,
    /// Point quote selector with 32 Unicode scalars of context on each side.
    pub selector: Anchor,
}

/// Portable two-endpoint content anchor (`exr_content_anchor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentAnchor {
    /// Start endpoint.
    pub start: ContentEndpoint,
    /// End endpoint.
    pub end: ContentEndpoint,
}

/// Resolution result for [`ContentAnchor`] (`exr_text_range_match`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextRangeMatch {
    /// Resolution state (`Found`, `Ambiguous`, or `Missing`).
    pub state: AnchorState,
    /// Resolved range when `state == AnchorState::Found`.
    pub range: Option<TextRange>,
}

/// 64-bit FNV-1a hash used for content revision identity and snapshot verification.
#[must_use]
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3_u64);
    }
    hash
}

/// Byte-length-stable Latin-1 case fold (`A..Z` and `U+00C0..D6`, `U+00D8..DE` only).
#[must_use]
pub(crate) fn fold_latin1_char(ch: char) -> char {
    let cp = ch as u32;
    if (0x41..=0x5A).contains(&cp) || (0xC0..=0xD6).contains(&cp) || (0xD8..=0xDE).contains(&cp) {
        char::from_u32(cp + 0x20).unwrap_or(ch)
    } else {
        ch
    }
}

/// Whether `ch` is a CJK ideograph/kana scalar treated as an individual word unit.
#[must_use]
pub(crate) fn is_cjk_unit(ch: char) -> bool {
    let cp = ch as u32;
    (0x3040..=0x30FF).contains(&cp)
        || (0x31F0..=0x31FF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0x4E00..=0x9FFF).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || (0xFF66..=0xFF9F).contains(&cp)
        || (0x20000..=0x2FA1F).contains(&cp)
}

/// Whether `ch` is a combining diacritical mark (`U+0300..=U+036F`).
#[must_use]
pub(crate) fn is_combining_diacritic(ch: char) -> bool {
    (0x0300..=0x036F).contains(&(ch as u32))
}

/// Whether `ch` continues a non-CJK word token (alphanumeric, `_`, or combining mark).
#[must_use]
pub(crate) fn is_non_cjk_word_char(ch: char) -> bool {
    if is_cjk_unit(ch) {
        return false;
    }
    ch == '_' || ch.is_alphanumeric() || is_combining_diacritic(ch)
}

/// Match the publication index's word tokens and the C search predicate.
/// Selection treats kana as individual units, but search joins them to
/// adjacent word characters. Projection CJK includes fullwidth forms.
fn search_word(ch: char) -> bool {
    ch == '_'
        || (!is_projection_space(ch)
            && !is_projection_cjk(ch)
            && !ch.is_ascii_punctuation()
            && !matches!(ch, '\0' | '\u{a0}'..='\u{bf}' | '×' | '÷' | '\u{2000}'..='\u{206f}'))
}

/// Whole-word check for a byte span `[start, end)` inside `text`.
#[must_use]
pub(crate) fn is_whole_word_span(text: &str, start: usize, end: usize) -> bool {
    let Some(first) = text[start..end].chars().next() else {
        return false;
    };
    let Some(last) = text[start..end].chars().next_back() else {
        return false;
    };
    let prev = text[..start].chars().next_back();
    let next = text[end..].chars().next();
    !(search_word(first) && prev.is_some_and(search_word)
        || search_word(last) && next.is_some_and(search_word))
}

/// Round a byte offset forward to the next UTF-8 codepoint boundary (clamped to `bytes.len()`).
#[must_use]
pub(crate) fn round_forward_utf8(bytes: &[u8], mut offset: usize) -> usize {
    if offset >= bytes.len() {
        return bytes.len();
    }
    while offset < bytes.len() && (bytes[offset] & 0xC0) == 0x80 {
        offset += 1;
    }
    offset
}

/// Fingerprint of a part's first loaded text snapshot for tamper detection on eviction reload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TextFingerprint {
    len: usize,
    fnv: u64,
    crc: u32,
}

impl TextFingerprint {
    fn of(text: &str) -> Self {
        let bytes = text.as_bytes();
        Self {
            len: bytes.len(),
            fnv: fnv1a64(bytes),
            crc: crc32fast::hash(bytes),
        }
    }
}

/// Bounded 16 MiB LRU cache of part text snapshots for `Publication::search`.
#[derive(Debug, Default)]
pub(crate) struct SearchSnapshotCache {
    fingerprints: HashMap<usize, TextFingerprint>,
    entries: HashMap<usize, Arc<str>>,
    order: VecDeque<usize>,
    resident_bytes: usize,
}

impl SearchSnapshotCache {
    fn get_cached(&mut self, part: usize) -> Option<Arc<str>> {
        let text = self.entries.get(&part)?.clone();
        if let Some(pos) = self.order.iter().position(|&p| p == part) {
            self.order.remove(pos);
            self.order.push_back(part);
        }
        Some(text)
    }

    fn insert_and_verify(&mut self, part: usize, text: &str) -> Result<Arc<str>> {
        let fp = TextFingerprint::of(text);
        if let Some(&expected) = self.fingerprints.get(&part) {
            if expected != fp {
                return Err(Error::format(
                    "Reloaded part text changed since first search snapshot",
                ));
            }
        } else {
            self.fingerprints.insert(part, fp);
        }
        let shared: Arc<str> = Arc::from(text);
        let size = shared.len();
        if size <= SEARCH_CACHE_BUDGET {
            if let Some(old) = self.entries.remove(&part) {
                self.resident_bytes = self.resident_bytes.saturating_sub(old.len());
                if let Some(pos) = self.order.iter().position(|&p| p == part) {
                    self.order.remove(pos);
                }
            }
            while self.resident_bytes + size > SEARCH_CACHE_BUDGET {
                let Some(evict) = self.order.pop_front() else {
                    break;
                };
                if let Some(old) = self.entries.remove(&evict) {
                    self.resident_bytes = self.resident_bytes.saturating_sub(old.len());
                }
            }
            self.entries.insert(part, Arc::clone(&shared));
            self.order.push_back(part);
            self.resident_bytes += size;
        }
        Ok(shared)
    }
}

/// Fold a UTF-8 string using exact Latin-1 1-to-1 folding (same byte length).
fn fold_latin1_bytes(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut buf = [0u8; 4];
    for ch in s.chars() {
        let folded = fold_latin1_char(ch);
        out.extend_from_slice(folded.encode_utf8(&mut buf).as_bytes());
    }
    out
}

/// Find the first match of `needle` in `text[start..]` with exact publication search semantics.
fn find_in_text(
    text: &str,
    start: usize,
    needle: &str,
    folded_needle: Option<&[u8]>,
    whole_word: bool,
    control: Option<&Control<'_>>,
) -> Result<Option<(usize, usize)>> {
    let bytes = text.as_bytes();
    let nlen = needle.len();
    if nlen == 0 || start > bytes.len() || nlen > bytes.len() - start {
        return Ok(None);
    }
    let pos = round_forward_utf8(bytes, start);
    if pos > bytes.len() || nlen > bytes.len() - pos {
        return Ok(None);
    }
    if let Some(fneedle) = folded_needle {
        let mut cursor = pos;
        let mut ticks = 0u32;
        let f0 = fneedle[0];
        let limit = bytes.len() - nlen;
        while cursor <= limit {
            ticks = ticks.wrapping_add(1);
            if ticks.is_multiple_of(8192) {
                check_cancelled(control)?;
            }
            // Fast check on first char (Latin-1 folding only changes ASCII A-Z or 0xC3 xx).
            let b = bytes[cursor];
            if (b & 0xC0) == 0x80 {
                cursor += 1;
                continue;
            }
            let first_ok = if b < 0x80 {
                let lb = if b.is_ascii_uppercase() { b + 32 } else { b };
                lb == f0
            } else {
                true
            };
            if first_ok && text.is_char_boundary(cursor + nlen) {
                let mut matched = true;
                let mut off = 0usize;
                for ch in text[cursor..cursor + nlen].chars() {
                    let mut tmp = [0u8; 4];
                    let fb = fold_latin1_char(ch).encode_utf8(&mut tmp).as_bytes();
                    if fneedle[off..off + fb.len()] != *fb {
                        matched = false;
                        break;
                    }
                    off += fb.len();
                }
                if matched && (!whole_word || is_whole_word_span(text, cursor, cursor + nlen)) {
                    return Ok(Some((cursor, cursor + nlen)));
                }
            }
            cursor += text[cursor..].chars().next().map_or(1, char::len_utf8);
        }
        Ok(None)
    } else {
        let mut cursor = pos;
        let mut ticks = 0u32;
        while let Some(rel) = text[cursor..].find(needle) {
            ticks = ticks.wrapping_add(1);
            if ticks.is_multiple_of(1024) {
                check_cancelled(control)?;
            }
            let hit = cursor + rel;
            let end = hit + nlen;
            if !whole_word || is_whole_word_span(text, hit, end) {
                return Ok(Some((hit, end)));
            }
            cursor = hit + text[hit..].chars().next().map_or(1, char::len_utf8);
        }
        Ok(None)
    }
}

impl Publication {
    /// Return an already-cached part text snapshot without loading or modifying the cache.
    pub(crate) fn try_cached_search_text(&self, part: usize) -> Option<Arc<str>> {
        let mut cache = self
            .search_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.get_cached(part)
    }

    /// Load or fetch cached normalized UTF-8 text for `part` using the 16 MiB LRU cache.
    pub(crate) fn search_text(
        &self,
        part: usize,
        control: Option<&Control<'_>>,
    ) -> Result<Arc<str>> {
        {
            let mut cache = self
                .search_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(hit) = cache.get_cached(part) {
                return Ok(hit);
            }
        }
        let doc = self.load_with_control(part, control)?;
        let mut cache = self
            .search_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.insert_and_verify(part, doc.text())
    }

    /// Search linear parts starting from `(from_part, from_offset)` (`exr_publication_search`).
    pub fn search_from(
        &self,
        from_part: usize,
        from_offset: usize,
        needle: &str,
        flags: u32,
        control: Option<&Control<'_>>,
    ) -> Result<Option<SearchResult>> {
        if needle.is_empty() || needle.len() > Limits::MAX_QUERY {
            return Err(Error::argument("Invalid search needle"));
        }
        if (flags & !(SEARCH_CASE_SENSITIVE | SEARCH_WHOLE_WORD)) != 0 {
            return Err(Error::argument("Unknown search flags"));
        }
        if from_part >= self.parts.len() {
            return Err(Error::argument("Search start part out of range"));
        }
        check_cancelled(control)?;
        let case_sensitive = (flags & SEARCH_CASE_SENSITIVE) != 0;
        let whole_word = (flags & SEARCH_WHOLE_WORD) != 0;
        let folded = (!case_sensitive).then(|| fold_latin1_bytes(needle));

        for p in from_part..self.parts.len() {
            check_cancelled(control)?;
            if !self.parts[p].linear {
                if p == from_part && from_offset > 0 {
                    // Validate offset against the part if caller explicitly passed a nonzero offset.
                    let doc = self.load_with_control(p, control)?;
                    if from_offset > doc.text().len() {
                        return Err(Error::argument("Search start offset out of range"));
                    }
                }
                continue;
            }
            let text = self.search_text(p, control)?;
            let start = if p == from_part {
                if from_offset > text.len() {
                    return Err(Error::argument("Search start offset out of range"));
                }
                from_offset
            } else {
                0
            };
            if let Some((s, e)) =
                find_in_text(&text, start, needle, folded.as_deref(), whole_word, control)?
            {
                return Ok(Some(SearchResult {
                    part: p,
                    offset: s,
                    length: e - s,
                }));
            }
        }
        Ok(None)
    }

    /// Enumerate all overlapping matches across linear parts, invoking `visit` for each hit.
    ///
    /// Returning `false` from `visit` stops enumeration early (the delivered hit is counted).
    pub fn search_all_visit(
        &self,
        needle: &str,
        flags: u32,
        control: Option<&Control<'_>>,
        mut visit: impl FnMut(SearchResult) -> Result<bool>,
    ) -> Result<usize> {
        if needle.is_empty() || needle.len() > Limits::MAX_QUERY {
            return Err(Error::argument("Invalid search needle"));
        }
        if (flags & !(SEARCH_CASE_SENSITIVE | SEARCH_WHOLE_WORD)) != 0 {
            return Err(Error::argument("Unknown search flags"));
        }
        check_cancelled(control)?;
        let case_sensitive = (flags & SEARCH_CASE_SENSITIVE) != 0;
        let whole_word = (flags & SEARCH_WHOLE_WORD) != 0;
        let folded = (!case_sensitive).then(|| fold_latin1_bytes(needle));
        let mut count = 0usize;

        for p in 0..self.parts.len() {
            check_cancelled(control)?;
            if !self.parts[p].linear {
                continue;
            }
            let text = self.search_text(p, control)?;
            let mut offset = 0usize;
            while let Some((s, e)) = find_in_text(
                &text,
                offset,
                needle,
                folded.as_deref(),
                whole_word,
                control,
            )? {
                let hit = SearchResult {
                    part: p,
                    offset: s,
                    length: e - s,
                };
                count += 1;
                if !visit(hit)? {
                    return Ok(count);
                }
                offset = s + text[s..].chars().next().map_or(1, char::len_utf8);
                if offset > text.len() {
                    break;
                }
            }
        }
        Ok(count)
    }

    fn part_identity(&self, part: usize) -> &str {
        let p = &self.parts[part];
        if p.id.is_empty() { &p.path } else { &p.id }
    }

    fn ensure_unique_part_identity(&self, part: usize) -> Result<()> {
        let key = self.part_identity(part);
        if key.is_empty() {
            return Err(Error::argument("Part has no stable identity"));
        }
        let matches = (0..self.parts.len())
            .filter(|&i| self.part_identity(i) == key)
            .count();
        if matches != 1 {
            return Err(Error::argument("Duplicate part identity in publication"));
        }
        Ok(())
    }

    fn route_endpoint(&self, ep: &ContentEndpoint) -> Result<Option<usize>> {
        let use_id = !ep.part_id.is_empty();
        let key = if use_id { &ep.part_id } else { &ep.part_path };
        if key.is_empty() {
            return Ok(None);
        }
        let mut found = None;
        let mut count = 0usize;
        for (i, p) in self.parts.iter().enumerate() {
            let hit = if use_id { p.id == *key } else { p.path == *key };
            if hit {
                found = Some(i);
                count += 1;
            }
        }
        if count > 1 {
            return Err(Error::format("Ambiguous part identity"));
        }
        Ok(found)
    }

    /// Capture a portable [`ContentAnchor`] for a publication [`TextRange`] (`exr_anchor_from_range`).
    pub fn anchor_from_range(
        &self,
        range: TextRange,
        control: Option<&Control<'_>>,
    ) -> Result<ContentAnchor> {
        check_cancelled(control)?;
        if range.start.part >= self.parts.len() || range.end.part >= self.parts.len() {
            return Err(Error::argument("Range part out of range"));
        }
        if (range.start.part, range.start.offset) > (range.end.part, range.end.offset) {
            return Err(Error::argument("Range start must not follow range end"));
        }
        self.ensure_unique_part_identity(range.start.part)?;
        if range.end.part != range.start.part {
            self.ensure_unique_part_identity(range.end.part)?;
        }
        let start_doc = self.load_with_control(range.start.part, control)?;
        let end_doc = if range.end.part == range.start.part {
            Arc::clone(&start_doc)
        } else {
            self.load_with_control(range.end.part, control)?
        };
        let start = make_endpoint(
            &self.parts[range.start.part],
            &start_doc,
            range.start.offset,
        )?;
        let end = make_endpoint(&self.parts[range.end.part], &end_doc, range.end.offset)?;
        Ok(ContentAnchor { start, end })
    }

    /// Resolve a portable [`ContentAnchor`] back into a [`TextRangeMatch`] (`exr_range_from_anchor`).
    pub fn range_from_anchor(
        &self,
        anchor: &ContentAnchor,
        control: Option<&Control<'_>>,
    ) -> Result<TextRangeMatch> {
        check_cancelled(control)?;
        anchor.start.selector.validate()?;
        anchor.end.selector.validate()?;

        let start_part = match self.route_endpoint(&anchor.start) {
            Ok(Some(p)) => p,
            Ok(None) => {
                return Ok(TextRangeMatch {
                    state: AnchorState::Missing,
                    range: None,
                });
            }
            Err(_) => {
                return Ok(TextRangeMatch {
                    state: AnchorState::Ambiguous,
                    range: None,
                });
            }
        };
        let end_part = match self.route_endpoint(&anchor.end) {
            Ok(Some(p)) => p,
            Ok(None) => {
                return Ok(TextRangeMatch {
                    state: AnchorState::Missing,
                    range: None,
                });
            }
            Err(_) => {
                return Ok(TextRangeMatch {
                    state: AnchorState::Ambiguous,
                    range: None,
                });
            }
        };

        let start_doc = self.load_with_control(start_part, control)?;
        let end_doc = if end_part == start_part {
            Arc::clone(&start_doc)
        } else {
            self.load_with_control(end_part, control)?
        };

        let sm = resolve_endpoint(&anchor.start, &start_doc, control)?;
        let em = resolve_endpoint(&anchor.end, &end_doc, control)?;
        match (sm.state, em.state) {
            (AnchorState::Found, AnchorState::Found) => {
                let (Some((so, _)), Some((eo, _))) = (sm.range, em.range) else {
                    return Ok(TextRangeMatch {
                        state: AnchorState::Missing,
                        range: None,
                    });
                };
                if (start_part, so) > (end_part, eo) {
                    return Ok(TextRangeMatch {
                        state: AnchorState::Missing,
                        range: None,
                    });
                }
                Ok(TextRangeMatch {
                    state: AnchorState::Found,
                    range: Some(TextRange {
                        start: TextPosition {
                            part: start_part,
                            offset: so,
                        },
                        end: TextPosition {
                            part: end_part,
                            offset: eo,
                        },
                    }),
                })
            }
            (AnchorState::Missing, _) | (_, AnchorState::Missing) => Ok(TextRangeMatch {
                state: AnchorState::Missing,
                range: None,
            }),
            _ => Ok(TextRangeMatch {
                state: AnchorState::Ambiguous,
                range: None,
            }),
        }
    }

    /// Expand a cross-part or single-part [`TextRange`] outward by [`RangeUnit`] (`exr_range_expand`).
    pub fn range_expand_cross(
        &self,
        range: TextRange,
        unit: RangeUnit,
        control: Option<&Control<'_>>,
    ) -> Result<TextRange> {
        check_cancelled(control)?;
        if range.start.part >= self.parts.len() || range.end.part >= self.parts.len() {
            return Err(Error::argument("Range part out of range"));
        }
        if (range.start.part, range.start.offset) > (range.end.part, range.end.offset) {
            return Err(Error::argument("Range start must not follow range end"));
        }
        let start_doc = self.load_with_control(range.start.part, control)?;
        let start_text = start_doc.text();
        if range.start.offset > start_text.len() || !start_text.is_char_boundary(range.start.offset)
        {
            return Err(Error::argument("Range start must lie on a UTF-8 boundary"));
        }
        if range.start.part == range.end.part {
            if range.end.offset > start_text.len() || !start_text.is_char_boundary(range.end.offset)
            {
                return Err(Error::argument("Range end must lie on a UTF-8 boundary"));
            }
            let (ns, ne) =
                expand_within_doc(&start_doc, range.start.offset, range.end.offset, unit);
            return Ok(TextRange {
                start: TextPosition {
                    part: range.start.part,
                    offset: ns,
                },
                end: TextPosition {
                    part: range.end.part,
                    offset: ne,
                },
            });
        }
        let end_doc = self.load_with_control(range.end.part, control)?;
        let end_text = end_doc.text();
        if range.end.offset > end_text.len() || !end_text.is_char_boundary(range.end.offset) {
            return Err(Error::argument("Range end must lie on a UTF-8 boundary"));
        }
        let ns = expand_start_left(&start_doc, range.start.offset, unit);
        // Exclusive end at offset 0 of a subsequent part already lies on a part boundary.
        let ne = if range.end.offset == 0 {
            0
        } else {
            expand_end_right(&end_doc, range.end.offset, unit)
        };
        Ok(TextRange {
            start: TextPosition {
                part: range.start.part,
                offset: ns,
            },
            end: TextPosition {
                part: range.end.part,
                offset: ne,
            },
        })
    }

    /// Resolve a full EPUB point (or range start) CFI lazily, loading only the addressed part
    /// (`exr_publication_cfi_resolve`).
    pub fn cfi_resolve(
        &self,
        cfi: &str,
        control: Option<&Control<'_>>,
    ) -> Result<(usize, Arc<Document>, CfiPoint)> {
        check_cancelled(control)?;
        let _guard = self.enter_callback()?;
        let index = self
            .epub_index
            .as_deref()
            .ok_or_else(|| Error::format("Publication CFI requires a built-in EPUB"))?;
        if let Some(ctrl) = control {
            ctrl.poll(Stage::Read, 0, 1)?;
        }
        let (part, suffix) = resolve_epub_cfi_target(index, cfi, true, control)?;
        let doc = Arc::new(index.load_part(part, control)?);
        let point = doc.cfi_path_resolve(0, &suffix, control)?;
        if let Some(ctrl) = control {
            ctrl.poll(Stage::Read, 1, 1)?;
        }
        Ok((part, doc, point))
    }

    /// Convert a publication [`TextRange`] into a standard EPUB CFI (`exr_range_to_cfi`).
    pub fn range_to_cfi(&self, range: TextRange, control: Option<&Control<'_>>) -> Result<String> {
        check_cancelled(control)?;
        if range.start.part >= self.parts.len() || range.end.part >= self.parts.len() {
            return Err(Error::argument("Range part out of range"));
        }
        if (range.start.part, range.start.offset) > (range.end.part, range.end.offset) {
            return Err(Error::argument("Range start must not follow range end"));
        }
        let index = self
            .epub_index
            .as_deref()
            .ok_or_else(|| Error::format("EPUB CFI requires a built-in EPUB publication"))?;
        let start_doc = self.load_with_control(range.start.part, control)?;
        let start_pt = start_doc.cfi_point_at(0, range.start.offset, control)?;
        let a = crate::pager::chapter::full_cfi(
            index,
            range.start.part,
            &start_doc,
            start_pt,
            0,
            control,
        )?;
        if range.start == range.end {
            return Ok(a);
        }
        let end_doc = if range.end.part == range.start.part {
            start_doc
        } else {
            self.load_with_control(range.end.part, control)?
        };
        let end_pt = end_doc.cfi_point_at(0, range.end.offset, control)?;
        let b =
            crate::pager::chapter::full_cfi(index, range.end.part, &end_doc, end_pt, 0, control)?;
        if a == b {
            return Ok(a);
        }
        join_cfi_range(&a, &b)
    }

    /// Resolve a standard EPUB CFI (point or range, wrapped or unwrapped) to a [`TextRange`]
    /// (`exr_range_from_cfi`).
    pub fn range_from_cfi(&self, cfi: &str, control: Option<&Control<'_>>) -> Result<TextRange> {
        check_cancelled(control)?;
        let index = self
            .epub_index
            .as_deref()
            .ok_or_else(|| Error::format("EPUB CFI requires a built-in EPUB publication"))?;
        let parsed = Cfi::parse(cfi).map_err(|(_, e)| e)?;
        if !parsed.is_range() {
            let (part, suffix) = resolve_epub_cfi_target(index, cfi, false, control)?;
            let doc = self.load_with_control(part, control)?;
            let pt = doc.cfi_path_resolve(0, &suffix, control)?;
            let off = doc.cfi_point_offset(0, pt, control)?;
            let pos = TextPosition { part, offset: off };
            return Ok(TextRange {
                start: pos,
                end: pos,
            });
        }
        let (a_str, b_str) = parsed.endpoints();
        let (sp, s_suf) = resolve_epub_cfi_target(index, &a_str, false, control)?;
        let (ep, e_suf) = resolve_epub_cfi_target(index, &b_str, false, control)?;
        if sp > ep {
            return Err(Error::format("CFI range endpoints are reversed"));
        }
        let s_doc = self.load_with_control(sp, control)?;
        let s_pt = s_doc.cfi_path_resolve(0, &s_suf, control)?;
        if s_pt.side != 0 {
            return Err(Error::format("CFI range endpoints cannot carry side bias"));
        }
        let s_off = s_doc.cfi_point_offset(0, s_pt, control)?;
        let e_doc = if ep == sp {
            s_doc
        } else {
            self.load_with_control(ep, control)?
        };
        let e_pt = e_doc.cfi_path_resolve(0, &e_suf, control)?;
        if e_pt.side != 0 {
            return Err(Error::format("CFI range endpoints cannot carry side bias"));
        }
        let e_off = e_doc.cfi_point_offset(0, e_pt, control)?;
        if (sp, s_off) > (ep, e_off) {
            return Err(Error::format("CFI range endpoints are reversed"));
        }
        Ok(TextRange {
            start: TextPosition {
                part: sp,
                offset: s_off,
            },
            end: TextPosition {
                part: ep,
                offset: e_off,
            },
        })
    }

    /// Convert a [`ContentAnchor`] into a standard EPUB CFI (`exr_anchor_to_cfi`).
    pub fn anchor_to_cfi(
        &self,
        anchor: &ContentAnchor,
        control: Option<&Control<'_>>,
    ) -> Result<String> {
        let matched = self.range_from_anchor(anchor, control)?;
        if matched.state != AnchorState::Found {
            return Err(Error::format("Anchor could not be uniquely resolved"));
        }
        let range = matched
            .range
            .ok_or_else(|| Error::format("Anchor range missing"))?;
        self.range_to_cfi(range, control)
    }

    /// Convert a standard EPUB CFI into a [`ContentAnchor`] (`exr_anchor_from_cfi`).
    pub fn anchor_from_cfi(
        &self,
        cfi: &str,
        control: Option<&Control<'_>>,
    ) -> Result<ContentAnchor> {
        let range = self.range_from_cfi(cfi, control)?;
        self.anchor_from_range(range, control)
    }
}

fn make_endpoint(
    part: &crate::pager::Part,
    doc: &Document,
    offset: usize,
) -> Result<ContentEndpoint> {
    let text = doc.text();
    if offset > text.len() || !text.is_char_boundary(offset) {
        return Err(Error::argument(
            "Endpoint offset must lie on a UTF-8 boundary",
        ));
    }
    let selector = Anchor::create(doc, offset, offset)?;
    Ok(ContentEndpoint {
        part_id: part.id.clone(),
        part_path: part.path.clone(),
        text_revision: fnv1a64(text.as_bytes()),
        text_size: text.len(),
        selector,
    })
}

fn resolve_endpoint(
    ep: &ContentEndpoint,
    doc: &Document,
    control: Option<&Control<'_>>,
) -> Result<AnchorMatch> {
    check_cancelled(control)?;
    let text = doc.text();
    if text.len() == ep.text_size
        && fnv1a64(text.as_bytes()) == ep.text_revision
        && let Some(off) = ep.selector.start
        && off <= text.len()
        && text.is_char_boundary(off)
    {
        return Ok(AnchorMatch {
            state: AnchorState::Found,
            range: Some((off, off)),
        });
    }
    // Edited text: use quote/context resolution without chapter-path mismatch on custom parts
    // and never fall back to stale numeric offsets.
    let mut sel = ep.selector.clone();
    sel.chapter = None;
    sel.resolve(doc, control)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GraphemeClass {
    Space,
    Punct,
    Cjk,
    Word,
}

fn classify_grapheme(g: &str) -> GraphemeClass {
    let Some(first) = g.chars().next() else {
        return GraphemeClass::Space;
    };
    if first.is_whitespace() {
        GraphemeClass::Space
    } else if is_cjk_unit(first) {
        GraphemeClass::Cjk
    } else if is_non_cjk_word_char(first) {
        GraphemeClass::Word
    } else {
        GraphemeClass::Punct
    }
}

fn is_sentence_terminator(ch: char) -> bool {
    matches!(ch, '.' | '!' | '?' | '。' | '！' | '？')
}

fn expand_within_doc(doc: &Document, start: usize, end: usize, unit: RangeUnit) -> (usize, usize) {
    let text = doc.text();
    if start == end {
        if start >= text.len() {
            return (start, end);
        }
        match unit {
            RangeUnit::Char => {
                for (gi, g) in text.grapheme_indices(true) {
                    let ge = gi + g.len();
                    if gi <= start && start < ge {
                        return (gi, ge);
                    }
                }
                (start, end)
            }
            RangeUnit::Word => expand_word_collapsed(text, start),
            RangeUnit::Sentence => expand_sentence_range(doc, start, start),
            RangeUnit::Paragraph => expand_paragraph_range(doc, start, start),
        }
    } else {
        (
            expand_start_left(doc, start, unit),
            expand_end_right(doc, end, unit),
        )
    }
}

fn expand_word_collapsed(text: &str, at: usize) -> (usize, usize) {
    let graphemes: Vec<(usize, usize, GraphemeClass)> = text
        .grapheme_indices(true)
        .map(|(gi, g)| (gi, gi + g.len(), classify_grapheme(g)))
        .collect();
    let Some(idx) = graphemes.iter().position(|&(s, e, _)| s <= at && at < e) else {
        return (at, at);
    };
    let (s, e, cls) = graphemes[idx];
    if cls != GraphemeClass::Word {
        return (s, e);
    }
    let mut lo = idx;
    while lo > 0 && graphemes[lo - 1].2 == GraphemeClass::Word {
        lo -= 1;
    }
    let mut hi = idx;
    while hi + 1 < graphemes.len() && graphemes[hi + 1].2 == GraphemeClass::Word {
        hi += 1;
    }
    (graphemes[lo].0, graphemes[hi].1)
}

fn expand_start_left(doc: &Document, start: usize, unit: RangeUnit) -> usize {
    let text = doc.text();
    if start == 0 || start >= text.len() {
        return start;
    }
    match unit {
        RangeUnit::Char => {
            for (gi, g) in text.grapheme_indices(true) {
                let ge = gi + g.len();
                if gi <= start && start < ge {
                    return gi;
                }
            }
            start
        }
        RangeUnit::Word => {
            let graphemes: Vec<(usize, usize, GraphemeClass)> = text
                .grapheme_indices(true)
                .map(|(gi, g)| (gi, gi + g.len(), classify_grapheme(g)))
                .collect();
            let Some(idx) = graphemes
                .iter()
                .position(|&(s, e, _)| s <= start && start < e)
            else {
                return start;
            };
            if graphemes[idx].2 != GraphemeClass::Word {
                return graphemes[idx].0;
            }
            let mut lo = idx;
            while lo > 0 && graphemes[lo - 1].2 == GraphemeClass::Word {
                lo -= 1;
            }
            graphemes[lo].0
        }
        RangeUnit::Sentence => expand_sentence_range(doc, start, start + 1).0,
        RangeUnit::Paragraph => expand_paragraph_range(doc, start, start + 1).0,
    }
}

fn expand_end_right(doc: &Document, end: usize, unit: RangeUnit) -> usize {
    let text = doc.text();
    if end == 0 || end >= text.len() {
        return end;
    }
    match unit {
        RangeUnit::Char => {
            for (gi, g) in text.grapheme_indices(true) {
                let ge = gi + g.len();
                if gi < end && end <= ge {
                    return ge;
                }
            }
            end
        }
        RangeUnit::Word => {
            let graphemes: Vec<(usize, usize, GraphemeClass)> = text
                .grapheme_indices(true)
                .map(|(gi, g)| (gi, gi + g.len(), classify_grapheme(g)))
                .collect();
            // Exclusive end: check the grapheme containing `end - 1` (the last included byte).
            let Some(idx) = graphemes.iter().position(|&(s, e, _)| s < end && end <= e) else {
                return end;
            };
            if graphemes[idx].2 != GraphemeClass::Word {
                return graphemes[idx].1;
            }
            let mut hi = idx;
            while hi + 1 < graphemes.len() && graphemes[hi + 1].2 == GraphemeClass::Word {
                hi += 1;
            }
            graphemes[hi].1
        }
        RangeUnit::Sentence => {
            let probe = text[..end].char_indices().next_back().map_or(0, |(i, _)| i);
            expand_sentence_range(doc, probe, end).1
        }
        RangeUnit::Paragraph => {
            let probe = text[..end].char_indices().next_back().map_or(0, |(i, _)| i);
            expand_paragraph_range(doc, probe, end).1
        }
    }
}

fn block_bounds_for(doc: &Document, at: usize) -> (usize, usize) {
    let text_len = doc.text().len();
    for b in doc.blocks() {
        if b.start <= at && at < b.end {
            return (b.start, b.end);
        }
    }
    for b in doc.blocks() {
        if b.start <= at && at <= b.end {
            return (b.start, b.end);
        }
    }
    (0, text_len)
}

fn expand_paragraph_range(doc: &Document, start: usize, end: usize) -> (usize, usize) {
    let (bs, _) = block_bounds_for(doc, start);
    let end_probe = if end > start {
        doc.text()[..end]
            .char_indices()
            .next_back()
            .map_or(start, |(i, _)| i)
    } else {
        start
    };
    let (_, be) = block_bounds_for(doc, end_probe);
    (bs, be)
}

fn expand_sentence_range(doc: &Document, start: usize, end: usize) -> (usize, usize) {
    let text = doc.text();
    let (p_lo, _) = block_bounds_for(doc, start);
    let mut rs = start;
    while rs > p_lo {
        let Some(prev) = text[p_lo..rs].chars().next_back() else {
            break;
        };
        if prev == '\n' || is_sentence_terminator(prev) {
            break;
        }
        rs -= prev.len_utf8();
    }
    while rs < start {
        let Some(ch) = text[rs..start].chars().next() else {
            break;
        };
        if ch.is_whitespace() {
            rs += ch.len_utf8();
        } else {
            break;
        }
    }
    let end_probe = if end > start {
        text[..end]
            .char_indices()
            .next_back()
            .map_or(start, |(i, _)| i)
    } else {
        start
    };
    let (_, p_hi) = block_bounds_for(doc, end_probe);
    let mut re = if end > start { end } else { start };
    if end > start
        && let Some(last) = text[start..end].chars().next_back()
        && (last == '\n' || is_sentence_terminator(last))
    {
        return (rs, re);
    }
    while re < p_hi {
        let Some(ch) = text[re..p_hi].chars().next() else {
            break;
        };
        if ch == '\n' {
            break;
        }
        re += ch.len_utf8();
        if is_sentence_terminator(ch) {
            break;
        }
    }
    (rs, re)
}

fn resolve_epub_cfi_target(
    index: &exreader_formats::EpubIndex,
    cfi: &str,
    require_wrapped: bool,
    control: Option<&Control<'_>>,
) -> Result<(usize, String)> {
    let parsed = Cfi::parse(cfi).map_err(|(_, e)| e)?;
    let canonical = if parsed.is_range() {
        let (start, _) = parsed.endpoints();
        start
    } else if require_wrapped {
        if !cfi.starts_with("epubcfi(") || !cfi.ends_with(')') {
            return Err(Error::format("Full CFI requires epubcfi(...) wrapper"));
        }
        cfi.to_owned()
    } else {
        parsed.serialize()
    };
    let inner = canonical
        .strip_prefix("epubcfi(")
        .and_then(|s| s.strip_suffix(')'))
        .ok_or_else(|| Error::format("Full CFI requires epubcfi(...) wrapper"))?;

    let mut bang = None;
    let mut bracket = false;
    let bytes = inner.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'^' {
            i += 2;
            continue;
        }
        if bytes[i] == b'[' {
            bracket = true;
        } else if bytes[i] == b']' {
            bracket = false;
        } else if !bracket && bytes[i] == b'!' {
            if bang.is_some() {
                return Err(Error::format("Full CFI contains multiple indirections"));
            }
            bang = Some(i);
        }
        i += 1;
    }
    let Some(bang_pos) = bang.filter(|_| !bracket) else {
        return Err(Error::format("Full CFI requires one ! indirection"));
    };
    let prefix = &inner[..bang_pos];
    let suffix = &inner[bang_pos + 1..];
    let doc = index.document();
    let package = doc
        .package_doc
        .as_deref()
        .ok_or_else(|| Error::format("EPUB has no OPF package tree"))?;
    let prefix_point = package.cfi_path_resolve(0, prefix, control)?;
    if prefix_point.offset.is_some() || prefix_point.side != 0 {
        return Err(Error::format("Invalid CFI spine step"));
    }
    let part = spine_part_for_package_node(doc, package, prefix_point.node)?;
    Ok((part, suffix.to_owned()))
}

fn spine_part_for_package_node(
    doc: &Document,
    package: &Document,
    wanted_node: usize,
) -> Result<usize> {
    let root = package
        .chapters
        .first()
        .map(|c| c.root)
        .ok_or_else(|| Error::format("OPF package has no root"))?;
    let mut pkg_el = package.nodes[root].first_child;
    while let Some(c) = pkg_el {
        if package.nodes[c].kind != exreader_core::document::NodeKind::Text {
            break;
        }
        pkg_el = package.nodes[c].next_sibling;
    }
    let pkg_el = pkg_el.ok_or_else(|| Error::format("OPF package has no root element"))?;
    let mut spine = None;
    let mut child = package.nodes[pkg_el].first_child;
    while let Some(c) = child {
        if package.nodes[c].name.as_deref().map(local_name) == Some("spine") {
            if spine.is_some() {
                return Err(Error::format("EPUB package has multiple spine elements"));
            }
            spine = Some(c);
        }
        child = package.nodes[c].next_sibling;
    }
    let spine = spine.ok_or_else(|| Error::format("EPUB package has no spine"))?;
    let mut next = 0usize;
    let mut item = package.nodes[spine].first_child;
    while let Some(c) = item {
        if package.nodes[c].name.as_deref().map(local_name) == Some("itemref") {
            let idref = package.nodes[c].attribute("idref");
            while next < doc.chapters.len() && !doc.chapters[next].in_spine {
                next += 1;
            }
            if next >= doc.chapters.len() {
                return Err(Error::format("EPUB spine does not match chapters"));
            }
            let res_idx = doc.chapters[next]
                .resource
                .ok_or_else(|| Error::format("EPUB spine chapter missing resource"))?;
            if idref != Some(doc.resources[res_idx].id.as_str()) {
                return Err(Error::format("EPUB spine idref mismatch"));
            }
            if c == wanted_node {
                return Ok(next);
            }
            next += 1;
        }
        item = package.nodes[c].next_sibling;
    }
    Err(Error::format(
        "CFI step does not address an EPUB spine item",
    ))
}

fn step_end(s: &str) -> usize {
    if s.starts_with('!') {
        return 1;
    }
    let Some(after) = s.strip_prefix('/') else {
        return 0;
    };
    let digits = after.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return 0;
    }
    let mut rest = &after[digits..];
    if let Some(in_br) = rest.strip_prefix('[') {
        let bytes = in_br.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() && bytes[i] != b']' {
            if bytes[i] == b'^' && i + 1 < bytes.len() {
                i += 1;
            }
            i += 1;
        }
        rest = if i < bytes.len() { &in_br[i + 1..] } else { "" };
    }
    s.len() - rest.len()
}

fn join_cfi_range(a: &str, b: &str) -> Result<String> {
    let pa = &a[8..a.len() - 1];
    let pb = &b[8..b.len() - 1];
    let mut shared = 0usize;
    while (pa[shared..].starts_with('/') || pa[shared..].starts_with('!'))
        && (pb[shared..].starts_with('/') || pb[shared..].starts_with('!'))
    {
        let ea = step_end(&pa[shared..]);
        let eb = step_end(&pb[shared..]);
        if ea == 0 || ea != eb || pa[shared..shared + ea] != pb[shared..shared + eb] {
            break;
        }
        shared += ea;
    }
    if shared > 0 && pa.as_bytes()[shared - 1] == b'!' {
        shared -= 1;
    }
    if shared == 0 {
        return Err(Error::format("CFI range has no common parent prefix"));
    }
    let out = format!(
        "epubcfi({},{},{})",
        &pa[..shared],
        &pa[shared..],
        &pb[shared..]
    );
    if out.len() > CFI_MAX {
        return Err(Error::limit("CFI range exceeds size limit"));
    }
    Ok(out)
}
