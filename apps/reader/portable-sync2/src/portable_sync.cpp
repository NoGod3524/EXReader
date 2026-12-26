// SPDX-License-Identifier: MIT
#include "../include/exreader2/portable_sync.h"
#include "sync_json.hpp"
#include <algorithm>
#include <cctype>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <locale>
#include <random>
#include <set>
#include <sstream>
#include <utility>

#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <bcrypt.h>
#include <io.h>
#include <fcntl.h>
#else
#include <fcntl.h>
#include <unistd.h>
#endif

namespace exreader2::sync {

std::atomic<uint64_t> PortableSyncStore::tempSeq_{1};

namespace {
namespace fs = std::filesystem;

constexpr size_t kMaxSyncConfigBytes = 1024u * 1024u;

int hexVal(char c) {
  if (c >= '0' && c <= '9') return c - '0';
  if (c >= 'a' && c <= 'f') return c - 'a' + 10;
  if (c >= 'A' && c <= 'F') return c - 'A' + 10;
  return -1;
}

std::string toHexLower(const unsigned char *data, size_t n) {
  static constexpr char kHex[] = "0123456789abcdef";
  std::string out;
  out.reserve(n * 2);
  for (size_t i = 0; i < n; ++i) {
    out.push_back(kHex[data[i] >> 4]);
    out.push_back(kHex[data[i] & 0x0fu]);
  }
  return out;
}

std::string trimAscii(const std::string &s) {
  size_t a = s.find_first_not_of(" \t\r\n");
  if (a == std::string::npos) return {};
  size_t b = s.find_last_not_of(" \t\r\n");
  return s.substr(a, b - a + 1);
}

fs::path pathFromUtf8(const std::string &utf8) {
  return fs::path(std::u8string(reinterpret_cast<const char8_t *>(utf8.data()),
                                reinterpret_cast<const char8_t *>(utf8.data() + utf8.size())));
}

std::string utf8FromPath(const fs::path &p) {
  auto u8 = p.u8string();
  return std::string(reinterpret_cast<const char *>(u8.data()), u8.size());
}

bool fillRandomBytes(unsigned char *buf, size_t len) {
#ifdef _WIN32
  if (BCryptGenRandom(nullptr, buf, static_cast<ULONG>(len),
                      BCRYPT_USE_SYSTEM_PREFERRED_RNG) >= 0) {
    return true;
  }
#else
  int fd = ::open("/dev/urandom", O_RDONLY);
  if (fd >= 0) {
    size_t got = 0;
    while (got < len) {
      ssize_t n = ::read(fd, buf + got, len - got);
      if (n <= 0) break;
      got += static_cast<size_t>(n);
    }
    ::close(fd);
    if (got == len) return true;
  }
#endif
  std::random_device rd;
  for (size_t i = 0; i < len; ++i) {
    buf[i] = static_cast<unsigned char>(rd() & 0xffu);
  }
  return true;
}

bool isSymlinkOrReparse(const fs::path &p, bool &existsOut, bool &isDirOut) {
  existsOut = false;
  isDirOut = false;
#ifdef _WIN32
  DWORD attrs = GetFileAttributesW(p.c_str());
  if (attrs == INVALID_FILE_ATTRIBUTES) return false;
  existsOut = true;
  isDirOut = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
  return (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
#else
  std::error_code ec;
  auto st = fs::symlink_status(p, ec);
  if (ec || st.type() == fs::file_type::not_found) return false;
  existsOut = true;
  isDirOut = fs::is_directory(st);
  return fs::is_symlink(st);
#endif
}

bool checkSafeLeaf(const std::string &raw) {
  if (raw.empty() || raw == "." || raw == "..") return false;
  if (raw.find_first_of("/\\:*?\"<>|") != std::string::npos) return false;
  if (raw.back() == '.' || raw.back() == ' ') return false;
  for (unsigned char c : raw) {
    if (c < 32) return false;
  }
  return !isReservedWindowsName(raw);
}

bool isSafeFolderRoot(const fs::path &root, std::string &errorOut) {
  if (root.empty()) {
    errorOut = "请填写有效的本地或共享同步文件夹路径。";
    return false;
  }
  std::string raw = utf8FromPath(root);
  if (raw.size() > 2048 || raw.find('\0') != std::string::npos) {
    errorOut = "同步文件夹路径无效或过长。";
    return false;
  }
  for (unsigned char c : raw) {
    if (c < 32) {
      errorOut = "同步文件夹路径包含非法控制字符。";
      return false;
    }
  }
  for (const auto &part : root) {
    if (utf8FromPath(part) == "..") {
      errorOut = "同步文件夹路径不允许包含“..”相对跳转。";
      return false;
    }
  }
  bool exists = false, isDir = false;
  bool isLink = isSymlinkOrReparse(root, exists, isDir);
  if (!exists) {
    errorOut = "同步文件夹不存在或无法访问。";
    return false;
  }
  if (!isDir) {
    errorOut = "指定的同步路径不是文件夹。";
    return false;
  }
  if (isLink) {
    errorOut = "出于安全原因，不支持使用符号链接或重解析点作为同步根目录。";
    return false;
  }
  return true;
}

bool ensureSubdir(const fs::path &parent, const std::string &leaf,
                  fs::path &out, std::string &errorOut) {
  if (!checkSafeLeaf(leaf)) {
    errorOut = "非法同步子目录名。";
    return false;
  }
  out = parent / pathFromUtf8(leaf);
  bool exists = false, isDir = false;
  bool isLink = isSymlinkOrReparse(out, exists, isDir);
  if (!exists) {
    std::error_code ec;
    fs::create_directory(out, ec);
    if (ec) {
      errorOut = "无法创建同步子目录，请检查写入权限。";
      return false;
    }
    isLink = isSymlinkOrReparse(out, exists, isDir);
  }
  if (!exists || !isDir || isLink) {
    errorOut = "同步子目录不可用或为符号链接/重解析点。";
    return false;
  }
  return true;
}

uint64_t currentPid() {
#ifdef _WIN32
  return static_cast<uint64_t>(GetCurrentProcessId());
#else
  return static_cast<uint64_t>(::getpid());
#endif
}

bool safeAtomicWrite(const fs::path &dest, const std::string &content,
                     uint64_t seq, std::string *errOut) {
  try {
    auto parent = dest.parent_path();
    if (!parent.empty()) {
      bool exists = false, isDir = false;
      bool isLink = isSymlinkOrReparse(parent, exists, isDir);
      if (!exists) {
        std::error_code ec;
        fs::create_directories(parent, ec);
        if (ec) {
          if (errOut) *errOut = "无法创建同步目录，请检查路径与权限。";
          return false;
        }
        isLink = isSymlinkOrReparse(parent, exists, isDir);
      }
      if (!exists || !isDir || isLink) {
        if (errOut) *errOut = "目标同步目录不可用或为符号链接/重解析点。";
        return false;
      }
    }
    auto temp = parent / pathFromUtf8(".exr-sync-" + std::to_string(currentPid()) +
                                      "-" + std::to_string(seq) + ".tmp");
#ifdef _WIN32
    HANDLE h = CreateFileW(temp.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS,
                           FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
    if (h == INVALID_HANDLE_VALUE) {
      if (errOut) *errOut = "无法创建同步临时文件，请检查写入权限。";
      return false;
    }
    const unsigned char *p = reinterpret_cast<const unsigned char *>(content.data());
    size_t left = content.size();
    bool ok = true;
    while (left > 0) {
      DWORD chunk = static_cast<DWORD>(std::min<size_t>(left, 1u << 20));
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
      if (errOut) *errOut = "写入同步临时文件失败，请检查磁盘空间。";
      return false;
    }
    if (!MoveFileExW(temp.c_str(), dest.c_str(),
                     MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) {
      DeleteFileW(temp.c_str());
      if (errOut) *errOut = "原子替换同步文件失败。";
      return false;
    }
    return true;
#else
    int fd = ::open(temp.c_str(), O_WRONLY | O_CREAT | O_TRUNC | O_NOFOLLOW, 0600);
    if (fd < 0) {
      if (errOut) *errOut = "无法创建同步临时文件，请检查写入权限。";
      return false;
    }
    const char *p = content.data();
    size_t left = content.size();
    bool ok = true;
    while (left > 0) {
      ssize_t wrote = ::write(fd, p, std::min<size_t>(left, 1u << 20));
      if (wrote <= 0) {
        ok = false;
        break;
      }
      p += wrote;
      left -= static_cast<size_t>(wrote);
    }
    if (ok && ::fsync(fd) != 0) ok = false;
    ::close(fd);
    std::error_code ec;
    if (!ok) {
      fs::remove(temp, ec);
      if (errOut) *errOut = "写入同步临时文件失败，请检查磁盘空间。";
      return false;
    }
    if (std::rename(temp.c_str(), dest.c_str()) != 0) {
      fs::remove(temp, ec);
      if (errOut) *errOut = "原子替换同步文件失败。";
      return false;
    }
    return true;
#endif
  } catch (...) {
    if (errOut) *errOut = "写入同步文件时发生异常。";
    return false;
  }
}

bool readBoundedFile(const fs::path &p, size_t maxBytes, std::string &out, std::string *errOut) {
  out.clear();
  bool exists = false, isDir = false;
  bool isLink = isSymlinkOrReparse(p, exists, isDir);
  if (!exists) {
    if (errOut) *errOut = "同步文件不存在。";
    return false;
  }
  if (isDir || isLink) {
    if (errOut) *errOut = "同步文件类型不安全（目录或符号链接/重解析点）。";
    return false;
  }
#ifdef _WIN32
  HANDLE h = CreateFileW(p.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
                         FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
  if (h == INVALID_HANDLE_VALUE) {
    if (errOut) *errOut = "无法读取同步文件。";
    return false;
  }
  LARGE_INTEGER sizeLi{};
  if (!GetFileSizeEx(h, &sizeLi) || sizeLi.QuadPart < 0 ||
      static_cast<uint64_t>(sizeLi.QuadPart) > static_cast<uint64_t>(maxBytes)) {
    CloseHandle(h);
    if (errOut) *errOut = "同步文件超出安全大小上限。";
    return false;
  }
  size_t expected = static_cast<size_t>(sizeLi.QuadPart);
  out.resize(expected);
  size_t total = 0;
  bool ok = true;
  while (total < expected) {
    DWORD chunk = static_cast<DWORD>(std::min<size_t>(expected - total, 1u << 20));
    DWORD got = 0;
    if (!ReadFile(h, out.data() + total, chunk, &got, nullptr) || got == 0) {
      ok = false;
      break;
    }
    total += got;
  }
  char extra = 0;
  DWORD extraGot = 0;
  if (ok && ReadFile(h, &extra, 1, &extraGot, nullptr) && extraGot > 0) {
    ok = false;
    if (errOut) *errOut = "同步文件在读取过程中发生变化。";
  }
  CloseHandle(h);
  if (!ok || total != expected) {
    out.clear();
    if (errOut && errOut->empty()) *errOut = "读取同步文件失败。";
    return false;
  }
  return true;
#else
  int fd = ::open(p.c_str(), O_RDONLY | O_NOFOLLOW);
  if (fd < 0) {
    if (errOut) *errOut = "无法读取同步文件。";
    return false;
  }
  std::error_code ec;
  auto sz = fs::file_size(p, ec);
  if (ec || sz > maxBytes) {
    ::close(fd);
    if (errOut) *errOut = "同步文件超出安全大小上限。";
    return false;
  }
  out.reserve(static_cast<size_t>(sz));
  char buf[65536];
  bool ok = true;
  for (;;) {
    ssize_t got = ::read(fd, buf, sizeof(buf));
    if (got < 0) { ok = false; break; }
    if (got == 0) break;
    if (static_cast<size_t>(got) > maxBytes - out.size()) {
      ok = false;
      if (errOut) *errOut = "同步文件超出安全大小上限。";
      break;
    }
    out.append(buf, static_cast<size_t>(got));
  }
  ::close(fd);
  if (!ok) {
    out.clear();
    if (errOut && errOut->empty()) *errOut = "读取同步文件失败。";
    return false;
  }
  return true;
#endif
}

bool newerStamp(uint64_t aTime, const std::string &aDev,
                uint64_t bTime, const std::string &bDev) {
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

void pushConflictUnique(std::vector<SyncConflict> &list, const SyncConflict &c) {
  for (const auto &ex : list) {
    if (ex.bookId == c.bookId && ex.itemId == c.itemId &&
        ex.loserDeviceId == c.loserDeviceId && ex.loserUpdatedAt == c.loserUpdatedAt &&
        ex.loserText == c.loserText) {
      return;
    }
  }
  if (list.size() >= kMaxSyncConflicts) list.erase(list.begin());
  list.push_back(c);
}

void writeNoteJson(std::ostringstream &out, const SyncNote &n) {
  out << "{\"id\":" << json::escape(n.id)
      << ",\"revision\":" << n.revision
      << ",\"createdAt\":" << n.createdAt
      << ",\"updatedAt\":" << n.updatedAt
      << ",\"deviceId\":" << json::escape(n.deviceId)
      << ",\"deleted\":" << (n.deleted ? "true" : "false")
      << ",\"kind\":" << json::escape(n.kind == NoteKind::PageNote ? "page" : "highlight")
      << ",\"color\":" << json::escape(noteColorSlug(n.color))
      << ",\"isFlow\":" << (n.isFlow ? "true" : "false")
      << ",\"quoteRedacted\":" << (n.quoteRedacted ? "true" : "false")
      << ",\"page\":" << n.page
      << ",\"endPage\":" << n.endPage
      << ",\"pageLabel\":" << json::escape(clampUtf16Units(n.pageLabel, kMaxSyncPageLabelChars))
      << ",\"chapter\":" << json::escape(clampUtf16Units(n.chapter, kMaxSyncChapterChars))
      << ",\"part\":" << n.part
      << ",\"byteStart\":" << n.byteStart
      << ",\"byteEnd\":" << n.byteEnd
      << ",\"charStart\":" << n.charStart
      << ",\"charEnd\":" << n.charEnd;
  if (n.quoteRedacted || n.deleted) {
    out << ",\"quote\":\"\",\"prefix\":\"\",\"suffix\":\"\"";
  } else {
    out << ",\"quote\":" << json::escape(clampUtf16Units(n.quote, kMaxSyncQuoteTextChars))
        << ",\"prefix\":" << json::escape(clampUtf16Units(n.prefix, kMaxSyncContextChars))
        << ",\"suffix\":" << json::escape(clampUtf16Units(n.suffix, kMaxSyncContextChars));
  }
  out << ",\"note\":" << json::escape(n.deleted ? std::string{} : clampUtf16Units(n.note, kMaxSyncNoteTextChars));
  out << ",\"spans\":[";
  size_t sc = std::min(n.spans.size(), kMaxSyncSpansPerNote);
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
    size_t rc = std::min(sp.rects.size(), kMaxSyncRectsPerSpan);
    for (size_t j = 0; j < rc; ++j) {
      const auto &r = sp.rects[j];
      if (j) out << ',';
      out << '[' << json::formatDouble(r.l) << ',' << json::formatDouble(r.t)
          << ',' << json::formatDouble(r.r) << ',' << json::formatDouble(r.b) << ']';
    }
    out << "]}";
  }
  out << "]}";
}

bool parseNoteJson(const json::Value &v, SyncNote &n, std::string &errorOut) {
  if (v.type != json::Value::Type::Object) {
    errorOut = "同步批注条目格式无效。";
    return false;
  }
  n = SyncNote{};
  if (const auto *idv = v.get("id")) n.id = idv->asString();
  if (!isValidSyncNoteId(n.id)) {
    errorOut = "同步批注 ID 无效。";
    return false;
  }
  if (const auto *rv = v.get("revision")) { if (!rv->toUInt64(n.revision)) n.revision = 1; }
  if (const auto *cv = v.get("createdAt")) cv->toUInt64(n.createdAt);
  if (const auto *uv = v.get("updatedAt")) uv->toUInt64(n.updatedAt);
  if (const auto *dv = v.get("deviceId")) n.deviceId = dv->asString();
  if (!n.deviceId.empty() && !isValidDeviceId(n.deviceId)) {
    errorOut = "同步批注设备 ID 无效。";
    return false;
  }
  if (const auto *del = v.get("deleted")) n.deleted = del->asBool(false);
  std::string kindStr = v.get("kind") ? v.get("kind")->asString("highlight") : "highlight";
  n.kind = (kindStr == "page") ? NoteKind::PageNote : NoteKind::Highlight;
  n.color = noteColorFromSlug(v.get("color") ? v.get("color")->asString("yellow") : "yellow");
  if (const auto *fv = v.get("isFlow")) n.isFlow = fv->asBool(false);
  if (const auto *qrv = v.get("quoteRedacted")) n.quoteRedacted = qrv->asBool(false);

  int tmp = 0;
  if (const auto *pv = v.get("page"); pv && pv->toIntRange(0, 500000, tmp)) n.page = tmp;
  if (const auto *epv = v.get("endPage"); epv && epv->toIntRange(0, 500000, tmp)) n.endPage = tmp;
  else n.endPage = n.page;
  n.pageLabel = clampUtf16Units(v.get("pageLabel") ? v.get("pageLabel")->asString() : std::string{},
                                kMaxSyncPageLabelChars);
  n.chapter = clampUtf16Units(v.get("chapter") ? v.get("chapter")->asString() : std::string{},
                              kMaxSyncChapterChars);
  if (const auto *ptv = v.get("part"); ptv && ptv->toIntRange(-1, 100000, tmp)) n.part = tmp;

  constexpr uint64_t kMaxOff = 512ull * 1024u * 1024u;
  uint64_t u = 0;
  if (const auto *x = v.get("byteStart"); x && x->toUInt64(u)) n.byteStart = static_cast<size_t>(std::min(u, kMaxOff));
  if (const auto *x = v.get("byteEnd"); x && x->toUInt64(u)) n.byteEnd = static_cast<size_t>(std::min(u, kMaxOff));
  if (const auto *x = v.get("charStart"); x && x->toUInt64(u)) n.charStart = static_cast<size_t>(std::min(u, kMaxOff));
  if (const auto *x = v.get("charEnd"); x && x->toUInt64(u)) n.charEnd = static_cast<size_t>(std::min(u, kMaxOff));

  if (n.quoteRedacted || n.deleted) {
    n.quote.clear();
    n.prefix.clear();
    n.suffix.clear();
  } else {
    n.quote = clampUtf16Units(v.get("quote") ? v.get("quote")->asString() : std::string{}, kMaxSyncQuoteTextChars);
    n.prefix = clampUtf16Units(v.get("prefix") ? v.get("prefix")->asString() : std::string{}, kMaxSyncContextChars);
    n.suffix = clampUtf16Units(v.get("suffix") ? v.get("suffix")->asString() : std::string{}, kMaxSyncContextChars);
  }
  n.note = n.deleted ? std::string{}
                     : clampUtf16Units(v.get("note") ? v.get("note")->asString() : std::string{}, kMaxSyncNoteTextChars);

  if (const auto *sv = v.get("spans"); sv && sv->type == json::Value::Type::Array) {
    if (sv->arr.size() > kMaxSyncSpansPerNote) {
      errorOut = "同步批注跨段数量超出限制。";
      return false;
    }
    for (const auto &spv : sv->arr) {
      if (spv.type != json::Value::Type::Object) continue;
      AnnotationSpan sp;
      if (const auto *x = spv.get("page"); x && x->toIntRange(0, 500000, tmp)) sp.page = tmp;
      if (const auto *x = spv.get("part"); x && x->toIntRange(-1, 100000, tmp)) sp.part = tmp;
      if (const auto *x = spv.get("byteStart"); x && x->toUInt64(u)) sp.byteStart = static_cast<size_t>(std::min(u, kMaxOff));
      if (const auto *x = spv.get("byteEnd"); x && x->toUInt64(u)) sp.byteEnd = static_cast<size_t>(std::min(u, kMaxOff));
      if (const auto *x = spv.get("charStart"); x && x->toIntRange(0, 100000000, tmp)) sp.charStart = tmp;
      if (const auto *x = spv.get("charEnd"); x && x->toIntRange(0, 100000000, tmp)) sp.charEnd = tmp;
      if (const auto *rv2 = spv.get("rects"); rv2 && rv2->type == json::Value::Type::Array) {
        if (rv2->arr.size() > kMaxSyncRectsPerSpan) {
          errorOut = "同步高亮矩形数量超出限制。";
          return false;
        }
        for (const auto &rc : rv2->arr) {
          if (rc.type != json::Value::Type::Array || rc.arr.size() != 4) continue;
          double l = 0, t = 0, r = 0, b = 0;
          if (rc.arr[0].toFiniteDouble(l) && rc.arr[1].toFiniteDouble(t) &&
              rc.arr[2].toFiniteDouble(r) && rc.arr[3].toFiniteDouble(b)) {
            sp.rects.push_back({static_cast<float>(l), static_cast<float>(t),
                                static_cast<float>(r), static_cast<float>(b)});
          }
        }
      }
      n.spans.push_back(std::move(sp));
    }
  }
  return true;
}

struct ParsedUrl {
  bool secure = true;
  std::string host;
  unsigned port = 443;
  std::string path;
};

bool parseNormalizedUrl(const std::string &raw, bool allowLoopbackHttp,
                        ParsedUrl &out, std::string &err) {
  out = ParsedUrl{};
  if (raw.compare(0, 8, "https://") == 0) {
    out.secure = true;
    out.port = 443;
  } else if (allowLoopbackHttp && raw.compare(0, 7, "http://") == 0) {
    out.secure = false;
    out.port = 80;
  } else {
    err = "WebDAV 连接必须使用 HTTPS。";
    return false;
  }
  size_t start = out.secure ? 8 : 7;
  size_t slash = raw.find('/', start);
  if (slash == std::string::npos) {
    err = "WebDAV URL 缺少目录路径。";
    return false;
  }
  std::string authority = raw.substr(start, slash - start);
  out.path = raw.substr(slash);
  if (authority.empty() || authority.find('@') != std::string::npos) {
    err = "WebDAV URL 不允许包含认证信息。";
    return false;
  }
  std::string portStr;
  if (authority.front() == '[') {
    size_t close = authority.find(']');
    if (close == std::string::npos) { err = "IPv6 地址无效。"; return false; }
    out.host = authority.substr(1, close - 1);
    if (close + 1 < authority.size() && authority[close + 1] == ':') {
      portStr = authority.substr(close + 2);
    }
  } else {
    size_t colon = authority.find(':');
    out.host = authority.substr(0, colon);
    if (colon != std::string::npos) portStr = authority.substr(colon + 1);
  }
  for (char &c : out.host) c = static_cast<char>(std::tolower(static_cast<unsigned char>(c)));
  if (!out.secure && !isLoopbackHost(out.host)) {
    err = "仅本机回环测试地址允许 HTTP。";
    return false;
  }
  if (!portStr.empty()) {
    unsigned p = 0;
    for (char c : portStr) {
      if (c < '0' || c > '9') { err = "端口格式无效。"; return false; }
      p = p * 10u + static_cast<unsigned>(c - '0');
    }
    if (p == 0 || p > 65535) { err = "端口超出范围。"; return false; }
    out.port = p;
  }
  return true;
}

bool decodeDavPathForMatch(const std::string &raw, std::string &out) {
  out.clear();
  out.reserve(raw.size());
  for (size_t i = 0; i < raw.size(); ++i) {
    unsigned char c = static_cast<unsigned char>(raw[i]);
    if (c < 32 || c == 127) return false;
    if (raw[i] == '%' && i + 2 < raw.size() && hexVal(raw[i + 1]) >= 0 && hexVal(raw[i + 2]) >= 0) {
      unsigned char ch = static_cast<unsigned char>(hexVal(raw[i + 1]) * 16 + hexVal(raw[i + 2]));
      if (ch == '/' || ch == '\\' || ch < 32 || ch == 127) return false;
      out.push_back(static_cast<char>(ch));
      i += 2;
    } else if (raw[i] == '%') {
      return false;
    } else {
      out.push_back(raw[i]);
    }
  }
  return true;
}

void appendUtf8Cp(std::string &out, uint32_t cp) {
  if (cp <= 0x7fu) out.push_back(static_cast<char>(cp));
  else if (cp <= 0x7ffu) {
    out.push_back(static_cast<char>(0xc0u | (cp >> 6)));
    out.push_back(static_cast<char>(0x80u | (cp & 0x3fu)));
  } else if (cp <= 0xffffu) {
    out.push_back(static_cast<char>(0xe0u | (cp >> 12)));
    out.push_back(static_cast<char>(0x80u | ((cp >> 6) & 0x3fu)));
    out.push_back(static_cast<char>(0x80u | (cp & 0x3fu)));
  } else if (cp <= 0x10ffffu) {
    out.push_back(static_cast<char>(0xf0u | (cp >> 18)));
    out.push_back(static_cast<char>(0x80u | ((cp >> 12) & 0x3fu)));
    out.push_back(static_cast<char>(0x80u | ((cp >> 6) & 0x3fu)));
    out.push_back(static_cast<char>(0x80u | (cp & 0x3fu)));
  }
}

bool decodeXmlEntities(const std::string &src, std::string &out) {
  out.clear();
  out.reserve(src.size());
  for (size_t i = 0; i < src.size(); ++i) {
    if (src[i] != '&') {
      out.push_back(src[i]);
      continue;
    }
    size_t semi = src.find(';', i + 1);
    if (semi == std::string::npos || semi - i > 12) return false;
    std::string ent = src.substr(i + 1, semi - i - 1);
    if (ent == "amp") out.push_back('&');
    else if (ent == "lt") out.push_back('<');
    else if (ent == "gt") out.push_back('>');
    else if (ent == "quot") out.push_back('"');
    else if (ent == "apos") out.push_back('\'');
    else if (!ent.empty() && ent[0] == '#') {
      uint32_t cp = 0;
      if (ent.size() >= 3 && (ent[1] == 'x' || ent[1] == 'X')) {
        for (size_t k = 2; k < ent.size(); ++k) {
          int v = hexVal(ent[k]);
          if (v < 0 || cp > 0x10ffffu) return false;
          cp = (cp << 4) | static_cast<uint32_t>(v);
        }
      } else if (ent.size() >= 2) {
        for (size_t k = 1; k < ent.size(); ++k) {
          if (ent[k] < '0' || ent[k] > '9' || cp > 0x10ffffu) return false;
          cp = cp * 10u + static_cast<uint32_t>(ent[k] - '0');
        }
      } else {
        return false;
      }
      if (cp == 0 || cp > 0x10ffffu || (cp >= 0xd800u && cp <= 0xdfffu)) return false;
      appendUtf8Cp(out, cp);
    } else {
      return false; // Refuse unknown/external entities.
    }
    i = semi;
  }
  return true;
}

bool isXmlSpace(char c) {
  return c == ' ' || c == '\t' || c == '\r' || c == '\n';
}

struct DavXmlNode {
  std::string localName;
  std::string nsUri;
  std::string text;
  std::map<std::string, std::string> nsMap; // prefix ("" = default) -> URI
  std::vector<DavXmlNode> children;
};

bool resolveNs(const std::vector<DavXmlNode *> &stack, const std::string &qname,
               std::string &nsOut, std::string &localOut) {
  size_t colon = qname.find(':');
  std::string prefix;
  if (colon == std::string::npos) {
    localOut = qname;
  } else {
    if (qname.find(':', colon + 1) != std::string::npos) return false;
    prefix = qname.substr(0, colon);
    localOut = qname.substr(colon + 1);
  }
  if (localOut.empty() || localOut.size() > 128) return false;
  for (auto it = stack.rbegin(); it != stack.rend(); ++it) {
    auto found = (*it)->nsMap.find(prefix);
    if (found != (*it)->nsMap.end()) {
      nsOut = found->second;
      return true;
    }
  }
  if (!prefix.empty()) return false;
  nsOut.clear();
  return true;
}

// Strict, bounded XML parser for WebDAV multistatus responses (prohibits DTD/XXE/external entities).
bool parseDavXmlStrict(const std::string &xml, DavXmlNode &rootOut, std::string &errorOut) {
  rootOut = DavXmlNode{};
  if (xml.empty() || xml.size() > kMaxDavXmlBytes) {
    errorOut = "WebDAV XML 响应为空或超出上限。";
    return false;
  }
  if (!isValidUtf8Strict(xml)) {
    errorOut = "WebDAV XML 包含无效 UTF-8 字节。";
    return false;
  }
  size_t pos = 0;
  if (xml.size() >= 3 && static_cast<unsigned char>(xml[0]) == 0xef &&
      static_cast<unsigned char>(xml[1]) == 0xbb &&
      static_cast<unsigned char>(xml[2]) == 0xbf) {
    pos = 3;
  }
  DavXmlNode doc;
  std::vector<DavXmlNode *> stack{&doc};
  std::vector<std::string> openQNames;
  size_t totalElems = 0;
  size_t responses = 0;

  while (pos < xml.size()) {
    if (xml[pos] == '<') {
      if (xml.compare(pos, 4, "<!--") == 0) {
        size_t end = xml.find("-->", pos + 4);
        if (end == std::string::npos) { errorOut = "WebDAV XML 注释未闭合。"; return false; }
        pos = end + 3;
        continue;
      }
      if (xml.compare(pos, 9, "<![CDATA[") == 0) {
        size_t end = xml.find("]]>", pos + 9);
        if (end == std::string::npos) { errorOut = "WebDAV XML CDATA 未闭合。"; return false; }
        std::string chunk = xml.substr(pos + 9, end - (pos + 9));
        if (chunk.size() > 65536 - stack.back()->text.size()) {
          errorOut = "WebDAV XML 文本节点超出上限。";
          return false;
        }
        stack.back()->text += chunk;
        pos = end + 3;
        continue;
      }
      if (xml.compare(pos, 2, "<!") == 0) {
        // Strictly prohibit DTD, ENTITY, and any other markup declarations.
        errorOut = "WebDAV XML 包含被禁止的 DTD 声明。";
        return false;
      }
      if (xml.compare(pos, 2, "<?") == 0) {
        size_t end = xml.find("?>", pos + 2);
        if (end == std::string::npos) { errorOut = "WebDAV XML 处理指令未闭合。"; return false; }
        pos = end + 2;
        continue;
      }
      if (pos + 1 < xml.size() && xml[pos + 1] == '/') {
        pos += 2;
        size_t start = pos;
        while (pos < xml.size() && !isXmlSpace(xml[pos]) && xml[pos] != '>') ++pos;
        std::string qname = xml.substr(start, pos - start);
        while (pos < xml.size() && isXmlSpace(xml[pos])) ++pos;
        if (pos >= xml.size() || xml[pos] != '>') { errorOut = "WebDAV XML 闭合标签格式错误。"; return false; }
        ++pos;
        if (openQNames.empty() || openQNames.back() != qname || stack.size() <= 1) {
          errorOut = "WebDAV XML 闭合标签不匹配。";
          return false;
        }
        openQNames.pop_back();
        stack.pop_back();
        continue;
      }
      // Opening tag
      ++pos;
      size_t nameStart = pos;
      while (pos < xml.size() && !isXmlSpace(xml[pos]) && xml[pos] != '/' && xml[pos] != '>') ++pos;
      std::string qname = xml.substr(nameStart, pos - nameStart);
      if (qname.empty() || qname.size() > 256) { errorOut = "WebDAV XML 元素名无效。"; return false; }

      DavXmlNode node;
      bool selfClose = false;
      for (;;) {
        while (pos < xml.size() && isXmlSpace(xml[pos])) ++pos;
        if (pos >= xml.size()) { errorOut = "WebDAV XML 标签未闭合。"; return false; }
        if (xml[pos] == '>') { ++pos; break; }
        if (xml[pos] == '/' && pos + 1 < xml.size() && xml[pos + 1] == '>') {
          selfClose = true;
          pos += 2;
          break;
        }
        size_t aStart = pos;
        while (pos < xml.size() && !isXmlSpace(xml[pos]) && xml[pos] != '=') ++pos;
        std::string attrName = xml.substr(aStart, pos - aStart);
        while (pos < xml.size() && isXmlSpace(xml[pos])) ++pos;
        if (pos >= xml.size() || xml[pos] != '=') { errorOut = "WebDAV XML 属性格式错误。"; return false; }
        ++pos;
        while (pos < xml.size() && isXmlSpace(xml[pos])) ++pos;
        if (pos >= xml.size() || (xml[pos] != '"' && xml[pos] != '\'')) {
          errorOut = "WebDAV XML 属性值缺少引号。";
          return false;
        }
        char quote = xml[pos++];
        size_t vStart = pos;
        while (pos < xml.size() && xml[pos] != quote) ++pos;
        if (pos >= xml.size()) { errorOut = "WebDAV XML 属性值未闭合。"; return false; }
        std::string rawVal = xml.substr(vStart, pos - vStart);
        ++pos;
        std::string attrVal;
        if (!decodeXmlEntities(rawVal, attrVal)) {
          errorOut = "WebDAV XML 包含不支持的实体引用。";
          return false;
        }
        if (attrName == "xmlns") {
          if (attrVal.size() > 1024) { errorOut = "WebDAV XML 命名空间过长。"; return false; }
          node.nsMap[""] = std::move(attrVal);
        } else if (attrName.compare(0, 6, "xmlns:") == 0) {
          std::string pfx = attrName.substr(6);
          if (pfx.empty() || pfx.size() > 128 || attrVal.size() > 1024) {
            errorOut = "WebDAV XML 命名空间声明无效。";
            return false;
          }
          node.nsMap[pfx] = std::move(attrVal);
        }
      }

      if (stack.size() > 32 || ++totalElems > kMaxDavEntries * 32) {
        errorOut = "WebDAV XML 结构超出安全限制。";
        return false;
      }
      // Push temporarily to resolve namespaces including self xmlns attributes.
      stack.back()->children.push_back(std::move(node));
      DavXmlNode *cur = &stack.back()->children.back();
      stack.push_back(cur);
      if (!resolveNs(stack, qname, cur->nsUri, cur->localName)) {
        errorOut = "WebDAV XML 命名空间前缀未绑定。";
        return false;
      }
      if (stack.size() == 3 && cur->nsUri == "DAV:" && cur->localName == "response") {
        if (++responses > kMaxDavEntries + 1) {
          errorOut = "WebDAV 目录项超出安全上限。";
          return false;
        }
      }
      if (selfClose) {
        stack.pop_back();
      } else {
        openQNames.push_back(std::move(qname));
      }
    } else {
      size_t end = xml.find('<', pos);
      std::string raw = xml.substr(pos, (end == std::string::npos ? xml.size() : end) - pos);
      pos = (end == std::string::npos) ? xml.size() : end;
      std::string decoded;
      if (!decodeXmlEntities(raw, decoded)) {
        errorOut = "WebDAV XML 文本包含不支持的实体引用。";
        return false;
      }
      if (stack.size() > 1) {
        if (decoded.size() > 65536 - stack.back()->text.size()) {
          errorOut = "WebDAV XML 文本节点超出上限。";
          return false;
        }
        stack.back()->text += decoded;
      } else if (!trimAscii(decoded).empty()) {
        errorOut = "WebDAV XML 根元素外存在非法文本。";
        return false;
      }
    }
  }
  if (stack.size() != 1 || !openQNames.empty() || doc.children.size() != 1) {
    errorOut = "WebDAV XML 格式损坏。";
    return false;
  }
  rootOut = std::move(doc.children[0]);
  return true;
}

const DavXmlNode *davChild(const DavXmlNode &n, const char *name) {
  for (const auto &c : n.children) {
    if (c.nsUri == "DAV:" && c.localName == name) return &c;
  }
  return nullptr;
}

} // namespace

// ---------- Validation & identity helpers ----------

bool isValidHexLower(const std::string &s, size_t minLen, size_t maxLen) {
  if (s.size() < minLen || s.size() > maxLen) return false;
  for (char c : s) {
    if (!((c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'))) return false;
  }
  return true;
}

bool isValidBookId(const std::string &s) {
  return s.size() == 71 && s.compare(0, 7, "sha256:") == 0 &&
         isValidHexLower(s.substr(7), 64, 64);
}

bool isValidDeviceId(const std::string &s) {
  if (!isValidHexLower(s, 16, 64)) return false;
  return !isReservedWindowsName(s);
}

bool isValidSyncNoteId(const std::string &s) {
  if (s.empty() || s.size() > 64) return false;
  for (unsigned char c : s) {
    if (c < 33 || c >= 127) return false;
    if (c == '/' || c == '\\' || c == ':' || c == '*' || c == '?' ||
        c == '"' || c == '<' || c == '>' || c == '|') {
      return false;
    }
  }
  return s != "." && s != "..";
}

bool isValidUuidLower(const std::string &s) {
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

bool isReservedWindowsName(const std::string &name) {
  std::string stem = name.substr(0, name.find('.'));
  for (char &c : stem) c = static_cast<char>(std::toupper(static_cast<unsigned char>(c)));
  if (stem == "CON" || stem == "PRN" || stem == "AUX" || stem == "NUL") return true;
  if (stem.size() == 4 &&
      (stem.compare(0, 3, "COM") == 0 || stem.compare(0, 3, "LPT") == 0) &&
      stem[3] >= '1' && stem[3] <= '9') {
    return true;
  }
  return false;
}

bool isValidUtf8Strict(const std::string &s) {
  for (size_t i = 0; i < s.size();) {
    unsigned a = static_cast<unsigned char>(s[i++]);
    if (a < 0x80u) {
      if (a == 0) return false;
      continue;
    }
    size_t need = 0;
    uint32_t cp = 0;
    if (a >= 0xc2u && a <= 0xdfu) { cp = a & 0x1fu; need = 1; }
    else if (a >= 0xe0u && a <= 0xefu) { cp = a & 0x0fu; need = 2; }
    else if (a >= 0xf0u && a <= 0xf4u) { cp = a & 0x07u; need = 3; }
    else return false;
    if (need > s.size() - i) return false;
    for (size_t j = 0; j < need; ++j) {
      unsigned b = static_cast<unsigned char>(s[i++]);
      if ((b & 0xc0u) != 0x80u) return false;
      cp = (cp << 6) | (b & 0x3fu);
    }
    if ((need == 1 && cp < 0x80u) || (need == 2 && cp < 0x800u) ||
        (need == 3 && cp < 0x10000u) || cp > 0x10ffffu ||
        (cp >= 0xd800u && cp <= 0xdfffu)) {
      return false;
    }
  }
  return true;
}

bool isLoopbackHost(const std::string &hostLower) {
  return hostLower == "127.0.0.1" || hostLower == "localhost" || hostLower == "::1";
}

std::string formatBookId(const std::string &sha256Hex) {
  std::string trimmed = trimAscii(sha256Hex);
  if (trimmed.compare(0, 7, "sha256:") == 0) trimmed = trimmed.substr(7);
  if (trimmed.size() != 64) return {};
  for (char &c : trimmed) {
    if (c >= 'A' && c <= 'F') c = static_cast<char>(c - 'A' + 'a');
    else if (!((c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'))) return {};
  }
  return "sha256:" + trimmed;
}

std::string extractSha256Hex(const std::string &bookId) {
  if (!isValidBookId(bookId)) return {};
  return bookId.substr(7);
}

std::string randomHexId(size_t byteCount) {
  size_t count = std::clamp<size_t>(byteCount, 8, 32);
  std::vector<unsigned char> buf(count, 0);
  fillRandomBytes(buf.data(), buf.size());
  return toHexLower(buf.data(), buf.size());
}

std::string randomUuidLower() {
  unsigned char b[16]{};
  fillRandomBytes(b, sizeof(b));
  b[6] = static_cast<unsigned char>((b[6] & 0x0fu) | 0x40u);
  b[8] = static_cast<unsigned char>((b[8] & 0x3fu) | 0x80u);
  char out[37]{};
  std::snprintf(out, sizeof(out),
                "%02x%02x%02x%02x-%02x%02x-%02x%02x-%02x%02x-%02x%02x%02x%02x%02x%02x",
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]);
  return out;
}

const char *noteColorSlug(NoteColor color) {
  switch (color) {
    case NoteColor::Green: return "green";
    case NoteColor::Blue: return "blue";
    case NoteColor::Pink: return "pink";
    case NoteColor::Purple: return "purple";
    case NoteColor::Yellow:
    default: return "yellow";
  }
}

NoteColor noteColorFromSlug(const std::string &slug) {
  if (slug == "green") return NoteColor::Green;
  if (slug == "blue") return NoteColor::Blue;
  if (slug == "pink") return NoteColor::Pink;
  if (slug == "purple") return NoteColor::Purple;
  return NoteColor::Yellow;
}

std::string clampUtf16Units(const std::string &utf8, size_t maxUtf16Units) {
  size_t units = 0;
  size_t i = 0;
  while (i < utf8.size()) {
    unsigned char c = static_cast<unsigned char>(utf8[i]);
    size_t seq = 1;
    size_t needUnits = 1;
    if (c < 0x80u) { seq = 1; needUnits = 1; }
    else if (c >= 0xc2u && c <= 0xdfu) { seq = 2; needUnits = 1; }
    else if (c >= 0xe0u && c <= 0xefu) { seq = 3; needUnits = 1; }
    else if (c >= 0xf0u && c <= 0xf4u) { seq = 4; needUnits = 2; }
    else break;
    if (i + seq > utf8.size()) break;
    if (units + needUnits > maxUtf16Units) break;
    units += needUnits;
    i += seq;
  }
  return utf8.substr(0, i);
}

// ---------- URL & WebDAV XML security helpers ----------

bool validateWebDavUrl(const std::string &rawUrl, bool allowLoopbackHttp,
                       std::string &normalizedOut, std::string &errorOut) {
  normalizedOut.clear();
  errorOut.clear();
  std::string s = trimAscii(rawUrl);
  if (s.empty() || s.size() > 2048 || !isValidUtf8Strict(s)) {
    errorOut = "请输入有效的 WebDAV 服务器子目录 URL。";
    return false;
  }
  for (unsigned char c : s) {
    if (c <= 32 || c == 127) {
      errorOut = "URL 不能包含空白或控制字符。";
      return false;
    }
  }
  if (s.find('?') != std::string::npos || s.find('#') != std::string::npos ||
      s.find('\\') != std::string::npos) {
    errorOut = "URL 不能包含查询参数（?）、锚点（#）或反斜杠。";
    return false;
  }
  bool isHttps = s.compare(0, 8, "https://") == 0;
  bool isHttp = s.compare(0, 7, "http://") == 0;
  if (!isHttps && !isHttp) {
    errorOut = "WebDAV 地址必须以 https:// 开头。";
    return false;
  }
  size_t schemeEnd = isHttps ? 8 : 7;
  size_t slash = s.find('/', schemeEnd);
  std::string authority = (slash == std::string::npos) ? s.substr(schemeEnd) : s.substr(schemeEnd, slash - schemeEnd);
  std::string pathPart = (slash == std::string::npos) ? "/" : s.substr(slash);
  if (authority.empty() || authority.find('@') != std::string::npos) {
    errorOut = "URL 不允许内嵌用户名或密码，请使用专用凭据存储。";
    return false;
  }
  std::string host, portStr;
  if (authority.front() == '[') {
    size_t close = authority.find(']');
    if (close == std::string::npos) { errorOut = "IPv6 地址格式无效。"; return false; }
    host = authority.substr(1, close - 1);
    if (close + 1 < authority.size()) {
      if (authority[close + 1] != ':') { errorOut = "URL 主机或端口格式无效。"; return false; }
      portStr = authority.substr(close + 2);
    }
  } else {
    size_t colon = authority.find(':');
    if (colon != std::string::npos) {
      if (authority.find(':', colon + 1) != std::string::npos) {
        errorOut = "URL 端口格式无效。";
        return false;
      }
      host = authority.substr(0, colon);
      portStr = authority.substr(colon + 1);
    } else {
      host = authority;
    }
  }
  if (host.empty() || host.size() > 253 || host.front() == '.' || host.back() == '.') {
    errorOut = "WebDAV 主机名无效。";
    return false;
  }
  for (char &c : host) {
    bool ok = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
              (c >= '0' && c <= '9') || c == '-' || c == '.' || c == ':';
    if (!ok) { errorOut = "WebDAV 主机名包含非法字符。"; return false; }
    c = static_cast<char>(std::tolower(static_cast<unsigned char>(c)));
  }
  if (isHttp && !(allowLoopbackHttp && isLoopbackHost(host))) {
    errorOut = "出于安全原因，非本机地址必须使用 HTTPS（https://）。";
    return false;
  }
  unsigned port = isHttps ? 443u : 80u;
  if (!portStr.empty()) {
    if (portStr.size() > 5) { errorOut = "WebDAV 端口无效。"; return false; }
    unsigned p = 0;
    for (char c : portStr) {
      if (c < '0' || c > '9') { errorOut = "WebDAV 端口无效。"; return false; }
      p = p * 10u + static_cast<unsigned>(c - '0');
    }
    if (p == 0 || p > 65535) { errorOut = "WebDAV 端口超出范围（1–65535）。"; return false; }
    port = p;
  }
  std::string cleanPath, segment;
  auto finishSeg = [&]() -> bool {
    if (segment == "." || segment == "..") {
      errorOut = "URL 路径不允许包含“.”或“..”。";
      return false;
    }
    for (size_t k = 0; k + 2 < segment.size(); ++k) {
      if (segment[k] == '%' && hexVal(segment[k + 1]) >= 0 && hexVal(segment[k + 2]) >= 0) {
        errorOut = "URL 路径不允许双重百分号编码。";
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
        errorOut = "URL 路径不允许包含空目录段（//）。";
        return false;
      }
      if (!finishSeg()) return false;
      cleanPath.push_back('/');
    } else if (ch == '%') {
      if (i + 2 >= pathPart.size() || hexVal(pathPart[i + 1]) < 0 || hexVal(pathPart[i + 2]) < 0) {
        errorOut = "URL 路径包含无效的百分号编码。";
        return false;
      }
      unsigned char decoded = static_cast<unsigned char>(hexVal(pathPart[i + 1]) * 16 + hexVal(pathPart[i + 2]));
      if (decoded == '/' || decoded == '\\' || decoded < 32 || decoded == 127) {
        errorOut = "URL 路径包含不安全的编码字符。";
        return false;
      }
      segment.push_back(static_cast<char>(decoded));
      cleanPath.push_back('%');
      cleanPath.push_back(static_cast<char>(std::toupper(static_cast<unsigned char>(pathPart[++i]))));
      cleanPath.push_back(static_cast<char>(std::toupper(static_cast<unsigned char>(pathPart[++i]))));
    } else {
      if (ch == '"' || ch == '<' || ch == '>') {
        errorOut = "URL 路径包含非法字符。";
        return false;
      }
      segment.push_back(static_cast<char>(ch));
      cleanPath.push_back(static_cast<char>(ch));
    }
  }
  if (!finishSeg()) return false;
  if (cleanPath.back() != '/') cleanPath.push_back('/');
  std::string hostFmt = (host.find(':') != std::string::npos) ? ("[" + host + "]") : host;
  bool defaultPort = (isHttps && port == 443u) || (isHttp && port == 80u);
  normalizedOut = (isHttps ? "https://" : "http://") + hostFmt +
                  (defaultPort ? "" : (":" + std::to_string(port))) + cleanPath;
  return true;
}

std::string redactUrlForDisplay(const std::string &rawUrl) {
  size_t scheme = rawUrl.find("://");
  if (scheme == std::string::npos) return rawUrl;
  size_t start = scheme + 3;
  size_t slash = rawUrl.find('/', start);
  size_t at = rawUrl.find('@', start);
  if (at != std::string::npos && (slash == std::string::npos || at < slash)) {
    return rawUrl.substr(0, start) + "***@" + rawUrl.substr(at + 1);
  }
  return rawUrl;
}

bool parseDavMultiStatusDeviceIds(const std::string &xml,
                                  const std::string &normalizedRootUrl,
                                  bool allowLoopbackHttp,
                                  std::vector<std::string> &deviceIds,
                                  int &skippedOut,
                                  std::string &errorOut) {
  deviceIds.clear();
  skippedOut = 0;
  errorOut.clear();
  ParsedUrl base;
  if (!parseNormalizedUrl(normalizedRootUrl, allowLoopbackHttp, base, errorOut)) return false;
  DavXmlNode root;
  if (!parseDavXmlStrict(xml, root, errorOut)) return false;
  if (root.nsUri != "DAV:" || root.localName != "multistatus") {
    errorOut = "WebDAV 响应不是有效的 multistatus 文档。";
    return false;
  }
  std::string basePathDecoded;
  if (!decodeDavPathForMatch(base.path, basePathDecoded)) {
    errorOut = "WebDAV 目录路径包含不安全的编码字符。";
    return false;
  }
  std::string expectedPrefix = basePathDecoded + kSyncRootDir + "/" + kSyncDevicesDir + "/";
  std::set<std::string> seen;
  for (const auto &node : root.children) {
    if (node.nsUri != "DAV:" || node.localName != "response") continue;
    const auto *hrefNode = davChild(node, "href");
    if (!hrefNode) { ++skippedOut; continue; }
    std::string href = trimAscii(hrefNode->text);
    if (href.find("://") != std::string::npos) {
      ParsedUrl u;
      std::string dummy;
      if (!parseNormalizedUrl(href, allowLoopbackHttp, u, dummy) ||
          u.secure != base.secure || u.host != base.host || u.port != base.port) {
        ++skippedOut;
        continue;
      }
      href = u.path;
    }
    if (href.empty() || href.front() != '/' || href.find("..") != std::string::npos ||
        href.find('\\') != std::string::npos) {
      ++skippedOut;
      continue;
    }
    std::string hrefDecoded;
    if (!decodeDavPathForMatch(href, hrefDecoded) ||
        hrefDecoded.find("..") != std::string::npos ||
        hrefDecoded.find('\\') != std::string::npos) {
      ++skippedOut;
      continue;
    }
    if (hrefDecoded == expectedPrefix || hrefDecoded + "/" == expectedPrefix) continue;
    if (hrefDecoded.compare(0, expectedPrefix.size(), expectedPrefix) != 0) {
      ++skippedOut;
      continue;
    }
    std::string rel = hrefDecoded.substr(expectedPrefix.size());
    if (!rel.empty() && rel.back() == '/') rel.pop_back();
    if (rel.empty() || rel.find('/') != std::string::npos || !isValidDeviceId(rel)) {
      ++skippedOut;
      continue;
    }
    if (seen.insert(rel).second) {
      deviceIds.push_back(std::move(rel));
      if (deviceIds.size() >= kMaxSyncDevices) break;
    }
  }
  std::sort(deviceIds.begin(), deviceIds.end());
  return true;
}

// ---------- Serialization & strict parsing ----------

std::string serializeSyncSnapshot(const SyncSnapshot &snap, bool includeHistory) {
  std::ostringstream out;
  out.imbue(std::locale::classic());
  out << "{\"schema\":" << kSyncSchemaVersion
      << ",\"deviceId\":" << json::escape(snap.deviceId)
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
    if (bCount >= kMaxSyncBooks) break;
    if (!firstBook) out << ',';
    firstBook = false;
    ++bCount;
    out << json::escape(bookId) << ":{";
    bool needComma = false;
    if (emitReading) {
      needComma = true;
      const auto &r = b.reading;
      out << "\"reading\":{\"isFlow\":" << (r.isFlow ? "true" : "false")
          << ",\"page\":" << r.page
          << ",\"pages\":" << r.pages
          << ",\"rotation\":" << r.rotation
          << ",\"fraction\":" << json::formatDouble(std::clamp(r.fraction, 0.0f, 1.0f))
          << ",\"ratio\":" << json::formatDouble(std::clamp(r.ratio, 0.1f, 8.0f))
          << ",\"pan\":" << json::formatDouble(std::clamp(r.pan, 0.0f, 1.0f))
          << ",\"zoom\":" << std::clamp(r.zoom, 0, 2)
          << ",\"flowPart\":" << r.flowPart
          << ",\"flowOffset\":" << r.flowOffset
          << ",\"updatedAt\":" << r.updatedAt
          << ",\"deviceId\":" << json::escape(r.deviceId)
          << ",\"fixedMarks\":[";
      size_t mc = 0;
      for (const auto &[pg, fm] : r.fixedMarks) {
        if (mc >= kMaxSyncMarksPerBook) break;
        if (mc++) out << ',';
        out << "{\"page\":" << pg
            << ",\"deleted\":" << (fm.deleted ? "true" : "false")
            << ",\"updatedAt\":" << fm.updatedAt
            << ",\"deviceId\":" << json::escape(fm.deviceId) << '}';
      }
      out << "],\"flowMarks\":[";
      mc = 0;
      for (const auto &[k, fm] : r.flowMarks) {
        if (mc >= kMaxSyncMarksPerBook) break;
        if (mc++) out << ',';
        out << "{\"part\":" << fm.part
            << ",\"offset\":" << fm.offset
            << ",\"label\":" << json::escape(clampUtf16Units(fm.label, kMaxSyncLabelChars))
            << ",\"deleted\":" << (fm.deleted ? "true" : "false")
            << ",\"updatedAt\":" << fm.updatedAt
            << ",\"deviceId\":" << json::escape(fm.deviceId) << '}';
      }
      out << "]}";
    }
    if (emitMeta) {
      if (needComma) out << ',';
      needComma = true;
      const auto &m = b.meta;
      out << "\"meta\":{\"title\":" << json::escape(clampUtf16Units(m.title, kMaxSyncMetaChars))
          << ",\"author\":" << json::escape(clampUtf16Units(m.author, kMaxSyncMetaChars))
          << ",\"series\":" << json::escape(clampUtf16Units(m.series, kMaxSyncMetaChars))
          << ",\"seriesIndex\":" << m.seriesIndex
          << ",\"favorite\":" << (m.favorite ? "true" : "false")
          << ",\"metaEdited\":" << (m.metaEdited ? "true" : "false")
          << ",\"updatedAt\":" << m.updatedAt
          << ",\"deviceId\":" << json::escape(m.deviceId)
          << ",\"tags\":[";
      size_t tc = std::min(m.tags.size(), kMaxSyncTagsPerItem);
      for (size_t i = 0; i < tc; ++i) {
        if (i) out << ',';
        out << json::escape(clampUtf16Units(m.tags[i], 64));
      }
      out << "]}";
    }
    if (emitNotes) {
      if (needComma) out << ',';
      out << "\"notes\":[";
      size_t nc = 0;
      for (const auto &[nid, n] : b.notes) {
        if (nc >= kMaxSyncNotesPerBook) break;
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
    size_t cc = std::min(snap.conflicts.size(), kMaxSyncConflicts);
    for (size_t i = 0; i < cc; ++i) {
      const auto &c = snap.conflicts[i];
      if (i) out << ',';
      out << "{\"bookId\":" << json::escape(c.bookId)
          << ",\"itemId\":" << json::escape(c.itemId)
          << ",\"kind\":" << json::escape(c.kind)
          << ",\"winnerUpdatedAt\":" << c.winnerUpdatedAt
          << ",\"winnerDeviceId\":" << json::escape(c.winnerDeviceId)
          << ",\"loserUpdatedAt\":" << c.loserUpdatedAt
          << ",\"loserDeviceId\":" << json::escape(c.loserDeviceId)
          << ",\"loserColor\":" << json::escape(noteColorSlug(c.loserColor))
          << ",\"loserText\":" << json::escape(clampUtf16Units(c.loserText, kMaxSyncNoteTextChars))
          << ",\"detectedAt\":" << c.detectedAt << '}';
    }
    out << ']';
  }
  out << '}';
  return out.str();
}

bool parseSyncSnapshot(const std::string &jsonText, SyncSnapshot &out, std::string &errorOut) {
  out = SyncSnapshot{};
  errorOut.clear();
  if (jsonText.empty() || jsonText.size() > kMaxSyncSnapshotBytes) {
    errorOut = "同步快照为空或超出安全大小上限（8 MiB）。";
    return false;
  }
  json::Value root;
  std::string jerr;
  if (!json::parse(jsonText, kMaxSyncSnapshotBytes, root, &jerr) ||
      root.type != json::Value::Type::Object) {
    errorOut = "同步快照 JSON 格式损坏：" + jerr;
    return false;
  }
  int schema = 0;
  const auto *sv = root.get("schema");
  if (!sv || !sv->toIntRange(static_cast<int>(kSyncSchemaVersion),
                             static_cast<int>(kSyncSchemaVersion), schema)) {
    errorOut = "不支持的同步快照版本。";
    return false;
  }
  out.schema = static_cast<unsigned>(schema);
  out.deviceId = root.get("deviceId") ? root.get("deviceId")->asString() : std::string{};
  if (!isValidDeviceId(out.deviceId)) {
    errorOut = "同步快照设备 ID 无效。";
    return false;
  }
  if (const auto *u = root.get("updatedAt")) u->toUInt64(out.updatedAt);
  if (const auto *q = root.get("seq")) q->toUInt64(out.seq);
  const auto *booksObj = root.get("books");
  if (!booksObj || booksObj->type != json::Value::Type::Object) {
    errorOut = "同步快照缺少有效的 books 对象。";
    return false;
  }
  if (booksObj->obj.size() > kMaxSyncBooks) {
    errorOut = "同步快照书籍数量超出安全上限。";
    return false;
  }
  constexpr uint64_t kMaxOff = 512ull * 1024u * 1024u;
  for (const auto &[bookId, bval] : booksObj->obj) {
    if (!isValidBookId(bookId) || bval.type != json::Value::Type::Object) {
      errorOut = "同步快照包含非法的书籍内容 ID。";
      return false;
    }
    SyncBookState bs;
    bs.bookId = bookId;
    if (const auto *rv = bval.get("reading"); rv && rv->type == json::Value::Type::Object) {
      SyncReading &r = bs.reading;
      r.valid = true;
      if (const auto *v = rv->get("isFlow")) r.isFlow = v->asBool(false);
      int tmp = 0;
      double d = 0.0;
      if (const auto *v = rv->get("page"); v && v->toIntRange(0, 500000, tmp)) r.page = tmp;
      if (const auto *v = rv->get("pages"); v && v->toIntRange(0, 500000, tmp)) r.pages = tmp;
      if (const auto *v = rv->get("rotation"); v && v->toIntRange(0, 3, tmp)) r.rotation = tmp;
      if (const auto *v = rv->get("fraction"); v && v->toFiniteDouble(d)) r.fraction = std::clamp(static_cast<float>(d), 0.0f, 1.0f);
      if (const auto *v = rv->get("ratio"); v && v->toFiniteDouble(d)) r.ratio = std::clamp(static_cast<float>(d), 0.1f, 8.0f);
      if (const auto *v = rv->get("pan"); v && v->toFiniteDouble(d)) r.pan = std::clamp(static_cast<float>(d), 0.0f, 1.0f);
      if (const auto *v = rv->get("zoom"); v && v->toIntRange(0, 2, tmp)) r.zoom = tmp;
      if (const auto *v = rv->get("flowPart"); v && v->toIntRange(-1, 100000, tmp)) r.flowPart = tmp;
      uint64_t off = 0;
      if (const auto *v = rv->get("flowOffset"); v && v->toUInt64(off)) r.flowOffset = static_cast<size_t>(std::min(off, kMaxOff));
      if (const auto *v = rv->get("updatedAt")) v->toUInt64(r.updatedAt);
      r.deviceId = rv->get("deviceId") ? rv->get("deviceId")->asString() : out.deviceId;
      if (!isValidDeviceId(r.deviceId)) r.deviceId = out.deviceId;
      if (const auto *fms = rv->get("fixedMarks"); fms && fms->type == json::Value::Type::Array) {
        if (fms->arr.size() > kMaxSyncMarksPerBook) {
          errorOut = "固定页书签数量超出安全上限。";
          return false;
        }
        for (const auto &fv : fms->arr) {
          if (fv.type != json::Value::Type::Object) continue;
          int pg = 0;
          const auto *pv = fv.get("page");
          if (!pv || !pv->toIntRange(0, 500000, pg)) continue;
          SyncFixedMark fm;
          fm.page = pg;
          if (const auto *del = fv.get("deleted")) fm.deleted = del->asBool(false);
          if (const auto *u = fv.get("updatedAt")) u->toUInt64(fm.updatedAt);
          fm.deviceId = fv.get("deviceId") ? fv.get("deviceId")->asString() : out.deviceId;
          if (!isValidDeviceId(fm.deviceId)) fm.deviceId = out.deviceId;
          auto it = r.fixedMarks.find(pg);
          if (it == r.fixedMarks.end() ||
              newerStamp(fm.updatedAt, fm.deviceId, it->second.updatedAt, it->second.deviceId)) {
            r.fixedMarks[pg] = std::move(fm);
          }
        }
      }
      if (const auto *flms = rv->get("flowMarks"); flms && flms->type == json::Value::Type::Array) {
        if (flms->arr.size() > kMaxSyncMarksPerBook) {
          errorOut = "流式书签数量超出安全上限。";
          return false;
        }
        for (const auto &fv : flms->arr) {
          if (fv.type != json::Value::Type::Object) continue;
          int part = -1;
          uint64_t foff = 0;
          const auto *pv = fv.get("part");
          const auto *ov = fv.get("offset");
          if (!pv || !pv->toIntRange(0, 100000, part) || !ov || !ov->toUInt64(foff)) continue;
          SyncFlowMark fm;
          fm.part = part;
          fm.offset = static_cast<size_t>(std::min(foff, kMaxOff));
          fm.label = clampUtf16Units(fv.get("label") ? fv.get("label")->asString() : std::string{},
                                     kMaxSyncLabelChars);
          if (const auto *del = fv.get("deleted")) fm.deleted = del->asBool(false);
          if (const auto *u = fv.get("updatedAt")) u->toUInt64(fm.updatedAt);
          fm.deviceId = fv.get("deviceId") ? fv.get("deviceId")->asString() : out.deviceId;
          if (!isValidDeviceId(fm.deviceId)) fm.deviceId = out.deviceId;
          std::string mk = std::to_string(fm.part) + ":" + std::to_string(fm.offset);
          auto it = r.flowMarks.find(mk);
          if (it == r.flowMarks.end() ||
              newerStamp(fm.updatedAt, fm.deviceId, it->second.updatedAt, it->second.deviceId)) {
            r.flowMarks[mk] = std::move(fm);
          }
        }
      }
    }
    if (const auto *mv = bval.get("meta"); mv && mv->type == json::Value::Type::Object) {
      SyncBookMeta &m = bs.meta;
      m.valid = true;
      m.title = clampUtf16Units(mv->get("title") ? mv->get("title")->asString() : std::string{}, kMaxSyncMetaChars);
      m.author = clampUtf16Units(mv->get("author") ? mv->get("author")->asString() : std::string{}, kMaxSyncMetaChars);
      m.series = clampUtf16Units(mv->get("series") ? mv->get("series")->asString() : std::string{}, kMaxSyncMetaChars);
      int idx = 0;
      if (const auto *iv = mv->get("seriesIndex"); iv && iv->toIntRange(0, 9999, idx)) m.seriesIndex = idx;
      if (const auto *fav = mv->get("favorite")) m.favorite = fav->asBool(false);
      if (const auto *ed = mv->get("metaEdited")) m.metaEdited = ed->asBool(false);
      if (const auto *u = mv->get("updatedAt")) u->toUInt64(m.updatedAt);
      m.deviceId = mv->get("deviceId") ? mv->get("deviceId")->asString() : out.deviceId;
      if (!isValidDeviceId(m.deviceId)) m.deviceId = out.deviceId;
      if (const auto *tv = mv->get("tags"); tv && tv->type == json::Value::Type::Array) {
        size_t lim = std::min(tv->arr.size(), kMaxSyncTagsPerItem);
        for (size_t i = 0; i < lim; ++i) {
          if (tv->arr[i].type != json::Value::Type::String) continue;
          std::string tag = clampUtf16Units(trimAscii(tv->arr[i].str), 64);
          if (!tag.empty()) m.tags.push_back(std::move(tag));
        }
      }
    }
    if (const auto *nv = bval.get("notes"); nv && nv->type == json::Value::Type::Array) {
      if (nv->arr.size() > kMaxSyncNotesPerBook) {
        errorOut = "同步批注数量超出安全上限。";
        return false;
      }
      for (const auto &item : nv->arr) {
        SyncNote n;
        if (!parseNoteJson(item, n, errorOut)) return false;
        if (n.deviceId.empty()) n.deviceId = out.deviceId;
        auto it = bs.notes.find(n.id);
        if (it == bs.notes.end()) {
          bs.notes[n.id] = std::move(n);
        } else {
          // Deduplicate duplicate note entries deterministically while keeping redaction sticky.
          bool redacted = it->second.quoteRedacted || n.quoteRedacted;
          if (newerNote(n, it->second)) it->second = std::move(n);
          if (redacted) {
            it->second.quoteRedacted = true;
            it->second.quote.clear();
            it->second.prefix.clear();
            it->second.suffix.clear();
          }
        }
      }
    }
    out.books[bookId] = std::move(bs);
  }
  if (const auto *cv = root.get("conflicts"); cv && cv->type == json::Value::Type::Array) {
    size_t lim = std::min(cv->arr.size(), kMaxSyncConflicts);
    for (size_t i = 0; i < lim; ++i) {
      const auto &item = cv->arr[i];
      if (item.type != json::Value::Type::Object) continue;
      SyncConflict c;
      c.bookId = item.get("bookId") ? item.get("bookId")->asString() : std::string{};
      c.itemId = item.get("itemId") ? item.get("itemId")->asString() : std::string{};
      if (!isValidBookId(c.bookId) || !isValidSyncNoteId(c.itemId)) continue;
      c.kind = item.get("kind") ? item.get("kind")->asString("note") : "note";
      if (const auto *u = item.get("winnerUpdatedAt")) u->toUInt64(c.winnerUpdatedAt);
      c.winnerDeviceId = item.get("winnerDeviceId") ? item.get("winnerDeviceId")->asString() : std::string{};
      if (const auto *u = item.get("loserUpdatedAt")) u->toUInt64(c.loserUpdatedAt);
      c.loserDeviceId = item.get("loserDeviceId") ? item.get("loserDeviceId")->asString() : std::string{};
      c.loserColor = noteColorFromSlug(item.get("loserColor") ? item.get("loserColor")->asString("yellow") : "yellow");
      c.loserText = clampUtf16Units(item.get("loserText") ? item.get("loserText")->asString() : std::string{},
                                    kMaxSyncNoteTextChars);
      if (const auto *u = item.get("detectedAt")) u->toUInt64(c.detectedAt);
      pushConflictUnique(out.conflicts, c);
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

// ---------- Merge engine ----------

MergeStats mergeSyncSnapshot(SyncSnapshot &target,
                             const SyncSnapshot &incoming,
                             const SyncSnapshot &baseline,
                             std::vector<SyncConflict> &conflicts,
                             bool includeHistory,
                             uint64_t nowMs) {
  MergeStats stats;
  for (const auto &[bookId, inBook] : incoming.books) {
    if (!isValidBookId(bookId)) continue;
    auto &dst = target.books[bookId];
    dst.bookId = bookId;
    const SyncBookState *baseBook = nullptr;
    if (auto bit = baseline.books.find(bookId); bit != baseline.books.end()) {
      baseBook = &bit->second;
    }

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

    if (inBook.meta.valid) {
      auto &dm = dst.meta;
      const auto &im = inBook.meta;
      if (!dm.valid || newerStamp(im.updatedAt, im.deviceId, dm.updatedAt, dm.deviceId)) {
        bool changed = !dm.valid || !sameMetaContent(dm, im);
        dm = im;
        if (changed) ++stats.metaUpdated;
      }
    }

    for (const auto &[nid, inNote] : inBook.notes) {
      if (!isValidSyncNoteId(nid)) continue;
      auto it = dst.notes.find(nid);
      if (it == dst.notes.end()) {
        SyncNote copy = inNote;
        if (copy.quoteRedacted || copy.deleted) {
          copy.quote.clear();
          copy.prefix.clear();
          copy.suffix.clear();
        }
        if (copy.deleted) copy.note.clear();
        dst.notes[nid] = std::move(copy);
        if (inNote.deleted) ++stats.tombstonesApplied;
        else ++stats.notesMerged;
        continue;
      }
      SyncNote &cur = it->second;
      bool eitherRedacted = cur.quoteRedacted || inNote.quoteRedacted;
      if (hasSameNoteContent(cur, inNote)) {
        if (newerNote(inNote, cur)) cur = inNote;
        if (eitherRedacted || cur.deleted) {
          cur.quoteRedacted = eitherRedacted;
          cur.quote.clear();
          cur.prefix.clear();
          cur.suffix.clear();
        }
        continue;
      }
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
        if (eitherRedacted || next.deleted) {
          if (eitherRedacted) next.quoteRedacted = true;
          next.quote.clear();
          next.prefix.clear();
          next.suffix.clear();
        }
        if (next.deleted) next.note.clear();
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
    if (isValidBookId(rc.bookId) && isValidSyncNoteId(rc.itemId)) {
      pushConflictUnique(conflicts, rc);
    }
  }
  return stats;
}

// ---------- Folder transport ----------

bool syncFolderTest(const fs::path &root, std::string &errorOut) {
  errorOut.clear();
  if (!isSafeFolderRoot(root, errorOut)) return false;
  fs::path nsDir, devDir;
  if (!ensureSubdir(root, kSyncRootDir, nsDir, errorOut)) return false;
  if (!ensureSubdir(nsDir, kSyncDevicesDir, devDir, errorOut)) return false;
  auto probe = nsDir / pathFromUtf8(".exr-probe-" + randomHexId(8) + ".tmp");
  if (!safeAtomicWrite(probe, "{\"probe\":true}", 1, &errorOut)) return false;
  std::error_code ec;
  fs::remove(probe, ec);
  return true;
}

bool syncFolderListDevices(const fs::path &root,
                           std::vector<std::string> &deviceIds,
                           int &skippedOut,
                           std::string &errorOut) {
  deviceIds.clear();
  skippedOut = 0;
  errorOut.clear();
  if (!isSafeFolderRoot(root, errorOut)) return false;
  fs::path devDir = root / kSyncRootDir / kSyncDevicesDir;
  bool exists = false, isDir = false;
  bool isLink = isSymlinkOrReparse(devDir, exists, isDir);
  if (!exists) return true;
  if (!isDir || isLink) {
    errorOut = "同步 devices 目录异常或为符号链接/重解析点。";
    return false;
  }
  std::error_code ec;
  fs::directory_iterator it(devDir, fs::directory_options::skip_permission_denied, ec), end;
  if (ec) {
    errorOut = "扫描同步目录失败。";
    return false;
  }
  while (it != end) {
    if (ec) {
      errorOut = "扫描同步目录失败。";
      return false;
    }
    bool ee = false, eDir = false;
    bool eLink = isSymlinkOrReparse(it->path(), ee, eDir);
    if (!ee || !eDir || eLink) {
      ++skippedOut;
      it.increment(ec);
      continue;
    }
    std::string name = utf8FromPath(it->path().filename());
    if (!isValidDeviceId(name)) {
      ++skippedOut;
      it.increment(ec);
      continue;
    }
    deviceIds.push_back(std::move(name));
    if (deviceIds.size() >= kMaxSyncDevices) break;
    it.increment(ec);
  }
  std::sort(deviceIds.begin(), deviceIds.end());
  return true;
}

bool syncFolderReadSnapshot(const fs::path &root,
                            const std::string &deviceId,
                            std::string &outJson,
                            std::string &errorOut) {
  outJson.clear();
  errorOut.clear();
  if (!isSafeFolderRoot(root, errorOut)) return false;
  if (!isValidDeviceId(deviceId)) {
    errorOut = "非法远端设备 ID。";
    return false;
  }
  fs::path snap = root / kSyncRootDir / kSyncDevicesDir / pathFromUtf8(deviceId) / kSyncSnapshotFile;
  return readBoundedFile(snap, kMaxSyncSnapshotBytes, outJson, &errorOut);
}

bool syncFolderWriteSnapshot(const fs::path &root,
                             const std::string &deviceId,
                             const std::string &jsonText,
                             std::string &errorOut) {
  errorOut.clear();
  if (!isSafeFolderRoot(root, errorOut)) return false;
  if (!isValidDeviceId(deviceId)) {
    errorOut = "非法本机设备 ID。";
    return false;
  }
  if (jsonText.size() > kMaxSyncSnapshotBytes) {
    errorOut = "本机同步快照超出安全大小上限。";
    return false;
  }
  fs::path nsDir, devDir, myDir;
  if (!ensureSubdir(root, kSyncRootDir, nsDir, errorOut)) return false;
  if (!ensureSubdir(nsDir, kSyncDevicesDir, devDir, errorOut)) return false;
  if (!ensureSubdir(devDir, deviceId, myDir, errorOut)) return false;
  static std::atomic<uint64_t> writeSeq{1};
  return safeAtomicWrite(myDir / kSyncSnapshotFile, jsonText, writeSeq.fetch_add(1), &errorOut);
}

// ---------- PortableSyncStore ----------

PortableSyncStore::PortableSyncStore(fs::path folder) : base_(std::move(folder)) {}

void PortableSyncStore::ensureIdentity() {
  if (!isValidDeviceId(config.deviceId)) config.deviceId = randomHexId(16);
  if (!isValidUuidLower(config.accountId)) config.accountId = randomUuidLower();
}

bool PortableSyncStore::load() {
  config = SyncConfig{};
  baseline = SyncSnapshot{};
  conflicts.clear();
  seq = 0;
  lastSyncAt = 0;
  lastSummary.clear();
  lastError.clear();

  std::string cfgRaw;
  if (readBoundedFile(configPath(), kMaxSyncConfigBytes, cfgRaw, nullptr)) {
    json::Value root;
    if (json::parse(cfgRaw, kMaxSyncConfigBytes, root) &&
        root.type == json::Value::Type::Object) {
      if (const auto *v = root.get("enabled")) config.enabled = v->asBool(false);
      std::string bk = root.get("backend") ? root.get("backend")->asString("none") : "none";
      if (bk == "folder") config.backend = SyncBackend::Folder;
      else if (bk == "webdav") config.backend = SyncBackend::WebDAV;
      else config.backend = SyncBackend::None;
      config.folderPath = root.get("folderPath") ? root.get("folderPath")->asString() : std::string{};
      config.webdavUrl = root.get("webdavUrl") ? root.get("webdavUrl")->asString() : std::string{};
      config.username = root.get("username") ? root.get("username")->asString() : std::string{};
      config.accountId = root.get("accountId") ? root.get("accountId")->asString() : std::string{};
      config.deviceId = root.get("deviceId") ? root.get("deviceId")->asString() : std::string{};
      if (const auto *v = root.get("hasStoredCredential")) config.hasStoredCredential = v->asBool(false);
      if (const auto *v = root.get("seq")) v->toUInt64(seq);
      if (const auto *v = root.get("lastSyncAt")) v->toUInt64(lastSyncAt);
      lastSummary = root.get("lastSummary") ? root.get("lastSummary")->asString() : std::string{};
    }
  }
  ensureIdentity();

  std::string stRaw;
  if (readBoundedFile(statePath(), kMaxSyncSnapshotBytes, stRaw, nullptr)) {
    json::Value root;
    if (json::parse(stRaw, kMaxSyncSnapshotBytes, root) &&
        root.type == json::Value::Type::Object) {
      if (const auto *cv = root.get("conflicts"); cv && cv->type == json::Value::Type::Array) {
        size_t lim = std::min(cv->arr.size(), kMaxSyncConflicts);
        for (size_t i = 0; i < lim; ++i) {
          const auto &item = cv->arr[i];
          if (item.type != json::Value::Type::Object) continue;
          SyncConflict c;
          c.bookId = item.get("bookId") ? item.get("bookId")->asString() : std::string{};
          c.itemId = item.get("itemId") ? item.get("itemId")->asString() : std::string{};
          c.kind = item.get("kind") ? item.get("kind")->asString("note") : "note";
          if (const auto *u = item.get("winnerUpdatedAt")) u->toUInt64(c.winnerUpdatedAt);
          c.winnerDeviceId = item.get("winnerDeviceId") ? item.get("winnerDeviceId")->asString() : std::string{};
          if (const auto *u = item.get("loserUpdatedAt")) u->toUInt64(c.loserUpdatedAt);
          c.loserDeviceId = item.get("loserDeviceId") ? item.get("loserDeviceId")->asString() : std::string{};
          c.loserColor = noteColorFromSlug(item.get("loserColor") ? item.get("loserColor")->asString("yellow") : "yellow");
          c.loserText = item.get("loserText") ? item.get("loserText")->asString() : std::string{};
          if (const auto *u = item.get("detectedAt")) u->toUInt64(c.detectedAt);
          if (isValidBookId(c.bookId) && isValidSyncNoteId(c.itemId)) {
            pushConflictUnique(conflicts, c);
          }
        }
      }
    }
  }

  std::string snapRaw;
  if (readBoundedFile(snapshotPath(), kMaxSyncSnapshotBytes, snapRaw, nullptr)) {
    SyncSnapshot parsed;
    std::string ignore;
    if (parseSyncSnapshot(snapRaw, parsed, ignore)) {
      baseline = std::move(parsed);
    }
  }
  return true;
}

bool PortableSyncStore::saveConfig() const {
  const char *bk = config.backend == SyncBackend::Folder ? "folder" :
                   config.backend == SyncBackend::WebDAV ? "webdav" : "none";
  std::ostringstream out;
  out.imbue(std::locale::classic());
  out << "{\"enabled\":" << (config.enabled ? "true" : "false")
      << ",\"backend\":" << json::escape(bk)
      << ",\"folderPath\":" << json::escape(config.folderPath)
      << ",\"webdavUrl\":" << json::escape(config.webdavUrl)
      << ",\"username\":" << json::escape(config.username)
      << ",\"accountId\":" << json::escape(config.accountId)
      << ",\"deviceId\":" << json::escape(config.deviceId)
      << ",\"hasStoredCredential\":" << (config.hasStoredCredential ? "true" : "false")
      << ",\"seq\":" << seq
      << ",\"lastSyncAt\":" << lastSyncAt
      << ",\"lastSummary\":" << json::escape(lastSummary)
      << '}';
  return safeAtomicWrite(configPath(), out.str(), tempSeq_.fetch_add(1), nullptr);
}

bool PortableSyncStore::saveState() const {
  std::ostringstream cout;
  cout.imbue(std::locale::classic());
  cout << "{\"conflicts\":[";
  size_t lim = std::min(conflicts.size(), kMaxSyncConflicts);
  for (size_t i = 0; i < lim; ++i) {
    const auto &c = conflicts[i];
    if (i) cout << ',';
    cout << "{\"bookId\":" << json::escape(c.bookId)
         << ",\"itemId\":" << json::escape(c.itemId)
         << ",\"kind\":" << json::escape(c.kind)
         << ",\"winnerUpdatedAt\":" << c.winnerUpdatedAt
         << ",\"winnerDeviceId\":" << json::escape(c.winnerDeviceId)
         << ",\"loserUpdatedAt\":" << c.loserUpdatedAt
         << ",\"loserDeviceId\":" << json::escape(c.loserDeviceId)
         << ",\"loserColor\":" << json::escape(noteColorSlug(c.loserColor))
         << ",\"loserText\":" << json::escape(c.loserText)
         << ",\"detectedAt\":" << c.detectedAt << '}';
  }
  cout << "]}";
  bool ok1 = safeAtomicWrite(statePath(), cout.str(), tempSeq_.fetch_add(1), nullptr);
  std::string snapJson = serializeSyncSnapshot(baseline, true);
  bool ok2 = safeAtomicWrite(snapshotPath(), snapJson, tempSeq_.fetch_add(1), nullptr);
  return ok1 && ok2;
}

void PortableSyncStore::disconnectAndForget() {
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
  lastSummary = "已断开同步并清除同步状态（本机书籍、批注与记录均已保留）。";
  lastError.clear();
  saveConfig();
  std::error_code ec;
  fs::remove(statePath(), ec);
  fs::remove(snapshotPath(), ec);
}

SyncResult PortableSyncStore::runWithCallbacks(
    const SyncConfig &cfg,
    const SyncSnapshot &local,
    bool includeHistory,
    uint64_t nowMs,
    const std::function<bool(std::vector<std::string> &, int &, std::string &)> &listFn,
    const std::function<bool(const std::string &, std::string &, std::string &)> &readFn,
    const std::function<bool(const std::string &, const std::string &, std::string &)> &writeFn,
    const std::atomic<bool> *cancel,
    const std::function<void(const std::string &)> &onProgress) {
  SyncResult out;
  out.nextSeq = seq;
  auto emit = [&](const std::string &msg) {
    if (onProgress) onProgress(msg);
  };
  auto cancelled = [&]() -> bool {
    if (cancel && cancel->load()) {
      out.report.cancelled = true;
      out.report.error = "同步已取消，本机数据保持不变。";
      return true;
    }
    return false;
  };
  if (!cfg.enabled) {
    out.report.error = "同步尚未启用。";
    return out;
  }
  if (!isValidDeviceId(cfg.deviceId)) {
    out.report.error = "本机同步设备 ID 无效。";
    return out;
  }
  if (cancelled()) return out;

  std::vector<std::string> deviceIds;
  int skipped = 0;
  emit("正在检查远端设备列表…");
  if (!listFn(deviceIds, skipped, out.report.error)) return out;
  if (cancelled()) return out;

  out.merged = baseline;
  out.merged.schema = kSyncSchemaVersion;
  out.merged.deviceId = cfg.deviceId;
  out.merged.updatedAt = nowMs;
  out.merged.seq = seq + 1;
  std::vector<SyncConflict> workingConflicts = conflicts;

  mergeSyncSnapshot(out.merged, local, baseline, workingConflicts, includeHistory, nowMs);
  out.report.booksPushed = static_cast<int>(out.merged.books.size());

  int remoteCount = 0;
  MergeStats totalStats;
  for (const auto &dev : deviceIds) {
    if (dev == cfg.deviceId) continue;
    if (!isValidDeviceId(dev)) { ++skipped; continue; }
    if (cancelled()) return out;
    emit("正在读取远端设备 " + dev.substr(0, 8) + "…");
    std::string raw;
    std::string err;
    if (!readFn(dev, raw, err)) { ++skipped; continue; }
    SyncSnapshot remoteSnap;
    if (!parseSyncSnapshot(raw, remoteSnap, err)) { ++skipped; continue; }
    if (remoteSnap.deviceId != dev) {
      // Reject spoofed/mismatched deviceId inside snapshot directory.
      ++skipped;
      continue;
    }
    ++remoteCount;
    out.report.booksPulled += static_cast<int>(remoteSnap.books.size());
    auto ms = mergeSyncSnapshot(out.merged, remoteSnap, baseline, workingConflicts, includeHistory, nowMs);
    totalStats.readingUpdated += ms.readingUpdated;
    totalStats.metaUpdated += ms.metaUpdated;
    totalStats.notesMerged += ms.notesMerged;
    totalStats.tombstonesApplied += ms.tombstonesApplied;
    totalStats.conflictsKept += ms.conflictsKept;
  }
  if (cancelled()) return out;

  out.merged.conflicts = workingConflicts;
  emit("正在上传本机快照…");
  std::string payload = serializeSyncSnapshot(out.merged, includeHistory);
  if (payload.size() > kMaxSyncSnapshotBytes) {
    out.report.error = "本机同步快照超过 8 MiB 上限，未上传，本机数据已保留。";
    return out;
  }
  if (!writeFn(cfg.deviceId, payload, out.report.error)) return out;

  out.report.ok = true;
  out.report.uploadedBytes = payload.size();
  out.report.remoteDevices = remoteCount;
  out.report.remoteSkipped = skipped;
  out.report.notesMerged = totalStats.notesMerged;
  out.report.tombstonesApplied = totalStats.tombstonesApplied;
  out.report.conflictsKept = totalStats.conflictsKept;
  out.report.readingUpdated = totalStats.readingUpdated;
  out.report.metaUpdated = totalStats.metaUpdated;
  out.report.completedAt = nowMs;
  out.nextSeq = seq + 1;
  out.newConflicts = std::move(workingConflicts);

  std::string sum = "同步完成：远端设备 " + std::to_string(remoteCount) +
                    " 台，书籍 " + std::to_string(out.merged.books.size()) + " 本";
  if (totalStats.readingUpdated > 0) sum += "，更新进度/书签 " + std::to_string(totalStats.readingUpdated);
  if (totalStats.notesMerged > 0) sum += "，合并批注 " + std::to_string(totalStats.notesMerged);
  if (totalStats.metaUpdated > 0) sum += "，更新元数据 " + std::to_string(totalStats.metaUpdated);
  if (totalStats.tombstonesApplied > 0) sum += "，应用删除 " + std::to_string(totalStats.tombstonesApplied);
  if (totalStats.conflictsKept > 0) sum += "，保留冲突 " + std::to_string(totalStats.conflictsKept);
  if (skipped > 0) sum += "（跳过异常远端 " + std::to_string(skipped) + "）";
  out.report.summary = std::move(sum);
  return out;
}

SyncResult PortableSyncStore::runFolderSync(
    const SyncConfig &cfg,
    const SyncSnapshot &local,
    bool includeHistory,
    uint64_t nowMs,
    const std::atomic<bool> *cancel,
    const std::function<void(const std::string &)> &onProgress) {
  if (cfg.backend != SyncBackend::Folder) {
    SyncResult r;
    r.report.error = "同步配置不是文件夹模式。";
    return r;
  }
  fs::path root = pathFromUtf8(cfg.folderPath);
  std::string testErr;
  if (!syncFolderTest(root, testErr)) {
    SyncResult r;
    r.report.error = std::move(testErr);
    return r;
  }
  return runWithCallbacks(
      cfg, local, includeHistory, nowMs,
      [&](std::vector<std::string> &ids, int &skip, std::string &err) {
        return syncFolderListDevices(root, ids, skip, err);
      },
      [&](const std::string &dev, std::string &jsonOut, std::string &err) {
        return syncFolderReadSnapshot(root, dev, jsonOut, err);
      },
      [&](const std::string &dev, const std::string &jsonIn, std::string &err) {
        return syncFolderWriteSnapshot(root, dev, jsonIn, err);
      },
      cancel, onProgress);
}

SyncResult PortableSyncStore::runDavSync(
    const SyncConfig &cfg,
    DavTransport &dav,
    const SyncSnapshot &local,
    bool includeHistory,
    uint64_t nowMs,
    bool allowLoopbackHttp,
    const std::atomic<bool> *cancel,
    const std::function<void(const std::string &)> &onProgress) {
  if (cfg.backend != SyncBackend::WebDAV) {
    SyncResult r;
    r.report.error = "同步配置不是 WebDAV 模式。";
    return r;
  }
  std::string normalized;
  std::string urlErr;
  if (!validateWebDavUrl(cfg.webdavUrl, allowLoopbackHttp, normalized, urlErr)) {
    SyncResult r;
    r.report.error = std::move(urlErr);
    return r;
  }
  return runWithCallbacks(
      cfg, local, includeHistory, nowMs,
      [&](std::vector<std::string> &ids, int &skip, std::string &err) {
        return dav.listDevices(ids, skip, err);
      },
      [&](const std::string &dev, std::string &jsonOut, std::string &err) {
        return dav.readSnapshot(dev, jsonOut, err);
      },
      [&](const std::string &dev, const std::string &jsonIn, std::string &err) {
        return dav.writeSnapshot(dev, jsonIn, err);
      },
      cancel, onProgress);
}

} // namespace exreader2::sync
