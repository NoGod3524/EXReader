// SPDX-License-Identifier: MIT
// Objective-C++ adapter over the shared C++20 EXReader 2.0 product core.
// Rendering, document parsing, search, navigation and durable product records
// stay in the existing EXReader SDK modules; this file only translates values
// and contains no second implementation of reading or library policy.
#import "EXReader2Bridge.h"
#include <exreader2/client_core.h>
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <exception>
#include <filesystem>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <string>
#include <vector>

NSErrorDomain const EXR2BridgeErrorDomain = @"org.exreader.reader2.core";

namespace {
NSString *nsString(const std::string &value) {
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

void setError(NSError *__autoreleasing *error, const std::string &message) {
  if (!error) return;
  *error = [NSError errorWithDomain:EXR2BridgeErrorDomain
                               code:1
                           userInfo:@{NSLocalizedDescriptionKey: nsString(message)}];
}

struct BridgeImpl {
  mutable std::mutex mutex;
  exreader2::DataStore store;
  exreader2::StatsStore stats;

  explicit BridgeImpl(const std::string &path) : store(path), stats(path) {
    std::error_code ec;
    std::filesystem::create_directories(path, ec);
    if (ec) throw std::runtime_error("无法创建客户端数据目录");
    std::string notice;
    store.load(&notice);
    stats.load(&notice);
    stats.setGoal(store.settings().dailyGoalMinutes);
  }

  std::string snapshotLocked() const { return exreader2::storeSnapshotJson(store); }
};

std::vector<int> intList(NSArray<NSNumber *> *values, const char *label) {
  if (!values) throw std::invalid_argument(label);
  if (values.count > 100000) throw std::invalid_argument("列表超过上限");
  std::vector<int> result;
  result.reserve(values.count);
  for (NSNumber *value in values) result.push_back(value.intValue);
  return result;
}
} // namespace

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
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return NO;
  }
  try {
    const std::string bookKey = stdString(key);
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (!_impl->store.setFavorite(bookKey, favorite ? true : false)) {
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
    std::lock_guard<std::mutex> lock(_impl->mutex);
    if (!_impl->store.updateBookMeta(bookKey, titleText, authorText)) {
      setError(error, "书籍不存在");
      return NO;
    }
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
  if (!_impl) {
    setError(error, "客户端数据存储不可用");
    return nil;
  }
  try {
    if (kind < 0 || kind > 3 || color < 0 || color > 4 || page < 0 || start < 0 ||
        end < start || nowMs < 0)
      throw std::invalid_argument("标注参数无效");
    exreader2::Annotation value;
    value.bookKey = stdString(bookKey);
    value.kind = static_cast<exreader2::AnnotationKind>(kind);
    value.color = static_cast<int>(color);
    value.page = static_cast<int>(page);
    value.start = static_cast<int64_t>(start);
    value.end = static_cast<int64_t>(end);
    value.quote = stdString(quote ?: @"");
    value.note = stdString(note ?: @"");
    value.sdkNoteId = static_cast<int64_t>(sdkNoteId);
    value.createdAt = static_cast<uint64_t>(nowMs);
    value.updatedAt = static_cast<uint64_t>(nowMs);
    std::lock_guard<std::mutex> lock(_impl->mutex);
    const std::string identifier =
        _impl->store.addAnnotation(value, static_cast<uint64_t>(nowMs));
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
