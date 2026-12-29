// SPDX-License-Identifier: MIT
//! Exact byte searches over a lazy fixed-page provider.

use super::{FixedDocument, SearchMatch};
use crate::error::{Control, Error, Result, Status, check_cancelled};
use crate::text::{KmpMatcher, round_forward_utf8};

#[derive(Debug, Clone, Copy)]
struct Resume {
    start: usize,
    end: usize,
    page: usize,
    base: usize,
    size: usize,
}

/// A continuation for exact UTF-8 searches on **one** fixed document.
///
/// Start with a fresh cursor after switching documents or editing earlier pages.
/// A continuation inside or immediately after the last hit reloads its start
/// page, even for a different needle. If its length changed the scan restarts
/// from page zero. No page text is retained between calls.
#[derive(Debug, Default, Clone, Copy)]
pub struct FixedSearchCursor {
    last: Option<Resume>,
}

impl FixedSearchCursor {
    /// Find the next match at or after a global byte offset.
    pub fn find(
        &mut self,
        doc: &(impl FixedDocument + ?Sized),
        offset: usize,
        needle: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Option<SearchMatch>> {
        self.scan(doc, offset, needle, control, None)
    }

    pub(super) fn all(
        doc: &(impl FixedDocument + ?Sized),
        offset: usize,
        needle: &str,
        control: Option<&Control<'_>>,
    ) -> Result<Vec<SearchMatch>> {
        let mut hits = Vec::new();
        Self::default().scan(doc, offset, needle, control, Some(&mut hits))?;
        Ok(hits)
    }

    fn scan(
        &mut self,
        doc: &(impl FixedDocument + ?Sized),
        offset: usize,
        needle: &str,
        control: Option<&Control<'_>>,
        mut all: Option<&mut Vec<SearchMatch>>,
    ) -> Result<Option<SearchMatch>> {
        // An error or cancellation invalidates the continuation. Restore it
        // on a miss only if we actually rechecked its page.
        let count = doc.page_count();
        let mut hint = self
            .last
            .take()
            .filter(|h| h.start < offset && offset <= h.end && h.page < count);
        let matcher = KmpMatcher::new(needle.as_bytes(), control)?;
        let mut page = hint.map_or(0, |h| h.page);
        let mut total = hint.map_or(0, |h| h.base);
        let mut bases = Vec::new();
        let mut state = 0;
        while page < count {
            check_cancelled(control)?;
            let result = doc.page_text(page, control);
            check_cancelled(control)?;
            let text = match result {
                Ok(text) => Some(text),
                Err(err) if err.status == Status::NoTextLayer => None,
                Err(err) => return Err(err),
            };
            let bytes = text.as_ref().map_or(&[][..], |text| text.as_bytes());
            if hint.is_some_and(|h| h.page == page && h.size != bytes.len()) {
                hint = None;
                page = 0;
                total = 0;
                continue;
            }
            let next = total
                .checked_add(bytes.len())
                .ok_or_else(|| Error::limit("Document text offsets overflow"))?;
            bases.push(total);
            let mut from = round_forward_utf8(bytes, offset.saturating_sub(total));
            while let Some(end) = matcher.scan_from(bytes, from, &mut state, control)? {
                let start = total + end - needle.len();
                // Empty pages have equal bases. The last such base is the
                // first page that actually contributes a byte to the hit.
                let i = bases.partition_point(|&base| base <= start) - 1;
                let first = page - (bases.len() - 1 - i);
                let hit = SearchMatch {
                    start,
                    end: total + end,
                    start_page: first,
                    start_offset: start - bases[i],
                    end_page: page,
                    end_offset: end,
                };
                if let Some(hits) = &mut all {
                    hits.push(hit);
                    state = 0;
                    from = end;
                } else {
                    self.last = Some(Resume {
                        start,
                        end: hit.end,
                        page: first,
                        base: bases[i],
                        size: bases.get(i + 1).copied().unwrap_or(next) - bases[i],
                    });
                    return Ok(Some(hit));
                }
            }
            total = next;
            page += 1;
        }
        if total == 0 {
            return Err(Error::no_text_layer("Document has no text layer"));
        }
        self.last = hint;
        Ok(None)
    }
}
