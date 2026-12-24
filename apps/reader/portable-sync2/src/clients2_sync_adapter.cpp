// SPDX-License-Identifier: MIT
#include "../include/exreader2/clients2_sync_adapter.h"
#include <algorithm>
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

bool sameBookMeta(const Book &a, const Book &b) {
  return a.title == b.title && a.author == b.author && a.favorite == b.favorite;
}

bool sameBookProgress(const Book &a, const Book &b) {
  return a.page == b.page && a.totalPages == b.totalPages &&
         a.progressPermille == b.progressPermille && a.finished == b.finished;
}

bool sameClientAnnotation(const Annotation &a, const Annotation &b) {
  return a.kind == b.kind && a.color == b.color && a.page == b.page &&
         a.start == b.start && a.end == b.end && a.quote == b.quote &&
         a.note == b.note && a.updatedAt == b.updatedAt;
}

std::string bookmarkNoteIdForPage(int page) {
  return "bm-fixed-" + std::to_string(std::max(0, page));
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

    // Preserve Windows-only meta fields (series, seriesIndex, tags, metaEdited) from baseline.
    // Match Windows desktop2 policy: never emit unedited fresh-import metadata that would
    // clobber an existing remote user-edited title/author/favorite from another device.
    bool hasBaseMeta = baseBook && baseBook->meta.valid;
    bool hasUserMeta = b.favorite || draft.editedMetaBookKeys.contains(b.key);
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
      if (changed) {
        m.metaEdited = true;
        uint64_t baseTs = hasBaseMeta ? baseBook->meta.updatedAt : 0;
        m.updatedAt = std::max<uint64_t>(draft.capturedAt, baseTs + (baseTs > 0 ? 1 : 0));
        m.deviceId = deviceId;
      }
      bs.meta = std::move(m);
    }

    if (draft.includeHistory) {
      bool hasBaseReading = baseBook && baseBook->reading.valid;
      bool started = b.lastOpenedAt > 0 || b.page > 0 || b.progressPermille > 0 || b.finished;
      if (hasBaseReading || started) {
        SyncReading r = hasBaseReading ? baseBook->reading : SyncReading{};
        r.valid = true;
        bool wasFlow = hasBaseReading ? baseBook->reading.isFlow : false;
        if (!hasBaseReading) {
          r.isFlow = false;
        }
        bool pageChanged = !hasBaseReading ||
                           (!wasFlow && (r.page != b.page || (b.totalPages > 0 && r.pages != b.totalPages)));
        if (!wasFlow) {
          r.page = std::max(0, b.page);
          if (b.totalPages > 0) r.pages = b.totalPages;
        } else if (b.totalPages > 0 && r.pages != b.totalPages) {
          r.pages = b.totalPages;
        }
        if (pageChanged) {
          uint64_t baseTs = hasBaseReading ? baseBook->reading.updatedAt : 0;
          uint64_t localTs = hasBaseReading ? draft.capturedAt
                                            : (b.lastOpenedAt > 0 ? b.lastOpenedAt : 0);
          r.updatedAt = std::max<uint64_t>(localTs, baseTs + (baseTs > 0 ? 1 : 0));
          r.deviceId = deviceId;
        }
        bs.reading = std::move(r);
      }
    }
  }

  // 2. Annotations (Highlight / Note / PageNote) & Bookmarks.
  std::map<std::string, std::set<std::string>> presentNoteIds;
  std::map<std::string, std::set<int>> presentFixedBookmarks;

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
      int pg = std::max(0, a.page);
      presentFixedBookmarks[bid].insert(pg);
      bs.reading.valid = true;
      SyncFixedMark fm{pg, false, draft.capturedAt, deviceId};
      if (baseBook) {
        if (auto mit = baseBook->reading.fixedMarks.find(pg);
            mit != baseBook->reading.fixedMarks.end() && !mit->second.deleted) {
          fm = mit->second;
        }
      }
      bs.reading.fixedMarks[pg] = std::move(fm);
      continue;
    }

    if (!isValidSyncNoteId(a.id)) continue;
    const SyncNote *baseNote = nullptr;
    if (baseBook) {
      if (auto bnit = baseBook->notes.find(a.id); bnit != baseBook->notes.end()) {
        baseNote = &bnit->second;
      }
    }

    // Start from baseline to preserve Windows-only fields (spans, rects, prefix, suffix, etc.).
    SyncNote sn = baseNote ? *baseNote : SyncNote{};
    sn.id = a.id;
    sn.deleted = false;
    sn.kind = (a.kind == AnnotationKind::PageNote) ? NoteKind::PageNote : NoteKind::Highlight;
    sn.color = toSyncColor(a.color);
    sn.page = std::max(0, a.page);
    if (!baseNote || sn.endPage < sn.page) sn.endPage = sn.page;
    if (a.start >= 0 && a.end >= a.start) {
      if (sn.isFlow) {
        sn.byteStart = static_cast<size_t>(a.start);
        sn.byteEnd = static_cast<size_t>(a.end);
      } else {
        sn.charStart = static_cast<size_t>(a.start);
        sn.charEnd = static_cast<size_t>(a.end);
      }
    } else if (!baseNote) {
      sn.charStart = 0;
      sn.charEnd = 0;
    }
    sn.note = a.note;

    bool localRedacted = draft.redactedAnnotationIds.contains(a.id);
    bool stickyRedacted = localRedacted || (baseNote && baseNote->quoteRedacted);
    sn.quoteRedacted = stickyRedacted;
    if (stickyRedacted) {
      sn.quote.clear();
      sn.prefix.clear();
      sn.suffix.clear();
    } else {
      sn.quote = a.quote;
    }

    if (baseNote && hasSameNoteContent(*baseNote, sn)) {
      sn.revision = baseNote->revision;
      sn.createdAt = baseNote->createdAt ? baseNote->createdAt : a.createdAt;
      sn.updatedAt = baseNote->updatedAt;
      sn.deviceId = baseNote->deviceId;
    } else {
      sn.revision = baseNote ? (baseNote->revision + 1) : 1;
      sn.createdAt = (baseNote && baseNote->createdAt > 0) ? baseNote->createdAt : a.createdAt;
      uint64_t minTs = baseNote ? (baseNote->updatedAt + 1) : 0;
      sn.updatedAt = std::max({a.updatedAt, draft.capturedAt, minTs});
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

    // Fixed bookmark tombstones (only when history sync is enabled)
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

    // 1. Metadata (title, author, favorite)
    if (bstate.meta.valid) {
      bool metaChangedLocally = draftBook && !sameBookMeta(*cur, *draftBook);
      if (metaChangedLocally) {
        ++report.keptConcurrent;
      } else {
        bool dirty = false;
        const auto &m = bstate.meta;
        std::string nextTitle = m.title.empty() ? cur->title : m.title;
        if (cur->title != nextTitle || cur->author != m.author) {
          store.updateBookMeta(localKey, nextTitle, m.author);
          dirty = true;
        }
        if (cur->favorite != m.favorite) {
          store.setFavorite(localKey, m.favorite);
          dirty = true;
        }
        if (dirty) ++report.booksUpdated;
      }
    }

    // 2. Reading progress & fixed bookmarks (ONLY when history is enabled)
    if (includeHistory && store.settings().saveHistory && bstate.reading.valid) {
      const auto &sr = bstate.reading;
      if (!sr.isFlow && !isFlowBookFormat(cur->format)) {
        bool progChangedLocally = draftBook && !sameBookProgress(*cur, *draftBook);
        if (progChangedLocally) {
          ++report.keptConcurrent;
        } else {
          int pages = sr.pages > 0 ? sr.pages : cur->totalPages;
          int pg = std::max(0, sr.page);
          if (pages > 0) pg = std::min(pg, pages - 1);
          int permille = pages > 0
                             ? static_cast<int>((static_cast<int64_t>(pg) + 1) * 1000 / pages)
                             : cur->progressPermille;
          bool done = cur->finished || (pages > 0 && pg + 1 >= pages && sr.updatedAt > 0);
          if (cur->page != pg || cur->totalPages != pages) {
            store.updateProgress(localKey, pg, pages, permille, done,
                                 sr.updatedAt > 0 ? sr.updatedAt : nowMs);
            ++report.booksUpdated;
          }
        }
      }

      // Fixed bookmarks reconciliation (matches by page within this book).
      std::map<int, Annotation> localBmByPage;
      for (const auto &a : store.annotationsFor(localKey)) {
        if (a.kind == AnnotationKind::Bookmark) {
          localBmByPage.try_emplace(a.page, a);
        }
      }
      std::map<int, Annotation> draftBmByPage;
      for (const auto &a : preSyncDraft.annotations) {
        if (a.bookKey == localKey && a.kind == AnnotationKind::Bookmark) {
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
              // User re-added this bookmark while sync was in flight.
              ++report.keptConcurrent;
              continue;
            }
            if (store.removeAnnotation(lit->second.id)) ++report.bookmarksRemoved;
          }
        } else {
          if (!hadLocal) {
            if (hadDraft) {
              // User deleted this bookmark while sync was in flight.
              ++report.keptConcurrent;
              continue;
            }
            Annotation bm;
            bm.id = bookmarkNoteIdForPage(pg);
            // Avoid colliding if another book already has that page bookmark id.
            if (store.findAnnotation(bm.id)) {
              bm.id = "bm-" + bid.substr(7, 8) + "-" + std::to_string(pg);
            }
            bm.bookKey = localKey;
            bm.kind = AnnotationKind::Bookmark;
            bm.page = pg;
            bm.createdAt = fm.updatedAt > 0 ? fm.updatedAt : nowMs;
            bm.updatedAt = bm.createdAt;
            store.addAnnotation(bm, bm.updatedAt);
            ++report.bookmarksAdded;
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

      if (curAnn) {
        if (existedInDraft && !sameClientAnnotation(*curAnn, *dit->second)) {
          ++report.keptConcurrent;
          continue;
        }
        int nextColor = toClientColor(sn.color);
        bool noteDiff = (curAnn->note != sn.note || curAnn->color != nextColor);
        bool needRedact = sn.quoteRedacted && !curAnn->quote.empty();
        if (noteDiff || needRedact) {
          if (needRedact) {
            Annotation copy = *curAnn;
            copy.color = nextColor;
            copy.note = sn.note;
            copy.quote.clear();
            copy.updatedAt = std::max(curAnn->updatedAt, sn.updatedAt);
            store.removeAnnotation(nid);
            store.addAnnotation(copy, copy.updatedAt);
          } else {
            store.updateAnnotation(nid, nextColor, sn.note,
                                   std::max(curAnn->updatedAt, sn.updatedAt));
          }
          ++report.annotationsUpdated;
        }
      } else {
        if (existedInDraft) {
          // Locally deleted while sync was in flight — keep deletion.
          ++report.keptConcurrent;
          continue;
        }
        Annotation ann;
        ann.id = nid;
        ann.bookKey = localKey;
        ann.kind = (sn.kind == NoteKind::PageNote) ? AnnotationKind::PageNote
                                                   : AnnotationKind::Highlight;
        ann.color = toClientColor(sn.color);
        ann.page = std::max(0, sn.page);
        if (sn.isFlow) {
          ann.start = static_cast<int64_t>(sn.byteStart);
          ann.end = static_cast<int64_t>(std::max(sn.byteStart, sn.byteEnd));
        } else {
          ann.start = static_cast<int64_t>(sn.charStart);
          ann.end = static_cast<int64_t>(std::max(sn.charStart, sn.charEnd));
        }
        ann.quote = sn.quoteRedacted ? std::string{} : sn.quote;
        ann.note = sn.note;
        ann.createdAt = sn.createdAt > 0 ? sn.createdAt : (sn.updatedAt > 0 ? sn.updatedAt : nowMs);
        ann.updatedAt = sn.updatedAt > 0 ? sn.updatedAt : ann.createdAt;
        store.addAnnotation(ann, ann.updatedAt);
        ++report.annotationsAdded;
      }
    }
  }
  return report;
}

} // namespace exreader2::sync
