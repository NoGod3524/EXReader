// SPDX-License-Identifier: MIT
// Objective-C++ adapter over the shared C++20 EXReader 2.0 product core and
// portable-sync2 cross-device reading-state sync engine.
// Rendering, document parsing, search, navigation and durable product records
// stay in the existing EXReader SDK modules; this file only translates values
// and contains no second implementation of reading or library policy.
#import "EXReader2Bridge.h"
#include <exreader2/client_core.h>
#include <exreader2/clients2_sync_adapter.h>
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <exception>
#include <filesystem>
#include <fstream>
#include <memory>
#include <mutex>
#include <set>
#include <stdexcept>
#include <string>
#include <vector>

NSErrorDomain const EXR2BridgeErrorDomain = @"org.exreader.reader2.core";
NSInteger const EXR2DavErrorNotFound = 404;

namespace {
namespace psync = exreader2::sync;

NSString *nsString(const std::string &value) {
  if (value.empty()) return @"";
  NSString *text = [[NSString alloc] initWithBytes:value.data()
                                            length:value.size()
                                          encoding:NSUTF8StringEncoding];
  return text ?: @"";
}

std::string stdString(NSString *value) {
  if (!value) throw std::invalid_argument("缺少字符串参数");
  NSData *data = [value dataUsingEncoding:NSUTF8StringEncoding];
  if (!data) throw std::invalid_argument("文本参数不是有效的 UTF-8");
  if (data.length == 0) return {};
  return std::string(static_cast<const char *>(data.bytes), data.length);
}

std::string optionalStdString(NSString *value, size_t maxBytes) {
  if (!value) return {};
  std::string out = stdString(value);
  if (out.size() > maxBytes) throw std::invalid_argument("文本参数过长");
  if (out.find('\0') != std::string::npos) throw std::invalid_argument("文本包含空字符");
  return out;
}

void setError(NSError *__autoreleasing *error, const std::string &message) {
  if (!error) return;
  *error = [NSError errorWithDomain:EXR2BridgeErrorDomain
                               code:1
                           userInfo:@{NSLocalizedDescriptionKey: nsString(message)}];
}

void appendJsonString(std::string &out, const std::string &value) {
  static constexpr char kHex[] = "0123456789abcdef";
  out.push_back('"');
  for (unsigned char c : value) {
    switch (c) {
      case '"': out += "\\\""; break;
      case '\\': out += "\\\\"; break;
      case '\b': out += "\\b"; break;
      case '\f': out += "\\f"; break;
      case '\n': out += "\\n"; break;
      case '\r': out += "\\r"; break;
      case '\t': out += "\\t"; break;
      default:
        if (c < 0x20u) {
          out += "\\u00";
          out.push_back(kHex[(c >> 4) & 0x0fu]);
          out.push_back(kHex[c & 0x0fu]);
        } else {
          out.push_back(static_cast<char>(c));
        }
        break;
    }
  }
  out.push_back('"');
}

uint64_t currentEpochMs() {
  using namespace std::chrono;
  const auto now = system_clock::now().time_since_epoch();
  const auto ms = duration_cast<milliseconds>(now).count();
  return ms > 0 ? static_cast<uint64_t>(ms) : 0;
}

std::string syncReportJson(const psync::SyncReport &r,
                           const psync::DataStoreApplyReport &a) {
  std::string out;
  out.reserve(384);
  out += "{\"ok\":";
  out += r.ok ? "true" : "false";
  out += ",\"cancelled\":";
  out += r.cancelled ? "true" : "false";
  out += ",\"uploadedBytes\":" + std::to_string(r.uploadedBytes);
  out += ",\"remoteDevices\":" + std::to_string(r.remoteDevices);
  out += ",\"remoteSkipped\":" + std::to_string(r.remoteSkipped);
  out += ",\"booksPushed\":" + std::to_string(r.booksPushed);
  out += ",\"booksPulled\":" + std::to_string(r.booksPulled);
  out += ",\"notesMerged\":" + std::to_string(r.notesMerged);
  out += ",\"tombstonesApplied\":" + std::to_string(r.tombstonesApplied);
  out += ",\"conflictsKept\":" + std::to_string(r.conflictsKept);
  out += ",\"readingUpdated\":" + std::to_string(r.readingUpdated);
  out += ",\"metaUpdated\":" + std::to_string(r.metaUpdated);
  out += ",\"completedAt\":" + std::to_string(r.completedAt);
  out += ",\"summary\":";
  appendJsonString(out, r.summary);
  out += ",\"error\":";
  appendJsonString(out, r.error);
  out += ",\"apply\":{\"booksUpdated\":" + std::to_string(a.booksUpdated);
  out += ",\"annotationsAdded\":" + std::to_string(a.annotationsAdded);
  out += ",\"annotationsUpdated\":" + std::to_string(a.annotationsUpdated);
  out += ",\"annotationsRemoved\":" + std::to_string(a.annotationsRemoved);
  out += ",\"bookmarksAdded\":" + std::to_string(a.bookmarksAdded);
  out += ",\"bookmarksRemoved\":" + std::to_string(a.bookmarksRemoved);
  out += ",\"keptConcurrent\":" + std::to_string(a.keptConcurrent);
  out += "}}";
  return out;
}

struct BridgeImpl {
  mutable std::mutex mutex;
  std::mutex syncMutex;
  std::atomic<uint64_t> syncEpoch{1};
  std::atomic<bool> syncCancel{false};
  std::string directory;
  exreader2::DataStore store;
  exreader2::StatsStore stats;
  psync::PortableSyncStore syncStore;
  std::set<std::string> redactedAnnotationIds;
  std::set<std::string> editedMetaBookKeys;

  explicit BridgeImpl(const std::string &path)
      : directory(path), store(path), stats(path), syncStore(path) {
    std::error_code ec;
    std::filesystem::create_directories(path, ec);
    if (ec) throw std::runtime_error("无法创建客户端数据目录");
    std::string notice;
    store.load(&notice);
    stats.load(&notice);
    stats.setGoal(store.settings().dailyGoalMinutes);
    syncStore.load();
    syncStore.ensureIdentity();
    loadLocalSyncMeta();
    reconcileLocalSyncMeta();
  }

  std::filesystem::path localSyncMetaPath() const {
    return std::filesystem::path(directory) / "sync-local-meta.txt";
  }

  void loadLocalSyncMeta() {
    redactedAnnotationIds.clear();
    editedMetaBookKeys.clear();
    std::ifstream in(localSyncMetaPath(), std::ios::binary);
    if (!in.is_open()) return;
    std::string line;
    size_t count = 0;
    while (std::getline(in, line) && count < 20000) {
      if (!line.empty() && line.back() == '\r') line.pop_back();
      if (line.size() <= 2 || line[1] != ':') continue;
      std::string val = line.substr(2);
      if (val.size() > 256 || val.find('\0') != std::string::npos) continue;
      if (line[0] == 'R' && psync::isValidSyncNoteId(val)) {
        redactedAnnotationIds.insert(std::move(val));
        ++count;
      } else if (line[0] == 'M' && exreader2::DataStore::validBookKey(val)) {
        editedMetaBookKeys.insert(std::move(val));
        ++count;
      }
    }
  }

  bool saveLocalSyncMeta() const {
    namespace fs = std::filesystem;
    std::error_code ec;
    fs::path target = localSyncMetaPath();
    fs::create_directories(target.parent_path(), ec);
    fs::path temp = target;
    temp += ".tmp";
    {
      std::ofstream out(temp, std::ios::binary | std::ios::trunc);
      if (!out.is_open()) return false;
      for (const auto &id : redactedAnnotationIds) {
        if (id.find_first_of("\r\n\0", 0, 3) != std::string::npos) continue;
        out << "R:" << id << "\n";
      }
      for (const auto &key : editedMetaBookKeys) {
        if (key.find_first_of("\r\n\0", 0, 3) != std::string::npos) continue;
        out << "M:" << key << "\n";
      }
      out.flush();
      if (!out.good()) {
        fs::remove(temp, ec);
        return false;
      }
    }
    fs::rename(temp, target, ec);
    if (ec) {
      fs::remove(temp, ec);
      return false;
    }
    return true;
  }

