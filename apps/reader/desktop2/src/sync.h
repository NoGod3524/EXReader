// SPDX-License-Identifier: MIT
#pragma once
#include "notes.h"
#include "library.h"

namespace desk {

constexpr UINT SyncMessage = WM_APP + 6;
constexpr size_t maxSyncSnapshotBytes = 8u * 1024u * 1024u;
constexpr size_t maxSyncDevices = 64;
constexpr size_t maxSyncBooks = 2000;
constexpr size_t maxSyncNotesPerBook = 4096;
constexpr size_t maxSyncSpansPerNote = 256;
constexpr size_t maxSyncRectsPerSpan = 256;
constexpr size_t maxSyncMarksPerBook = 4096;
constexpr size_t maxSyncSecretBytes = 2048;
constexpr unsigned syncSchemaVersion = 2u;

enum class SyncBackend : int { None = 0, Folder = 1, WebDAV = 2 };

struct SyncConfig {
    bool enabled = false;
    SyncBackend backend = SyncBackend::None;
    wstring folderPath;     // Local, mapped drive (Z:\...), or UNC (\\server\share\dir)
    wstring webdavUrl;      // HTTPS collection URL ending in '/' (no credentials/query/fragment)
    wstring username;       // Non-secret display username for WebDAV Basic auth
    string accountId;       // Random lowercase UUID for Credential Manager scoping
    string deviceId;        // Random 32 lowercase hex ID for this profile/device
    bool hasStoredCredential = false; // Persisted flag only; secret lives in Windows Credential Manager
};

struct SyncFixedMark {
    int page = 0;
    bool deleted = false;
    u64 updatedAt = 0;
    string deviceId;
};

struct SyncFlowMark {
    int part = -1;
    size_t offset = 0;
    wstring label;
    bool deleted = false;
    u64 updatedAt = 0;
    string deviceId;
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
    u64 updatedAt = 0;
    string deviceId;
    std::map<int, SyncFixedMark> fixedMarks;
    std::map<string, SyncFlowMark> flowMarks; // keyed by "<part>:<offset>"
};

struct SyncBookMeta {
    bool valid = false;
    wstring title;
    wstring author;
    wstring series;
    int seriesIndex = 0;
    vector<wstring> tags;
    bool favorite = false;
    bool metaEdited = false;
    u64 updatedAt = 0;
    string deviceId;
};

struct SyncNote {
    string id;
    u64 revision = 1;
    u64 createdAt = 0;
    u64 updatedAt = 0;
    string deviceId;
    bool deleted = false;
    NoteKind kind = NoteKind::Highlight;
    NoteColor color = NoteColor::Yellow;
    bool isFlow = false;
    bool quoteRedacted = false;
    int page = 0;
    int endPage = 0;
    wstring pageLabel;
    wstring chapter;
    int part = -1;
    size_t byteStart = 0;
    size_t byteEnd = 0;
    size_t charStart = 0;
    size_t charEnd = 0;
    vector<AnnotationSpan> spans;
    wstring quote;
    wstring note;
    wstring prefix;
    wstring suffix;
};

struct SyncBookState {
    string bookId; // "sha256:<64 lowercase hex>"
    SyncReading reading;
    SyncBookMeta meta;
    std::map<string, SyncNote> notes; // keyed by annotation id
};

struct SyncConflict {
    string bookId;
    string itemId;       // annotation id or "meta" or "reading"
    string kind;         // "note"
    u64 winnerUpdatedAt = 0;
    string winnerDeviceId;
    u64 loserUpdatedAt = 0;
    string loserDeviceId;
    NoteColor loserColor = NoteColor::Yellow;
    wstring loserText;
    u64 detectedAt = 0;
};

struct SyncSnapshot {
    unsigned schema = syncSchemaVersion;
    string deviceId;
    u64 updatedAt = 0;
    u64 seq = 0;
    std::map<string, SyncBookState> books; // keyed by bookId
    vector<SyncConflict> conflicts;        // kept conflicts synced idempotently across devices
};

struct SyncIdCacheEntry {
    u64 size = 0;
    u64 stamp = 0;
    string bookId;
    // Saved under a width-folded path, so it may describe a different file. Only a matching
    // size and time make it usable, never a missing file.
    bool legacy = false;
};

struct SyncReport {
    bool ok = false;
    bool cancelled = false;
    bool isTest = false;
    int uploadedBytes = 0;
    int remoteDevices = 0;
    int remoteSkipped = 0;
    int booksPushed = 0;
    int booksPulled = 0;
    int notesMerged = 0;
    int tombstonesApplied = 0;
    int conflictsKept = 0;
    int readingUpdated = 0;
    int metaUpdated = 0;
    u64 completedAt = 0;
    wstring summary;
    wstring error;
};

struct SyncLocalInput {
    bool includeHistory = true; // mirrors settings.remember
    std::map<string, fs::path> bookIdToLocalPath; // primary local path for each bookId
    SyncSnapshot snapshot;
};

// Lightweight UI-thread capture (NO file reads, NO SHA-256 hashing on UI thread).
struct SyncDraftLibraryItem {
    u64 id = 0;
    fs::path path;
    wstring title, author, series;
    int seriesIndex = 0;
    vector<wstring> tags;
    bool favorite = false;
    bool metaEdited = false;
    u64 addedAt = 0, lastOpened = 0;
};
struct SyncDraftFixedRecord {
    fs::path path;
    int page = 0, pages = 0, rotation = 0;
    float fraction = 0.5f, ratio = 1.f, pan = 0.5f;
    int zoom = 1;
    std::set<int> marks;
};
struct SyncDraftFlowState {
    wstring flowKey;
    fs::path path;
    TextPos pos;
    vector<FlowBookmark> marks;
};
struct SyncDraftNote {
    Annotation ann;
};
struct SyncLocalDraft {
    bool includeHistory = true;
    string deviceId;
    u64 capturedAt = 0;
    u64 seq = 0;
    vector<SyncDraftLibraryItem> libraryItems;
    vector<SyncDraftFixedRecord> fixedRecords;
    vector<SyncDraftFlowState> flowStates;
    vector<SyncDraftNote> notes;
    std::map<wstring, SyncIdCacheEntry> idCacheSnapshot;
};

struct DisconnectResult {
    bool credDeleted = true;
    DWORD credError = 0;
    wstring message;
};

struct SyncResult {
    SyncReport report;
    SyncSnapshot merged;
    vector<SyncConflict> newConflicts;
    u64 nextSeq = 0;
    // Maps back to local paths when applying on UI thread:
    std::map<string, fs::path> bookIdToLocalPath;
    // Updated local-only SHA-256 cache entries computed on worker thread:
    std::map<wstring, SyncIdCacheEntry> idCacheUpdates;
    // Snapshot of the exact local state captured before network I/O (for concurrent-edit guard):
    std::shared_ptr<SyncLocalDraft> draft;
    bool includeHistory = true;
    u64 generation = 0;
};

struct SyncProgress {
    u64 generation = 0;
    wstring message;
};

// Validation & crypto helpers (native Windows BCrypt + Credential Manager)
bool isValidHexLower(const string &s, size_t minLen, size_t maxLen);
bool isValidBookId(const string &s);
bool isValidDeviceId(const string &s);
bool isValidSyncNoteId(const string &s);
bool isValidUuidLower(const string &s);
bool isReservedWindowsName(const string &name);
bool isValidUtf8Strict(const string &s);
string randomHexId(size_t byteCount);
string randomUuidLower();

// Portable SHA-256 content ID ("sha256:<64 hex>") independent of filename/path.
bool computeFileSha256(const fs::path &path, string &outHex, u64 *outSize = nullptr, u64 *outStamp = nullptr);
string sha256OfBytes(const void *data, size_t len);

// URL validation: HTTPS required for non-loopback; HTTP allowed ONLY for loopback test server.
bool isLoopbackHost(const string &hostLower);
bool validateWebDavUrl(const wstring &rawUrl, bool allowLoopbackHttp, string &normalizedUtf8, wstring &errorOut);
string redactUrlForDisplay(const wstring &rawUrl);

// Windows Credential Manager ONLY (no plaintext secrets on disk or in logs).
// Credentials are cryptographically/explicitly bound to (normalizedUrl, username).
enum class CredStatus { Ok, NotFound, Mismatch, Unavailable, Error };
CredStatus syncCredPutBound(const string &accountId, const string &normalizedUrl,
                            const string &username, const string &password, DWORD *errOut = nullptr);
CredStatus syncCredGetBound(const string &accountId, const string &normalizedUrl,
                            const string &expectedUsername, string &passwordOut, DWORD *errOut = nullptr);
bool syncCredDelete(const string &accountId, DWORD *errOut = nullptr);
wstring formatDisconnectMessage(bool credDeleted, DWORD credError);
void syncWipeString(string &s);
void syncWipeWString(wstring &s);

// Build SyncLocalInput from a lightweight UI-thread draft (runs SHA-256 on worker thread).
SyncLocalInput buildSyncInputFromDraft(const SyncLocalDraft &draft,
                                      const SyncSnapshot &baseline,
                                      std::map<wstring, SyncIdCacheEntry> &idCacheUpdates,
                                      std::atomic<bool> *cancel = nullptr,
                                      const std::function<void(const wstring &)> &onProgress = {});

// Serialization & strict bounded parsing (no local paths, no book bytes, no restricted quotes).
string serializeSyncSnapshot(const SyncSnapshot &snap, bool includeHistory);
bool parseSyncSnapshot(const string &json, SyncSnapshot &out, wstring &errorOut);
bool hasSameNoteContent(const SyncNote &a, const SyncNote &b);

// Deterministic, commutative, idempotent merge engine.
struct MergeStats {
    int readingUpdated = 0;
    int metaUpdated = 0;
    int notesMerged = 0;
    int tombstonesApplied = 0;
    int conflictsKept = 0;
};
MergeStats mergeSyncSnapshot(SyncSnapshot &target, const SyncSnapshot &incoming,
                             const SyncSnapshot &baseline,
                             vector<SyncConflict> &conflicts,
                             bool includeHistory, u64 nowMs);

// Local folder/NAS (incl. UNC & mapped drives) transport.
bool syncFolderTest(const fs::path &root, wstring &errorOut);
bool syncFolderListDevices(const fs::path &root, vector<string> &deviceIds, int &skippedOut, wstring &errorOut);
bool syncFolderReadSnapshot(const fs::path &root, const string &deviceId, string &outJson, wstring &errorOut);
bool syncFolderWriteSnapshot(const fs::path &root, const string &deviceId, const string &json, wstring &errorOut);

// WinHTTP HTTPS WebDAV transport (TLS validated, redirects refused, DTD prohibited).
struct DavOptions {
    string rootUrl;           // validated, ending in '/'
    string username;          // borrowed/ephemeral only
    string password;          // borrowed/ephemeral only
    bool allowLoopbackHttp = false;
    unsigned timeoutMs = 15000;
    std::atomic<bool> *cancel = nullptr;
};
bool syncDavTest(const DavOptions &opt, wstring &errorOut, int *httpStatusOut = nullptr);
bool syncDavListDevices(const DavOptions &opt, vector<string> &deviceIds, int &skippedOut, wstring &errorOut);
bool syncDavReadSnapshot(const DavOptions &opt, const string &deviceId, string &outJson, wstring &errorOut);
bool syncDavWriteSnapshot(const DavOptions &opt, const string &deviceId, const string &json, wstring &errorOut);

// Local-only persistent sync config & merged state ledger (NO secrets ever written here).
class SyncStore {
    fs::path base;
    static std::atomic<u64> tempSeq;

