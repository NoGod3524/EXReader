// SPDX-License-Identifier: MIT
#pragma once
#include <atomic>
#include <cstddef>
#include <cstdint>
#include <filesystem>
#include <functional>
#include <map>
#include <set>
#include <string>
#include <vector>

namespace exreader2::sync {

inline constexpr unsigned kSyncSchemaVersion = 2u;
inline constexpr size_t kMaxSyncSnapshotBytes = 8u * 1024u * 1024u;
inline constexpr size_t kMaxSyncDevices = 64;
inline constexpr size_t kMaxSyncBooks = 2000;
inline constexpr size_t kMaxSyncNotesPerBook = 4096;
inline constexpr size_t kMaxSyncSpansPerNote = 256;
inline constexpr size_t kMaxSyncRectsPerSpan = 256;
inline constexpr size_t kMaxSyncMarksPerBook = 4096;
inline constexpr size_t kMaxSyncConflicts = 256;
inline constexpr size_t kMaxSyncTagsPerItem = 32;
inline constexpr size_t kMaxSyncMetaChars = 512;
inline constexpr size_t kMaxSyncLabelChars = 512;
inline constexpr size_t kMaxSyncPageLabelChars = 64;
inline constexpr size_t kMaxSyncChapterChars = 256;
inline constexpr size_t kMaxSyncNoteTextChars = 16384;
inline constexpr size_t kMaxSyncQuoteTextChars = 8192;
inline constexpr size_t kMaxSyncContextChars = 96;
inline constexpr size_t kMaxDavXmlBytes = 4u * 1024u * 1024u;
inline constexpr size_t kMaxDavEntries = 2000;
inline constexpr const char *kSyncRootDir = "exreader-sync-v2";
inline constexpr const char *kSyncDevicesDir = "devices";
inline constexpr const char *kSyncSnapshotFile = "snapshot.json";

enum class SyncBackend : int { None = 0, Folder = 1, WebDAV = 2 };
enum class NoteKind : int { Highlight = 0, PageNote = 1 };
enum class NoteColor : int { Yellow = 0, Green = 1, Blue = 2, Pink = 3, Purple = 4 };

struct Rect {
  float l = 0.0f;
  float t = 0.0f;
  float r = 0.0f;
  float b = 0.0f;
};

struct AnnotationSpan {
  int page = 0;          // 0-based page index (primary for fixed, cached for flow)
  int part = -1;         // flow chapter index (-1 for fixed)
  size_t byteStart = 0;  // flow UTF-8 byte start within chapter
  size_t byteEnd = 0;    // flow UTF-8 byte end within chapter
  int charStart = 0;     // UTF-16 offset in page plain text (fixed)
  int charEnd = 0;       // UTF-16 end offset in page plain text (fixed)
  std::vector<Rect> rects;
};

struct SyncConfig {
  bool enabled = false;
  SyncBackend backend = SyncBackend::None;
  std::string folderPath;       // Local / shared directory (UTF-8)
  std::string webdavUrl;        // Validated HTTPS collection URL ending in '/'
  std::string username;         // Non-secret display username
  std::string accountId;        // Random lowercase UUID for platform keystore scoping
  std::string deviceId;         // Random 32 lowercase hex ID for this device profile
  bool hasStoredCredential = false; // Flag only; secret lives in platform keystore/keychain
};

struct SyncFixedMark {
  int page = 0;
  bool deleted = false;
  uint64_t updatedAt = 0;
  std::string deviceId;
};

struct SyncFlowMark {
  int part = -1;
  size_t offset = 0;
  std::string label;
  bool deleted = false;
  uint64_t updatedAt = 0;
  std::string deviceId;
};

struct SyncReading {
  bool valid = false;
  bool isFlow = false;
  int page = 0;
  int pages = 0;
  int rotation = 0;
  float fraction = 0.5f;
  float ratio = 1.0f;
  float pan = 0.5f;
  int zoom = 1; // 0=Free, 1=Page, 2=Width
  int flowPart = -1;
  size_t flowOffset = 0;
  uint64_t updatedAt = 0;
  std::string deviceId;
  std::map<int, SyncFixedMark> fixedMarks;
  std::map<std::string, SyncFlowMark> flowMarks; // keyed by "<part>:<offset>"
};

struct SyncBookMeta {
  bool valid = false;
  std::string title;
  std::string author;
  std::string series;
  int seriesIndex = 0;
  std::vector<std::string> tags;
  bool favorite = false;
  bool metaEdited = false;
  uint64_t updatedAt = 0;
  std::string deviceId;
};

struct SyncNote {
  std::string id;
  uint64_t revision = 1;
  uint64_t createdAt = 0;
  uint64_t updatedAt = 0;
  std::string deviceId;
  bool deleted = false;
  NoteKind kind = NoteKind::Highlight;
  NoteColor color = NoteColor::Yellow;
  bool isFlow = false;
  bool quoteRedacted = false;
  int page = 0;
  int endPage = 0;
  std::string pageLabel;
  std::string chapter;
  int part = -1;
  size_t byteStart = 0;
  size_t byteEnd = 0;
  size_t charStart = 0;
  size_t charEnd = 0;
  std::vector<AnnotationSpan> spans;
  std::string quote;
  std::string note;
  std::string prefix;
  std::string suffix;
};

struct SyncBookState {
  std::string bookId; // "sha256:<64 lowercase hex>"
  SyncReading reading;
  SyncBookMeta meta;
  std::map<std::string, SyncNote> notes; // keyed by annotation id
};

struct SyncConflict {
  std::string bookId;
  std::string itemId; // annotation id
  std::string kind = "note";
  uint64_t winnerUpdatedAt = 0;
  std::string winnerDeviceId;
  uint64_t loserUpdatedAt = 0;
  std::string loserDeviceId;
  NoteColor loserColor = NoteColor::Yellow;
  std::string loserText;
  uint64_t detectedAt = 0;
};

struct SyncSnapshot {
  unsigned schema = kSyncSchemaVersion;
  std::string deviceId;
  uint64_t updatedAt = 0;
  uint64_t seq = 0;
  std::map<std::string, SyncBookState> books; // keyed by bookId
  std::vector<SyncConflict> conflicts;
};

struct MergeStats {
  int readingUpdated = 0;
  int metaUpdated = 0;
  int notesMerged = 0;
  int tombstonesApplied = 0;
  int conflictsKept = 0;
};

struct SyncReport {
  bool ok = false;
  bool cancelled = false;
  size_t uploadedBytes = 0;
  int remoteDevices = 0;
  int remoteSkipped = 0;
  int booksPushed = 0;
  int booksPulled = 0;
  int notesMerged = 0;
  int tombstonesApplied = 0;
  int conflictsKept = 0;
  int readingUpdated = 0;
  int metaUpdated = 0;
  uint64_t completedAt = 0;
  std::string summary;
  std::string error;
};

struct SyncResult {
  SyncReport report;
  SyncSnapshot merged;
  std::vector<SyncConflict> newConflicts;
  uint64_t nextSeq = 0;
};

// Narrow WebDAV callback interface for Android (JNI/OkHttp) and Apple (ObjC++/URLSession).
// Implementations MUST enforce TLS certificate validation, refuse HTTP redirects,
// attach credentials only to the validated root URL, and never log secrets.
class DavTransport {
 public:
  virtual ~DavTransport() = default;
  virtual bool listDevices(std::vector<std::string> &deviceIds, int &skippedOut,
                           std::string &errorOut) = 0;
  virtual bool readSnapshot(const std::string &deviceId, std::string &jsonOut,
                            std::string &errorOut) = 0;
  virtual bool writeSnapshot(const std::string &deviceId, const std::string &json,
                             std::string &errorOut) = 0;
};

// Validation & identity helpers (platform-independent; SHA-256 hex supplied by host).
bool isValidHexLower(const std::string &s, size_t minLen, size_t maxLen);
bool isValidBookId(const std::string &s);
bool isValidDeviceId(const std::string &s);
bool isValidSyncNoteId(const std::string &s);
bool isValidUuidLower(const std::string &s);
bool isReservedWindowsName(const std::string &name);
bool isValidUtf8Strict(const std::string &s);
bool isLoopbackHost(const std::string &hostLower);
std::string formatBookId(const std::string &sha256Hex);
std::string extractSha256Hex(const std::string &bookId);
std::string randomHexId(size_t byteCount = 16);
std::string randomUuidLower();
const char *noteColorSlug(NoteColor color);
NoteColor noteColorFromSlug(const std::string &slug);
std::string clampUtf16Units(const std::string &utf8, size_t maxUtf16Units);

// URL & WebDAV XML security helpers.
bool validateWebDavUrl(const std::string &rawUrl, bool allowLoopbackHttp,
                       std::string &normalizedOut, std::string &errorOut);
std::string redactUrlForDisplay(const std::string &rawUrl);
bool parseDavMultiStatusDeviceIds(const std::string &xml,
                                  const std::string &normalizedRootUrl,
                                  bool allowLoopbackHttp,
                                  std::vector<std::string> &deviceIds,
                                  int &skippedOut,
                                  std::string &errorOut);

// Serialization & strict bounded RFC 8259 JSON parsing (Windows v2 wire compatible).
std::string serializeSyncSnapshot(const SyncSnapshot &snap, bool includeHistory);
bool parseSyncSnapshot(const std::string &json, SyncSnapshot &out, std::string &errorOut);
bool hasSameNoteContent(const SyncNote &a, const SyncNote &b);

// Deterministic, commutative, idempotent merge engine matching Windows desktop2.
MergeStats mergeSyncSnapshot(SyncSnapshot &target,
                             const SyncSnapshot &incoming,
                             const SyncSnapshot &baseline,
                             std::vector<SyncConflict> &conflicts,
                             bool includeHistory,
                             uint64_t nowMs);

// Portable local/shared folder transport (same layout as Windows desktop2).
bool syncFolderTest(const std::filesystem::path &root, std::string &errorOut);
bool syncFolderListDevices(const std::filesystem::path &root,
                           std::vector<std::string> &deviceIds,
                           int &skippedOut,
                           std::string &errorOut);
bool syncFolderReadSnapshot(const std::filesystem::path &root,
                            const std::string &deviceId,
                            std::string &outJson,
                            std::string &errorOut);
bool syncFolderWriteSnapshot(const std::filesystem::path &root,
                             const std::string &deviceId,
                             const std::string &json,
                             std::string &errorOut);

// Local-only persistent sync config & merged state ledger (NO secrets ever stored).
// Uses the same filenames as Windows desktop2: sync.json, sync_state.json, sync_snapshot.json.
class PortableSyncStore {
 public:
  SyncConfig config;
  SyncSnapshot baseline;
  std::vector<SyncConflict> conflicts;
  uint64_t seq = 0;
  uint64_t lastSyncAt = 0;
  std::string lastSummary;
  std::string lastError;