  void reconcileLocalSyncMeta() {
    bool storeDirty = false;
    for (const auto &ann : store.annotations()) {
      if (ann.quoteRedacted) {
        redactedAnnotationIds.insert(ann.id);
      } else if (redactedAnnotationIds.contains(ann.id)) {
        if (store.setAnnotationRedacted(ann.id, 0)) storeDirty = true;
      }
    }
    for (const auto &book : store.books()) {
      if (book.metaEdited) {
        editedMetaBookKeys.insert(book.key);
      }
    }
    if (storeDirty) store.save();
  }

  std::string snapshotLocked() const { return exreader2::storeSnapshotJson(store); }

  std::string syncStatusLocked() const {
    const auto &cfg = syncStore.config;
    std::string out;
    out.reserve(512);
    out += "{\"enabled\":";
    out += cfg.enabled ? "true" : "false";
    out += ",\"backend\":" + std::to_string(static_cast<int>(cfg.backend));
    out += ",\"folderPath\":";
    appendJsonString(out, cfg.folderPath);
    out += ",\"webdavUrl\":";
    appendJsonString(out, psync::redactUrlForDisplay(cfg.webdavUrl));
    out += ",\"username\":";
    appendJsonString(out, cfg.username);
    out += ",\"accountId\":";
    appendJsonString(out, cfg.accountId);
    out += ",\"deviceId\":";
    appendJsonString(out, cfg.deviceId);
    out += ",\"hasStoredCredential\":";
    out += cfg.hasStoredCredential ? "true" : "false";
    out += ",\"seq\":" + std::to_string(syncStore.seq);
    out += ",\"lastSyncAt\":" + std::to_string(syncStore.lastSyncAt);
    out += ",\"lastSummary\":";
    appendJsonString(out, syncStore.lastSummary);
    out += ",\"lastError\":";
    appendJsonString(out, syncStore.lastError);
    out += ",\"baselineBookCount\":" + std::to_string(syncStore.baseline.books.size());
    out += ",\"redactedCount\":" + std::to_string(redactedAnnotationIds.size());
    out += ",\"editedMetaCount\":" + std::to_string(editedMetaBookKeys.size());
    out += ",\"conflicts\":[";
    for (size_t i = 0; i < syncStore.conflicts.size(); ++i) {
      if (i > 0) out.push_back(',');
      const auto &c = syncStore.conflicts[i];
      out += "{\"bookId\":";
      appendJsonString(out, c.bookId);
      out += ",\"itemId\":";
      appendJsonString(out, c.itemId);
      out += ",\"kind\":";
      appendJsonString(out, c.kind);
      out += ",\"winnerUpdatedAt\":" + std::to_string(c.winnerUpdatedAt);
      out += ",\"winnerDeviceId\":";
      appendJsonString(out, c.winnerDeviceId);
      out += ",\"loserUpdatedAt\":" + std::to_string(c.loserUpdatedAt);
      out += ",\"loserDeviceId\":";
      appendJsonString(out, c.loserDeviceId);
      out += ",\"loserColor\":";
      appendJsonString(out, psync::noteColorSlug(c.loserColor));
      out += ",\"loserText\":";
      appendJsonString(out, c.loserText);
      out += ",\"detectedAt\":" + std::to_string(c.detectedAt);
      out.push_back('}');
    }
    out += "]}";
    return out;
  }
};

std::vector<int> intList(NSArray<NSNumber *> *values, const char *label) {
  if (!values) throw std::invalid_argument(label);
  if (values.count > 100000) throw std::invalid_argument("列表超过上限");
  std::vector<int> result;
  result.reserve(values.count);
  for (NSNumber *value in values) result.push_back(value.intValue);
  return result;
}

class ObjCDavTransport final : public psync::DavTransport {
 public:
  ObjCDavTransport(id<EXR2DavTransport> transport, std::string rootUrl)
      : transport_(transport), rootUrl_(std::move(rootUrl)) {}

  bool listDevices(std::vector<std::string> &deviceIds, int &skippedOut,
                   std::string &errorOut) override {
    deviceIds.clear();
    skippedOut = 0;
    if (!transport_) {
      errorOut = "WebDAV 传输回调不可用。";
      return false;
    }
    NSError *err = nil;
    NSString *xmlNs = nil;
    @autoreleasepool {
      xmlNs = [transport_ propfindRootURL:nsString(rootUrl_) error:&err];
    }
    if (!xmlNs) {
      errorOut = err && err.localizedDescription.length > 0
                     ? stdString(err.localizedDescription)
                     : "读取远端设备列表失败。";
      return false;
    }
    std::string xml = stdString(xmlNs);
    if (xml.size() > psync::kMaxDavXmlBytes) {
      errorOut = "远端设备列表响应过大。";
      return false;
    }
    if (xml.empty()) return true;
    // Production Apple builds always require HTTPS (allowLoopbackHttp = false).
    return psync::parseDavMultiStatusDeviceIds(
        xml, rootUrl_, false, deviceIds, skippedOut, errorOut);
  }

  bool readSnapshot(const std::string &deviceId, std::string &jsonOut,
                    std::string &errorOut) override {
    jsonOut.clear();
    if (!transport_) {
      errorOut = "WebDAV 传输回调不可用。";
      return false;
    }
    if (!psync::isValidDeviceId(deviceId)) {
      errorOut = "远端设备 ID 无效。";
      return false;
    }
    NSError *err = nil;
    NSString *jsonNs = nil;
    @autoreleasepool {
      jsonNs = [transport_ getSnapshotRootURL:nsString(rootUrl_)
                                     deviceID:nsString(deviceId)
                                        error:&err];
    }
    if (!jsonNs) {
      if (err && [err.domain isEqualToString:EXR2BridgeErrorDomain] &&
          err.code == EXR2DavErrorNotFound) {
        errorOut = "远端快照不存在。";
        return false;
      }
      errorOut = err && err.localizedDescription.length > 0
                     ? stdString(err.localizedDescription)
                     : "下载远端快照失败。";
      return false;
    }
    jsonOut = stdString(jsonNs);
    if (jsonOut.size() > psync::kMaxSyncSnapshotBytes) {
      jsonOut.clear();
      errorOut = "远端快照超过 8 MiB 上限。";
      return false;
    }
    return true;
  }

  bool writeSnapshot(const std::string &deviceId, const std::string &json,
                     std::string &errorOut) override {
    if (!transport_) {
      errorOut = "WebDAV 传输回调不可用。";
      return false;
    }
    if (!psync::isValidDeviceId(deviceId)) {
      errorOut = "本机设备 ID 无效。";
      return false;
    }
    if (json.size() > psync::kMaxSyncSnapshotBytes) {
      errorOut = "本机同步快照超过 8 MiB 上限。";
      return false;
    }
    NSError *err = nil;
    BOOL ok = NO;
    @autoreleasepool {
      ok = [transport_ putSnapshotRootURL:nsString(rootUrl_)
                                 deviceID:nsString(deviceId)
                                     json:nsString(json)
                                    error:&err];
    }
    if (!ok) {
      errorOut = err && err.localizedDescription.length > 0
                     ? stdString(err.localizedDescription)
                     : "上传本机快照失败。";
      return false;
    }
    return true;
  }