    fs::path configPath() const { return base / L"sync.json"; }
    fs::path statePath() const { return base / L"sync_state.json"; }
    fs::path idCachePath() const { return base / L"sync_ids.json"; }
public:
    SyncConfig config;
    SyncSnapshot baseline;
    vector<SyncConflict> conflicts;
    std::map<wstring, SyncIdCacheEntry> idCache; // pathKey(local path) -> sha256 cache
    u64 seq = 0;
    u64 lastSyncAt = 0;
    wstring lastSummary;
    wstring lastError;

    explicit SyncStore(fs::path folder) : base(std::move(folder)) {}
    const fs::path &directory() const { return base; }

    void load();
    bool saveConfig() const;
    bool saveState() const;
    bool saveIdCache() const;
    void ensureIdentity();
    string resolveBookId(const fs::path &path, bool *computed = nullptr);
    DisconnectResult disconnectAndForget();

    // Runs one full deterministic sync cycle synchronously (called from SyncWorker or tests).
    SyncResult runSync(const SyncConfig &cfg,
                       const SyncLocalInput &local,
                       const string &ephemeralUser,
                       const string &ephemeralPass,
                       bool allowLoopbackHttp,
                       std::atomic<bool> *cancel = nullptr,
                       const std::function<void(const wstring &)> &onProgress = {});
    SyncReport runTest(const SyncConfig &cfg,
                       const string &ephemeralUser,
                       const string &ephemeralPass,
                       bool allowLoopbackHttp,
                       std::atomic<bool> *cancel = nullptr);
};

// Dedicated background worker for opt-in manual sync/test calls.
// Never runs automatically and never touches reader/library workers.
class SyncWorker {
    struct Job {
        bool isTest = false;
        u64 generation = 0;
        SyncConfig config;
        SyncLocalInput local;
        std::shared_ptr<SyncLocalDraft> draft;
        SyncSnapshot baseline;
        vector<SyncConflict> existingConflicts;
        u64 currentSeq = 0;
        string user;
        string pass;
        bool allowLoopbackHttp = false;
    };
    std::mutex gate;
    std::condition_variable cv;
    HWND window = nullptr;
    fs::path stateDir;
    std::optional<Job> pending;
    std::deque<SyncProgress> progressQueue;
    std::deque<SyncResult> resultQueue;
    std::atomic<bool> busyFlag{false};
    std::atomic<bool> cancelFlag{false};
    u64 genSeq = 0;
    bool stopping = false;
    std::thread thread;
    void run();
    void post();
public:
    SyncWorker(HWND notify, fs::path dir);
    SyncWorker(const SyncWorker &) = delete;
    SyncWorker &operator=(const SyncWorker &) = delete;
    ~SyncWorker();

    bool isBusy() const { return busyFlag.load(); }
    void requestCancel() { cancelFlag.store(true); }
    u64 startTest(const SyncConfig &cfg, const string &user, const string &pass, bool allowLoopbackHttp = false);
    u64 startSync(const SyncConfig &cfg, const SyncLocalInput &local, const SyncSnapshot &baseline,
                  const vector<SyncConflict> &conflicts, u64 currentSeq,
                  const string &user, const string &pass, bool allowLoopbackHttp = false);
    u64 startSyncDraft(const SyncConfig &cfg, std::shared_ptr<SyncLocalDraft> draft,
                       const SyncSnapshot &baseline, const vector<SyncConflict> &conflicts,
                       u64 currentSeq, const string &user, const string &pass,
                       bool allowLoopbackHttp = false);
    void take(std::deque<SyncProgress> &progOut, std::deque<SyncResult> &resOut);
    bool waitIdle(unsigned timeoutMs);
};

} // namespace desk
