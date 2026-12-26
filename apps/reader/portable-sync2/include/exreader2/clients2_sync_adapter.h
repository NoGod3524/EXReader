// SPDX-License-Identifier: MIT
#pragma once
#include "portable_sync.h"
#include "exreader2/client_core.h"
#include <cstdint>
#include <set>
#include <string>
#include <vector>

namespace exreader2::sync {

// Lightweight snapshot of clients2::DataStore captured BEFORE network/disk sync I/O.
// Used both to build outgoing Windows-v2 snapshots and to protect concurrent local edits
// when applying merged results back to DataStore.
struct DataStoreDraft {
  bool includeHistory = true;
  uint64_t capturedAt = 0;
  std::vector<Book> books;
  std::vector<Annotation> annotations;
  std::set<std::string> redactedAnnotationIds;
  std::set<std::string> editedMetaBookKeys;
};

struct DataStoreApplyReport {
  int booksUpdated = 0;
  int annotationsAdded = 0;
  int annotationsUpdated = 0;
  int annotationsRemoved = 0;
  int bookmarksAdded = 0;
  int bookmarksRemoved = 0;
  int keptConcurrent = 0;
};

// Captures current DataStore state for a sync cycle (safe on UI thread; no hashing or I/O).
DataStoreDraft captureDataStoreDraft(const DataStore &store,
                                     uint64_t nowMs,
                                     const std::set<std::string> &redactedAnnotationIds = {},
                                     const std::set<std::string> &editedMetaBookKeys = {});

// Builds an outgoing Windows-v2 SyncSnapshot from a DataStoreDraft, mapping all shared
// fields directly from DataStore (fixed view params, flow chapter offsets, flow/fixed
// bookmarks, series/seriesIndex/tags/metaEdited, spans/rects/context/pageLabel/chapter,
// sticky quoteRedacted, and true local edit timestamps) while preserving baseline fields
// for unmigrated or remote-only books. Never creates tombstones for remote-only books.
SyncSnapshot buildSnapshotFromDataStoreDraft(const DataStoreDraft &draft,
                                             const SyncSnapshot &baseline,
                                             const std::string &deviceId);

// Applies a merged Windows-v2 SyncSnapshot back onto DataStore (including fixed view params,
// flow chapter offsets, flow/fixed bookmarks, series/seriesIndex/tags/metaEdited, spans/rects,
// context, pageLabel, chapter, and sticky quoteRedacted) while guarding any concurrent local
// edits made between captureDataStoreDraft() and applySnapshotToDataStore().
// Never creates phantom books for remote-only entries not present locally.
DataStoreApplyReport applySnapshotToDataStore(DataStore &store,
                                              const SyncSnapshot &merged,
                                              const DataStoreDraft &preSyncDraft,
                                              bool includeHistory,
                                              uint64_t nowMs);

} // namespace exreader2::sync