  explicit PortableSyncStore(std::filesystem::path folder);
  const std::filesystem::path &directory() const { return base_; }

  bool load();
  bool saveConfig() const;
  bool saveState() const;
  void ensureIdentity();
  void disconnectAndForget();

  // Runs one full deterministic sync cycle against a folder root or DavTransport.
  // Never publishes book bytes or local file paths.
  SyncResult runFolderSync(const SyncConfig &cfg,
                           const SyncSnapshot &local,
                           bool includeHistory,
                           uint64_t nowMs,
                           const std::atomic<bool> *cancel = nullptr,
                           const std::function<void(const std::string &)> &onProgress = {});

  SyncResult runDavSync(const SyncConfig &cfg,
                        DavTransport &dav,
                        const SyncSnapshot &local,
                        bool includeHistory,
                        uint64_t nowMs,
                        bool allowLoopbackHttp = false,
                        const std::atomic<bool> *cancel = nullptr,
                        const std::function<void(const std::string &)> &onProgress = {});

 private:
  std::filesystem::path base_;
  static std::atomic<uint64_t> tempSeq_;

  std::filesystem::path configPath() const { return base_ / "sync.json"; }
  std::filesystem::path statePath() const { return base_ / "sync_state.json"; }
  std::filesystem::path snapshotPath() const { return base_ / "sync_snapshot.json"; }

  SyncResult runWithCallbacks(
      const SyncConfig &cfg,
      const SyncSnapshot &local,
      bool includeHistory,
      uint64_t nowMs,
      const std::function<bool(std::vector<std::string> &, int &, std::string &)> &listFn,
      const std::function<bool(const std::string &, std::string &, std::string &)> &readFn,
      const std::function<bool(const std::string &, const std::string &, std::string &)> &writeFn,
      const std::atomic<bool> *cancel,
      const std::function<void(const std::string &)> &onProgress);
};

} // namespace exreader2::sync