 private:
  id<EXR2DavTransport> transport_;
  std::string rootUrl_;
};
} // namespace

@interface EXR2SyncDraftHandle () {
 @public
  psync::DataStoreDraft draft;
  psync::SyncConfig config;
  psync::SyncSnapshot baseline;
  std::vector<psync::SyncConflict> conflicts;
  uint64_t seq;
  uint64_t epoch;
  std::string directory;
}
@end

@implementation EXR2SyncDraftHandle
@end

@interface EXR2SyncRunResult () {
 @public
  psync::DataStoreDraft draft;
  psync::SyncConfig config;
  psync::SyncResult result;
  uint64_t epoch;
  BOOL updateConfig;
  BOOL isOfflineImport;
}
@end

@implementation EXR2SyncRunResult
- (BOOL)ok {
  return result.report.ok ? YES : NO;
}
- (BOOL)cancelled {
  return result.report.cancelled ? YES : NO;
}
- (NSString *)reportJson {
  return nsString(syncReportJson(result.report, {}));
}
@end

@implementation EXR2Settings
- (instancetype)init {
  self = [super init];
  if (self) {
    const exreader2::ReaderSettings defaults = exreader2::defaultSettings();
    _fontPoint = defaults.fontPoint;
    _linePercent = defaults.linePercent;
    _paragraphPoint = defaults.paragraphPoint;
    _marginPoint = defaults.marginPoint;
    _theme = static_cast<NSInteger>(defaults.theme);
    _originalColors = defaults.originalColors;
    _direction = static_cast<NSInteger>(defaults.direction);
    _fixedZoomPercent = defaults.fixedZoomPercent;
    _comicLayout = static_cast<NSInteger>(defaults.comicLayout);
    _comicRtl = defaults.comicRtl;
    _comicCoverAlone = defaults.comicCoverAlone;
    _comicAutoCrop = defaults.comicAutoCrop;
    _comicShowOriginal = defaults.comicShowOriginal;
    _comicSafetyPermille = defaults.comicSafetyPermille;
    _dailyGoalMinutes = defaults.dailyGoalMinutes;
    _saveHistory = defaults.saveHistory;
  }
  return self;
}
@end

@interface EXR2CoreBridge () {
  std::unique_ptr<BridgeImpl> _impl;
}
@end

@implementation EXR2CoreBridge

+ (NSString *)clientVersion {
  return nsString(exreader2::kClientVersion);
}

+ (NSString *)sdkFormatsJson {
  try {
    return nsString(exreader2::supportedFormatsJson());
  } catch (const std::exception &) {
    return @"[]";
  } catch (...) {
    return @"[]";
  }
}

+ (NSString *)detectFormatForFileName:(NSString *)fileName
                                 mime:(NSString *)mime
                                 head:(nullable NSData *)head {
  try {
    const std::string name = stdString(fileName);
    const std::string mimeText = stdString(mime ?: @"");
    std::vector<uint8_t> bytes;
    if (head) {
      if (head.length > 4096) throw std::invalid_argument("格式嗅探数据过长");
      bytes.resize(head.length);
      if (head.length) std::memcpy(bytes.data(), head.bytes, head.length);
    }
    const exreader2::Format format = exreader2::detectFormat(
        name, mimeText, bytes.empty() ? nullptr : bytes.data(), bytes.size());
    if (format == exreader2::Format::Unknown) return @"unknown";
    return nsString(exreader2::formatId(format));
  } catch (const std::exception &) {
    return @"unknown";
  } catch (...) {
    return @"unknown";
  }
}

+ (NSArray<NSNumber *> *)themeColorsForPreset:(NSInteger)preset
                                   systemDark:(BOOL)systemDark {
  if (preset < 0 || preset > 4) return @[@0, @0, @0, @0];
  const exreader2::ThemeColors colors =
      exreader2::themeColors(static_cast<exreader2::ThemePreset>(preset), systemDark);
  return @[@(exreader2::argb(colors.foreground)), @(exreader2::argb(colors.background)),
           @(colors.resolvedDark ? 1 : 0), @(colors.nativeTheme)];
}

+ (BOOL)comicWideWidth:(double)width height:(double)height {
  return exreader2::isWideComicPage(static_cast<int>(std::floor(width)),
                                    static_cast<int>(std::floor(height)))
             ? YES
             : NO;
}

+ (nullable NSString *)syncValidateUrl:(NSString *)rawUrl
                                 error:(NSError *__autoreleasing *)error {
  try {
    const std::string raw = stdString(rawUrl);
    std::string normalized, err;
    // Production Apple builds always enforce HTTPS (allowLoopbackHttp = false).
    if (!psync::validateWebDavUrl(raw, false, normalized, err)) {
      setError(error, err.empty() ? "WebDAV 地址无效" : err);
      return nil;
    }
    return nsString(normalized);
  } catch (const std::exception &failure) {
    setError(error, failure.what());
    return nil;
  } catch (...) {
    setError(error, "地址校验发生未知错误");
    return nil;
  }
}

+ (NSString *)syncRedactUrl:(NSString *)rawUrl {
  try {
    return nsString(psync::redactUrlForDisplay(optionalStdString(rawUrl, 4096)));
  } catch (...) {
    return @"";
  }
}

- (nullable instancetype)initWithDirectory:(NSString *)directory
                                     error:(NSError *__autoreleasing *)error {
  self = [super init];
  if (!self) return nil;
  try {
    const std::string path = stdString(directory);
    if (path.empty()) throw std::invalid_argument("数据目录不能为空");
    _impl = std::make_unique<BridgeImpl>(path);
  } catch (const std::exception &failure) {
    setError(error, failure.what());
    return nil;
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
    return nil;
  }
  return self;
}

- (NSString *)directory {
  if (!_impl) return @"";
  return nsString(_impl->store.directory().string());
}

