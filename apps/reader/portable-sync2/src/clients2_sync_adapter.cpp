// SPDX-License-Identifier: MIT
#include "../include/exreader2/clients2_sync_adapter.h"
#include <algorithm>
#include <cmath>
#include <map>
#include <set>

namespace exreader2::sync {
namespace {

bool isValidPortableBook(const Book &b) {
  return !formatBookId(b.sha256).empty();
}

NoteColor toSyncColor(int color) {
  switch (std::clamp(color, 0, 4)) {
    case 1: return NoteColor::Green;
    case 2: return NoteColor::Blue;
    case 3: return NoteColor::Pink;
    case 4: return NoteColor::Purple;
    default: return NoteColor::Yellow;
  }
}

int toClientColor(NoteColor color) {
  return std::clamp(static_cast<int>(color), 0, 4);
}

bool sameFloat(float a, float b, float eps = 1e-5f) {
  return std::fabs(a - b) <= eps;
}

bool sameBookMeta(const Book &a, const Book &b) {
  return a.title == b.title && a.author == b.author && a.series == b.series &&
         a.seriesIndex == b.seriesIndex && a.tags == b.tags &&
         a.favorite == b.favorite && a.metaEdited == b.metaEdited;
}

bool sameBookProgress(const Book &a, const Book &b) {
  return a.page == b.page && a.totalPages == b.totalPages &&
         a.progressPermille == b.progressPermille && a.finished == b.finished &&
         a.isFlow == b.isFlow && a.flowPart == b.flowPart &&
         a.flowOffset == b.flowOffset && a.rotation == b.rotation &&
         a.zoomMode == b.zoomMode && sameFloat(a.fraction, b.fraction) &&
         sameFloat(a.ratio, b.ratio) && sameFloat(a.pan, b.pan);
}

bool sameRects(const std::vector<TextRect> &a, const std::vector<TextRect> &b) {
  if (a.size() != b.size()) return false;
  for (size_t i = 0; i < a.size(); ++i) {
    if (!sameFloat(a[i].l, b[i].l) || !sameFloat(a[i].t, b[i].t) ||
        !sameFloat(a[i].r, b[i].r) || !sameFloat(a[i].b, b[i].b)) {
      return false;
    }
  }
  return true;
}

bool sameSpans(const std::vector<TextSpan> &a, const std::vector<TextSpan> &b) {
  if (a.size() != b.size()) return false;
  for (size_t i = 0; i < a.size(); ++i) {
    if (a[i].page != b[i].page || a[i].part != b[i].part ||
        a[i].byteStart != b[i].byteStart || a[i].byteEnd != b[i].byteEnd ||
        a[i].charStart != b[i].charStart || a[i].charEnd != b[i].charEnd ||
        !sameRects(a[i].rects, b[i].rects)) {
      return false;
    }
  }
  return true;
}

bool sameClientAnnotation(const Annotation &a, const Annotation &b) {
  return a.kind == b.kind && a.color == b.color && a.page == b.page &&
         a.endPage == b.endPage && a.start == b.start && a.end == b.end &&
         a.isFlow == b.isFlow && a.quoteRedacted == b.quoteRedacted &&
         a.part == b.part && a.byteStart == b.byteStart && a.byteEnd == b.byteEnd &&
         a.charStart == b.charStart && a.charEnd == b.charEnd &&
         a.pageLabel == b.pageLabel && a.chapter == b.chapter &&
         a.prefix == b.prefix && a.suffix == b.suffix &&
         a.quote == b.quote && a.note == b.note && a.updatedAt == b.updatedAt &&
         sameSpans(a.spans, b.spans);
}

std::vector<AnnotationSpan> toSyncSpans(const std::vector<TextSpan> &in) {
  std::vector<AnnotationSpan> out;
  size_t lim = std::min(in.size(), kMaxSyncSpansPerNote);
  out.reserve(lim);
  for (size_t i = 0; i < lim; ++i) {
    AnnotationSpan sp;
    sp.page = in[i].page;
    sp.part = in[i].part;
    sp.byteStart = static_cast<size_t>(in[i].byteStart);
    sp.byteEnd = static_cast<size_t>(in[i].byteEnd);
    sp.charStart = in[i].charStart;
    sp.charEnd = in[i].charEnd;
    size_t rlim = std::min(in[i].rects.size(), kMaxSyncRectsPerSpan);
    sp.rects.reserve(rlim);
    for (size_t j = 0; j < rlim; ++j) {
      sp.rects.push_back({in[i].rects[j].l, in[i].rects[j].t,
                          in[i].rects[j].r, in[i].rects[j].b});
    }
    out.push_back(std::move(sp));
  }
  return out;
}

std::vector<TextSpan> toClientSpans(const std::vector<AnnotationSpan> &in) {
  std::vector<TextSpan> out;
  size_t lim = std::min(in.size(), kMaxAnnotationSpans);
  out.reserve(lim);
  for (size_t i = 0; i < lim; ++i) {
    TextSpan sp;
    sp.page = in[i].page;
    sp.part = in[i].part;
    sp.byteStart = in[i].byteStart;
    sp.byteEnd = in[i].byteEnd;
    sp.charStart = in[i].charStart;
    sp.charEnd = in[i].charEnd;
    size_t rlim = std::min(in[i].rects.size(), kMaxAnnotationRectsPerSpan);
    sp.rects.reserve(rlim);
    for (size_t j = 0; j < rlim; ++j) {
      sp.rects.push_back({in[i].rects[j].l, in[i].rects[j].t,
                          in[i].rects[j].r, in[i].rects[j].b});
    }
    out.push_back(std::move(sp));
  }
  return out;
}

bool sameSyncNoteExact(const SyncNote &a, const SyncNote &b) {
  if (!hasSameNoteContent(a, b)) return false;
  if (a.charStart != b.charStart || a.charEnd != b.charEnd ||
      a.isFlow != b.isFlow || a.pageLabel != b.pageLabel ||
      a.chapter != b.chapter || a.prefix != b.prefix || a.suffix != b.suffix ||
      a.spans.size() != b.spans.size()) {
    return false;
  }
  for (size_t i = 0; i < a.spans.size(); ++i) {
    const auto &x = a.spans[i];
    const auto &y = b.spans[i];
    if (x.page != y.page || x.part != y.part || x.byteStart != y.byteStart ||
        x.byteEnd != y.byteEnd || x.charStart != y.charStart ||
        x.charEnd != y.charEnd || x.rects.size() != y.rects.size()) {
      return false;
    }
    for (size_t j = 0; j < x.rects.size(); ++j) {
      if (!sameFloat(x.rects[j].l, y.rects[j].l) ||
          !sameFloat(x.rects[j].t, y.rects[j].t) ||
          !sameFloat(x.rects[j].r, y.rects[j].r) ||
          !sameFloat(x.rects[j].b, y.rects[j].b)) {
        return false;
      }
    }
  }
  return true;
}

std::string bookmarkNoteIdForPage(int page) {
  return "bm-fixed-" + std::to_string(std::max(0, page));
}

std::string flowMarkKey(int part, uint64_t offset) {
  return std::to_string(std::max(0, part)) + ":" + std::to_string(offset);
}

std::string flowBookmarkNoteId(int part, uint64_t offset) {
  return "bm-flow-" + std::to_string(std::max(0, part)) + "-" + std::to_string(offset);
}

uint64_t flowBookmarkOffsetOf(const Annotation &a) {
  if (a.byteStart > 0) return a.byteStart;
  return static_cast<uint64_t>(std::max<int64_t>(0, a.start));
}

bool isFlowBookmark(const Annotation &a) {
  return a.kind == AnnotationKind::Bookmark && a.isFlow && a.part >= 0;
}

bool isDefaultFixedView(const Book &b) {
  return b.rotation == 0 && b.zoomMode == 1 &&
         sameFloat(b.fraction, 0.5f) && sameFloat(b.ratio, 1.0f) &&
         sameFloat(b.pan, 0.5f);
}

bool sameReadingView(const SyncReading &r, const Book &b) {
  return r.rotation == b.rotation && r.zoom == b.zoomMode &&
         sameFloat(r.fraction, b.fraction) && sameFloat(r.ratio, b.ratio) &&
         sameFloat(r.pan, b.pan);
}

bool isFlowBookFormat(const std::string &format) {
  const FormatSpec *spec = formatSpec(formatFromId(format));
  return spec && !spec->fixed;
}

std::string shaFromBookKey(const std::string &bookKey) {
  size_t colon = bookKey.find(':');
  if (colon == std::string::npos) return {};
  return bookKey.substr(colon + 1);
}

} // namespace

DataStoreDraft captureDataStoreDraft(const DataStore &store,
                                     uint64_t nowMs,
                                     const std::set<std::string> &redactedAnnotationIds,
                                     const std::set<std::string> &editedMetaBookKeys) {
  DataStoreDraft draft;
  draft.includeHistory = store.settings().saveHistory;
  draft.capturedAt = nowMs;
  draft.books = store.books();
  draft.annotations = store.annotations();
  draft.redactedAnnotationIds = redactedAnnotationIds;
  draft.editedMetaBookKeys = editedMetaBookKeys;
  return draft;
}

SyncSnapshot buildSnapshotFromDataStoreDraft(const DataStoreDraft &draft,
                                             const SyncSnapshot &baseline,
                                             const std::string &deviceId) {
  SyncSnapshot snap;
  snap.schema = kSyncSchemaVersion;
  snap.deviceId = deviceId;
  snap.updatedAt = draft.capturedAt;

  std::set<std::string> localBooks;
  std::map<std::string, std::string> bookKeyToId;

  // 1. Books: metadata & (when includeHistory) reading progress.
  for (const auto &b : draft.books) {
    if (!isValidPortableBook(b)) continue;
    std::string bid = formatBookId(b.sha256);
    localBooks.insert(bid);
    bookKeyToId[b.key] = bid;

    auto &bs = snap.books[bid];
    bs.bookId = bid;
    const SyncBookState *baseBook = nullptr;
    if (auto bit = baseline.books.find(bid); bit != baseline.books.end()) {
      baseBook = &bit->second;
    }

    // Preserve Windows-only meta fields when local book has not edited them.
    // Match Windows desktop2 policy: never emit unedited fresh-import metadata that would
    // clobber an existing remote user-edited title/author/favorite from another device.
    bool hasBaseMeta = baseBook && baseBook->meta.valid;
    bool localHasDetails = b.metaEdited || draft.editedMetaBookKeys.contains(b.key) ||
                           !b.series.empty() || b.seriesIndex != 0 || !b.tags.empty();
    bool hasUserMeta = b.favorite || localHasDetails;
    if (hasBaseMeta || hasUserMeta) {
      SyncBookMeta m = hasBaseMeta ? baseBook->meta : SyncBookMeta{};
      m.valid = true;
      bool changed = !hasBaseMeta ||
                     m.title != b.title ||
                     m.author != b.author ||
                     m.favorite != b.favorite;
      m.title = b.title;
      m.author = b.author;
      m.favorite = b.favorite;
      if (localHasDetails || !hasBaseMeta) {
        if (m.series != b.series || m.seriesIndex != b.seriesIndex || m.tags != b.tags) {
          changed = true;
        }
        m.series = b.series;
        m.seriesIndex = std::clamp(b.seriesIndex, 0, 9999);
        m.tags = b.tags;
        if (b.metaEdited || draft.editedMetaBookKeys.contains(b.key)) {
          if (!m.metaEdited) changed = true;
          m.metaEdited = true;
        }
      }
      if (changed) {
        uint64_t baseTs = hasBaseMeta ? baseBook->meta.updatedAt : 0;
        uint64_t localTs = b.metaUpdatedAt > 0 ? b.metaUpdatedAt : draft.capturedAt;
        m.updatedAt = std::max<uint64_t>(localTs, baseTs + (baseTs > 0 ? 1 : 0));
        m.deviceId = deviceId;
      }
      bs.meta = std::move(m);
    }

    if (draft.includeHistory) {
      bool hasBaseReading = baseBook && baseBook->reading.valid;
      bool localHasFlow = b.isFlow && b.flowPart >= 0;
      bool startedFixed = !localHasFlow &&
                          (b.lastOpenedAt > 0 || b.page > 0 || b.progressPermille > 0 ||
                           b.finished || !isDefaultFixedView(b));
      if (hasBaseReading || localHasFlow || startedFixed) {
        SyncReading r = hasBaseReading ? baseBook->reading : SyncReading{};
        r.valid = true;
        bool readingChanged = false;
        if (localHasFlow) {
          readingChanged = !hasBaseReading || !baseBook->reading.isFlow ||
                           baseBook->reading.flowPart != b.flowPart ||
                           baseBook->reading.flowOffset != static_cast<size_t>(b.flowOffset);
          r.isFlow = true;
          r.flowPart = b.flowPart;
          r.flowOffset = static_cast<size_t>(b.flowOffset);
          if (b.totalPages > 0 && r.pages != b.totalPages) {
            r.pages = b.totalPages;
          }
        } else if (hasBaseReading && baseBook->reading.isFlow) {
          // Legacy un-migrated local flow book: preserve baseline flow position.
          if (b.totalPages > 0 && r.pages != b.totalPages) {
            r.pages = b.totalPages;
          }
        } else {
          bool applyView = !hasBaseReading || !isDefaultFixedView(b) || b.readingUpdatedAt > 0;
          int nextPage = std::max(0, b.page);
          int nextPages = b.totalPages > 0 ? b.totalPages : r.pages;
          readingChanged = !hasBaseReading || r.isFlow ||
                           r.page != nextPage ||
                           (b.totalPages > 0 && r.pages != nextPages) ||
                           (applyView && !sameReadingView(r, b));
          r.isFlow = false;
          r.page = nextPage;
          r.pages = nextPages;
          if (applyView) {
            r.rotation = std::clamp(b.rotation, 0, 3);
            r.fraction = std::clamp(b.fraction, 0.0f, 1.0f);
            r.ratio = std::clamp(b.ratio, 0.1f, 8.0f);
            r.pan = std::clamp(b.pan, 0.0f, 1.0f);
            r.zoom = std::clamp(b.zoomMode, 0, 2);
          }
        }
        if (readingChanged) {
          uint64_t baseTs = hasBaseReading ? baseBook->reading.updatedAt : 0;
          uint64_t localTs = b.readingUpdatedAt > 0 ? b.readingUpdatedAt
                             : (b.lastOpenedAt > 0 ? b.lastOpenedAt : draft.capturedAt);
          r.updatedAt = std::max<uint64_t>(localTs, baseTs + (baseTs > 0 ? 1 : 0));
          r.deviceId = deviceId;
        }
        bs.reading = std::move(r);
      }
    }
  }

  // 2. Annotations (Highlight / Note / PageNote) & Bookmarks (fixed + flow).
  std::map<std::string, std::set<std::string>> presentNoteIds;
  std::map<std::string, std::set<int>> presentFixedBookmarks;
  std::map<std::string, std::set<std::string>> presentFlowBookmarks;

  for (const auto &a : draft.annotations) {
    std::string bid;
    if (auto it = bookKeyToId.find(a.bookKey); it != bookKeyToId.end()) {
      bid = it->second;
    } else {
      bid = formatBookId(shaFromBookKey(a.bookKey));
    }
    if (!isValidBookId(bid)) continue;
    localBooks.insert(bid);
    auto &bs = snap.books[bid];
    bs.bookId = bid;

    const SyncBookState *baseBook = nullptr;
    if (auto bit = baseline.books.find(bid); bit != baseline.books.end()) {
      baseBook = &bit->second;
    }

    if (a.kind == AnnotationKind::Bookmark) {
      if (!draft.includeHistory) continue;
      bs.reading.valid = true;
      uint64_t bmTs = a.updatedAt > 0 ? a.updatedAt : (a.createdAt > 0 ? a.createdAt : draft.capturedAt);
      if (isFlowBookmark(a)) {
        uint64_t off = flowBookmarkOffsetOf(a);
        std::string mk = flowMarkKey(a.part, off);
        presentFlowBookmarks[bid].insert(mk);
        SyncFlowMark fm{a.part, static_cast<size_t>(off), a.note, false, bmTs, deviceId};
        if (baseBook) {
          if (auto mit = baseBook->reading.flowMarks.find(mk);
              mit != baseBook->reading.flowMarks.end()) {
            if (!mit->second.deleted && mit->second.label == fm.label) {
              fm = mit->second;
            } else {
              fm.updatedAt = std::max<uint64_t>(bmTs, mit->second.updatedAt + 1);
            }
          }
        }
        bs.reading.flowMarks[mk] = std::move(fm);
      } else {
        int pg = std::max(0, a.page);
        presentFixedBookmarks[bid].insert(pg);
        SyncFixedMark fm{pg, false, bmTs, deviceId};
        if (baseBook) {
          if (auto mit = baseBook->reading.fixedMarks.find(pg);
              mit != baseBook->reading.fixedMarks.end()) {
            if (!mit->second.deleted) {
              fm = mit->second;
            } else {
              fm.updatedAt = std::max<uint64_t>(bmTs, mit->second.updatedAt + 1);
            }
          }
        }
        bs.reading.fixedMarks[pg] = std::move(fm);
      }
      continue;
    }

    if (!isValidSyncNoteId(a.id)) continue;
    const SyncNote *baseNote = nullptr;
    if (baseBook) {
      if (auto bnit = baseBook->notes.find(a.id); bnit != baseBook->notes.end()) {
        baseNote = &bnit->second;
      }
    }

    // Start from baseline to preserve any Windows-only fields not populated locally.
    SyncNote sn = baseNote ? *baseNote : SyncNote{};
    sn.id = a.id;
    sn.deleted = false;
    sn.kind = (a.kind == AnnotationKind::PageNote) ? NoteKind::PageNote : NoteKind::Highlight;
    sn.color = toSyncColor(a.color);
    sn.isFlow = a.isFlow || (baseNote && baseNote->isFlow);
    sn.page = std::max(0, a.page);
    sn.endPage = std::max({sn.page, a.endPage, baseNote ? baseNote->endPage : sn.page});
    if (a.part >= 0) sn.part = a.part;
    if (!a.pageLabel.empty()) sn.pageLabel = a.pageLabel;
    if (!a.chapter.empty()) sn.chapter = a.chapter;
    if (sn.isFlow) {
      if (a.byteStart > 0 || a.byteEnd > 0) {
        sn.byteStart = static_cast<size_t>(a.byteStart);
        sn.byteEnd = static_cast<size_t>(std::max(a.byteStart, a.byteEnd));
      } else if (a.start >= 0 && a.end >= a.start && !baseNote) {
        sn.byteStart = static_cast<size_t>(a.start);
        sn.byteEnd = static_cast<size_t>(a.end);
      }
      if (a.charStart > 0 || a.charEnd > 0) {
        sn.charStart = static_cast<size_t>(a.charStart);
        sn.charEnd = static_cast<size_t>(std::max(a.charStart, a.charEnd));
      }
    } else {
      if (a.charStart > 0 || a.charEnd > 0) {
        sn.charStart = static_cast<size_t>(a.charStart);
        sn.charEnd = static_cast<size_t>(std::max(a.charStart, a.charEnd));
      } else if (a.start >= 0 && a.end >= a.start && !baseNote) {
        sn.charStart = static_cast<size_t>(a.start);
        sn.charEnd = static_cast<size_t>(a.end);
      }
      if (a.byteStart > 0 || a.byteEnd > 0) {
        sn.byteStart = static_cast<size_t>(a.byteStart);
        sn.byteEnd = static_cast<size_t>(std::max(a.byteStart, a.byteEnd));
      }
    }
    if (!a.spans.empty()) {
      sn.spans = toSyncSpans(a.spans);
    }
    sn.note = a.note;

    bool localRedacted = a.quoteRedacted || draft.redactedAnnotationIds.contains(a.id);
    bool stickyRedacted = localRedacted || (baseNote && baseNote->quoteRedacted);
    sn.quoteRedacted = stickyRedacted;
    if (stickyRedacted) {
      sn.quote.clear();
      sn.prefix.clear();
      sn.suffix.clear();
    } else {
      sn.quote = a.quote;
      if (!a.prefix.empty()) sn.prefix = a.prefix;
      if (!a.suffix.empty()) sn.suffix = a.suffix;
    }

    if (baseNote && sameSyncNoteExact(*baseNote, sn)) {
      sn.revision = baseNote->revision;
      sn.createdAt = baseNote->createdAt ? baseNote->createdAt : a.createdAt;
      sn.updatedAt = baseNote->updatedAt;
      sn.deviceId = baseNote->deviceId;
    } else {
      sn.revision = baseNote ? (baseNote->revision + 1) : 1;
      sn.createdAt = (baseNote && baseNote->createdAt > 0) ? baseNote->createdAt : a.createdAt;
      uint64_t minTs = baseNote ? (baseNote->updatedAt + 1) : 0;
      uint64_t localTs = a.updatedAt > 0 ? a.updatedAt : draft.capturedAt;
      sn.updatedAt = std::max(localTs, minTs);
      sn.deviceId = deviceId;
    }
    bs.notes[sn.id] = std::move(sn);
    presentNoteIds[bid].insert(a.id);
  }

  // 3. Emit tombstones ONLY for books present in this local profile.
  for (const auto &[bid, baseBook] : baseline.books) {
    if (!localBooks.contains(bid)) continue;

    // Note tombstones
    auto pit = presentNoteIds.find(bid);
    for (const auto &[nid, bn] : baseBook.notes) {
      if (bn.deleted) continue;
      if (pit == presentNoteIds.end() || !pit->second.contains(nid)) {
        auto &bs = snap.books[bid];
        bs.bookId = bid;
        SyncNote tomb;
        tomb.id = nid;
        tomb.revision = bn.revision + 1;
        tomb.createdAt = bn.createdAt;
        tomb.updatedAt = std::max(draft.capturedAt, bn.updatedAt + 1);
        tomb.deviceId = deviceId;
        tomb.deleted = true;
        tomb.quoteRedacted = bn.quoteRedacted;
        bs.notes[nid] = std::move(tomb);
      }
    }

    // Fixed & flow bookmark tombstones (only when history sync is enabled)
    if (draft.includeHistory) {
      auto bmit = presentFixedBookmarks.find(bid);
      for (const auto &[pg, bm] : baseBook.reading.fixedMarks) {
        if (bm.deleted) continue;
        if (bmit == presentFixedBookmarks.end() || !bmit->second.contains(pg)) {
          auto &bs = snap.books[bid];
          bs.bookId = bid;
          bs.reading.valid = true;
          bs.reading.fixedMarks[pg] = {pg, true,
                                       std::max(draft.capturedAt, bm.updatedAt + 1),
                                       deviceId};
        }
      }
      auto fmit = presentFlowBookmarks.find(bid);
      for (const auto &[mk, bm] : baseBook.reading.flowMarks) {
        if (bm.deleted) continue;
        if (fmit == presentFlowBookmarks.end() || !fmit->second.contains(mk)) {
          auto &bs = snap.books[bid];
          bs.bookId = bid;
          bs.reading.valid = true;
          bs.reading.flowMarks[mk] = {bm.part, bm.offset, {}, true,
                                      std::max(draft.capturedAt, bm.updatedAt + 1),
                                      deviceId};
        }
      }
    }
  }
  return snap;
}

DataStoreApplyReport applySnapshotToDataStore(DataStore &store,
                                              const SyncSnapshot &merged,
                                              const DataStoreDraft &preSyncDraft,
                                              bool includeHistory,
                                              uint64_t nowMs) {
  DataStoreApplyReport report;

  std::map<std::string, const Book *> draftBooksByKey;
  for (const auto &b : preSyncDraft.books) draftBooksByKey[b.key] = &b;

  std::map<std::string, const Annotation *> draftAnnsById;
  for (const auto &a : preSyncDraft.annotations) draftAnnsById[a.id] = &a;

  // Map portable sha256 bookId -> local DataStore bookKey (never create phantom books).
  std::map<std::string, std::string> localKeyByBookId;
  for (const auto &b : store.books()) {
    std::string bid = formatBookId(b.sha256);
    if (!bid.empty()) localKeyByBookId.try_emplace(bid, b.key);
  }

  for (const auto &[bid, bstate] : merged.books) {
    auto kit = localKeyByBookId.find(bid);
    if (kit == localKeyByBookId.end()) continue;
    const std::string &localKey = kit->second;
    Book *cur = store.findBook(localKey);
    if (!cur) continue;
    const Book *draftBook = nullptr;
    if (auto dit = draftBooksByKey.find(localKey); dit != draftBooksByKey.end()) {
      draftBook = dit->second;
    }

    // 1. Metadata (title, author, series, seriesIndex, tags, metaEdited, favorite)
    if (bstate.meta.valid) {
      bool metaChangedLocally = draftBook && !sameBookMeta(*cur, *draftBook);
      if (metaChangedLocally) {
        ++report.keptConcurrent;
      } else {
        bool dirty = false;
        const auto &m = bstate.meta;
        std::string nextTitle = m.title.empty() ? cur->title : m.title;
        uint64_t ts = m.updatedAt > 0 ? m.updatedAt : nowMs;
        bool detailsDiff = (cur->title != nextTitle || cur->author != m.author ||
                            cur->series != m.series || cur->seriesIndex != m.seriesIndex ||
                            cur->tags != m.tags || cur->metaEdited != m.metaEdited);
        if (detailsDiff) {
          store.updateBookDetails(localKey, nextTitle, m.author, m.series,
                                  m.seriesIndex, m.tags, m.metaEdited, ts);
          dirty = true;
        }
        if (cur->favorite != m.favorite) {
          store.setFavorite(localKey, m.favorite, ts);
          dirty = true;
        }
        if (dirty) ++report.booksUpdated;
      }
    }

    // 2. Reading progress (fixed + view state / flow part+offset) & bookmarks (fixed + flow)
    if (includeHistory && store.settings().saveHistory && bstate.reading.valid) {
      const auto &sr = bstate.reading;
      bool progChangedLocally = draftBook && !sameBookProgress(*cur, *draftBook);
      if (progChangedLocally) {
        ++report.keptConcurrent;
      } else {
        uint64_t rts = sr.updatedAt > 0 ? sr.updatedAt : nowMs;
        if (sr.isFlow && isFlowBookFormat(cur->format) && sr.flowPart >= 0) {
          bool flowDiff = (!cur->isFlow || cur->flowPart != sr.flowPart ||
                           cur->flowOffset != static_cast<uint64_t>(sr.flowOffset));
          if (flowDiff) {
            store.updateFlowProgress(localKey, sr.flowPart,
                                     static_cast<uint64_t>(sr.flowOffset),
                                     cur->page, cur->progressPermille,
                                     cur->finished, rts);
            ++report.booksUpdated;
          }
        } else if (!sr.isFlow && !isFlowBookFormat(cur->format)) {
          int pages = sr.pages > 0 ? sr.pages : cur->totalPages;
          int pg = std::max(0, sr.page);
          if (pages > 0) pg = std::min(pg, pages - 1);
          int permille = pages > 0
                             ? static_cast<int>((static_cast<int64_t>(pg) + 1) * 1000 / pages)
                             : cur->progressPermille;
          bool done = cur->finished || (pages > 0 && pg + 1 >= pages && sr.updatedAt > 0);
          bool updatedAny = false;
          if (cur->page != pg || cur->totalPages != pages) {
            store.updateProgress(localKey, pg, pages, permille, done, rts);
            updatedAny = true;
          }
          if (!sameReadingView(sr, *cur)) {
            store.updateFixedViewState(localKey, sr.rotation, sr.fraction,
                                       sr.ratio, sr.pan, sr.zoom, rts);
            updatedAny = true;
          }
          if (updatedAny) ++report.booksUpdated;
        }
      }

      // Fixed bookmarks reconciliation (matches by page within this book).
      std::map<int, Annotation> localBmByPage;
      std::map<std::string, Annotation> localFlowBmByKey;
      for (const auto &a : store.annotationsFor(localKey)) {
        if (a.kind != AnnotationKind::Bookmark) continue;
        if (isFlowBookmark(a)) {
          localFlowBmByKey.try_emplace(flowMarkKey(a.part, flowBookmarkOffsetOf(a)), a);
        } else {
          localBmByPage.try_emplace(a.page, a);
        }
      }
      std::map<int, Annotation> draftBmByPage;
      std::map<std::string, Annotation> draftFlowBmByKey;
      for (const auto &a : preSyncDraft.annotations) {
        if (a.bookKey != localKey || a.kind != AnnotationKind::Bookmark) continue;
        if (isFlowBookmark(a)) {
          draftFlowBmByKey.try_emplace(flowMarkKey(a.part, flowBookmarkOffsetOf(a)), a);
        } else {
          draftBmByPage.try_emplace(a.page, a);
        }
      }
      for (const auto &[pg, fm] : sr.fixedMarks) {
        if (pg < 0) continue;
        auto lit = localBmByPage.find(pg);
        auto dit = draftBmByPage.find(pg);
        bool hadLocal = (lit != localBmByPage.end());
        bool hadDraft = (dit != draftBmByPage.end());
        if (fm.deleted) {
          if (hadLocal) {
            if (!hadDraft) {
              ++report.keptConcurrent;
              continue;
            }
            if (store.removeAnnotation(lit->second.id)) ++report.bookmarksRemoved;
          }
        } else {
          if (!hadLocal) {
            if (hadDraft) {
              ++report.keptConcurrent;
              continue;
            }
            Annotation bm;
            bm.id = bookmarkNoteIdForPage(pg);
            if (store.findAnnotation(bm.id)) {
              bm.id = "bm-" + bid.substr(7, 8) + "-" + std::to_string(pg);
            }
            bm.bookKey = localKey;
            bm.kind = AnnotationKind::Bookmark;
            bm.page = pg;
            bm.endPage = pg;
            bm.isFlow = false;
            bm.part = -1;
            bm.createdAt = fm.updatedAt > 0 ? fm.updatedAt : nowMs;
            bm.updatedAt = bm.createdAt;
            store.addAnnotation(bm, bm.updatedAt);
            ++report.bookmarksAdded;
          }
        }
      }
      // Flow bookmarks reconciliation (matches by "<part>:<offset>" within this book).
      for (const auto &[mk, fm] : sr.flowMarks) {
        if (fm.part < 0) continue;
        auto lit = localFlowBmByKey.find(mk);
        auto dit = draftFlowBmByKey.find(mk);
        bool hadLocal = (lit != localFlowBmByKey.end());
        bool hadDraft = (dit != draftFlowBmByKey.end());
        if (fm.deleted) {
          if (hadLocal) {
            if (!hadDraft) {
              ++report.keptConcurrent;
              continue;
            }
            if (store.removeAnnotation(lit->second.id)) ++report.bookmarksRemoved;
          }
        } else {
          if (!hadLocal) {
            if (hadDraft) {
              ++report.keptConcurrent;
              continue;
            }
            Annotation bm;
            bm.id = flowBookmarkNoteId(fm.part, static_cast<uint64_t>(fm.offset));
            if (store.findAnnotation(bm.id)) {
              bm.id = "bmf-" + bid.substr(7, 8) + "-" + std::to_string(fm.part) + "-" +
                      std::to_string(fm.offset);
            }
            bm.bookKey = localKey;
            bm.kind = AnnotationKind::Bookmark;
            bm.isFlow = true;
            bm.part = fm.part;
            bm.page = 0;
            bm.endPage = 0;
            bm.byteStart = static_cast<uint64_t>(fm.offset);
            bm.byteEnd = static_cast<uint64_t>(fm.offset);
            bm.start = static_cast<int64_t>(fm.offset);
            bm.end = static_cast<int64_t>(fm.offset);
            bm.note = fm.label;
            bm.createdAt = fm.updatedAt > 0 ? fm.updatedAt : nowMs;
            bm.updatedAt = bm.createdAt;
            store.addAnnotation(bm, bm.updatedAt);
            ++report.bookmarksAdded;
          } else if (lit->second.note != fm.label) {
            if (hadDraft && !sameClientAnnotation(lit->second, dit->second)) {
              ++report.keptConcurrent;
              continue;
            }
            Annotation updated = lit->second;
            updated.note = fm.label;
            updated.updatedAt = std::max(updated.updatedAt, fm.updatedAt);
            store.upsertAnnotation(updated, updated.updatedAt);
            ++report.annotationsUpdated;
          }
        }
      }
    }

    // 3. Notes (Highlight / PageNote)
    for (const auto &[nid, sn] : bstate.notes) {
      const Annotation *curAnn = store.findAnnotation(nid);
      auto dit = draftAnnsById.find(nid);
      bool existedInDraft = (dit != draftAnnsById.end());

      if (sn.deleted) {
        if (curAnn) {
          if (existedInDraft && !sameClientAnnotation(*curAnn, *dit->second)) {
            ++report.keptConcurrent;
            continue;
          }
          if (store.removeAnnotation(nid)) ++report.annotationsRemoved;
        }
        continue;
      }

      Annotation incoming;
      incoming.id = nid;
      incoming.bookKey = localKey;
      incoming.kind = (sn.kind == NoteKind::PageNote) ? AnnotationKind::PageNote
                                                      : AnnotationKind::Highlight;
      incoming.color = toClientColor(sn.color);
      incoming.page = std::max(0, sn.page);
      incoming.endPage = std::max(incoming.page, sn.endPage);
      incoming.isFlow = sn.isFlow;
      incoming.quoteRedacted = sn.quoteRedacted || (curAnn && curAnn->quoteRedacted);
      incoming.part = sn.part;
      incoming.byteStart = sn.byteStart;
      incoming.byteEnd = std::max(sn.byteStart, sn.byteEnd);
      incoming.charStart = sn.charStart;
      incoming.charEnd = std::max(sn.charStart, sn.charEnd);
      if (sn.isFlow) {
        incoming.start = static_cast<int64_t>(sn.byteStart);
        incoming.end = static_cast<int64_t>(std::max(sn.byteStart, sn.byteEnd));
      } else {
        incoming.start = static_cast<int64_t>(sn.charStart);
        incoming.end = static_cast<int64_t>(std::max(sn.charStart, sn.charEnd));
      }
      incoming.pageLabel = sn.pageLabel;
      incoming.chapter = sn.chapter;
      incoming.spans = toClientSpans(sn.spans);
      if (!incoming.quoteRedacted) {
        incoming.quote = sn.quote;
        incoming.prefix = sn.prefix;
        incoming.suffix = sn.suffix;
      }
      incoming.note = sn.note;
      incoming.createdAt = sn.createdAt > 0 ? sn.createdAt : (sn.updatedAt > 0 ? sn.updatedAt : nowMs);
      incoming.updatedAt = sn.updatedAt > 0 ? sn.updatedAt : incoming.createdAt;

      if (curAnn) {
        if (existedInDraft && !sameClientAnnotation(*curAnn, *dit->second)) {
          ++report.keptConcurrent;
          continue;
        }
        incoming.sdkNoteId = curAnn->sdkNoteId;
        incoming.createdAt = curAnn->createdAt > 0 ? curAnn->createdAt : incoming.createdAt;
        // Preserve existing local timestamp if nothing materially changed.
        Annotation probe = incoming;
        probe.updatedAt = curAnn->updatedAt;
        if (!sameClientAnnotation(*curAnn, probe)) {
          uint64_t ts = std::max(curAnn->updatedAt, incoming.updatedAt);
          store.upsertAnnotation(incoming, ts);
          ++report.annotationsUpdated;
        }
      } else {
        if (existedInDraft) {
          // Locally deleted while sync was in flight — keep deletion.
          ++report.keptConcurrent;
          continue;
        }
        store.addAnnotation(incoming, incoming.updatedAt);
        ++report.annotationsAdded;
      }
    }
  }
  return report;
}

} // namespace exreader2::sync
