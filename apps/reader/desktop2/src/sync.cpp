// SPDX-License-Identifier: MIT
#include "sync.h"
#include <bcrypt.h>
#include <wincred.h>
#include <algorithm>
#include <cctype>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <sstream>

namespace desk {

std::atomic<u64> SyncStore::tempSeq{1};

namespace {
constexpr size_t maxSyncFileReadBytes = maxSyncSnapshotBytes;
constexpr size_t maxSyncIdCacheEntries = 10000;
constexpr size_t maxSyncConflicts = 256;
constexpr size_t maxSyncLabelChars = 512;
constexpr size_t maxSyncMetaChars = 512;
constexpr size_t maxBookFileBytesForHash = 1024ull * 1024ull * 1024ull; // 1 GiB safety cap
constexpr wchar_t credTargetPrefix[] = L"EXReaderDesktop2/sync/";

int hexVal(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

string toHexLower(const unsigned char *data, size_t n) {
    static constexpr char kHex[] = "0123456789abcdef";
    string out;
    out.reserve(n * 2);
    for (size_t i = 0; i < n; ++i) {
        out.push_back(kHex[data[i] >> 4]);
        out.push_back(kHex[data[i] & 0x0f]);
    }
    return out;
}

bool safeAtomicWrite(const fs::path &dest, const string &content, u64 seq, wstring *errOut) {
    try {
        auto parent = dest.parent_path();
        if (!parent.empty()) {
            DWORD attrs = GetFileAttributesW(parent.c_str());
            if (attrs == INVALID_FILE_ATTRIBUTES) {
                std::error_code ec;
                fs::create_directories(parent, ec);
                if (ec) {
                    if (errOut) *errOut = L"无法创建同步目录，请检查路径与权限。";
                    return false;
                }
                attrs = GetFileAttributesW(parent.c_str());
            }
            if (attrs == INVALID_FILE_ATTRIBUTES || !(attrs & FILE_ATTRIBUTE_DIRECTORY) ||
                (attrs & FILE_ATTRIBUTE_REPARSE_POINT)) {
                if (errOut) *errOut = L"目标同步目录不可用或为重解析点。";
                return false;
            }
        }
        auto temp = parent / (L".exr-sync-" + to_wstring(GetCurrentProcessId()) +
                              L"-" + to_wstring(seq) + L".tmp");
        HANDLE h = CreateFileW(temp.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS,
                               FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
        if (h == INVALID_HANDLE_VALUE) {
            if (errOut) *errOut = L"无法创建同步临时文件，请检查写入权限。";
            return false;
        }
        const unsigned char *p = reinterpret_cast<const unsigned char *>(content.data());
        size_t left = content.size();
        bool ok = true;
        while (left > 0) {
            DWORD chunk = DWORD(min<size_t>(left, 1u << 20));
            DWORD wrote = 0;
            if (!WriteFile(h, p, chunk, &wrote, nullptr) || wrote != chunk) {
                ok = false;
                break;
            }
            p += wrote;
            left -= wrote;
        }
        if (ok && !FlushFileBuffers(h)) ok = false;
        CloseHandle(h);
        if (!ok) {
            DeleteFileW(temp.c_str());
            if (errOut) *errOut = L"写入同步临时文件失败，请检查磁盘空间。";
            return false;
        }
        if (!MoveFileExW(temp.c_str(), dest.c_str(),
                         MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) {
            DeleteFileW(temp.c_str());
            if (errOut) *errOut = L"原子替换同步文件失败。";
            return false;
        }
        return true;
    } catch (...) {
        if (errOut) *errOut = L"写入同步文件时发生异常。";
        return false;
    }
}

bool readBoundedFile(const fs::path &p, size_t maxBytes, string &out, wstring *errOut) {
    out.clear();
    DWORD attrs = GetFileAttributesW(p.c_str());
    if (attrs == INVALID_FILE_ATTRIBUTES) {
        if (errOut) *errOut = L"同步文件不存在。";
        return false;
    }
    if ((attrs & FILE_ATTRIBUTE_DIRECTORY) || (attrs & FILE_ATTRIBUTE_REPARSE_POINT)) {
        if (errOut) *errOut = L"同步文件类型不安全（目录或重解析点）。";
        return false;
    }
    HANDLE h = CreateFileW(p.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
                           FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
    if (h == INVALID_HANDLE_VALUE) {
        if (errOut) *errOut = L"无法读取同步文件。";
        return false;
    }
    LARGE_INTEGER sizeLi{};
    if (!GetFileSizeEx(h, &sizeLi) || sizeLi.QuadPart < 0 ||
        uint64_t(sizeLi.QuadPart) > uint64_t(maxBytes)) {
        CloseHandle(h);
        if (errOut) *errOut = L"同步文件超出安全大小上限。";
        return false;
    }
    size_t expected = size_t(sizeLi.QuadPart);
    out.resize(expected);
    size_t total = 0;
    bool ok = true;
    while (total < expected) {
        DWORD chunk = DWORD(min<size_t>(expected - total, 1u << 20));
        DWORD got = 0;
        if (!ReadFile(h, out.data() + total, chunk, &got, nullptr) || got == 0) {
            ok = false;
            break;
        }
        total += got;
    }
    // Check if file grew while being read.
    char extra = 0;
    DWORD extraGot = 0;
    if (ok && ReadFile(h, &extra, 1, &extraGot, nullptr) && extraGot > 0) {
        ok = false;
        if (errOut) *errOut = L"同步文件在读取过程中发生变化。";
    }
    CloseHandle(h);
    if (!ok || total != expected) {
        out.clear();
        if (errOut && errOut->empty()) *errOut = L"读取同步文件失败。";
        return false;
    }
    return true;
}

class Sha256Ctx {
    BCRYPT_ALG_HANDLE alg = nullptr;
    BCRYPT_HASH_HANDLE hash = nullptr;
    vector<unsigned char> obj;
public:
    bool ok = false;
    Sha256Ctx() {
        if (BCryptOpenAlgorithmProvider(&alg, BCRYPT_SHA256_ALGORITHM, nullptr, 0) < 0) return;
        DWORD bytes = 0, size = 0;
        if (BCryptGetProperty(alg, BCRYPT_OBJECT_LENGTH, reinterpret_cast<PUCHAR>(&size),
                              sizeof(size), &bytes, 0) < 0) return;
        obj.resize(size);
        if (BCryptCreateHash(alg, &hash, obj.data(), size, nullptr, 0, 0) < 0) return;
        ok = true;
    }
    ~Sha256Ctx() {
        if (hash) BCryptDestroyHash(hash);
        if (alg) BCryptCloseAlgorithmProvider(alg, 0);
    }
    bool update(const void *data, size_t n) {
        if (!ok) return false;
        const unsigned char *p = static_cast<const unsigned char *>(data);
        while (n > 0) {
            ULONG chunk = ULONG(min<size_t>(n, 1u << 24));
            if (BCryptHashData(hash, const_cast<PUCHAR>(p), chunk, 0) < 0) return false;
            p += chunk;
            n -= chunk;
        }
        return true;
    }
    string finish() {
        unsigned char digest[32]{};
        if (!ok || BCryptFinishHash(hash, digest, sizeof(digest), 0) < 0) return {};
        return toHexLower(digest, sizeof(digest));
    }
};

wstring clampW(wstring s, size_t limit) {
    if (s.size() <= limit) return s;
    if (limit > 0 && IS_HIGH_SURROGATE(s[limit - 1])) --limit;
    s.resize(limit);
    return s;
}

bool validNumber(const JsonVal *v) {
    return v && v->type == JsonVal::Type::Number && std::isfinite(v->num);
}

bool parseU64Safe(const JsonVal *v, u64 &out) {
    if (!validNumber(v) || v->num < 0.0 || v->num > double(UINT64_MAX)) return false;
    out = u64(v->num);
    return true;
}

bool parseIntRange(const JsonVal *v, int lo, int hi, int &out) {
    if (!validNumber(v) || v->num < double(lo) || v->num > double(hi)) return false;
    out = int(v->num);
    return true;
}

bool newerStamp(u64 aTime, const string &aDev, u64 bTime, const string &bDev) {
    if (aTime != bTime) return aTime > bTime;
    return aDev > bDev;
}

bool newerNote(const SyncNote &a, const SyncNote &b) {
    if (a.updatedAt != b.updatedAt) return a.updatedAt > b.updatedAt;
    if (a.revision != b.revision) return a.revision > b.revision;
    return a.deviceId > b.deviceId;
}

bool sameMetaContent(const SyncBookMeta &a, const SyncBookMeta &b) {
    return a.title == b.title && a.author == b.author && a.series == b.series &&
           a.seriesIndex == b.seriesIndex && a.tags == b.tags &&
           a.favorite == b.favorite && a.metaEdited == b.metaEdited;
}

wstring credTargetFor(const string &accountId) {
    wstring out = credTargetPrefix;
    for (char c : accountId) out.push_back(wchar_t(c));
    return out;
}

bool checkSafeDirectoryComponent(const wstring &raw) {
    if (raw.empty() || raw == L"." || raw == L"..") return false;
    if (raw.find_first_of(L"/\\:*?\"<>|") != wstring::npos) return false;
    if (raw.back() == L'.' || raw.back() == L' ') return false;
    for (wchar_t c : raw) if (c < 32) return false;
    return !isReservedWindowsName(utf8(raw));
}

bool isSafeFolderRoot(const fs::path &root, wstring &errorOut) {
    if (root.empty()) {
        errorOut = L"请填写有效的本地或 NAS 同步文件夹路径。";
        return false;
    }
    wstring raw = root.wstring();
    if (raw.size() > 2048 || raw.find(L'\0') != wstring::npos) {
        errorOut = L"同步文件夹路径无效或过长。";
        return false;
    }
    for (wchar_t c : raw) {
        if (c < 32) {
            errorOut = L"同步文件夹路径包含非法控制字符。";
            return false;
        }
    }
    // Reject explicit parent-directory traversal segments.
    for (const auto &part : root) {
        if (part == L"..") {
            errorOut = L"同步文件夹路径不允许包含“..”相对跳转。";
            return false;
        }
    }
    DWORD attrs = GetFileAttributesW(raw.c_str());
    if (attrs == INVALID_FILE_ATTRIBUTES) {
        errorOut = L"同步文件夹不存在或无法访问，请检查路径与网络共享连接。";
        return false;
    }
    if (!(attrs & FILE_ATTRIBUTE_DIRECTORY)) {
        errorOut = L"指定的同步路径不是文件夹。";
        return false;
    }
    if (attrs & FILE_ATTRIBUTE_REPARSE_POINT) {
        errorOut = L"出于安全原因，不支持使用符号链接或重解析点作为同步根目录。";
        return false;
    }
    return true;
}

bool ensureSubdir(const fs::path &parent, const wstring &leaf, fs::path &out, wstring &errorOut) {
    if (!checkSafeDirectoryComponent(leaf)) {
        errorOut = L"非法同步子目录名。";
        return false;
    }
    out = parent / leaf;
    DWORD attrs = GetFileAttributesW(out.c_str());
    if (attrs == INVALID_FILE_ATTRIBUTES) {
        if (!CreateDirectoryW(out.c_str(), nullptr)) {
            DWORD err = GetLastError();
            if (err != ERROR_ALREADY_EXISTS) {
                errorOut = L"无法创建同步子目录，请检查写入权限。";
                return false;
            }
        }
        attrs = GetFileAttributesW(out.c_str());
    }
    if (attrs == INVALID_FILE_ATTRIBUTES || !(attrs & FILE_ATTRIBUTE_DIRECTORY) ||
        (attrs & FILE_ATTRIBUTE_REPARSE_POINT)) {
        errorOut = L"同步子目录不可用或为重解析点。";
        return false;
    }
    return true;
}

void writeNoteJson(std::ostringstream &out, const SyncNote &n) {
    out << "{\"id\":" << jsonEscape(n.id)
        << ",\"revision\":" << n.revision
        << ",\"createdAt\":" << n.createdAt
        << ",\"updatedAt\":" << n.updatedAt
        << ",\"deviceId\":" << jsonEscape(n.deviceId)
        << ",\"deleted\":" << (n.deleted ? "true" : "false")
        << ",\"kind\":" << jsonEscape(n.kind == NoteKind::PageNote ? "page" : "highlight")
        << ",\"color\":" << jsonEscape(noteColorInfo(n.color).slug)
        << ",\"isFlow\":" << (n.isFlow ? "true" : "false")
        << ",\"quoteRedacted\":" << (n.quoteRedacted ? "true" : "false")
        << ",\"page\":" << n.page
        << ",\"endPage\":" << n.endPage
        << ",\"pageLabel\":" << jsonEscape(n.pageLabel)
        << ",\"chapter\":" << jsonEscape(n.chapter)
        << ",\"part\":" << n.part
        << ",\"byteStart\":" << n.byteStart
        << ",\"byteEnd\":" << n.byteEnd
        << ",\"charStart\":" << n.charStart
        << ",\"charEnd\":" << n.charEnd;
    if (n.quoteRedacted || n.deleted) {
        out << ",\"quote\":\"\",\"prefix\":\"\",\"suffix\":\"\"";
    } else {
        out << ",\"quote\":" << jsonEscape(n.quote)
            << ",\"prefix\":" << jsonEscape(n.prefix)
            << ",\"suffix\":" << jsonEscape(n.suffix);
    }
    out << ",\"note\":" << jsonEscape(n.deleted ? wstring{} : n.note);
    out << ",\"spans\":[";
    size_t sc = min(n.spans.size(), maxSyncSpansPerNote);
    for (size_t i = 0; i < sc; ++i) {
        const auto &sp = n.spans[i];
        if (i) out << ',';
        out << "{\"page\":" << sp.page
            << ",\"part\":" << sp.part
            << ",\"byteStart\":" << sp.byteStart
            << ",\"byteEnd\":" << sp.byteEnd
            << ",\"charStart\":" << sp.charStart
            << ",\"charEnd\":" << sp.charEnd
            << ",\"rects\":[";
        size_t rc = min(sp.rects.size(), maxSyncRectsPerSpan);
        for (size_t j = 0; j < rc; ++j) {
            const auto &r = sp.rects[j];
            if (j) out << ',';
            out << '[' << r.l << ',' << r.t << ',' << r.r << ',' << r.b << ']';
        }
        out << "]}";
    }
    out << "]}";
}

bool parseNoteJson(const JsonVal &v, SyncNote &n, wstring &errorOut) {
    if (v.type != JsonVal::Type::Object) {
        errorOut = L"同步批注条目格式无效。";
        return false;
    }
    n = SyncNote{};
    n.id = v.get("id") ? v.get("id")->asString() : string{};
    if (!isValidSyncNoteId(n.id)) {
        errorOut = L"同步批注 ID 无效。";
        return false;
    }
    if (!parseU64Safe(v.get("revision"), n.revision)) n.revision = 1;
    if (!parseU64Safe(v.get("createdAt"), n.createdAt)) n.createdAt = 0;
    if (!parseU64Safe(v.get("updatedAt"), n.updatedAt)) n.updatedAt = 0;
    n.deviceId = v.get("deviceId") ? v.get("deviceId")->asString() : string{};
    if (!n.deviceId.empty() && !isValidDeviceId(n.deviceId)) {
        errorOut = L"同步批注设备 ID 无效。";
        return false;
    }
    if (auto *dv = v.get("deleted")) n.deleted = dv->asBool(false);
    string kindStr = v.get("kind") ? v.get("kind")->asString("highlight") : "highlight";
    n.kind = (kindStr == "page") ? NoteKind::PageNote : NoteKind::Highlight;
    n.color = noteColorFromSlug(v.get("color") ? v.get("color")->asString("yellow") : "yellow");
    if (auto *fv = v.get("isFlow")) n.isFlow = fv->asBool(false);
    if (auto *rv = v.get("quoteRedacted")) n.quoteRedacted = rv->asBool(false);
    int tmp = 0;
    if (parseIntRange(v.get("page"), 0, 500000, tmp)) n.page = tmp;
    if (parseIntRange(v.get("endPage"), 0, 500000, tmp)) n.endPage = tmp;
    else n.endPage = n.page;
    n.pageLabel = clampW(v.get("pageLabel") ? v.get("pageLabel")->asWString() : wstring{}, 64);
    n.chapter = clampW(v.get("chapter") ? v.get("chapter")->asWString() : wstring{}, 256);
    if (parseIntRange(v.get("part"), -1, 100000, tmp)) n.part = tmp;
    u64 u = 0;
    if (parseU64Safe(v.get("byteStart"), u)) n.byteStart = size_t(min<u64>(u, 512ull * 1024 * 1024));
    if (parseU64Safe(v.get("byteEnd"), u)) n.byteEnd = size_t(min<u64>(u, 512ull * 1024 * 1024));
    if (parseU64Safe(v.get("charStart"), u)) n.charStart = size_t(min<u64>(u, 512ull * 1024 * 1024));
    if (parseU64Safe(v.get("charEnd"), u)) n.charEnd = size_t(min<u64>(u, 512ull * 1024 * 1024));
    if (n.quoteRedacted || n.deleted) {
        n.quote.clear();
        n.prefix.clear();
        n.suffix.clear();
    } else {
        n.quote = clampW(v.get("quote") ? v.get("quote")->asWString() : wstring{}, maxQuoteTextChars);
        n.prefix = clampW(v.get("prefix") ? v.get("prefix")->asWString() : wstring{}, maxContextChars);
        n.suffix = clampW(v.get("suffix") ? v.get("suffix")->asWString() : wstring{}, maxContextChars);
    }
    n.note = n.deleted ? wstring{} : clampW(v.get("note") ? v.get("note")->asWString() : wstring{}, maxNoteTextChars);
    if (auto *sv = v.get("spans"); sv && sv->type == JsonVal::Type::Array) {
        if (sv->arr.size() > maxSyncSpansPerNote) {
            errorOut = L"同步批注跨段数量超出限制。";
            return false;
        }
        for (const auto &spv : sv->arr) {
            if (spv.type != JsonVal::Type::Object) continue;
            AnnotationSpan sp;
            if (parseIntRange(spv.get("page"), 0, 500000, tmp)) sp.page = tmp;
            if (parseIntRange(spv.get("part"), -1, 100000, tmp)) sp.part = tmp;
            if (parseU64Safe(spv.get("byteStart"), u)) sp.byteStart = size_t(min<u64>(u, 512ull * 1024 * 1024));
            if (parseU64Safe(spv.get("byteEnd"), u)) sp.byteEnd = size_t(min<u64>(u, 512ull * 1024 * 1024));
            if (parseIntRange(spv.get("charStart"), 0, 100000000, tmp)) sp.charStart = tmp;
            if (parseIntRange(spv.get("charEnd"), 0, 100000000, tmp)) sp.charEnd = tmp;
            if (auto *rv2 = spv.get("rects"); rv2 && rv2->type == JsonVal::Type::Array) {
                if (rv2->arr.size() > maxSyncRectsPerSpan) {
                    errorOut = L"同步高亮矩形数量超出限制。";
                    return false;
                }
                for (const auto &rc : rv2->arr) {
                    if (rc.type == JsonVal::Type::Array && rc.arr.size() == 4 &&
                        validNumber(&rc.arr[0]) && validNumber(&rc.arr[1]) &&
                        validNumber(&rc.arr[2]) && validNumber(&rc.arr[3])) {
                        sp.rects.push_back({float(rc.arr[0].num), float(rc.arr[1].num),
                                            float(rc.arr[2].num), float(rc.arr[3].num)});
                    }
                }
            }
            n.spans.push_back(std::move(sp));
        }
    }
    return true;
}

void pushConflictUnique(vector<SyncConflict> &list, const SyncConflict &c) {
    for (const auto &ex : list) {
        if (ex.bookId == c.bookId && ex.itemId == c.itemId &&
            ex.loserDeviceId == c.loserDeviceId && ex.loserUpdatedAt == c.loserUpdatedAt &&
            ex.loserText == c.loserText) {
            return;
        }
    }
    if (list.size() >= maxSyncConflicts) list.erase(list.begin());
    list.push_back(c);
}

} // namespace

bool isValidHexLower(const string &s, size_t minLen, size_t maxLen) {
    if (s.size() < minLen || s.size() > maxLen) return false;
    for (char c : s) {
        if (!((c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'))) return false;
    }
    return true;
}

bool isValidBookId(const string &s) {
    return s.size() == 71 && s.compare(0, 7, "sha256:") == 0 && isValidHexLower(s.substr(7), 64, 64);
}

bool isValidDeviceId(const string &s) {
    if (!isValidHexLower(s, 16, 64)) return false;
    return !isReservedWindowsName(s);
}

bool isValidSyncNoteId(const string &s) {
    if (s.empty() || s.size() > 64) return false;
    for (unsigned char c : s) {
        if (c < 33 || c >= 127) return false;
        if (c == '/' || c == '\\' || c == ':' || c == '*' || c == '?' ||
            c == '"' || c == '<' || c == '>' || c == '|') return false;
    }
    return s != "." && s != "..";
}

bool isValidUuidLower(const string &s) {
    if (s.size() != 36) return false;
    for (size_t i = 0; i < 36; ++i) {
        char c = s[i];
        if (i == 8 || i == 13 || i == 18 || i == 23) {
            if (c != '-') return false;
        } else if (!((c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'))) {
            return false;
        }
    }
    return true;
}

bool isReservedWindowsName(const string &name) {
    string stem = name.substr(0, name.find('.'));
    for (char &c : stem) c = char(std::toupper(static_cast<unsigned char>(c)));
    if (stem == "CON" || stem == "PRN" || stem == "AUX" || stem == "NUL") return true;
    if (stem.size() == 4 && (stem.compare(0, 3, "COM") == 0 || stem.compare(0, 3, "LPT") == 0) &&
        stem[3] >= '1' && stem[3] <= '9') return true;
    return false;
}

bool isValidUtf8Strict(const string &s) {
    for (size_t i = 0; i < s.size();) {
        unsigned a = static_cast<unsigned char>(s[i++]);
        if (a < 0x80) {
            if (a == 0) return false;
            continue;
        }
        size_t need = 0;
        uint32_t cp = 0;
        if (a >= 0xc2 && a <= 0xdf) { cp = a & 0x1f; need = 1; }
        else if (a >= 0xe0 && a <= 0xef) { cp = a & 0x0f; need = 2; }
        else if (a >= 0xf0 && a <= 0xf4) { cp = a & 0x07; need = 3; }
        else return false;
        if (need > s.size() - i) return false;
        for (size_t j = 0; j < need; ++j) {
            unsigned b = static_cast<unsigned char>(s[i++]);
            if ((b & 0xc0) != 0x80) return false;
            cp = (cp << 6) | (b & 0x3f);
        }
        if ((need == 1 && cp < 0x80) || (need == 2 && cp < 0x800) ||
            (need == 3 && cp < 0x10000) || cp > 0x10ffff ||
            (cp >= 0xd800 && cp <= 0xdfff)) return false;
    }
    return true;
}

string randomHexId(size_t byteCount) {
    vector<unsigned char> buf(max<size_t>(8, min<size_t>(byteCount, 32)));
    if (BCryptGenRandom(nullptr, buf.data(), ULONG(buf.size()),
                        BCRYPT_USE_SYSTEM_PREFERRED_RNG) < 0) {
        // Fallback entropy using ticks + PID only if CNG fails.
        u64 t = GetTickCount64() ^ (u64(GetCurrentProcessId()) << 32);
        for (size_t i = 0; i < buf.size(); ++i) {
            t = t * 6364136223846793005ull + 1442695040888963407ull;
            buf[i] = static_cast<unsigned char>(t >> 56);
        }
    }
    return toHexLower(buf.data(), buf.size());
}

string randomUuidLower() {
    unsigned char b[16]{};
    if (BCryptGenRandom(nullptr, b, sizeof(b), BCRYPT_USE_SYSTEM_PREFERRED_RNG) < 0) {
        string h = randomHexId(16);
        return h.substr(0, 8) + "-" + h.substr(8, 4) + "-4" + h.substr(13, 3) +
               "-a" + h.substr(17, 3) + "-" + h.substr(20, 12);
    }
    b[6] = static_cast<unsigned char>((b[6] & 0x0fu) | 0x40u);
    b[8] = static_cast<unsigned char>((b[8] & 0x3fu) | 0x80u);
    char out[37]{};
    std::snprintf(out, sizeof(out),
                  "%02x%02x%02x%02x-%02x%02x-%02x%02x-%02x%02x-%02x%02x%02x%02x%02x%02x",
                  b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                  b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]);
    return out;
}

string sha256OfBytes(const void *data, size_t len) {
    Sha256Ctx ctx;
    if (!ctx.ok || (len && !ctx.update(data, len))) return {};
    return ctx.finish();
}

bool computeFileSha256(const fs::path &path, string &outHex, u64 *outSize, u64 *outStamp) {
    outHex.clear();
    if (path.empty()) return false;
    DWORD attrs = GetFileAttributesW(path.c_str());
    if (attrs == INVALID_FILE_ATTRIBUTES || (attrs & FILE_ATTRIBUTE_DIRECTORY) ||
        (attrs & FILE_ATTRIBUTE_REPARSE_POINT)) return false;
    HANDLE h = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                           nullptr, OPEN_EXISTING, FILE_FLAG_SEQUENTIAL_SCAN | FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
    if (h == INVALID_HANDLE_VALUE) return false;
    LARGE_INTEGER sz{};
    FILETIME ft{};
    if (!GetFileSizeEx(h, &sz) || sz.QuadPart <= 0 ||
        uint64_t(sz.QuadPart) > uint64_t(maxBookFileBytesForHash) ||
        !GetFileTime(h, nullptr, nullptr, &ft)) {
        CloseHandle(h);
        return false;
    }
    Sha256Ctx ctx;
    if (!ctx.ok) {
        CloseHandle(h);
        return false;
    }
    vector<unsigned char> buf(65536);
    u64 total = 0;
    bool ok = true;
    for (;;) {
        DWORD got = 0;
        if (!ReadFile(h, buf.data(), DWORD(buf.size()), &got, nullptr)) {
            ok = false;
            break;
        }
        if (got == 0) break;
        if (!ctx.update(buf.data(), got)) {
            ok = false;
            break;
        }
        total += got;
    }
    CloseHandle(h);
    if (!ok || total != u64(sz.QuadPart)) return false;
    string hex = ctx.finish();
    if (hex.size() != 64) return false;
    outHex = "sha256:" + hex;
    if (outSize) *outSize = u64(sz.QuadPart);
    if (outStamp) *outStamp = (u64(ft.dwHighDateTime) << 32) | ft.dwLowDateTime;
    return true;
}

bool isLoopbackHost(const string &hostLower) {
    return hostLower == "127.0.0.1" || hostLower == "localhost" || hostLower == "::1";
}

bool validateWebDavUrl(const wstring &rawUrl, bool allowLoopbackHttp, string &normalizedUtf8, wstring &errorOut) {
    normalizedUtf8.clear();
    errorOut.clear();
    string s = utf8(trimSpace(rawUrl));
    if (s.empty() || s.size() > 2048 || !isValidUtf8Strict(s)) {
        errorOut = L"请输入有效的 WebDAV 服务器子目录 URL。";
        return false;
    }
    for (unsigned char c : s) {
        if (c <= 32 || c == 127) {
            errorOut = L"URL 不能包含空白或控制字符。";
            return false;
        }
    }
    if (s.find('?') != string::npos || s.find('#') != string::npos || s.find('\\') != string::npos) {
        errorOut = L"URL 不能包含查询参数（?）、锚点（#）或反斜杠。";
        return false;
    }
    bool isHttps = s.compare(0, 8, "https://") == 0;
    bool isHttp = s.compare(0, 7, "http://") == 0;
    if (!isHttps && !isHttp) {
        errorOut = L"WebDAV 地址必须以 https:// 开头。";
        return false;
    }
    size_t schemeEnd = isHttps ? 8 : 7;
    size_t slash = s.find('/', schemeEnd);
    string authority = (slash == string::npos) ? s.substr(schemeEnd) : s.substr(schemeEnd, slash - schemeEnd);
    string pathPart = (slash == string::npos) ? "/" : s.substr(slash);
    if (authority.empty() || authority.find('@') != string::npos) {
        errorOut = L"URL 不允许内嵌用户名或密码，请使用下方专用输入框。";
        return false;
    }
    string host, portStr;
    if (authority.front() == '[') {
        size_t close = authority.find(']');
        if (close == string::npos) {
            errorOut = L"IPv6 地址格式无效。";
            return false;
        }
        host = authority.substr(1, close - 1);
        if (close + 1 < authority.size()) {
            if (authority[close + 1] != ':') {
                errorOut = L"URL 主机或端口格式无效。";
                return false;
            }
            portStr = authority.substr(close + 2);
        }
    } else {
        size_t colon = authority.find(':');
        if (colon != string::npos) {
            if (authority.find(':', colon + 1) != string::npos) {
                errorOut = L"URL 端口格式无效。";
                return false;
            }
            host = authority.substr(0, colon);
            portStr = authority.substr(colon + 1);
        } else {
            host = authority;
        }
    }
    if (host.empty() || host.size() > 253 || host.front() == '.' || host.back() == '.') {
        errorOut = L"WebDAV 主机名无效。";
        return false;
    }
    for (char &c : host) {
        bool ok = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
                  (c >= '0' && c <= '9') || c == '-' || c == '.' || c == ':';
        if (!ok) {
            errorOut = L"WebDAV 主机名包含非法字符。";
            return false;
        }
        c = char(std::tolower(static_cast<unsigned char>(c)));
    }
    if (isHttp && !(allowLoopbackHttp && isLoopbackHost(host))) {
        errorOut = L"出于安全原因，非本机地址必须使用 HTTPS（https://）。";
        return false;
    }
    unsigned port = isHttps ? 443 : 80;
    if (!portStr.empty()) {
        if (portStr.size() > 5) {
            errorOut = L"WebDAV 端口无效。";
            return false;
        }
        unsigned p = 0;
        for (char c : portStr) {
            if (c < '0' || c > '9') {
                errorOut = L"WebDAV 端口无效。";
                return false;
            }
            p = p * 10 + unsigned(c - '0');
        }
        if (p == 0 || p > 65535) {
            errorOut = L"WebDAV 端口超出范围（1–65535）。";
            return false;
        }
        port = p;
    }
    // Validate path segments: no '.', '..', empty double-slash, or double-encoding.
    string cleanPath;
    string segment;
    auto finishSeg = [&]() -> bool {
        if (segment == "." || segment == "..") {
            errorOut = L"URL 路径不允许包含“.”或“..”。";
            return false;
        }
        for (size_t k = 0; k + 2 < segment.size(); ++k) {
            if (segment[k] == '%' && hexVal(segment[k + 1]) >= 0 && hexVal(segment[k + 2]) >= 0) {
                errorOut = L"URL 路径不允许双重百分号编码。";
                return false;
            }
        }
        segment.clear();
        return true;
    };
    if (pathPart.empty() || pathPart.front() != '/') pathPart = "/" + pathPart;
    for (size_t i = 0; i < pathPart.size(); ++i) {
        unsigned char ch = static_cast<unsigned char>(pathPart[i]);
        if (ch == '/') {
            if (i > 0 && pathPart[i - 1] == '/') {
                errorOut = L"URL 路径不允许包含空目录段（//）。";
                return false;
            }
            if (!finishSeg()) return false;
            cleanPath.push_back('/');
        } else if (ch == '%') {
            if (i + 2 >= pathPart.size() || hexVal(pathPart[i + 1]) < 0 || hexVal(pathPart[i + 2]) < 0) {
                errorOut = L"URL 路径包含无效的百分号编码。";
                return false;
            }
            unsigned char decoded = static_cast<unsigned char>(hexVal(pathPart[i + 1]) * 16 + hexVal(pathPart[i + 2]));
            if (decoded == '/' || decoded == '\\' || decoded < 32 || decoded == 127) {
                errorOut = L"URL 路径包含不安全的编码字符。";
                return false;
            }
            segment.push_back(char(decoded));
            cleanPath.push_back('%');
            cleanPath.push_back(char(std::toupper(static_cast<unsigned char>(pathPart[++i]))));
            cleanPath.push_back(char(std::toupper(static_cast<unsigned char>(pathPart[++i]))));
        } else {
            if (ch == '"' || ch == '<' || ch == '>') {
                errorOut = L"URL 路径包含非法字符。";
                return false;
            }
            segment.push_back(char(ch));
            cleanPath.push_back(char(ch));
        }
    }
    if (!finishSeg()) return false;
    if (cleanPath.back() != '/') cleanPath.push_back('/');
    string hostFmt = (host.find(':') != string::npos) ? ("[" + host + "]") : host;
    bool defaultPort = (isHttps && port == 443) || (isHttp && port == 80);
    normalizedUtf8 = (isHttps ? "https://" : "http://") + hostFmt +
                     (defaultPort ? "" : (":" + std::to_string(port))) + cleanPath;
    return true;
}

string redactUrlForDisplay(const wstring &rawUrl) {
    string s = utf8(rawUrl);
    size_t scheme = s.find("://");
    if (scheme == string::npos) return s;
    size_t start = scheme + 3;
    size_t slash = s.find('/', start);
    size_t at = s.find('@', start);
    if (at != string::npos && (slash == string::npos || at < slash)) {
        return s.substr(0, start) + "***@" + s.substr(at + 1);
    }
    return s;
}

void syncWipeString(string &s) {
    if (!s.empty()) SecureZeroMemory(s.data(), s.size());
    s.clear();
}

void syncWipeWString(wstring &s) {
    if (!s.empty()) SecureZeroMemory(s.data(), s.size() * sizeof(wchar_t));
    s.clear();
}

CredStatus mapCredError(DWORD err) {
    switch (err) {
    case ERROR_NOT_FOUND: return CredStatus::NotFound;
    case ERROR_NO_SUCH_LOGON_SESSION:
    case ERROR_ACCESS_DENIED:
    case ERROR_NOT_SUPPORTED:
    case ERROR_SERVICE_NOT_ACTIVE:
    case ERROR_SERVICE_DISABLED:
        return CredStatus::Unavailable;
    default:
        return CredStatus::Error;
    }
}

CredStatus syncCredPutBound(const string &accountId, const string &normalizedUrl,
                            const string &username, const string &password, DWORD *errOut) {
    if (errOut) *errOut = 0;
    if (!isValidUuidLower(accountId) || normalizedUrl.empty() || normalizedUrl.size() > 1024 ||
        username.size() > 256 || password.size() > 1024) {
        return CredStatus::Error;
    }
    uint32_t urlLen = uint32_t(normalizedUrl.size());
    uint32_t uLen = uint32_t(username.size());
    uint32_t pLen = uint32_t(password.size());
    size_t total = 12 + urlLen + uLen + pLen;
    if (total > maxSyncSecretBytes) return CredStatus::Error;
    vector<unsigned char> blob(total);
    std::memcpy(blob.data(), &urlLen, 4);
    std::memcpy(blob.data() + 4, &uLen, 4);
    std::memcpy(blob.data() + 8, &pLen, 4);
    size_t off = 12;
    std::memcpy(blob.data() + off, normalizedUrl.data(), urlLen); off += urlLen;
    if (uLen) { std::memcpy(blob.data() + off, username.data(), uLen); off += uLen; }
    if (pLen) { std::memcpy(blob.data() + off, password.data(), pLen); }

    wstring target = credTargetFor(accountId);
    wstring userW = fromUTF8(accountId.c_str());
    CREDENTIALW cred{};
    cred.Type = CRED_TYPE_GENERIC;
    cred.TargetName = target.data();
    cred.UserName = userW.data();
    cred.CredentialBlobSize = DWORD(blob.size());
    cred.CredentialBlob = blob.data();
    cred.Persist = CRED_PERSIST_LOCAL_MACHINE;
    bool ok = CredWriteW(&cred, 0) != FALSE;
    DWORD err = ok ? 0 : GetLastError();
    SecureZeroMemory(blob.data(), blob.size());
    if (errOut) *errOut = err;
    return ok ? CredStatus::Ok : mapCredError(err);
}

CredStatus syncCredGetBound(const string &accountId, const string &normalizedUrl,
                            const string &expectedUsername, string &passwordOut, DWORD *errOut) {
    syncWipeString(passwordOut);
    if (errOut) *errOut = 0;
    if (!isValidUuidLower(accountId) || normalizedUrl.empty()) return CredStatus::Error;
    wstring target = credTargetFor(accountId);
    PCREDENTIALW cred = nullptr;
    if (!CredReadW(target.c_str(), CRED_TYPE_GENERIC, 0, &cred)) {
        DWORD err = GetLastError();
        if (errOut) *errOut = err;
        return mapCredError(err);
    }
    CredStatus status = CredStatus::Error;
    if (cred && cred->CredentialBlob && cred->CredentialBlobSize >= 12 &&
        cred->CredentialBlobSize <= maxSyncSecretBytes) {
        uint32_t urlLen = 0, uLen = 0, pLen = 0;
        std::memcpy(&urlLen, cred->CredentialBlob, 4);
        std::memcpy(&uLen, cred->CredentialBlob + 4, 4);
        std::memcpy(&pLen, cred->CredentialBlob + 8, 4);
        if (urlLen <= 1024 && uLen <= 256 && pLen <= 1024 &&
            uint64_t(12) + urlLen + uLen + pLen == cred->CredentialBlobSize) {
            const char *base = reinterpret_cast<const char *>(cred->CredentialBlob + 12);
            string storedUrl(base, urlLen);
            string storedUser(base + urlLen, uLen);
            if (storedUrl == normalizedUrl && storedUser == expectedUsername) {
                if (pLen) passwordOut.assign(base + urlLen + uLen, pLen);
                status = CredStatus::Ok;
            } else {
                status = CredStatus::Mismatch;
            }
            syncWipeString(storedUrl);
            syncWipeString(storedUser);
        }
    }
    if (cred && cred->CredentialBlob) SecureZeroMemory(cred->CredentialBlob, cred->CredentialBlobSize);
    if (cred) CredFree(cred);
    if (status != CredStatus::Ok) syncWipeString(passwordOut);
    return status;
}

bool syncCredDelete(const string &accountId, DWORD *errOut) {
    if (errOut) *errOut = 0;
    if (!isValidUuidLower(accountId)) return false;
    wstring target = credTargetFor(accountId);
    if (CredDeleteW(target.c_str(), CRED_TYPE_GENERIC, 0)) return true;
    DWORD err = GetLastError();
    if (err == ERROR_NOT_FOUND) return true;
    if (errOut) *errOut = err;
    return false;
}

wstring formatDisconnectMessage(bool credDeleted, DWORD credError) {
    if (credDeleted) {
        return L"已断开同步并清除凭据（本机书籍、批注与记录均已保留）";
    }
    return L"已断开本地同步配置并清空内存密码，但未能删除 Windows 凭据管理器中的记录（错误码 " +
           to_wstring(credError) + L"），请在系统凭据管理器中手动检查移除。";
}

SyncLocalInput buildSyncInputFromDraft(const SyncLocalDraft &draft,
                                      const SyncSnapshot &baseline,
                                      std::map<wstring, SyncIdCacheEntry> &idCacheUpdates,
                                      std::atomic<bool> *cancel,
                                      const std::function<void(const wstring &)> &onProgress) {
    idCacheUpdates.clear();
    SyncLocalInput in;
    in.includeHistory = draft.includeHistory;
    in.snapshot.schema = syncSchemaVersion;
    in.snapshot.deviceId = draft.deviceId;
    in.snapshot.updatedAt = draft.capturedAt;
    in.snapshot.seq = draft.seq;

    auto cache = draft.idCacheSnapshot;
    // Book IDs that actually exist in this local profile (library, reading records, or local notes).
    // Remote-only books pulled into the baseline must never be misread as locally deleted notes.
    std::set<string> localBooks;
    auto resolve = [&](const fs::path &p) -> string {
        if (p.empty()) return {};
        wstring key = pathKey(p.wstring());
        WIN32_FILE_ATTRIBUTE_DATA data{};
        if (!GetFileAttributesExW(p.c_str(), GetFileExInfoStandard, &data) ||
            (data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) ||
            (data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT)) {
            auto it = cache.find(key);
            if (it != cache.end() && !it->second.legacy) {
                in.bookIdToLocalPath.try_emplace(it->second.bookId, p);
                return it->second.bookId;
            }
            return {};
        }
        u64 sz = (u64(data.nFileSizeHigh) << 32) | data.nFileSizeLow;
        u64 st = (u64(data.ftLastWriteTime.dwHighDateTime) << 32) | data.ftLastWriteTime.dwLowDateTime;
        if (auto it = cache.find(key); it != cache.end() && it->second.size == sz && it->second.stamp == st) {
            if (it->second.legacy) {
                it->second.legacy = false;
                idCacheUpdates[key] = it->second;
            }
            in.bookIdToLocalPath.try_emplace(it->second.bookId, p);
            return it->second.bookId;
        }
        string hex;
        u64 realSize = 0, realStamp = 0;
        if (!computeFileSha256(p, hex, &realSize, &realStamp)) return {};
        SyncIdCacheEntry entry{realSize, realStamp, hex};
        cache[key] = entry;
        idCacheUpdates[key] = entry;
        in.bookIdToLocalPath.try_emplace(hex, p);
        return hex;
    };

    if (onProgress) onProgress(L"正在计算本地书籍内容指纹…");
    // 1. Library metadata (independent of history).
    for (const auto &it : draft.libraryItems) {
        if (cancel && cancel->load()) return in;
        string bid = resolve(it.path);
        if (bid.empty()) continue;
        localBooks.insert(bid);
        auto &bs = in.snapshot.books[bid];
        bs.bookId = bid;
        bool hasUserMeta = it.metaEdited || it.favorite || !it.series.empty() || !it.tags.empty();
        if (hasUserMeta) {
            auto &m = bs.meta;
            m.valid = true;
            m.title = it.title;
            m.author = it.author;
            m.series = it.series;
            m.seriesIndex = it.seriesIndex;
            m.tags = it.tags;
            m.favorite = it.favorite;
            m.metaEdited = it.metaEdited;
            m.updatedAt = it.lastOpened > 0 ? it.lastOpened * 1000ull : max(it.addedAt * 1000ull, u64(1));
            m.deviceId = draft.deviceId;
            if (auto bit = baseline.books.find(bid); bit != baseline.books.end() && bit->second.meta.valid) {
                const auto &bm = bit->second.meta;
                if (bm.title == m.title && bm.author == m.author && bm.series == m.series &&
                    bm.seriesIndex == m.seriesIndex && bm.tags == m.tags &&
                    bm.favorite == m.favorite && bm.metaEdited == m.metaEdited) {
                    m.updatedAt = bm.updatedAt;
                    m.deviceId = bm.deviceId;
                } else {
                    m.updatedAt = max(draft.capturedAt, bm.updatedAt + 1);
                }
            }
        }
    }

    // 2. Reading positions & bookmarks (ONLY when history is enabled).
    if (draft.includeHistory) {
        for (const auto &r : draft.fixedRecords) {
            if (cancel && cancel->load()) return in;
            string bid = resolve(r.path);
            if (bid.empty()) continue;
            localBooks.insert(bid);
            auto &bs = in.snapshot.books[bid];
            bs.bookId = bid;
            auto &sr = bs.reading;
            sr.valid = true;
            sr.isFlow = false;
            sr.page = r.page;
            sr.pages = r.pages;
            sr.rotation = r.rotation;
            sr.fraction = r.fraction;
            sr.ratio = r.ratio;
            sr.pan = r.pan;
            sr.zoom = r.zoom;
            sr.deviceId = draft.deviceId;
            sr.updatedAt = draft.capturedAt;
            if (auto bit = baseline.books.find(bid); bit != baseline.books.end() && bit->second.reading.valid) {
                const auto &br = bit->second.reading;
                if (!br.isFlow && br.page == sr.page && br.rotation == sr.rotation &&
                    br.zoom == sr.zoom && std::fabs(br.fraction - sr.fraction) < 0.0005f) {
                    sr.updatedAt = br.updatedAt;
                    sr.deviceId = br.deviceId;
                } else {
                    sr.updatedAt = max(draft.capturedAt, br.updatedAt + 1);
                }
            }
            for (int pg : r.marks) {
                SyncFixedMark fm{pg, false, draft.capturedAt, draft.deviceId};
                if (auto bit = baseline.books.find(bid); bit != baseline.books.end()) {
                    if (auto mit = bit->second.reading.fixedMarks.find(pg);
                        mit != bit->second.reading.fixedMarks.end() && !mit->second.deleted) {
                        fm = mit->second;
                    }
                }
                sr.fixedMarks[pg] = std::move(fm);
            }
            if (auto bit = baseline.books.find(bid); bit != baseline.books.end()) {
                for (const auto &[pg, bm] : bit->second.reading.fixedMarks) {
                    if (!bm.deleted && !r.marks.contains(pg)) {
                        sr.fixedMarks[pg] = {pg, true, max(draft.capturedAt, bm.updatedAt + 1), draft.deviceId};
                    }
                }
            }
        }
        for (const auto &st : draft.flowStates) {
            if (cancel && cancel->load()) return in;
            if (!st.pos.valid() && st.marks.empty()) continue;
            string bid = resolve(st.path);
            if (bid.empty()) continue;
            localBooks.insert(bid);
            auto &bs = in.snapshot.books[bid];
            bs.bookId = bid;
            auto &sr = bs.reading;
            sr.valid = true;
            sr.isFlow = true;
            sr.flowPart = st.pos.part;
            sr.flowOffset = st.pos.offset;
            sr.deviceId = draft.deviceId;
            sr.updatedAt = draft.capturedAt;
            if (auto bit = baseline.books.find(bid); bit != baseline.books.end() && bit->second.reading.valid) {
                const auto &br = bit->second.reading;
                if (br.isFlow && br.flowPart == sr.flowPart && br.flowOffset == sr.flowOffset) {
                    sr.updatedAt = br.updatedAt;
                    sr.deviceId = br.deviceId;
                } else {
                    sr.updatedAt = max(draft.capturedAt, br.updatedAt + 1);
                }
            }
            std::set<string> presentKeys;
            for (const auto &bm : st.marks) {
                if (!bm.pos.valid()) continue;
                string mk = std::to_string(bm.pos.part) + ":" + std::to_string(bm.pos.offset);
                presentKeys.insert(mk);
                SyncFlowMark fm{bm.pos.part, bm.pos.offset, bm.label, false, draft.capturedAt, draft.deviceId};
                if (auto bit = baseline.books.find(bid); bit != baseline.books.end()) {
                    if (auto mit = bit->second.reading.flowMarks.find(mk);
                        mit != bit->second.reading.flowMarks.end() && !mit->second.deleted &&
                        mit->second.label == fm.label) {
                        fm = mit->second;
                    }
                }
                sr.flowMarks[mk] = std::move(fm);
            }
            if (auto bit = baseline.books.find(bid); bit != baseline.books.end()) {
                for (const auto &[mk, bm] : bit->second.reading.flowMarks) {
                    if (!bm.deleted && !presentKeys.contains(mk)) {
                        sr.flowMarks[mk] = {bm.part, bm.offset, {}, true,
                                            max(draft.capturedAt, bm.updatedAt + 1), draft.deviceId};
                    }
                }
            }
        }
    }

    // 3. Annotations (incl. cross-chapter; independent of history; restricted quotes never exported).
    std::map<string, std::set<string>> presentNoteIds;
    // Every local note ID, including notes whose saved path no longer leads to a file.
    std::set<string> heldNoteIds;
    for (const auto &dn : draft.notes) {
        if (cancel && cancel->load()) return in;
        const auto &a = dn.ann;
        heldNoteIds.insert(utf8(a.id));
        string bid = resolve(fs::path(a.bookKey));
        if (bid.empty()) continue;
        localBooks.insert(bid);
        string nid = utf8(a.id);
        if (!isValidSyncNoteId(nid)) continue;
        auto &bs = in.snapshot.books[bid];
        bs.bookId = bid;
        SyncNote sn;
        sn.id = nid;
        sn.revision = a.revision;
        sn.createdAt = a.createdAt;
        sn.updatedAt = a.updatedAt;
        sn.deviceId = draft.deviceId;
        sn.deleted = false;
        sn.kind = a.kind;
        sn.color = a.color;
        sn.isFlow = a.isFlow;
        sn.quoteRedacted = a.quoteRedacted;
        sn.page = a.page;
        sn.endPage = a.endPage;
        sn.pageLabel = a.pageLabel;
        sn.chapter = a.chapter;
        sn.part = a.part;
        sn.byteStart = a.byteStart;
        sn.byteEnd = a.byteEnd;
        sn.charStart = a.charStart;
        sn.charEnd = a.charEnd;
        sn.spans = a.spans;
        if (!a.quoteRedacted) {
            sn.quote = a.quote;
            sn.prefix = a.prefix;
            sn.suffix = a.suffix;
        }
        sn.note = a.note;
        if (auto bit = baseline.books.find(bid); bit != baseline.books.end()) {
            if (auto bnit = bit->second.notes.find(nid);
                bnit != bit->second.notes.end() && hasSameNoteContent(bnit->second, sn)) {
                sn.deviceId = bnit->second.deviceId;
                sn.updatedAt = bnit->second.updatedAt;
            }
        }
        bs.notes[nid] = std::move(sn);
        presentNoteIds[bid].insert(nid);
    }
    for (const auto &[bid, bstate] : baseline.books) {
        if (!localBooks.contains(bid)) continue; // Book not present locally: preserve all remote notes.
        auto pit = presentNoteIds.find(bid);
        for (const auto &[nid, bn] : bstate.notes) {
            if (bn.deleted || heldNoteIds.contains(nid)) continue;
            if (pit ==presentNoteIds.end() || !pit->second.contains(nid)) {
                auto &bs = in.snapshot.books[bid];
                bs.bookId = bid;
                SyncNote tomb;
                tomb.id = nid;
                tomb.revision = bn.revision + 1;
                tomb.createdAt = bn.createdAt;
                tomb.updatedAt = max(draft.capturedAt, bn.updatedAt + 1);
                tomb.deviceId = draft.deviceId;
                tomb.deleted = true;
                tomb.quoteRedacted = bn.quoteRedacted;
                bs.notes[nid] = std::move(tomb);
            }
        }
    }
    return in;
}

string serializeSyncSnapshot(const SyncSnapshot &snap, bool includeHistory) {
    std::ostringstream out;
    out << "{\"schema\":" << syncSchemaVersion
        << ",\"deviceId\":" << jsonEscape(snap.deviceId)
        << ",\"updatedAt\":" << snap.updatedAt
        << ",\"seq\":" << snap.seq
        << ",\"books\":{";
    bool firstBook = true;
    size_t bCount = 0;
    for (const auto &[bookId, b] : snap.books) {
        if (!isValidBookId(bookId)) continue;
        bool emitReading = includeHistory && b.reading.valid;
        bool emitMeta = b.meta.valid;
        bool emitNotes = !b.notes.empty();
        if (!emitReading && !emitMeta && !emitNotes) continue;
        if (bCount >= maxSyncBooks) break;
        if (!firstBook) out << ',';
        firstBook = false;
        ++bCount;
        out << jsonEscape(bookId) << ":{";
        bool needComma = false;
        if (emitReading) {
            needComma = true;
            const auto &r = b.reading;
            out << "\"reading\":{\"isFlow\":" << (r.isFlow ? "true" : "false")
                << ",\"page\":" << r.page
                << ",\"pages\":" << r.pages
                << ",\"rotation\":" << r.rotation
                << ",\"fraction\":" << r.fraction
                << ",\"ratio\":" << r.ratio
                << ",\"pan\":" << r.pan
                << ",\"zoom\":" << r.zoom
                << ",\"flowPart\":" << r.flowPart
                << ",\"flowOffset\":" << r.flowOffset
                << ",\"updatedAt\":" << r.updatedAt
                << ",\"deviceId\":" << jsonEscape(r.deviceId)
                << ",\"fixedMarks\":[";
            size_t mc = 0;
            for (const auto &[pg, fm] : r.fixedMarks) {
                if (mc >= maxSyncMarksPerBook) break;
                if (mc++) out << ',';
                out << "{\"page\":" << pg
                    << ",\"deleted\":" << (fm.deleted ? "true" : "false")
                    << ",\"updatedAt\":" << fm.updatedAt
                    << ",\"deviceId\":" << jsonEscape(fm.deviceId) << '}';
            }
            out << "],\"flowMarks\":[";
            mc = 0;
            for (const auto &[k, fm] : r.flowMarks) {
                if (mc >= maxSyncMarksPerBook) break;
                if (mc++) out << ',';
                out << "{\"part\":" << fm.part
                    << ",\"offset\":" << fm.offset
                    << ",\"label\":" << jsonEscape(clampW(fm.label, maxSyncLabelChars))
                    << ",\"deleted\":" << (fm.deleted ? "true" : "false")
                    << ",\"updatedAt\":" << fm.updatedAt
                    << ",\"deviceId\":" << jsonEscape(fm.deviceId) << '}';
            }
            out << "]}";
        }
        if (emitMeta) {
            if (needComma) out << ',';
            needComma = true;
            const auto &m = b.meta;
            out << "\"meta\":{\"title\":" << jsonEscape(clampW(m.title, maxSyncMetaChars))
                << ",\"author\":" << jsonEscape(clampW(m.author, maxSyncMetaChars))
                << ",\"series\":" << jsonEscape(clampW(m.series, maxSyncMetaChars))
                << ",\"seriesIndex\":" << m.seriesIndex
                << ",\"favorite\":" << (m.favorite ? "true" : "false")
                << ",\"metaEdited\":" << (m.metaEdited ? "true" : "false")
                << ",\"updatedAt\":" << m.updatedAt
                << ",\"deviceId\":" << jsonEscape(m.deviceId)
                << ",\"tags\":[";
            size_t tc = min(m.tags.size(), maxTagsPerItem);
            for (size_t i = 0; i < tc; ++i) {
                if (i) out << ',';
                out << jsonEscape(clampW(m.tags[i], 64));
            }
            out << "]}";
        }
        if (emitNotes) {
            if (needComma) out << ',';
            out << "\"notes\":[";
            size_t nc = 0;
            for (const auto &[nid, n] : b.notes) {
                if (nc >= maxSyncNotesPerBook) break;
                if (nc++) out << ',';
                writeNoteJson(out, n);
            }
            out << ']';
        }
        out << '}';
    }
    out << "}";
    if (!snap.conflicts.empty()) {
        out << ",\"conflicts\":[";
        size_t cc = min(snap.conflicts.size(), maxSyncConflicts);
        for (size_t i = 0; i < cc; ++i) {
            const auto &c = snap.conflicts[i];
            if (i) out << ',';
            out << "{\"bookId\":" << jsonEscape(c.bookId)
                << ",\"itemId\":" << jsonEscape(c.itemId)
                << ",\"kind\":" << jsonEscape(c.kind)
                << ",\"winnerUpdatedAt\":" << c.winnerUpdatedAt
                << ",\"winnerDeviceId\":" << jsonEscape(c.winnerDeviceId)
                << ",\"loserUpdatedAt\":" << c.loserUpdatedAt
                << ",\"loserDeviceId\":" << jsonEscape(c.loserDeviceId)
                << ",\"loserColor\":" << jsonEscape(noteColorInfo(c.loserColor).slug)
                << ",\"loserText\":" << jsonEscape(clampW(c.loserText, maxNoteTextChars))
                << ",\"detectedAt\":" << c.detectedAt << '}';
        }
        out << ']';
    }
    out << '}';
    return out.str();
}

bool parseSyncSnapshot(const string &json, SyncSnapshot &out, wstring &errorOut) {
    out = SyncSnapshot{};
    errorOut.clear();
    if (json.empty() || json.size() > maxSyncSnapshotBytes) {
        errorOut = L"同步快照为空或超出安全大小上限（8 MiB）。";
        return false;
    }
    if (!isValidUtf8Strict(json)) {
        errorOut = L"同步快照包含无效 UTF-8 字节。";
        return false;
    }
    JsonVal root;
    string jerr;
    if (!parseJson(json, root, &jerr) || root.type != JsonVal::Type::Object) {
        errorOut = L"同步快照 JSON 格式损坏。";
        return false;
    }
    int schema = 0;
    if (!parseIntRange(root.get("schema"), int(syncSchemaVersion), int(syncSchemaVersion), schema)) {
        errorOut = L"不支持的同步快照版本。";
        return false;
    }
    out.schema = unsigned(schema);
    out.deviceId = root.get("deviceId") ? root.get("deviceId")->asString() : string{};
    if (!isValidDeviceId(out.deviceId)) {
        errorOut = L"同步快照设备 ID 无效。";
        return false;
    }
    if (!parseU64Safe(root.get("updatedAt"), out.updatedAt)) out.updatedAt = 0;
    if (!parseU64Safe(root.get("seq"), out.seq)) out.seq = 0;
    const auto *booksObj = root.get("books");
    if (!booksObj || booksObj->type != JsonVal::Type::Object) {
        errorOut = L"同步快照缺少有效的 books 对象。";
        return false;
    }
    if (booksObj->obj.size() > maxSyncBooks) {
        errorOut = L"同步快照书籍数量超出安全上限。";
        return false;
    }
    for (const auto &[bookId, bval] : booksObj->obj) {
        if (!isValidBookId(bookId) || bval.type != JsonVal::Type::Object) {
            errorOut = L"同步快照包含非法的书籍内容 ID。";
            return false;
        }
        SyncBookState bs;
        bs.bookId = bookId;
        if (const auto *rv = bval.get("reading"); rv && rv->type == JsonVal::Type::Object) {
            SyncReading &r = bs.reading;
            r.valid = true;
            if (auto *v = rv->get("isFlow")) r.isFlow = v->asBool(false);
            int tmp = 0;
            if (parseIntRange(rv->get("page"), 0, 500000, tmp)) r.page = tmp;
            if (parseIntRange(rv->get("pages"), 0, 500000, tmp)) r.pages = tmp;
            if (parseIntRange(rv->get("rotation"), 0, 3, tmp)) r.rotation = tmp;
            if (validNumber(rv->get("fraction"))) r.fraction = clamp(float(rv->get("fraction")->num), 0.f, 1.f);
            if (validNumber(rv->get("ratio"))) r.ratio = clamp(float(rv->get("ratio")->num), 0.1f, 8.f);
            if (validNumber(rv->get("pan"))) r.pan = clamp(float(rv->get("pan")->num), 0.f, 1.f);
            if (parseIntRange(rv->get("zoom"), 0, 2, tmp)) r.zoom = tmp;
            if (parseIntRange(rv->get("flowPart"), -1, 100000, tmp)) r.flowPart = tmp;
            u64 off = 0;
            if (parseU64Safe(rv->get("flowOffset"), off)) r.flowOffset = size_t(min<u64>(off, 512ull * 1024 * 1024));
            if (!parseU64Safe(rv->get("updatedAt"), r.updatedAt)) r.updatedAt = 0;
            r.deviceId = rv->get("deviceId") ? rv->get("deviceId")->asString() : out.deviceId;
            if (!r.deviceId.empty() && !isValidDeviceId(r.deviceId)) r.deviceId = out.deviceId;
            if (auto *fms = rv->get("fixedMarks"); fms && fms->type == JsonVal::Type::Array) {
                if (fms->arr.size() > maxSyncMarksPerBook) {
                    errorOut = L"固定页书签数量超出安全上限。";
                    return false;
                }
                for (const auto &fv : fms->arr) {
                    if (fv.type != JsonVal::Type::Object) continue;
                    int pg = 0;
                    if (!parseIntRange(fv.get("page"), 0, 500000, pg)) continue;
                    SyncFixedMark fm;
                    fm.page = pg;
                    if (auto *d = fv.get("deleted")) fm.deleted = d->asBool(false);
                    parseU64Safe(fv.get("updatedAt"), fm.updatedAt);
                    fm.deviceId = fv.get("deviceId") ? fv.get("deviceId")->asString() : out.deviceId;
                    if (!isValidDeviceId(fm.deviceId)) fm.deviceId = out.deviceId;
                    r.fixedMarks[pg] = std::move(fm);
                }
            }
            if (auto *flms = rv->get("flowMarks"); flms && flms->type == JsonVal::Type::Array) {
                if (flms->arr.size() > maxSyncMarksPerBook) {
                    errorOut = L"流式书签数量超出安全上限。";
                    return false;
                }
                for (const auto &fv : flms->arr) {
                    if (fv.type != JsonVal::Type::Object) continue;
                    int part = -1;
                    u64 foff = 0;
                    if (!parseIntRange(fv.get("part"), 0, 100000, part) ||
                        !parseU64Safe(fv.get("offset"), foff)) continue;
                    SyncFlowMark fm;
                    fm.part = part;
                    fm.offset = size_t(min<u64>(foff, 512ull * 1024 * 1024));
                    fm.label = clampW(fv.get("label") ? fv.get("label")->asWString() : wstring{}, maxSyncLabelChars);
                    if (auto *d = fv.get("deleted")) fm.deleted = d->asBool(false);
                    parseU64Safe(fv.get("updatedAt"), fm.updatedAt);
                    fm.deviceId = fv.get("deviceId") ? fv.get("deviceId")->asString() : out.deviceId;
                    if (!isValidDeviceId(fm.deviceId)) fm.deviceId = out.deviceId;
                    r.flowMarks[std::to_string(fm.part) + ":" + std::to_string(fm.offset)] = std::move(fm);
                }
            }
        }
        if (const auto *mv = bval.get("meta"); mv && mv->type == JsonVal::Type::Object) {
            SyncBookMeta &m = bs.meta;
            m.valid = true;
            m.title = clampW(mv->get("title") ? mv->get("title")->asWString() : wstring{}, maxSyncMetaChars);
            m.author = clampW(mv->get("author") ? mv->get("author")->asWString() : wstring{}, maxSyncMetaChars);
            m.series = clampW(mv->get("series") ? mv->get("series")->asWString() : wstring{}, maxSyncMetaChars);
            int idx = 0;
            if (parseIntRange(mv->get("seriesIndex"), 0, 9999, idx)) m.seriesIndex = idx;
            if (auto *fav = mv->get("favorite")) m.favorite = fav->asBool(false);
            if (auto *ed = mv->get("metaEdited")) m.metaEdited = ed->asBool(false);
            parseU64Safe(mv->get("updatedAt"), m.updatedAt);
            m.deviceId = mv->get("deviceId") ? mv->get("deviceId")->asString() : out.deviceId;
            if (!isValidDeviceId(m.deviceId)) m.deviceId = out.deviceId;
            if (auto *tv = mv->get("tags"); tv && tv->type == JsonVal::Type::Array) {
                size_t lim = min(tv->arr.size(), maxTagsPerItem);
                for (size_t i = 0; i < lim; ++i) {
                    wstring tag = clampW(trimSpace(tv->arr[i].asWString()), 64);
                    if (!tag.empty()) m.tags.push_back(std::move(tag));
                }
            }
        }
        if (const auto *nv = bval.get("notes"); nv && nv->type == JsonVal::Type::Array) {
            if (nv->arr.size() > maxSyncNotesPerBook) {
                errorOut = L"同步批注数量超出安全上限。";
                return false;
            }
            for (const auto &item : nv->arr) {
                SyncNote n;
                if (!parseNoteJson(item, n, errorOut)) return false;
                if (n.deviceId.empty()) n.deviceId = out.deviceId;
                bs.notes[n.id] = std::move(n);
            }
        }
        out.books[bookId] = std::move(bs);
    }
    if (const auto *cv = root.get("conflicts"); cv && cv->type == JsonVal::Type::Array) {
        size_t lim = min(cv->arr.size(), maxSyncConflicts);
        for (size_t i = 0; i < lim; ++i) {
            const auto &item = cv->arr[i];
            if (item.type != JsonVal::Type::Object) continue;
            SyncConflict c;
            c.bookId = item.get("bookId") ? item.get("bookId")->asString() : string{};
            c.itemId = item.get("itemId") ? item.get("itemId")->asString() : string{};
            if (!isValidBookId(c.bookId) || !isValidSyncNoteId(c.itemId)) continue;
            c.kind = item.get("kind") ? item.get("kind")->asString("note") : "note";
            parseU64Safe(item.get("winnerUpdatedAt"), c.winnerUpdatedAt);
            c.winnerDeviceId = item.get("winnerDeviceId") ? item.get("winnerDeviceId")->asString() : string{};
            parseU64Safe(item.get("loserUpdatedAt"), c.loserUpdatedAt);
            c.loserDeviceId = item.get("loserDeviceId") ? item.get("loserDeviceId")->asString() : string{};
            c.loserColor = noteColorFromSlug(item.get("loserColor") ? item.get("loserColor")->asString("yellow") : "yellow");
            c.loserText = clampW(item.get("loserText") ? item.get("loserText")->asWString() : wstring{}, maxNoteTextChars);
            parseU64Safe(item.get("detectedAt"), c.detectedAt);
            out.conflicts.push_back(std::move(c));
        }
    }
    return true;
}

bool hasSameNoteContent(const SyncNote &a, const SyncNote &b) {
    return a.deleted == b.deleted && a.color == b.color && a.note == b.note &&
           a.quoteRedacted == b.quoteRedacted && a.kind == b.kind &&
           a.quote == b.quote && a.page == b.page && a.endPage == b.endPage &&
           a.part == b.part && a.byteStart == b.byteStart && a.byteEnd == b.byteEnd;
}

MergeStats mergeSyncSnapshot(SyncSnapshot &target, const SyncSnapshot &incoming,
                             const SyncSnapshot &baseline,
                             vector<SyncConflict> &conflicts,
                             bool includeHistory, u64 nowMs) {
    MergeStats stats;
    for (const auto &[bookId, inBook] : incoming.books) {
        if (!isValidBookId(bookId)) continue;
        auto &dst = target.books[bookId];
        dst.bookId = bookId;
        const SyncBookState *baseBook = nullptr;
        if (auto bit = baseline.books.find(bookId); bit != baseline.books.end())
            baseBook = &bit->second;

        // 1. Reading position & bookmarks (only when history is enabled).
        if (includeHistory && inBook.reading.valid) {
            auto &dr = dst.reading;
            const auto &ir = inBook.reading;
            if (!dr.valid || newerStamp(ir.updatedAt, ir.deviceId, dr.updatedAt, dr.deviceId)) {
                bool changed = !dr.valid || dr.page != ir.page || dr.flowPart != ir.flowPart ||
                               dr.flowOffset != ir.flowOffset || dr.isFlow != ir.isFlow ||
                               dr.rotation != ir.rotation || dr.zoom != ir.zoom;
                auto savedFixed = std::move(dr.fixedMarks);
                auto savedFlow = std::move(dr.flowMarks);
                dr = ir;
                dr.fixedMarks = std::move(savedFixed);
                dr.flowMarks = std::move(savedFlow);
                if (changed) ++stats.readingUpdated;
            }
            for (const auto &[pg, im] : ir.fixedMarks) {
                auto it = dr.fixedMarks.find(pg);
                if (it == dr.fixedMarks.end() ||
                    newerStamp(im.updatedAt, im.deviceId, it->second.updatedAt, it->second.deviceId)) {
                    bool changed = (it == dr.fixedMarks.end()) || (it->second.deleted != im.deleted);
                    dr.fixedMarks[pg] = im;
                    if (changed) {
                        ++stats.readingUpdated;
                        if (im.deleted) ++stats.tombstonesApplied;
                    }
                }
            }
            for (const auto &[k, im] : ir.flowMarks) {
                auto it = dr.flowMarks.find(k);
                if (it == dr.flowMarks.end() ||
                    newerStamp(im.updatedAt, im.deviceId, it->second.updatedAt, it->second.deviceId)) {
                    bool changed = (it == dr.flowMarks.end()) || (it->second.deleted != im.deleted);
                    dr.flowMarks[k] = im;
                    if (changed) {
                        ++stats.readingUpdated;
                        if (im.deleted) ++stats.tombstonesApplied;
                    }
                }
            }
        }

        // 2. User-created library metadata / series / tags / favorite (independent of history).
        if (inBook.meta.valid) {
            auto &dm = dst.meta;
            const auto &im = inBook.meta;
            if (!dm.valid || newerStamp(im.updatedAt, im.deviceId, dm.updatedAt, dm.deviceId)) {
                bool changed = !dm.valid || !sameMetaContent(dm, im);
                dm = im;
                if (changed) ++stats.metaUpdated;
            }
        }

        // 3. Notes (incl. cross-chapter highlights, tombstones & kept conflicts).
        for (const auto &[nid, inNote] : inBook.notes) {
            if (!isValidSyncNoteId(nid)) continue;
            auto it = dst.notes.find(nid);
            if (it == dst.notes.end()) {
                dst.notes[nid] = inNote;
                if (inNote.deleted) ++stats.tombstonesApplied;
                else ++stats.notesMerged;
                continue;
            }
            SyncNote &cur = it->second;
            if (hasSameNoteContent(cur, inNote)) {
                if (newerNote(inNote, cur)) cur = inNote;
                continue;
            }
            // Enforce quote redaction strictly if either side marks it restricted.
            bool eitherRedacted = cur.quoteRedacted || inNote.quoteRedacted;
            bool curModified = true, inModified = true;
            if (baseBook) {
                if (auto bnit = baseBook->notes.find(nid); bnit != baseBook->notes.end()) {
                    curModified = !hasSameNoteContent(cur, bnit->second);
                    inModified = !hasSameNoteContent(inNote, bnit->second);
                }
            }
            bool remoteWins = newerNote(inNote, cur);
            const SyncNote &winner = remoteWins ? inNote : cur;
            const SyncNote &loser = remoteWins ? cur : inNote;
            bool realConflict = curModified && inModified && !cur.deleted && !inNote.deleted &&
                                (cur.note != inNote.note || cur.color != inNote.color) &&
                                !cur.deviceId.empty() && !inNote.deviceId.empty() &&
                                cur.deviceId != inNote.deviceId;
            if (realConflict) {
                SyncConflict c;
                c.bookId = bookId;
                c.itemId = nid;
                c.kind = "note";
                c.winnerUpdatedAt = winner.updatedAt;
                c.winnerDeviceId = winner.deviceId;
                c.loserUpdatedAt = loser.updatedAt;
                c.loserDeviceId = loser.deviceId;
                c.loserColor = loser.color;
                c.loserText = loser.note;
                c.detectedAt = nowMs;
                pushConflictUnique(conflicts, c);
                ++stats.conflictsKept;
            }
            if (remoteWins) {
                SyncNote next = inNote;
                if (eitherRedacted) {
                    next.quoteRedacted = true;
                    next.quote.clear();
                    next.prefix.clear();
                    next.suffix.clear();
                }
                cur = std::move(next);
                if (cur.deleted) ++stats.tombstonesApplied;
                else ++stats.notesMerged;
            } else if (eitherRedacted && !cur.quoteRedacted) {
                cur.quoteRedacted = true;
                cur.quote.clear();
                cur.prefix.clear();
                cur.suffix.clear();
            }
        }
    }
    for (const auto &rc : incoming.conflicts) {
        if (isValidBookId(rc.bookId)) pushConflictUnique(conflicts, rc);
    }
    return stats;
}

// ---------- Local / NAS / UNC Folder Backend ----------

bool syncFolderTest(const fs::path &root, wstring &errorOut) {
    errorOut.clear();
    if (!isSafeFolderRoot(root, errorOut)) return false;
    fs::path nsDir, devDir;
    if (!ensureSubdir(root, L"exreader-sync-v2", nsDir, errorOut)) return false;
    if (!ensureSubdir(nsDir, L"devices", devDir, errorOut)) return false;
    // Probe write/delete capability with a harmless temp file.
    auto probe = nsDir / (L".exr-probe-" + fromUTF8(randomHexId(8).c_str()) + L".tmp");
    string payload = "{\"probe\":true}";
    if (!safeAtomicWrite(probe, payload, GetTickCount64(), &errorOut)) return false;
    DeleteFileW(probe.c_str());
    return true;
}

bool syncFolderListDevices(const fs::path &root, vector<string> &deviceIds, int &skippedOut, wstring &errorOut) {
    deviceIds.clear();
    skippedOut = 0;
    errorOut.clear();
    if (!isSafeFolderRoot(root, errorOut)) return false;
    fs::path devDir = root / L"exreader-sync-v2" / L"devices";
    DWORD attrs = GetFileAttributesW(devDir.c_str());
    if (attrs == INVALID_FILE_ATTRIBUTES) return true; // Fresh sync folder.
    if (!(attrs & FILE_ATTRIBUTE_DIRECTORY) || (attrs & FILE_ATTRIBUTE_REPARSE_POINT)) {
        errorOut = L"同步 devices 目录异常或为重解析点。";
        return false;
    }
    std::error_code ec;
    fs::directory_iterator it(devDir, fs::directory_options::skip_permission_denied, ec), end;
    if (ec) {
        errorOut = L"扫描同步目录失败。";
        return false;
    }
    for (;;) {
        if (ec) {
            errorOut = L"扫描同步目录失败。";
            return false;
        }
        if (it == end) break;
        const auto &entry = *it;
        DWORD ea = GetFileAttributesW(entry.path().c_str());
        if (ea == INVALID_FILE_ATTRIBUTES || !(ea & FILE_ATTRIBUTE_DIRECTORY) ||
            (ea & FILE_ATTRIBUTE_REPARSE_POINT)) {
            ++skippedOut;
            it.increment(ec);
            continue;
        }
        string name = utf8(entry.path().filename().wstring());
        if (!isValidDeviceId(name)) {
            ++skippedOut;
            it.increment(ec);
            continue;
        }
        deviceIds.push_back(std::move(name));
        if (deviceIds.size() >= maxSyncDevices) break;
        it.increment(ec);
    }
    std::sort(deviceIds.begin(), deviceIds.end());
    return true;
}

bool syncFolderReadSnapshot(const fs::path &root, const string &deviceId, string &outJson, wstring &errorOut) {
    outJson.clear();
    errorOut.clear();
    if (!isSafeFolderRoot(root, errorOut)) return false;
    if (!isValidDeviceId(deviceId)) {
        errorOut = L"非法远端设备 ID。";
        return false;
    }
    fs::path snap = root / L"exreader-sync-v2" / L"devices" / fromUTF8(deviceId.c_str()) / L"snapshot.json";
    return readBoundedFile(snap, maxSyncFileReadBytes, outJson, &errorOut);
}

bool syncFolderWriteSnapshot(const fs::path &root, const string &deviceId, const string &json, wstring &errorOut) {
    errorOut.clear();
    if (!isSafeFolderRoot(root, errorOut)) return false;
    if (!isValidDeviceId(deviceId)) {
        errorOut = L"非法本机设备 ID。";
        return false;
    }
    if (json.size() > maxSyncSnapshotBytes) {
        errorOut = L"本机同步快照超出安全大小上限。";
        return false;
    }
    fs::path nsDir, devDir, myDir;
    if (!ensureSubdir(root, L"exreader-sync-v2", nsDir, errorOut)) return false;
    if (!ensureSubdir(nsDir, L"devices", devDir, errorOut)) return false;
    if (!ensureSubdir(devDir, fromUTF8(deviceId.c_str()), myDir, errorOut)) return false;
    return safeAtomicWrite(myDir / L"snapshot.json", json, GetTickCount64(), &errorOut);
}

// ---------- SyncStore ----------

void SyncStore::ensureIdentity() {
    if (!isValidDeviceId(config.deviceId)) config.deviceId = randomHexId(16);
    if (!isValidUuidLower(config.accountId)) config.accountId = randomUuidLower();
}

void SyncStore::load() {
    config = SyncConfig{};
    baseline = SyncSnapshot{};
    conflicts.clear();
    idCache.clear();
    seq = 0;
    lastSyncAt = 0;
    lastSummary.clear();
    lastError.clear();

    // 1. sync.json (non-secret settings only)
    string cfgRaw;
    if (readBoundedFile(configPath(), 1024u * 1024u, cfgRaw, nullptr)) {
        JsonVal root;
        if (parseJson(cfgRaw, root) && root.type == JsonVal::Type::Object) {
            if (auto *v = root.get("enabled")) config.enabled = v->asBool(false);
            string bk = root.get("backend") ? root.get("backend")->asString("none") : "none";
            if (bk == "folder") config.backend = SyncBackend::Folder;
            else if (bk == "webdav") config.backend = SyncBackend::WebDAV;
            else config.backend = SyncBackend::None;
            config.folderPath = root.get("folderPath") ? root.get("folderPath")->asWString() : wstring{};
            config.webdavUrl = root.get("webdavUrl") ? root.get("webdavUrl")->asWString() : wstring{};
            config.username = root.get("username") ? root.get("username")->asWString() : wstring{};
            config.accountId = root.get("accountId") ? root.get("accountId")->asString() : string{};
            config.deviceId = root.get("deviceId") ? root.get("deviceId")->asString() : string{};
            if (auto *v = root.get("hasStoredCredential")) config.hasStoredCredential = v->asBool(false);
            parseU64Safe(root.get("seq"), seq);
            parseU64Safe(root.get("lastSyncAt"), lastSyncAt);
            lastSummary = root.get("lastSummary") ? root.get("lastSummary")->asWString() : wstring{};
        }
    }
    ensureIdentity();

    // 2. sync_state.json (merged ledger + conflicts)
    string stRaw;
    if (readBoundedFile(statePath(), maxSyncSnapshotBytes, stRaw, nullptr)) {
        JsonVal root;
        if (parseJson(stRaw, root) && root.type == JsonVal::Type::Object) {
            if (auto *sv = root.get("snapshot")) {
                // Re-serialize subtree? No, snapshot is stored directly as sync_state.json root or inner field.
                (void)sv;
            }
            // Keep baseline snapshot stored directly in sync_snapshot.json for strict reuse.
            if (auto *cv = root.get("conflicts"); cv && cv->type == JsonVal::Type::Array) {
                for (const auto &item : cv->arr) {
                    if (item.type != JsonVal::Type::Object) continue;
                    SyncConflict c;
                    c.bookId = item.get("bookId") ? item.get("bookId")->asString() : string{};
                    c.itemId = item.get("itemId") ? item.get("itemId")->asString() : string{};
                    c.kind = item.get("kind") ? item.get("kind")->asString("note") : "note";
                    parseU64Safe(item.get("winnerUpdatedAt"), c.winnerUpdatedAt);
                    c.winnerDeviceId = item.get("winnerDeviceId") ? item.get("winnerDeviceId")->asString() : string{};
                    parseU64Safe(item.get("loserUpdatedAt"), c.loserUpdatedAt);
                    c.loserDeviceId = item.get("loserDeviceId") ? item.get("loserDeviceId")->asString() : string{};
                    c.loserColor = noteColorFromSlug(item.get("loserColor") ? item.get("loserColor")->asString("yellow") : "yellow");
                    c.loserText = item.get("loserText") ? item.get("loserText")->asWString() : wstring{};
                    parseU64Safe(item.get("detectedAt"), c.detectedAt);
                    if (isValidBookId(c.bookId)) conflicts.push_back(std::move(c));
                }
            }
        }
    }
    string snapRaw;
    if (readBoundedFile(base / L"sync_snapshot.json", maxSyncSnapshotBytes, snapRaw, nullptr)) {
        wstring ignore;
        SyncSnapshot parsed;
        if (parseSyncSnapshot(snapRaw, parsed, ignore)) baseline = std::move(parsed);
    }

    // 3. sync_ids.json (local-only path -> content hash cache)
    string idRaw;
    if (readBoundedFile(idCachePath(), 4u * 1024u * 1024u, idRaw, nullptr)) {
        JsonVal root;
        if (parseJson(idRaw, root) && root.type == JsonVal::Type::Object) {
            size_t count = 0;
            for (const auto &[k, v] : root.obj) {
                if (count >= maxSyncIdCacheEntries) break;
                if (v.type != JsonVal::Type::Object) continue;
                SyncIdCacheEntry e;
                e.bookId = v.get("id") ? v.get("id")->asString() : string{};
                if (!isValidBookId(e.bookId)) continue;
                if (!parseU64Safe(v.get("size"), e.size) || !parseU64Safe(v.get("stamp"), e.stamp)) continue;
                const auto *exact = v.get("exact");
                e.legacy = !exact || !exact->asBool(false);
                idCache[fromUTF8(k.c_str())] = std::move(e);
                ++count;
            }
        }
    }
}

bool SyncStore::saveConfig() const {
    const char *bk = config.backend == SyncBackend::Folder ? "folder" :
                     config.backend == SyncBackend::WebDAV ? "webdav" : "none";
    std::ostringstream out;
    out << "{\"enabled\":" << (config.enabled ? "true" : "false")
        << ",\"backend\":" << jsonEscape(string(bk))
        << ",\"folderPath\":" << jsonEscape(config.folderPath)
        << ",\"webdavUrl\":" << jsonEscape(config.webdavUrl)
        << ",\"username\":" << jsonEscape(config.username)
        << ",\"accountId\":" << jsonEscape(config.accountId)
        << ",\"deviceId\":" << jsonEscape(config.deviceId)
        << ",\"hasStoredCredential\":" << (config.hasStoredCredential ? "true" : "false")
        << ",\"seq\":" << seq
        << ",\"lastSyncAt\":" << lastSyncAt
        << ",\"lastSummary\":" << jsonEscape(lastSummary)
        << '}';
    return safeAtomicWrite(configPath(), out.str(), tempSeq.fetch_add(1), nullptr);
}

bool SyncStore::saveState() const {
    std::ostringstream cout;
    cout << "{\"conflicts\":[";
    for (size_t i = 0; i < conflicts.size(); ++i) {
        const auto &c = conflicts[i];
        if (i) cout << ',';
        cout << "{\"bookId\":" << jsonEscape(c.bookId)
             << ",\"itemId\":" << jsonEscape(c.itemId)
             << ",\"kind\":" << jsonEscape(c.kind)
             << ",\"winnerUpdatedAt\":" << c.winnerUpdatedAt
             << ",\"winnerDeviceId\":" << jsonEscape(c.winnerDeviceId)
             << ",\"loserUpdatedAt\":" << c.loserUpdatedAt
             << ",\"loserDeviceId\":" << jsonEscape(c.loserDeviceId)
             << ",\"loserColor\":" << jsonEscape(noteColorInfo(c.loserColor).slug)
             << ",\"loserText\":" << jsonEscape(c.loserText)
             << ",\"detectedAt\":" << c.detectedAt << '}';
    }
    cout << "]}";
    bool ok1 = safeAtomicWrite(statePath(), cout.str(), tempSeq.fetch_add(1), nullptr);
    string snapJson = serializeSyncSnapshot(baseline, true);
    bool ok2 = safeAtomicWrite(base / L"sync_snapshot.json", snapJson, tempSeq.fetch_add(1), nullptr);
    return ok1 && ok2;
}

bool SyncStore::saveIdCache() const {
    std::ostringstream out;
    out << '{';
    size_t n = 0;
    for (const auto &[k, e] : idCache) {
        if (n >= maxSyncIdCacheEntries) break;
        if (n++) out << ',';
        out << jsonEscape(k) << ":{\"id\":" << jsonEscape(e.bookId)
            << ",\"size\":" << e.size << ",\"stamp\":" << e.stamp << (e.legacy ? "}" : ",\"exact\":true}");
    }
    out << '}';
    return safeAtomicWrite(idCachePath(), out.str(), tempSeq.fetch_add(1), nullptr);
}

string SyncStore::resolveBookId(const fs::path &path, bool *computed) {
    if (computed) *computed = false;
    if (path.empty()) return {};
    wstring key = pathKey(path.wstring());
    WIN32_FILE_ATTRIBUTE_DATA data{};
    if (!GetFileAttributesExW(path.c_str(), GetFileExInfoStandard, &data) ||
        (data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) ||
        (data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT)) {
        // File missing locally; fall back to cached ID if previously hashed.
        auto it = idCache.find(key);
        return it != idCache.end() && !it->second.legacy ? it->second.bookId : string{};
    }
    u64 sz = (u64(data.nFileSizeHigh) << 32) | data.nFileSizeLow;
    u64 st = (u64(data.ftLastWriteTime.dwHighDateTime) << 32) | data.ftLastWriteTime.dwLowDateTime;
    if (auto it = idCache.find(key); it != idCache.end() && it->second.size == sz && it->second.stamp == st) {
        return it->second.bookId;
    }
    string hex;
    u64 realSize = 0, realStamp = 0;
    if (!computeFileSha256(path, hex, &realSize, &realStamp)) return {};
    idCache[key] = {realSize, realStamp, hex};
    if (computed) *computed = true;
    return hex;
}

DisconnectResult SyncStore::disconnectAndForget() {
    DisconnectResult dr;
    const bool hadStoredCredential = config.hasStoredCredential;
    if (!config.accountId.empty()) {
        // Best-effort cleanup. Only report a deletion failure when this profile
        // actually recorded a stored credential; a memory-only session (e.g. the
        // Credential Manager is unavailable) must not falsely claim a leftover secret.
        DWORD err = 0;
        bool deleted = syncCredDelete(config.accountId, &err);
        if (hadStoredCredential && !deleted) {
            dr.credDeleted = false;
            dr.credError = err;
        }
    }
    config.enabled = false;
    config.backend = SyncBackend::None;
    config.folderPath.clear();
    config.webdavUrl.clear();
    config.username.clear();
    config.hasStoredCredential = false;
    config.accountId = randomUuidLower();
    baseline = SyncSnapshot{};
    conflicts.clear();
    seq = 0;
    lastSyncAt = 0;
    dr.message = hadStoredCredential
        ? formatDisconnectMessage(dr.credDeleted, dr.credError)
        : L"已断开同步并清空内存凭据（本机书籍、批注与记录均已保留）";
    lastSummary = dr.message;
    lastError.clear();
    saveConfig();
    DeleteFileW(statePath().c_str());
    DeleteFileW((base / L"sync_snapshot.json").c_str());
    return dr;
}

SyncReport SyncStore::runTest(const SyncConfig &cfg,
                              const string &ephemeralUser,
                              const string &ephemeralPass,
                              bool allowLoopbackHttp,
                              std::atomic<bool> *cancel) {
    SyncReport r;
    r.isTest = true;
    r.completedAt = nowEpochMs();
    if (cancel && cancel->load()) {
        r.cancelled = true;
        r.error = L"已取消连接测试。";
        return r;
    }
    if (cfg.backend == SyncBackend::Folder) {
        if (!syncFolderTest(fs::path(trimSpace(cfg.folderPath)), r.error)) return r;
        r.ok = true;
        r.summary = L"连接成功：本地 / NAS 同步目录可读写。";
        return r;
    }
    if (cfg.backend == SyncBackend::WebDAV) {
        string normUrl;
        if (!validateWebDavUrl(cfg.webdavUrl, allowLoopbackHttp, normUrl, r.error)) return r;
        DavOptions opt;
        opt.rootUrl = normUrl;
        opt.username = ephemeralUser;
        opt.password = ephemeralPass;
        opt.allowLoopbackHttp = allowLoopbackHttp;
        opt.cancel = cancel;
        int httpStatus = 0;
        if (!syncDavTest(opt, r.error, &httpStatus)) return r;
        r.ok = true;
        r.summary = L"连接成功：WebDAV 服务器可访问且安全校验通过。";
        return r;
    }
    r.error = L"请先选择同步方式（本地/NAS 文件夹或 WebDAV）。";
    return r;
}

SyncResult SyncStore::runSync(const SyncConfig &cfg,
                              const SyncLocalInput &local,
                              const string &ephemeralUser,
                              const string &ephemeralPass,
                              bool allowLoopbackHttp,
                              std::atomic<bool> *cancel,
                              const std::function<void(const wstring &)> &onProgress) {
    SyncResult out;
    out.bookIdToLocalPath = local.bookIdToLocalPath;
    out.includeHistory = local.includeHistory;
    out.nextSeq = seq;
    auto reportProgress = [&](const wstring &msg) {
        if (onProgress) onProgress(msg);
    };
    auto checkCancel = [&]() -> bool {
        if (cancel && cancel->load()) {
            out.report.cancelled = true;
            out.report.error = L"同步已取消，本机数据保持不变。";
            return true;
        }
        return false;
    };

    if (!cfg.enabled) {
        out.report.error = L"同步尚未启用，请先确认配置并手动点击“立即同步”。";
        return out;
    }
    if (!isValidDeviceId(cfg.deviceId)) {
        out.report.error = L"本机同步设备 ID 无效。";
        return out;
    }
    if (checkCancel()) return out;

    vector<string> deviceIds;
    int skipped = 0;
    string normUrl;
    DavOptions dav;
    if (cfg.backend == SyncBackend::Folder) {
        reportProgress(L"正在检查同步目录…");
        if (!syncFolderTest(fs::path(trimSpace(cfg.folderPath)), out.report.error)) return out;
        if (!syncFolderListDevices(fs::path(trimSpace(cfg.folderPath)), deviceIds, skipped, out.report.error)) return out;
    } else if (cfg.backend == SyncBackend::WebDAV) {
        if (!validateWebDavUrl(cfg.webdavUrl, allowLoopbackHttp, normUrl, out.report.error)) return out;
        dav.rootUrl = normUrl;
        dav.username = ephemeralUser;
        dav.password = ephemeralPass;
        dav.allowLoopbackHttp = allowLoopbackHttp;
        dav.cancel = cancel;
        reportProgress(L"正在连接 WebDAV 服务器…");
        if (!syncDavListDevices(dav, deviceIds, skipped, out.report.error)) return out;
    } else {
        out.report.error = L"请先选择同步方式。";
        return out;
    }
    if (checkCancel()) return out;

    u64 now = nowEpochMs();
    out.merged = baseline;
    out.merged.schema = syncSchemaVersion;
    out.merged.deviceId = cfg.deviceId;
    out.merged.updatedAt = now;
    out.merged.seq = seq + 1;
    vector<SyncConflict> workingConflicts = conflicts;

    // 1. Fold local changes into baseline snapshot deterministically.
    mergeSyncSnapshot(out.merged, local.snapshot, baseline, workingConflicts, local.includeHistory, now);
    out.report.booksPushed = int(out.merged.books.size());

    // 2. Pull & merge each remote device's snapshot independently.
    int remoteCount = 0;
    MergeStats totalStats;
    for (const auto &dev : deviceIds) {
        if (dev == cfg.deviceId) continue;
        if (checkCancel()) return out;
        reportProgress(L"正在读取远端设备 " + fromUTF8(dev.substr(0, 8).c_str()) + L"…");
        string raw;
        wstring err;
        bool readOk = (cfg.backend == SyncBackend::Folder)
            ? syncFolderReadSnapshot(fs::path(trimSpace(cfg.folderPath)), dev, raw, err)
            : syncDavReadSnapshot(dav, dev, raw, err);
        if (!readOk) {
            ++skipped;
            continue;
        }
        SyncSnapshot remoteSnap;
        if (!parseSyncSnapshot(raw, remoteSnap, err)) {
            ++skipped;
            continue;
        }
        if (remoteSnap.deviceId != dev) {
            // Reject mismatched deviceId inside snapshot directory (spoofing/adversarial).
            ++skipped;
            continue;
        }
        ++remoteCount;
        out.report.booksPulled += int(remoteSnap.books.size());
        auto ms = mergeSyncSnapshot(out.merged, remoteSnap, baseline, workingConflicts, local.includeHistory, now);
        totalStats.readingUpdated += ms.readingUpdated;
        totalStats.metaUpdated += ms.metaUpdated;
        totalStats.notesMerged += ms.notesMerged;
        totalStats.tombstonesApplied += ms.tombstonesApplied;
        totalStats.conflictsKept += ms.conflictsKept;
    }

    if (checkCancel()) return out;

    // 3. Serialize & atomically publish this device's snapshot ONLY.
    out.merged.conflicts = workingConflicts;
    reportProgress(L"正在上传本机快照…");
    string payload = serializeSyncSnapshot(out.merged, local.includeHistory);
    if (payload.size() > maxSyncSnapshotBytes) {
        out.report.error = L"本机同步快照超过 8 MiB 上限，未上传，本机数据已保留。";
        return out;
    }
    bool writeOk = (cfg.backend == SyncBackend::Folder)
        ? syncFolderWriteSnapshot(fs::path(trimSpace(cfg.folderPath)), cfg.deviceId, payload, out.report.error)
        : syncDavWriteSnapshot(dav, cfg.deviceId, payload, out.report.error);
    if (!writeOk) return out;

    out.report.ok = true;
    out.report.uploadedBytes = int(payload.size());
    out.report.remoteDevices = remoteCount;
    out.report.remoteSkipped = skipped;
    out.report.notesMerged = totalStats.notesMerged;
    out.report.tombstonesApplied = totalStats.tombstonesApplied;
    out.report.conflictsKept = totalStats.conflictsKept;
    out.report.readingUpdated = totalStats.readingUpdated;
    out.report.metaUpdated = totalStats.metaUpdated;
    out.report.completedAt = now;
    out.nextSeq = seq + 1;
    out.newConflicts = std::move(workingConflicts);

    wstring sum = L"同步完成：远端设备 " + to_wstring(remoteCount) +
                  L" 台，书籍 " + to_wstring(out.merged.books.size()) + L" 本";
    if (totalStats.readingUpdated > 0) sum += L"，更新进度/书签 " + to_wstring(totalStats.readingUpdated);
    if (totalStats.notesMerged > 0) sum += L"，合并批注 " + to_wstring(totalStats.notesMerged);
    if (totalStats.metaUpdated > 0) sum += L"，更新元数据 " + to_wstring(totalStats.metaUpdated);
    if (totalStats.tombstonesApplied > 0) sum += L"，应用删除 " + to_wstring(totalStats.tombstonesApplied);
    if (totalStats.conflictsKept > 0) sum += L"，保留冲突 " + to_wstring(totalStats.conflictsKept);
    if (skipped > 0) sum += L"（跳过异常远端 " + to_wstring(skipped) + L"）";
    out.report.summary = std::move(sum);
    return out;
}

// ---------- SyncWorker ----------

SyncWorker::SyncWorker(HWND notify, fs::path dir)
    : window(notify), stateDir(std::move(dir)), thread(&SyncWorker::run, this) {}

SyncWorker::~SyncWorker() {
    cancelFlag.store(true);
    {
        std::lock_guard<std::mutex> lock(gate);
        stopping = true;
        if (pending.has_value()) {
            syncWipeString(pending->user);
            syncWipeString(pending->pass);
        }
        pending.reset();
    }
    cv.notify_all();
    if (thread.joinable()) thread.join();
}

void SyncWorker::post() {
    if (window) PostMessageW(window, SyncMessage, 0, 0);
}

u64 SyncWorker::startTest(const SyncConfig &cfg, const string &user, const string &pass, bool allowLoopbackHttp) {
    cancelFlag.store(false);
    u64 gen = 0;
    {
        std::lock_guard<std::mutex> lock(gate);
        gen = ++genSeq;
        Job j;
        j.isTest = true;
        j.generation = gen;
        j.config = cfg;
        j.user = user;
        j.pass = pass;
        j.allowLoopbackHttp = allowLoopbackHttp;
        if (pending.has_value()) {
            syncWipeString(pending->user);
            syncWipeString(pending->pass);
        }
        pending = std::move(j);
        busyFlag.store(true);
    }
    cv.notify_one();
    return gen;
}

u64 SyncWorker::startSync(const SyncConfig &cfg, const SyncLocalInput &local, const SyncSnapshot &baseline,
                          const vector<SyncConflict> &conflicts, u64 currentSeq,
                          const string &user, const string &pass, bool allowLoopbackHttp) {
    cancelFlag.store(false);
    u64 gen = 0;
    {
        std::lock_guard<std::mutex> lock(gate);
        gen = ++genSeq;
        Job j;
        j.isTest = false;
        j.generation = gen;
        j.config = cfg;
        j.local = local;
        j.baseline = baseline;
        j.existingConflicts = conflicts;
        j.currentSeq = currentSeq;
        j.user = user;
        j.pass = pass;
        j.allowLoopbackHttp = allowLoopbackHttp;
        if (pending.has_value()) {
            syncWipeString(pending->user);
            syncWipeString(pending->pass);
        }
        pending = std::move(j);
        busyFlag.store(true);
    }
    cv.notify_one();
    return gen;
}

u64 SyncWorker::startSyncDraft(const SyncConfig &cfg, std::shared_ptr<SyncLocalDraft> draft,
                               const SyncSnapshot &baseline, const vector<SyncConflict> &conflicts,
                               u64 currentSeq, const string &user, const string &pass,
                               bool allowLoopbackHttp) {
    cancelFlag.store(false);
    u64 gen = 0;
    {
        std::lock_guard<std::mutex> lock(gate);
        gen = ++genSeq;
        Job j;
        j.isTest = false;
        j.generation = gen;
        j.config = cfg;
        j.draft = std::move(draft);
        j.baseline = baseline;
        j.existingConflicts = conflicts;
        j.currentSeq = currentSeq;
        j.user = user;
        j.pass = pass;
        j.allowLoopbackHttp = allowLoopbackHttp;
        if (pending.has_value()) {
            syncWipeString(pending->user);
            syncWipeString(pending->pass);
        }
        pending = std::move(j);
        busyFlag.store(true);
    }
    cv.notify_one();
    return gen;
}

void SyncWorker::take(std::deque<SyncProgress> &progOut, std::deque<SyncResult> &resOut) {
    std::lock_guard<std::mutex> lock(gate);
    progOut.swap(progressQueue);
    resOut.swap(resultQueue);
}

bool SyncWorker::waitIdle(unsigned timeoutMs) {
    auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(timeoutMs);
    std::unique_lock<std::mutex> lock(gate);
    return cv.wait_until(lock, deadline, [&]() { return !busyFlag.load() && !pending.has_value(); });
}

void SyncWorker::run() {
    for (;;) {
        Job job;
        {
            std::unique_lock<std::mutex> lock(gate);
            cv.wait(lock, [&]() { return stopping || pending.has_value(); });
            if (stopping) return;
            job = std::move(*pending);
            pending.reset();
        }
        SyncStore tempStore(stateDir);
        tempStore.config = job.config;
        tempStore.baseline = std::move(job.baseline);
        tempStore.conflicts = std::move(job.existingConflicts);
        tempStore.seq = job.currentSeq;

        SyncResult res;
        try {
            if (job.isTest) {
                res.report = tempStore.runTest(job.config, job.user, job.pass, job.allowLoopbackHttp, &cancelFlag);
                res.generation = job.generation;
            } else {
                auto emitProg = [&](const wstring &msg) {
                    std::lock_guard<std::mutex> lock(gate);
                    if (progressQueue.size() > 8) progressQueue.pop_front();
                    progressQueue.push_back({job.generation, msg});
                    post();
                };
                std::map<wstring, SyncIdCacheEntry> cacheUpdates;
                if (job.draft) {
                    job.local = buildSyncInputFromDraft(*job.draft, tempStore.baseline, cacheUpdates,
                                                        &cancelFlag, emitProg);
                }
                if (cancelFlag.load()) {
                    res.report.cancelled = true;
                    res.report.error = L"同步已取消，本机数据保持不变。";
                } else {
                    res = tempStore.runSync(job.config, job.local, job.user, job.pass, job.allowLoopbackHttp,
                                            &cancelFlag, emitProg);
                }
                res.idCacheUpdates = std::move(cacheUpdates);
                res.draft = std::move(job.draft);
                res.generation = job.generation;
            }
        } catch (...) {
            // Never let a filesystem/network exception escape the worker thread.
            res = SyncResult{};
            res.report.isTest = job.isTest;
            res.report.ok = false;
            res.report.error = L"同步过程中发生内部错误，本机数据保持不变。";
            res.generation = job.generation;
            res.draft = std::move(job.draft);
        }
        syncWipeString(job.user);
        syncWipeString(job.pass);
        {
            std::lock_guard<std::mutex> lock(gate);
            resultQueue.push_back(std::move(res));
            if (!pending.has_value()) busyFlag.store(false);
        }
        post();
        cv.notify_all();
    }
}

} // namespace desk