- (BOOL)saveWithError:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    std::lock_guard<std::mutex> lock(_impl->mutex);
    std::string message;
    if (!_impl->store.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存书库状态" : message);
    if (!_impl->stats.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存阅读统计" : message);
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (NSString *)snapshotJson {
  if (!_impl) return @"{}";
  try {
    std::lock_guard<std::mutex> lock(_impl->mutex);
    return nsString(_impl->snapshotLocked());
  } catch (const std::exception &) {
    return @"{}";
  } catch (...) {
    return @"{}";
  }
}

- (nullable NSString *)setSettings:(EXR2Settings *)settings
                             error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return nil;
  }
  if (!settings) {
    setError(error, "缺少设置参数");
    return nil;
  }
  try {
    exreader2::ReaderSettings value;
    value.fontPoint = static_cast<int>(settings.fontPoint);
    value.linePercent = static_cast<int>(settings.linePercent);
    value.paragraphPoint = static_cast<int>(settings.paragraphPoint);
    value.marginPoint = static_cast<int>(settings.marginPoint);
    value.theme = static_cast<exreader2::ThemePreset>(settings.theme);
    value.originalColors = settings.originalColors;
    value.direction = static_cast<exreader2::PageDirection>(settings.direction);
    value.fixedZoomPercent = static_cast<int>(settings.fixedZoomPercent);
    value.comicLayout = static_cast<exreader2::ComicLayout>(settings.comicLayout);
    value.comicRtl = settings.comicRtl;
    value.comicCoverAlone = settings.comicCoverAlone;
    value.comicAutoCrop = settings.comicAutoCrop;
    value.comicShowOriginal = settings.comicShowOriginal;
    value.comicSafetyPermille = static_cast<int>(settings.comicSafetyPermille);
    value.dailyGoalMinutes = static_cast<int>(settings.dailyGoalMinutes);
    value.saveHistory = settings.saveHistory;
    exreader2::normalizeSettings(value);
    std::lock_guard<std::mutex> lock(_impl->mutex);
    std::string message;
    _impl->stats.setGoal(value.dailyGoalMinutes);
    if (!_impl->store.setSettings(value, &message))
      throw std::runtime_error(message.empty() ? "无法保存客户端设置" : message);
    if (!_impl->stats.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存阅读统计设置" : message);
    return nsString(_impl->snapshotLocked());
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return nil;
}

- (NSString *)shelfJsonFilter:(NSInteger)filter
                         sort:(NSInteger)sort
                    ascending:(BOOL)ascending
                        query:(NSString *)query {
  if (!_impl) return @"[]";
  try {
    const std::string search = stdString(query ?: @"");
    std::lock_guard<std::mutex> lock(_impl->mutex);
    return nsString(exreader2::shelfQueryJson(
        _impl->store, static_cast<int>(filter), static_cast<int>(sort),
        ascending ? true : false, search));
  } catch (const std::exception &) {
    return @"[]";
  } catch (...) {
    return @"[]";
  }
}

- (BOOL)upsertBookSha256:(NSString *)sha256
                   title:(NSString *)title
                  author:(NSString *)author
                  format:(NSString *)format
                   bytes:(long long)bytes
                   sdkId:(long long)sdkId
                   nowMs:(long long)nowMs
                   error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    const std::string sha = stdString(sha256);
    const std::string titleText = stdString(title ?: @"");
    const std::string authorText = stdString(author ?: @"");
    const std::string formatText = stdString(format);
    if (bytes <= 0 || sdkId <= 0 || nowMs < 0)
      throw std::invalid_argument("书籍数值参数无效");
    std::lock_guard<std::mutex> lock(_impl->mutex);
    _impl->store.upsertBook(sha, titleText, authorText, formatText,
                            static_cast<uint64_t>(bytes), static_cast<int64_t>(sdkId),
                            static_cast<uint64_t>(nowMs));
    std::string message;
    if (!_impl->store.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存书籍记录" : message);
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (BOOL)removeBookKey:(NSString *)key error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    const std::string bookKey = stdString(key);
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (!_impl->store.removeBook(bookKey)) {
      setError(error, "书籍不存在或已移除");
      return NO;
    }
    _impl->editedMetaBookKeys.erase(bookKey);
    _impl->saveLocalSyncMeta();
    std::string message;
    if (!_impl->store.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存书籍移除" : message);
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (BOOL)setFavorite:(BOOL)favorite
         forBookKey:(NSString *)key
              error:(NSError *__autoreleasing *)error {
  return [self setFavorite:favorite forBookKey:key nowMs:static_cast<long long>(currentEpochMs()) error:error];
}

- (BOOL)setFavorite:(BOOL)favorite
         forBookKey:(NSString *)key
              nowMs:(long long)nowMs
              error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    if (nowMs < 0) throw std::invalid_argument("时间参数无效");
    const std::string bookKey = stdString(key);
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (!_impl->store.setFavorite(bookKey, favorite ? true : false, static_cast<uint64_t>(nowMs))) {
      setError(error, "书籍不存在");
      return NO;
    }
    std::string message;
    if (!_impl->store.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存收藏状态" : message);
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (BOOL)updateBookMetaKey:(NSString *)key
                    title:(NSString *)title
                   author:(NSString *)author
                    error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    const std::string bookKey = stdString(key);
    const std::string titleText = stdString(title);
    const std::string authorText = stdString(author ?: @"");
    const uint64_t ts = currentEpochMs();
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (!_impl->store.updateBookMeta(bookKey, titleText, authorText, ts)) {
      setError(error, "书籍不存在");
      return NO;
    }
    _impl->editedMetaBookKeys.insert(bookKey);
    _impl->saveLocalSyncMeta();
    std::string message;
    if (!_impl->store.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存书籍信息" : message);
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (BOOL)updateBookDetailsKey:(NSString *)key
                       title:(NSString *)title
                      author:(NSString *)author
                      series:(NSString *)series
                 seriesIndex:(NSInteger)seriesIndex
                        tags:(NSArray<NSString *> *)tags
                  metaEdited:(BOOL)metaEdited
                       nowMs:(long long)nowMs
                       error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    if (nowMs < 0) throw std::invalid_argument("时间参数无效");
    const std::string bookKey = stdString(key);
    const std::string titleText = stdString(title);
    const std::string authorText = optionalStdString(author ?: @"", 1024);
    const std::string seriesText = optionalStdString(series ?: @"", 1024);
    std::vector<std::string> tagList;
    if (tags) {
      if (tags.count > exreader2::kMaxBookTags) throw std::invalid_argument("标签数量超过上限");
      tagList.reserve(tags.count);
      for (NSString *tag in tags) {
        tagList.push_back(optionalStdString(tag, exreader2::kMaxBookTagBytes));
      }
    }
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (!_impl->store.updateBookDetails(bookKey, titleText, authorText, seriesText,
                                        static_cast<int>(seriesIndex), tagList,
                                        metaEdited ? true : false,
                                        static_cast<uint64_t>(nowMs))) {
      setError(error, "书籍不存在");
      return NO;
    }
    if (metaEdited) {
      _impl->editedMetaBookKeys.insert(bookKey);
      _impl->saveLocalSyncMeta();
    }
    std::string message;
    if (!_impl->store.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存书籍详情" : message);
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (BOOL)updateProgressForBookKey:(NSString *)key
                            page:(NSInteger)page
                      totalPages:(NSInteger)totalPages
                progressPermille:(NSInteger)progressPermille
                        finished:(BOOL)finished
                           nowMs:(long long)nowMs
                           error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    const std::string bookKey = stdString(key);
    if (page < 0 || totalPages < 0 || progressPermille < 0 || progressPermille > 1000 ||
        nowMs < 0)
      throw std::invalid_argument("阅读进度参数无效");
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (!_impl->store.updateProgress(bookKey, static_cast<int>(page),
                                     static_cast<int>(totalPages),
                                     static_cast<int>(progressPermille),
                                     finished ? true : false, static_cast<uint64_t>(nowMs))) {
      setError(error, "书籍不存在");
      return NO;
    }
    std::string message;
    if (!_impl->store.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存阅读进度" : message);
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (BOOL)updateFlowProgressForBookKey:(NSString *)key
                                part:(NSInteger)part
                              offset:(long long)offset
                         displayPage:(NSInteger)displayPage
                    progressPermille:(NSInteger)progressPermille
                            finished:(BOOL)finished
                               nowMs:(long long)nowMs
                               error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    const std::string bookKey = stdString(key);
    if (part < 0 || offset < 0 || displayPage < 0 || progressPermille < 0 ||
        progressPermille > 1000 || nowMs < 0)
      throw std::invalid_argument("流式阅读进度参数无效");
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (!_impl->store.updateFlowProgress(bookKey, static_cast<int>(part),
                                         static_cast<uint64_t>(offset),
                                         static_cast<int>(displayPage),
                                         static_cast<int>(progressPermille),
                                         finished ? true : false,
                                         static_cast<uint64_t>(nowMs))) {
      setError(error, "书籍不存在");
      return NO;
    }
    std::string message;
    if (!_impl->store.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存流式阅读进度" : message);
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (BOOL)updateFixedViewStateForBookKey:(NSString *)key
                              rotation:(NSInteger)rotation
                              fraction:(float)fraction
                                 ratio:(float)ratio
                                   pan:(float)pan
                              zoomMode:(NSInteger)zoomMode
                                 nowMs:(long long)nowMs
                                 error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    const std::string bookKey = stdString(key);
    if (nowMs < 0) throw std::invalid_argument("时间参数无效");
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (!_impl->store.updateFixedViewState(bookKey, static_cast<int>(rotation),
                                           fraction, ratio, pan,
                                           static_cast<int>(zoomMode),
                                           static_cast<uint64_t>(nowMs))) {
      setError(error, "书籍不存在");
      return NO;
    }
    std::string message;
    if (!_impl->store.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存视图状态" : message);
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (nullable NSString *)addAnnotationForBookKey:(NSString *)bookKey
                                          kind:(NSInteger)kind
                                         color:(NSInteger)color
                                          page:(NSInteger)page
                                         start:(long long)start
                                           end:(long long)end
                                         quote:(NSString *)quote
                                          note:(NSString *)note
                                     sdkNoteId:(long long)sdkNoteId
                                         nowMs:(long long)nowMs
                                         error:(NSError *__autoreleasing *)error {
  return [self addAnnotationExtendedForBookKey:bookKey
                                          kind:kind
                                         color:color
                                          page:page
                                       endPage:page
                                         start:start
                                           end:end
                                        isFlow:NO
                                          part:-1
                                     byteStart:0
                                       byteEnd:0
                                     charStart:0
                                       charEnd:0
                                     pageLabel:@""
                                       chapter:@""
                                        prefix:@""
                                        suffix:@""
                                 quoteRedacted:NO
                                         quote:quote
                                          note:note
                                     sdkNoteId:sdkNoteId
                                         nowMs:nowMs
                                         error:error];
}

- (nullable NSString *)addAnnotationExtendedForBookKey:(NSString *)bookKey
                                                  kind:(NSInteger)kind
                                                 color:(NSInteger)color
                                                  page:(NSInteger)page
                                               endPage:(NSInteger)endPage
                                                 start:(long long)start
                                                   end:(long long)end
                                                isFlow:(BOOL)isFlow
                                                  part:(NSInteger)part
                                             byteStart:(long long)byteStart
                                               byteEnd:(long long)byteEnd
                                             charStart:(long long)charStart
                                               charEnd:(long long)charEnd
                                             pageLabel:(NSString *)pageLabel
                                               chapter:(NSString *)chapter
                                                prefix:(NSString *)prefix
                                                suffix:(NSString *)suffix
                                         quoteRedacted:(BOOL)quoteRedacted
                                                 quote:(NSString *)quote
                                                  note:(NSString *)note
                                             sdkNoteId:(long long)sdkNoteId
                                                 nowMs:(long long)nowMs
                                                 error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return nil;
  }
  try {
    if (kind < 0 || kind > 3 || color < 0 || color > 4 || page < 0 || start < 0 ||
        end < start || byteStart < 0 || byteEnd < byteStart ||
        charStart < 0 || charEnd < charStart || nowMs < 0)
      throw std::invalid_argument("标注参数无效");
    exreader2::Annotation value;
    value.bookKey = stdString(bookKey);
    value.kind = static_cast<exreader2::AnnotationKind>(kind);
    value.color = static_cast<int>(color);
    value.page = static_cast<int>(page);
    value.endPage = static_cast<int>(std::max<NSInteger>(page, endPage));
    value.start = static_cast<int64_t>(start);
    value.end = static_cast<int64_t>(end);
    value.isFlow = isFlow ? true : false;
    value.part = static_cast<int>(part);
    value.byteStart = static_cast<uint64_t>(byteStart);
    value.byteEnd = static_cast<uint64_t>(byteEnd);
    value.charStart = static_cast<uint64_t>(charStart);
    value.charEnd = static_cast<uint64_t>(charEnd);
    value.pageLabel = optionalStdString(pageLabel ?: @"", exreader2::kMaxPageLabelBytes);
    value.chapter = optionalStdString(chapter ?: @"", exreader2::kMaxChapterBytes);
    value.quoteRedacted = quoteRedacted ? true : false;
    if (!value.quoteRedacted) {
      value.quote = stdString(quote ?: @"");
      value.prefix = optionalStdString(prefix ?: @"", exreader2::kMaxContextBytes);
      value.suffix = optionalStdString(suffix ?: @"", exreader2::kMaxContextBytes);
    }
    value.note = stdString(note ?: @"");
    value.sdkNoteId = static_cast<int64_t>(sdkNoteId);
    value.createdAt = static_cast<uint64_t>(nowMs);
    value.updatedAt = static_cast<uint64_t>(nowMs);
    std::lock_guard<std::mutex> lock(_impl->mutex);
    const std::string identifier =
        _impl->store.addAnnotation(value, static_cast<uint64_t>(nowMs));
    if (value.quoteRedacted) {
      _impl->redactedAnnotationIds.insert(identifier);
      _impl->saveLocalSyncMeta();
    }
    std::string message;
    if (!_impl->store.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存标注" : message);
    return nsString(identifier);
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return nil;
}

- (BOOL)updateAnnotationId:(NSString *)annotationId
                     color:(NSInteger)color
                      note:(NSString *)note
                     nowMs:(long long)nowMs
                     error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    if (color < 0 || color > 4 || nowMs < 0)
      throw std::invalid_argument("标注更新参数无效");
    const std::string identifier = stdString(annotationId);
    const std::string noteText = stdString(note ?: @"");
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (!_impl->store.updateAnnotation(identifier, static_cast<int>(color), noteText,
                                       static_cast<uint64_t>(nowMs), true)) {
      setError(error, "标注不存在");
      return NO;
    }
    std::string message;
    if (!_impl->store.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存标注更新" : message);
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (BOOL)removeAnnotationId:(NSString *)annotationId
                     error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    const std::string identifier = stdString(annotationId);
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (!_impl->store.removeAnnotation(identifier)) {
      setError(error, "标注不存在");
      return NO;
    }
    std::string message;
    if (!_impl->store.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存标注删除" : message);
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (BOOL)setAnnotationRedactedId:(NSString *)annotationId
                       redacted:(BOOL)redacted
                          nowMs:(long long)nowMs
                          error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    if (nowMs < 0) throw std::invalid_argument("时间参数无效");
    const std::string identifier = stdString(annotationId);
    if (!psync::isValidSyncNoteId(identifier)) throw std::invalid_argument("批注 ID 无效");
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (!redacted) {
      // Sticky one-way redaction for copy-restricted privacy: never un-redact.
      return _impl->redactedAnnotationIds.contains(identifier) ? NO : YES;
    }
    _impl->redactedAnnotationIds.insert(identifier);
    if (_impl->store.setAnnotationRedacted(identifier, static_cast<uint64_t>(nowMs))) {
      std::string message;
      if (!_impl->store.save(&message))
        throw std::runtime_error(message.empty() ? "无法保存脱敏状态" : message);
    }
    if (!_impl->saveLocalSyncMeta())
      throw std::runtime_error("无法持久化脱敏记录");
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (BOOL)isAnnotationRedactedId:(NSString *)annotationId {
  if (!_impl || !annotationId) return NO;
  try {
    const std::string identifier = stdString(annotationId);
    std::lock_guard<std::mutex> lock(_impl->mutex);
    const auto *ann = _impl->store.findAnnotation(identifier);
    return (_impl->redactedAnnotationIds.contains(identifier) || (ann && ann->quoteRedacted))
               ? YES
               : NO;
  } catch (...) {
    return NO;
  }
}

- (NSString *)annotationsJsonForBookKey:(NSString *)bookKey {
  if (!_impl) return @"[]";
  try {
    const std::string key = stdString(bookKey);
    std::lock_guard<std::mutex> lock(_impl->mutex);
    return nsString(exreader2::annotationsJson(_impl->store, key));
  } catch (const std::exception &) {
    return @"[]";
  } catch (...) {
    return @"[]";
  }
}

- (nullable NSString *)exportAnnotationsForBookKey:(NSString *)bookKey
                                             title:(NSString *)title
                                            format:(NSString *)format
                                             error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return nil;
  }
  try {
    const std::string key = stdString(bookKey);
    const std::string titleText = stdString(title ?: @"");
    const std::string formatName = stdString(format);
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (formatName == "md" || formatName == "markdown")
      return nsString(_impl->store.exportAnnotationsMarkdown(key, titleText));
    if (formatName == "json")
      return nsString(_impl->store.exportAnnotationsJson(key, titleText));
    throw std::invalid_argument("不支持的导出格式");
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return nil;
}

// MARK: - Portable Cross-Device Sync v2

- (NSString *)syncStatusJson {
  if (!_impl) return @"{}";
  try {
    std::lock_guard<std::mutex> lock(_impl->mutex);
    return nsString(_impl->syncStatusLocked());
  } catch (...) {
    return @"{}";
  }
}

- (nullable NSString *)syncConfigureEnabled:(BOOL)enabled
                                    backend:(NSInteger)backend
                                 folderPath:(NSString *)folderPath
                                  webdavUrl:(NSString *)webdavUrl
                                   username:(NSString *)username
                        hasStoredCredential:(BOOL)hasStoredCredential
                                      error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return nil;
  }
  try {
    if (backend < 0 || backend > 2) throw std::invalid_argument("不支持的同步模式");
    const std::string folder = optionalStdString(folderPath ?: @"", 4096);
    const std::string url = optionalStdString(webdavUrl ?: @"", 4096);
    const std::string user = optionalStdString(username ?: @"", 512);
    if (user.find_first_of("\r\n\0:", 0, 4) != std::string::npos)
      throw std::invalid_argument("用户名包含不支持的字符");
    std::string normalizedUrl;
    if (static_cast<psync::SyncBackend>(backend) == psync::SyncBackend::WebDAV && !url.empty()) {
      std::string urlErr;
      if (!psync::validateWebDavUrl(url, false, normalizedUrl, urlErr))
        throw std::invalid_argument(urlErr.empty() ? "WebDAV 地址无效" : urlErr);
    }
    std::lock_guard<std::mutex> lock(_impl->mutex);
    auto &cfg = _impl->syncStore.config;
    const bool endpointChanged = (cfg.backend != static_cast<psync::SyncBackend>(backend)) ||
                                 (cfg.webdavUrl != normalizedUrl) ||
                                 (cfg.username != user);
    cfg.enabled = enabled ? true : false;
    cfg.backend = static_cast<psync::SyncBackend>(backend);
    cfg.folderPath = folder;
    cfg.webdavUrl = normalizedUrl;
    cfg.username = user;
    if (endpointChanged) {
      cfg.accountId = psync::randomUuidLower();
    }
    cfg.hasStoredCredential = hasStoredCredential ? true : false;
    _impl->syncStore.ensureIdentity();
    if (!_impl->syncStore.saveConfig())
      throw std::runtime_error("无法保存同步配置");
    return nsString(_impl->syncStatusLocked());
  } catch (const std::exception &failure) {
    setError(error, failure.what());
    return nil;
  } catch (...) {
    setError(error, "同步配置发生未知错误");
    return nil;
  }
}

- (void)syncCancel {
  if (!_impl) return;
  _impl->syncCancel.store(true);
}

- (nullable NSString *)syncDisconnectWithError:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return nil;
  }
  try {
    _impl->syncCancel.store(true);
    _impl->syncEpoch.fetch_add(1);
    std::lock_guard<std::mutex> lock(_impl->mutex);
    _impl->syncStore.disconnectAndForget();
    return nsString(_impl->syncStatusLocked());
  } catch (const std::exception &failure) {
    setError(error, failure.what());
    return nil;
  } catch (...) {
    setError(error, "断开同步失败");
    return nil;
  }
}

- (nullable EXR2SyncDraftHandle *)beginSyncDraftAtMs:(long long)nowMs
                                               error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return nil;
  }
  try {
    if (nowMs < 0) throw std::invalid_argument("同步时间参数无效");
    EXR2SyncDraftHandle *handle = [[EXR2SyncDraftHandle alloc] init];
    std::lock_guard<std::mutex> lock(_impl->mutex);
    _impl->syncStore.ensureIdentity();
    handle->draft = psync::captureDataStoreDraft(
        _impl->store, static_cast<uint64_t>(nowMs),
        _impl->redactedAnnotationIds, _impl->editedMetaBookKeys);
    handle->config = _impl->syncStore.config;
    handle->baseline = _impl->syncStore.baseline;
    handle->conflicts = _impl->syncStore.conflicts;
    handle->seq = _impl->syncStore.seq;
    handle->epoch = _impl->syncEpoch.load();
    handle->directory = _impl->directory;
    return handle;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
    return nil;
  } catch (...) {
    setError(error, "捕获同步状态失败");
    return nil;
  }
}

- (EXR2SyncRunResult *)runFolderSyncWithDraft:(EXR2SyncDraftHandle *)draftHandle
                                   folderPath:(NSString *)folderPath
                                        nowMs:(long long)nowMs {
  EXR2SyncRunResult *out = [[EXR2SyncRunResult alloc] init];
  out->updateConfig = YES;
  out->isOfflineImport = NO;
  if (!_impl || !draftHandle) {
    out->result.report.error = "同步参数不可用。";
    return out;
  }
  try {
    const std::string folder = optionalStdString(folderPath ?: @"", 4096);
    if (folder.empty()) {
      out->result.report.error = "请选择有效的同步文件夹。";
      return out;
    }
    if (nowMs < 0) {
      out->result.report.error = "同步时间参数无效。";
      return out;
    }
    std::lock_guard<std::mutex> syncLock(_impl->syncMutex);
    _impl->syncCancel.store(false);
    out->draft = draftHandle->draft;
    out->epoch = draftHandle->epoch;
    psync::SyncConfig cfg = draftHandle->config;
    cfg.backend = psync::SyncBackend::Folder;
    cfg.folderPath = folder;
    out->config = cfg;

    psync::SyncSnapshot local = psync::buildSnapshotFromDataStoreDraft(
        draftHandle->draft, draftHandle->baseline, cfg.deviceId);
    psync::PortableSyncStore runner(draftHandle->directory);
    runner.config = cfg;
    runner.baseline = draftHandle->baseline;
    runner.conflicts = draftHandle->conflicts;
    runner.seq = draftHandle->seq;
    out->result = runner.runFolderSync(
        cfg, local, draftHandle->draft.includeHistory,
        static_cast<uint64_t>(nowMs), &_impl->syncCancel);
  } catch (const std::exception &failure) {
    out->result.report.error = failure.what();
  } catch (...) {
    out->result.report.error = "文件夹同步发生未知错误。";
  }
  return out;
}

- (EXR2SyncRunResult *)runDavSyncWithDraft:(EXR2SyncDraftHandle *)draftHandle
                                 webdavUrl:(NSString *)webdavUrl
                                  username:(NSString *)username
                                 transport:(id<EXR2DavTransport>)transport
                                     nowMs:(long long)nowMs {
  EXR2SyncRunResult *out = [[EXR2SyncRunResult alloc] init];
  out->updateConfig = YES;
  out->isOfflineImport = NO;
  if (!_impl || !draftHandle || !transport) {
    out->result.report.error = "WebDAV 同步参数不可用。";
    return out;
  }
  try {
    const std::string rawUrl = optionalStdString(webdavUrl ?: @"", 4096);
    const std::string user = optionalStdString(username ?: @"", 512);
    if (nowMs < 0) {
      out->result.report.error = "同步时间参数无效。";
      return out;
    }
    std::string normalizedUrl, urlErr;
    // Production Apple builds always enforce HTTPS (allowLoopbackHttp = false).
    if (!psync::validateWebDavUrl(rawUrl, false, normalizedUrl, urlErr)) {
      out->result.report.error = urlErr.empty() ? "仅允许有效的 HTTPS WebDAV 地址。" : urlErr;
      return out;
    }
    std::lock_guard<std::mutex> syncLock(_impl->syncMutex);
    _impl->syncCancel.store(false);
    out->draft = draftHandle->draft;
    out->epoch = draftHandle->epoch;
    psync::SyncConfig cfg = draftHandle->config;
    cfg.backend = psync::SyncBackend::WebDAV;
    cfg.webdavUrl = normalizedUrl;
    cfg.username = user;
    out->config = cfg;

    psync::SyncSnapshot local = psync::buildSnapshotFromDataStoreDraft(
        draftHandle->draft, draftHandle->baseline, cfg.deviceId);
    psync::PortableSyncStore runner(draftHandle->directory);
    runner.config = cfg;
    runner.baseline = draftHandle->baseline;
    runner.conflicts = draftHandle->conflicts;
    runner.seq = draftHandle->seq;
    ObjCDavTransport dav(transport, normalizedUrl);
    out->result = runner.runDavSync(
        cfg, dav, local, draftHandle->draft.includeHistory,
        static_cast<uint64_t>(nowMs), false, &_impl->syncCancel);
  } catch (const std::exception &failure) {
    out->result.report.error = failure.what();
  } catch (...) {
    out->result.report.error = "WebDAV 同步发生未知错误。";
  }
  return out;
}

- (nullable NSString *)exportSyncSnapshotAtMs:(long long)nowMs
                                        error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return nil;
  }
  try {
    if (nowMs < 0) throw std::invalid_argument("导出时间参数无效");
    std::string payload;
    {
      std::lock_guard<std::mutex> lock(_impl->mutex);
      _impl->syncStore.ensureIdentity();
      psync::DataStoreDraft draft = psync::captureDataStoreDraft(
          _impl->store, static_cast<uint64_t>(nowMs),
          _impl->redactedAnnotationIds, _impl->editedMetaBookKeys);
      psync::SyncSnapshot snap = psync::buildSnapshotFromDataStoreDraft(
          draft, _impl->syncStore.baseline, _impl->syncStore.config.deviceId);
      snap.seq = _impl->syncStore.seq;
      payload = psync::serializeSyncSnapshot(snap, draft.includeHistory);
    }
    if (payload.size() > psync::kMaxSyncSnapshotBytes)
      throw std::runtime_error("导出的同步快照超过 8 MiB 上限");
    return nsString(payload);
  } catch (const std::exception &failure) {
    setError(error, failure.what());
    return nil;
  } catch (...) {
    setError(error, "导出同步快照失败");
    return nil;
  }
}

- (EXR2SyncRunResult *)prepareOfflineImportWithDraft:(EXR2SyncDraftHandle *)draftHandle
                                        snapshotJson:(NSString *)snapshotJson
                                               nowMs:(long long)nowMs {
  EXR2SyncRunResult *out = [[EXR2SyncRunResult alloc] init];
  out->updateConfig = NO;
  out->isOfflineImport = YES;
  if (!_impl || !draftHandle || !snapshotJson) {
    out->result.report.error = "离线导入参数不可用。";
    return out;
  }
  try {
    if (nowMs < 0) {
      out->result.report.error = "导入时间参数无效。";
      return out;
    }
    const std::string raw = stdString(snapshotJson);
    if (raw.size() > psync::kMaxSyncSnapshotBytes) {
      out->result.report.error = "同步快照超过 8 MiB 上限。";
      return out;
    }
    // Always parse Windows-v2 snapshots with portable-sync2's parser, never clients2::json::parse.
    psync::SyncSnapshot incoming;
    std::string parseErr;
    if (!psync::parseSyncSnapshot(raw, incoming, parseErr)) {
      out->result.report.error = parseErr.empty() ? "同步快照格式无效或不受支持。" : parseErr;
      return out;
    }
    std::lock_guard<std::mutex> syncLock(_impl->syncMutex);
    out->draft = draftHandle->draft;
    out->config = draftHandle->config;
    out->epoch = draftHandle->epoch;

    psync::SyncSnapshot local = psync::buildSnapshotFromDataStoreDraft(
        draftHandle->draft, draftHandle->baseline, draftHandle->config.deviceId);
    psync::SyncSnapshot merged = draftHandle->baseline;
    merged.schema = psync::kSyncSchemaVersion;
    merged.deviceId = draftHandle->config.deviceId;
    merged.updatedAt = static_cast<uint64_t>(nowMs);
    merged.seq = draftHandle->seq + 1;
    std::vector<psync::SyncConflict> workingConflicts = draftHandle->conflicts;

    psync::mergeSyncSnapshot(merged, local, draftHandle->baseline,
                             workingConflicts, draftHandle->draft.includeHistory,
                             static_cast<uint64_t>(nowMs));
    const auto ms = psync::mergeSyncSnapshot(
        merged, incoming, draftHandle->baseline, workingConflicts,
        draftHandle->draft.includeHistory, static_cast<uint64_t>(nowMs));
    merged.conflicts = workingConflicts;

    out->result.merged = std::move(merged);
    out->result.newConflicts = std::move(workingConflicts);
    out->result.nextSeq = draftHandle->seq + 1;

    auto &report = out->result.report;
    report.ok = true;
    report.remoteDevices = 1;
    report.booksPushed = static_cast<int>(local.books.size());
    report.booksPulled = static_cast<int>(incoming.books.size());
    report.readingUpdated = ms.readingUpdated;
    report.metaUpdated = ms.metaUpdated;
    report.notesMerged = ms.notesMerged;
    report.tombstonesApplied = ms.tombstonesApplied;
    report.conflictsKept = ms.conflictsKept;
    report.completedAt = static_cast<uint64_t>(nowMs);
    report.summary = "已导入离线快照：书籍 " + std::to_string(incoming.books.size()) +
                     " 本，合并批注 " + std::to_string(ms.notesMerged) +
                     "，应用删除 " + std::to_string(ms.tombstonesApplied) +
                     "，保留冲突 " + std::to_string(ms.conflictsKept);
  } catch (const std::exception &failure) {
    out->result.report.error = failure.what();
  } catch (...) {
    out->result.report.error = "离线导入发生未知错误。";
  }
  return out;
}

- (nullable NSString *)applySyncResult:(EXR2SyncRunResult *)runResult
                                 nowMs:(long long)nowMs
                                 error:(NSError *__autoreleasing *)error {
  if (!_impl || !runResult) {
    setError(error, "同步结果不可用");
    return nil;
  }
  try {
    if (nowMs < 0) throw std::invalid_argument("时间参数无效");
    psync::DataStoreApplyReport applyReport;
    psync::SyncReport report = runResult->result.report;
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (_impl->syncEpoch.load() != runResult->epoch) {
      report.ok = false;
      report.cancelled = true;
      report.error = "同步已断开，已丢弃过期同步结果。";
      return nsString(syncReportJson(report, applyReport));
    }
    if (report.ok) {
      applyReport = psync::applySnapshotToDataStore(
          _impl->store, runResult->result.merged, runResult->draft,
          runResult->draft.includeHistory, static_cast<uint64_t>(nowMs));
      _impl->reconcileLocalSyncMeta();
      _impl->saveLocalSyncMeta();
      std::string storeErr;
      if (!_impl->store.save(&storeErr))
        throw std::runtime_error(storeErr.empty() ? "无法保存合并后的书库状态" : storeErr);
      if (runResult->updateConfig) {
        _impl->syncStore.config = runResult->config;
      }
      _impl->syncStore.baseline = std::move(runResult->result.merged);
      _impl->syncStore.conflicts = std::move(runResult->result.newConflicts);
      _impl->syncStore.seq = runResult->result.nextSeq;
      _impl->syncStore.lastSyncAt = report.completedAt;
      _impl->syncStore.lastSummary = report.summary;
      _impl->syncStore.lastError.clear();
      _impl->syncStore.saveConfig();
      _impl->syncStore.saveState();
    } else {
      _impl->syncStore.lastError = report.error;
      _impl->syncStore.saveState();
    }
    return nsString(syncReportJson(report, applyReport));
  } catch (const std::exception &failure) {
    setError(error, failure.what());
    return nil;
  } catch (...) {
    setError(error, "应用同步结果失败");
    return nil;
  }
}

// MARK: - Reading stats

- (BOOL)addStatsReadingForBookKey:(NSString *)bookKey
                            title:(NSString *)title
                           format:(NSString *)format
                       totalPages:(NSInteger)totalPages
                             page:(NSInteger)page
                          seconds:(long long)seconds
                        pageTurns:(NSInteger)pageTurns
                            nowMs:(long long)nowMs
                  tzOffsetMinutes:(NSInteger)tzOffsetMinutes
                            error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    if (totalPages < 0 || page < 0 || seconds < 0 || pageTurns < 0 || nowMs < 0 ||
        tzOffsetMinutes < -840 || tzOffsetMinutes > 840)
      throw std::invalid_argument("阅读统计参数无效");
    const std::string key = stdString(bookKey);
    const std::string titleText = stdString(title ?: @"");
    const std::string formatText = stdString(format ?: @"");
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (!_impl->stats.addReading(
            key, titleText, formatText, static_cast<int>(totalPages),
            static_cast<int>(page), static_cast<uint64_t>(seconds),
            static_cast<int>(pageTurns), static_cast<uint64_t>(nowMs),
            static_cast<int>(tzOffsetMinutes))) {
      setError(error, "阅读统计记录无效");
      return NO;
    }
    std::string message;
    if (!_impl->stats.save(&message))
      throw std::runtime_error(message.empty() ? "无法保存阅读统计" : message);
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (NSString *)statsReportJsonAtMs:(long long)nowMs
                  tzOffsetMinutes:(NSInteger)tzOffsetMinutes {
  if (!_impl) return @"{}";
  try {
    if (nowMs < 0 || tzOffsetMinutes < -840 || tzOffsetMinutes > 840)
      throw std::invalid_argument("统计时间参数无效");
    std::lock_guard<std::mutex> lock(_impl->mutex);
    return nsString(_impl->stats.reportJson(static_cast<int64_t>(nowMs),
                                            static_cast<int>(tzOffsetMinutes)));
  } catch (const std::exception &) {
    return @"{}";
  } catch (...) {
    return @"{}";
  }
}

- (nullable NSString *)statsExportFormat:(NSString *)format
                                   nowMs:(long long)nowMs
                         tzOffsetMinutes:(NSInteger)tzOffsetMinutes
                                   error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return nil;
  }
  try {
    if (nowMs < 0 || tzOffsetMinutes < -840 || tzOffsetMinutes > 840)
      throw std::invalid_argument("统计时间参数无效");
    const std::string formatName = stdString(format);
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (formatName == "json")
      return nsString(_impl->stats.exportJson(static_cast<int64_t>(nowMs),
                                              static_cast<int>(tzOffsetMinutes)));
    if (formatName == "md" || formatName == "markdown")
      return nsString(_impl->stats.exportMarkdown(static_cast<int64_t>(nowMs),
                                                  static_cast<int>(tzOffsetMinutes)));
    throw std::invalid_argument("不支持的统计导出格式");
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return nil;
}

- (BOOL)setStatsGoalMinutes:(NSInteger)minutes
                      error:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    std::lock_guard<std::mutex> lock(_impl->mutex);
    const int next = static_cast<int>(std::clamp<NSInteger>(minutes, 5, 600));
    _impl->stats.setGoal(next);
    _impl->store.settings().dailyGoalMinutes = next;
    std::string message;
    if (!_impl->store.save(&message)) throw std::runtime_error("无法保存每日目标");
    if (!_impl->stats.save(&message)) throw std::runtime_error("无法保存阅读统计目标");
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

- (BOOL)clearStatsWithError:(NSError *__autoreleasing *)error {
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    std::lock_guard<std::mutex> lock(_impl->mutex);
    _impl->stats.clear();
    std::string message;
    if (!_impl->stats.save(&message))
      throw std::runtime_error(message.empty() ? "无法清空阅读统计" : message);
    return YES;
  } catch (const std::exception &failure) {
    setError(error, failure.what());
  } catch (...) {
    setError(error, "客户端核心发生未知错误");
  }
  return NO;
}

+ (NSArray<NSArray<NSNumber *> *> *)comicSpreadsForPageCount:(NSInteger)pageCount
                                                    coverAlone:(BOOL)coverAlone
                                                          wide:(NSArray<NSNumber *> *)wide {
  NSMutableArray<NSArray<NSNumber *> *> *result = [NSMutableArray array];
  if (pageCount <= 0 || pageCount > 100000) return result;
  try {
    std::vector<bool> wideFlags;
    if (wide) {
      if (wide.count > 100000) return result;
      wideFlags.reserve(wide.count);
      for (NSNumber *value in wide) wideFlags.push_back(value.boolValue);
    }
    const auto spreads = exreader2::buildComicSpreads(
        static_cast<int>(pageCount), coverAlone ? true : false, wideFlags);
    for (const auto &spread : spreads) {
      NSMutableArray<NSNumber *> *row = [NSMutableArray array];
      for (int page : spread) [row addObject:@(page)];
      [result addObject:[row copy]];
    }
  } catch (...) {
    [result removeAllObjects];
  }
  return [result copy];
}

+ (NSArray<NSNumber *> *)visualSpreadOrderPages:(NSArray<NSNumber *> *)pages
                                              rtl:(BOOL)rtl {
  try {
    const std::vector<int> input = intList(pages, "缺少漫画页面列表");
    const auto ordered = exreader2::visualSpreadOrder(input, rtl ? true : false);
    NSMutableArray<NSNumber *> *result = [NSMutableArray array];
    for (int page : ordered) [result addObject:@(page)];
    return [result copy];
  } catch (...) {
    return @[];
  }
}

+ (CGRect)comicCropForRGBA:(NSData *)rgba
                       width:(NSInteger)width
                      height:(NSInteger)height
              safetyPermille:(NSInteger)safetyPermille
                    autoCrop:(BOOL)autoCrop
                showOriginal:(BOOL)showOriginal {
  if (!rgba || width < 16 || height < 16 || width > 4096 || height > 4096 ||
      safetyPermille < 0 || safetyPermille > 80)
    return CGRectNull;
  const NSUInteger expected =
      static_cast<NSUInteger>(width) * static_cast<NSUInteger>(height) * 4u;
  if (rgba.length != expected) return CGRectNull;
  const exreader2::CropBox raw = exreader2::analyzeComicCrop(
      static_cast<const uint8_t *>(rgba.bytes), static_cast<int>(width),
      static_cast<int>(height));
  exreader2::ReaderSettings settings;
  settings.comicAutoCrop = autoCrop ? true : false;
  settings.comicShowOriginal = showOriginal ? true : false;
  settings.comicSafetyPermille = static_cast<int>(safetyPermille);
  const exreader2::CropBox crop = exreader2::effectiveComicCrop(raw, settings);
  if (!crop.valid) return CGRectNull;
  return CGRectMake(crop.l, crop.t, crop.r - crop.l, crop.b - crop.t);
}
@end
