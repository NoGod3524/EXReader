// SPDX-License-Identifier: MIT
#include "../include/exreader2/client_core.h"
#include "json.hpp"
#include <algorithm>
#include <array>
#include <cctype>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <fcntl.h>
#include <limits>
#include <set>
#include <sstream>
#include <stdexcept>
#include <unordered_set>
#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <io.h>
#else
#include <unistd.h>
#endif

namespace exreader2 {
namespace {
using json::Value;
constexpr size_t kMaxStateBytes = 16u * 1024u * 1024u;
constexpr size_t kMaxStatsBytes = 8u * 1024u * 1024u;
constexpr uint64_t kMaxBookBytes = 1024ull * 1024ull * 1024ull;

bool hasNul(const std::string &value) {
  return value.find('\0') != std::string::npos;
}

std::string cleanSingleLine(const std::string &input, size_t maxBytes) {
  std::string out;
  out.reserve(std::min(input.size(), maxBytes));
  for (unsigned char c : input) {
    if (c == '\r' || c == '\n' || c == '\t') out.push_back(' ');
    else if (c >= 0x20u && c != 0x7fu) out.push_back(static_cast<char>(c));
  }
  if (!isValidUtf8(out)) {
    // Drop invalid bytes conservatively rather than persisting corrupt text.
    std::string valid;
    for (size_t i = 0; i < out.size();) {
      size_t n = 1;
      unsigned char c = static_cast<unsigned char>(out[i]);
      if (c >= 0xf0u) n = 4;
      else if (c >= 0xe0u) n = 3;
      else if (c >= 0xc0u) n = 2;
      if (i + n > out.size() || !isValidUtf8(out.substr(i, n))) {
        i += 1;
        continue;
      }
      valid.append(out, i, n);
      i += n;
    }
    out.swap(valid);
  }
  out = trimText(out);
  return truncateUtf8(out, maxBytes);
}

std::string cleanMultiline(const std::string &input, size_t maxBytes) {
  std::string out;
  out.reserve(std::min(input.size(), maxBytes));
  for (unsigned char c : input) {
    if (c == '\r') continue;
    if (c == '\n' || c == '\t' || (c >= 0x20u && c != 0x7fu)) out.push_back(static_cast<char>(c));
  }
  if (!isValidUtf8(out)) out = cleanSingleLine(out, maxBytes);
  return truncateUtf8(out, maxBytes);
}

bool atomicWrite(const std::filesystem::path &dest, const std::string &content,
                 std::string *error) {
  std::error_code ec;
  if (dest.has_parent_path()) {
    std::filesystem::create_directories(dest.parent_path(), ec);
    if (ec) {
      if (error) *error = "无法创建数据目录: " + ec.message();
      return false;
    }
  }
  auto temp = dest;
  temp += ".tmp";
  {
    std::ofstream stream(temp, std::ios::binary | std::ios::trunc);
    if (!stream) {
      if (error) *error = "无法写入临时数据文件";
      return false;
    }
    if (!content.empty()) stream.write(content.data(), static_cast<std::streamsize>(content.size()));
    stream.flush();
    stream.close();
    if (!stream) {
      std::filesystem::remove(temp, ec);
      if (error) *error = "写入临时数据文件失败";
      return false;
    }
  }
#ifdef _WIN32
  int fd = _wopen(temp.c_str(), _O_RDONLY | _O_BINARY);
  if (fd >= 0) {
    _commit(fd);
    _close(fd);
  }
  if (!MoveFileExW(temp.c_str(), dest.c_str(),
                   MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) {
    std::filesystem::remove(temp, ec);
    if (error) *error = "无法替换数据文件";
    return false;
  }
#else
  int fd = ::open(temp.c_str(), O_RDONLY);
  if (fd >= 0) {
    ::fsync(fd);
    ::close(fd);
  }
  if (std::rename(temp.c_str(), dest.c_str()) != 0) {
    std::filesystem::remove(temp, ec);
    if (error) *error = "无法替换数据文件";
    return false;
  }
#endif
  return true;
}

bool readBounded(const std::filesystem::path &path, size_t maxBytes, std::string &out) {
  std::error_code ec;
  auto size = std::filesystem::file_size(path, ec);
  if (ec || size > maxBytes) return false;
  std::ifstream stream(path, std::ios::binary);
  if (!stream) return false;
  out.assign(static_cast<size_t>(size), '\0');
  if (size && !stream.read(out.data(), static_cast<std::streamsize>(size))) return false;
  char extra = 0;
  if (stream.read(&extra, 1)) return false;
  return true;
}

std::filesystem::path backupCorrupt(const std::filesystem::path &source,
                                    const std::string &baseName) {
  std::error_code ec;
  auto directory = source.parent_path();
  auto target = directory / (baseName + ".corrupt.json");
  if (std::filesystem::exists(target, ec)) {
    for (int index = 1; index < 1000; ++index) {
      target = directory / (baseName + ".corrupt-" + std::to_string(index) + ".json");
      if (!std::filesystem::exists(target, ec)) break;
    }
  }
  std::filesystem::copy_file(source, target,
                             std::filesystem::copy_options::skip_existing, ec);
  return ec ? std::filesystem::path() : target;
}

bool parseDateKeyInts(const std::string &key, int &year, int &month, int &day) {
  if (key.size() != 10 || key[4] != '-' || key[7] != '-') return false;
  for (int index : {0, 1, 2, 3, 5, 6, 8, 9}) {
    if (key[static_cast<size_t>(index)] < '0' || key[static_cast<size_t>(index)] > '9') return false;
  }
  year = std::stoi(key.substr(0, 4));
  month = std::stoi(key.substr(5, 2));
  day = std::stoi(key.substr(8, 2));
  if (year < 1970 || year > 9999 || month < 1 || month > 12) return false;
  static const int daysInMonth[] = {31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31};
  bool leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
  int limit = month == 2 && leap ? 29 : daysInMonth[month - 1];
  return day >= 1 && day <= limit;
}

int64_t daysFromCivil(int year, unsigned month, unsigned day) {
  year -= month <= 2;
  const int64_t era = (year >= 0 ? year : year - 399) / 400;
  const unsigned yoe = static_cast<unsigned>(year - era * 400);
  const unsigned doy = (153 * (month + (month > 2 ? -3 : 9)) + 2) / 5 + day - 1;
  const unsigned doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
  return era * 146097 + static_cast<int64_t>(doe) - 719468;
}

std::array<int, 3> civilFromDays(int64_t z) {
  z += 719468;
  const int64_t era = (z >= 0 ? z : z - 146096) / 146097;
  const unsigned doe = static_cast<unsigned>(z - era * 146097);
  const unsigned yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
  const int64_t year = static_cast<int64_t>(yoe) + era * 400;
  const unsigned doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  const unsigned mp = (5 * doy + 2) / 153;
  const unsigned day = doy - (153 * mp + 2) / 5 + 1;
  const unsigned month = mp + (mp < 10 ? 3 : -9);
  return {static_cast<int>(year + (month <= 2)), static_cast<int>(month), static_cast<int>(day)};
}

std::string formatDateKey(int year, int month, int day) {
  char buffer[32];
  std::snprintf(buffer, sizeof(buffer), "%04d-%02d-%02d", year, month, day);
  return buffer;
}

int64_t dateKeyIndex(const std::string &key) {
  int y = 0, m = 0, d = 0;
  if (!parseDateKeyInts(key, y, m, d)) return std::numeric_limits<int64_t>::min();
  return daysFromCivil(y, static_cast<unsigned>(m), static_cast<unsigned>(d));
}

std::string dateKeyFromIndex(int64_t index) {
  auto civil = civilFromDays(index);
  return formatDateKey(civil[0], civil[1], civil[2]);
}

int64_t floatToMicros(float value, float minV, float maxV) {
  if (!std::isfinite(value)) value = minV;
  float clamped = std::clamp(value, minV, maxV);
  return static_cast<int64_t>(std::llround(static_cast<double>(clamped) * 1000000.0));
}

float microsToFloat(int64_t micros, float minV, float maxV) {
  double value = static_cast<double>(micros) / 1000000.0;
  if (!std::isfinite(value)) return minV;
  return std::clamp(static_cast<float>(value), minV, maxV);
}

std::vector<std::string> cleanTags(const std::vector<std::string> &raw) {
  std::vector<std::string> out;
  std::unordered_set<std::string> seen;
  for (const auto &item : raw) {
    if (out.size() >= kMaxBookTags) break;
    std::string cleaned = cleanSingleLine(item, kMaxBookTagBytes);
    if (cleaned.empty() || seen.count(cleaned)) continue;
    seen.insert(cleaned);
    out.push_back(std::move(cleaned));
  }
  return out;
}

Value spansToJson(const std::vector<TextSpan> &spans) {
  Value out = Value::makeArray();
  size_t limit = std::min(spans.size(), kMaxAnnotationSpans);
  out.array.reserve(limit);
  for (size_t i = 0; i < limit; ++i) {
    const auto &sp = spans[i];
    Value rects = Value::makeArray();
    size_t rlim = std::min(sp.rects.size(), kMaxAnnotationRectsPerSpan);
    rects.array.reserve(rlim);
    for (size_t j = 0; j < rlim; ++j) {
      const auto &r = sp.rects[j];
      rects.array.push_back(Value::makeArray({
          Value::makeInt(floatToMicros(r.l, -1000.0f, 1000.0f)),
          Value::makeInt(floatToMicros(r.t, -1000.0f, 1000.0f)),
          Value::makeInt(floatToMicros(r.r, -1000.0f, 1000.0f)),
          Value::makeInt(floatToMicros(r.b, -1000.0f, 1000.0f)),
      }));
    }
    out.array.push_back(Value::makeObject({
        {"page", Value::makeInt(std::clamp(sp.page, 0, 500000))},
        {"part", Value::makeInt(std::clamp(sp.part, -1, 100000))},
        {"byteStart", Value::makeInt(static_cast<int64_t>(std::min<uint64_t>(sp.byteStart, kMaxFlowOffsetBytes)))},
        {"byteEnd", Value::makeInt(static_cast<int64_t>(std::min<uint64_t>(sp.byteEnd, kMaxFlowOffsetBytes)))},
        {"charStart", Value::makeInt(std::clamp(sp.charStart, 0, 100000000))},
        {"charEnd", Value::makeInt(std::clamp(sp.charEnd, 0, 100000000))},
        {"rects", std::move(rects)},
    }));
  }
  return out;
}

Value bookJson(const Book &book) {
  Value tags = Value::makeArray();
  for (const auto &tag : book.tags) tags.array.push_back(Value::makeString(tag));
  return Value::makeObject({
      {"key", Value::makeString(book.key)},
      {"sha256", Value::makeString(book.sha256)},
      {"title", Value::makeString(book.title)},
      {"author", Value::makeString(book.author)},
      {"series", Value::makeString(book.series)},
      {"seriesIndex", Value::makeInt(std::clamp(book.seriesIndex, 0, 9999))},
      {"tags", std::move(tags)},
      {"format", Value::makeString(book.format)},
      {"bytes", Value::makeInt(static_cast<int64_t>(book.bytes))},
      {"sdkId", Value::makeInt(book.sdkId)},
      {"favorite", Value::makeBool(book.favorite)},
      {"metaEdited", Value::makeBool(book.metaEdited)},
      {"metaUpdatedAt", Value::makeInt(static_cast<int64_t>(book.metaUpdatedAt))},
      {"addedAt", Value::makeInt(static_cast<int64_t>(book.addedAt))},
      {"lastOpenedAt", Value::makeInt(static_cast<int64_t>(book.lastOpenedAt))},
      {"page", Value::makeInt(book.page)},
      {"totalPages", Value::makeInt(book.totalPages)},
      {"progressPermille", Value::makeInt(book.progressPermille)},
      {"finished", Value::makeBool(book.finished)},
      {"isFlow", Value::makeBool(book.isFlow)},
      {"flowPart", Value::makeInt(std::clamp(book.flowPart, -1, 100000))},
      {"flowOffset", Value::makeInt(static_cast<int64_t>(std::min<uint64_t>(book.flowOffset, kMaxFlowOffsetBytes)))},
      {"rotation", Value::makeInt(std::clamp(book.rotation, 0, 3))},
      {"fractionMicros", Value::makeInt(floatToMicros(book.fraction, 0.0f, 1.0f))},
      {"ratioMicros", Value::makeInt(floatToMicros(book.ratio, 0.1f, 8.0f))},
      {"panMicros", Value::makeInt(floatToMicros(book.pan, 0.0f, 1.0f))},
      {"zoomMode", Value::makeInt(std::clamp(book.zoomMode, 0, 2))},
      {"readingUpdatedAt", Value::makeInt(static_cast<int64_t>(book.readingUpdatedAt))},
  });
}

Value annotationJson(const Annotation &annotation) {
  std::string outQuote = annotation.quoteRedacted ? std::string{} : annotation.quote;
  std::string outPrefix = annotation.quoteRedacted ? std::string{} : annotation.prefix;
  std::string outSuffix = annotation.quoteRedacted ? std::string{} : annotation.suffix;
  return Value::makeObject({
      {"id", Value::makeString(annotation.id)},
      {"bookKey", Value::makeString(annotation.bookKey)},
      {"kind", Value::makeInt(static_cast<int>(annotation.kind))},
      {"color", Value::makeInt(annotation.color)},
      {"page", Value::makeInt(annotation.page)},
      {"endPage", Value::makeInt(std::max(annotation.page, annotation.endPage))},
      {"start", Value::makeInt(annotation.start)},
      {"end", Value::makeInt(annotation.end)},
      {"isFlow", Value::makeBool(annotation.isFlow)},
      {"quoteRedacted", Value::makeBool(annotation.quoteRedacted)},
      {"part", Value::makeInt(std::clamp(annotation.part, -1, 100000))},
      {"byteStart", Value::makeInt(static_cast<int64_t>(std::min<uint64_t>(annotation.byteStart, kMaxFlowOffsetBytes)))},
      {"byteEnd", Value::makeInt(static_cast<int64_t>(std::min<uint64_t>(annotation.byteEnd, kMaxFlowOffsetBytes)))},
      {"charStart", Value::makeInt(static_cast<int64_t>(std::min<uint64_t>(annotation.charStart, kMaxFlowOffsetBytes)))},
      {"charEnd", Value::makeInt(static_cast<int64_t>(std::min<uint64_t>(annotation.charEnd, kMaxFlowOffsetBytes)))},
      {"pageLabel", Value::makeString(annotation.pageLabel)},
      {"chapter", Value::makeString(annotation.chapter)},
      {"prefix", Value::makeString(outPrefix)},
      {"suffix", Value::makeString(outSuffix)},
      {"spans", spansToJson(annotation.spans)},
      {"quote", Value::makeString(outQuote)},
      {"note", Value::makeString(annotation.note)},
      {"sdkNoteId", Value::makeInt(annotation.sdkNoteId)},
      {"createdAt", Value::makeInt(static_cast<int64_t>(annotation.createdAt))},
      {"updatedAt", Value::makeInt(static_cast<int64_t>(annotation.updatedAt))},
  });
}

int64_t numberOf(const Value &object, const char *key, int64_t fallback = 0) {
  const Value *value = object.find(key);
  if (!value) return fallback;
  if (value->type == Value::Type::Int) return value->integer;
  if (value->type == Value::Type::String) {
    try {
      size_t used = 0;
      int64_t parsed = std::stoll(value->string, &used, 10);
      return used == value->string.size() ? parsed : fallback;
    } catch (...) {
      return fallback;
    }
  }
  return fallback;
}

bool boolOf(const Value &object, const char *key, bool fallback = false) {
  const Value *value = object.find(key);
  if (!value) return fallback;
  if (value->type == Value::Type::Bool) return value->boolean;
  return fallback;
}

std::string stringOf(const Value &object, const char *key, const std::string &fallback = {}) {
  const Value *value = object.find(key);
  return value ? value->stringOr(fallback) : fallback;
}

std::vector<TextSpan> parseSpansJson(const Value *list) {
  std::vector<TextSpan> out;
  if (!list || list->type != Value::Type::Array) return out;
  size_t limit = std::min(list->array.size(), kMaxAnnotationSpans);
  for (size_t i = 0; i < limit; ++i) {
    const Value &item = list->array[i];
    if (item.type != Value::Type::Object) continue;
    TextSpan sp;
    sp.page = static_cast<int>(std::clamp<int64_t>(numberOf(item, "page", 0), 0, 500000));
    sp.part = static_cast<int>(std::clamp<int64_t>(numberOf(item, "part", -1), -1, 100000));
    sp.byteStart = static_cast<uint64_t>(std::clamp<int64_t>(numberOf(item, "byteStart", 0), 0, static_cast<int64_t>(kMaxFlowOffsetBytes)));
    sp.byteEnd = static_cast<uint64_t>(std::clamp<int64_t>(numberOf(item, "byteEnd", static_cast<int64_t>(sp.byteStart)), static_cast<int64_t>(sp.byteStart), static_cast<int64_t>(kMaxFlowOffsetBytes)));
    sp.charStart = static_cast<int>(std::clamp<int64_t>(numberOf(item, "charStart", 0), 0, 100000000));
    sp.charEnd = static_cast<int>(std::clamp<int64_t>(numberOf(item, "charEnd", sp.charStart), sp.charStart, 100000000));
    if (const Value *rects = item.find("rects"); rects && rects->type == Value::Type::Array) {
      size_t rlim = std::min(rects->array.size(), kMaxAnnotationRectsPerSpan);
      for (size_t j = 0; j < rlim; ++j) {
        const Value &rv = rects->array[j];
        if (rv.type == Value::Type::Array && rv.array.size() == 4 &&
            rv.array[0].type == Value::Type::Int && rv.array[1].type == Value::Type::Int &&
            rv.array[2].type == Value::Type::Int && rv.array[3].type == Value::Type::Int) {
          sp.rects.push_back({
              microsToFloat(rv.array[0].integer, -1000.0f, 1000.0f),
              microsToFloat(rv.array[1].integer, -1000.0f, 1000.0f),
              microsToFloat(rv.array[2].integer, -1000.0f, 1000.0f),
              microsToFloat(rv.array[3].integer, -1000.0f, 1000.0f),
          });
        }
      }
    }
    out.push_back(std::move(sp));
  }
  return out;
}

void sanitizeAnnotationFields(Annotation &annotation) {
  annotation.color = std::clamp(annotation.color, 0, 4);
  annotation.page = std::max(0, annotation.page);
  annotation.endPage = std::max(annotation.page, annotation.endPage);
  annotation.part = std::clamp(annotation.part, -1, 100000);
  annotation.byteStart = std::min<uint64_t>(annotation.byteStart, kMaxFlowOffsetBytes);
  annotation.byteEnd = std::clamp<uint64_t>(annotation.byteEnd, annotation.byteStart, kMaxFlowOffsetBytes);
  annotation.charStart = std::min<uint64_t>(annotation.charStart, kMaxFlowOffsetBytes);
  annotation.charEnd = std::clamp<uint64_t>(annotation.charEnd, annotation.charStart, kMaxFlowOffsetBytes);
  if (annotation.isFlow) {
    if (annotation.byteStart == 0 && annotation.byteEnd == 0 && annotation.end >= annotation.start && annotation.start >= 0) {
      annotation.byteStart = std::min<uint64_t>(static_cast<uint64_t>(annotation.start), kMaxFlowOffsetBytes);
      annotation.byteEnd = std::clamp<uint64_t>(static_cast<uint64_t>(annotation.end), annotation.byteStart, kMaxFlowOffsetBytes);
    }
  } else {
    if (annotation.charStart == 0 && annotation.charEnd == 0 && annotation.end >= annotation.start && annotation.start >= 0) {
      annotation.charStart = std::min<uint64_t>(static_cast<uint64_t>(annotation.start), kMaxFlowOffsetBytes);
      annotation.charEnd = std::clamp<uint64_t>(static_cast<uint64_t>(annotation.end), annotation.charStart, kMaxFlowOffsetBytes);
    }
  }
  annotation.pageLabel = cleanSingleLine(annotation.pageLabel, kMaxPageLabelBytes);
  annotation.chapter = cleanSingleLine(annotation.chapter, kMaxChapterBytes);
  annotation.note = cleanMultiline(annotation.note, kMaxAnnotationNoteBytes);
  if (annotation.quoteRedacted || annotation.kind == AnnotationKind::Bookmark) {
    annotation.quote.clear();
    annotation.prefix.clear();
    annotation.suffix.clear();
  } else {
    annotation.quote = cleanMultiline(annotation.quote, kMaxAnnotationQuoteBytes);
    annotation.prefix = cleanMultiline(annotation.prefix, kMaxContextBytes);
    annotation.suffix = cleanMultiline(annotation.suffix, kMaxContextBytes);
  }
  if (annotation.spans.size() > kMaxAnnotationSpans) {
    annotation.spans.resize(kMaxAnnotationSpans);
  }
  for (auto &sp : annotation.spans) {
    sp.page = std::clamp(sp.page, 0, 500000);
    sp.part = std::clamp(sp.part, -1, 100000);
    sp.byteStart = std::min<uint64_t>(sp.byteStart, kMaxFlowOffsetBytes);
    sp.byteEnd = std::clamp<uint64_t>(sp.byteEnd, sp.byteStart, kMaxFlowOffsetBytes);
    sp.charStart = std::clamp(sp.charStart, 0, 100000000);
    sp.charEnd = std::clamp(sp.charEnd, sp.charStart, 100000000);
    if (sp.rects.size() > kMaxAnnotationRectsPerSpan) {
      sp.rects.resize(kMaxAnnotationRectsPerSpan);
    }
  }
}

} // namespace

uint32_t argb(Rgba color) {
  return (static_cast<uint32_t>(color.r) << 24) |
         (static_cast<uint32_t>(color.g) << 16) |
         (static_cast<uint32_t>(color.b) << 8) |
         static_cast<uint32_t>(color.a);
}

bool isValidUtf8(const std::string &value) {
  for (size_t i = 0; i < value.size();) {
    unsigned char c = static_cast<unsigned char>(value[i++]);
    if (c < 0x80u) continue;
    unsigned n = 0;
    uint32_t cp = 0;
    if (c >= 0xc2u && c <= 0xdfu) { n = 1; cp = c & 0x1fu; }
    else if (c >= 0xe0u && c <= 0xefu) { n = 2; cp = c & 0x0fu; }
    else if (c >= 0xf0u && c <= 0xf4u) { n = 3; cp = c & 0x07u; }
    else return false;
    if (i + n > value.size()) return false;
    for (unsigned k = 0; k < n; ++k) {
      unsigned char part = static_cast<unsigned char>(value[i++]);
      if ((part & 0xc0u) != 0x80u) return false;
      cp = (cp << 6) | (part & 0x3fu);
    }
    if ((n == 1 && cp < 0x80u) || (n == 2 && cp < 0x800u) ||
        (n == 3 && cp < 0x10000u) || cp > 0x10ffffu ||
        (cp >= 0xd800u && cp <= 0xdfffu)) {
      return false;
    }
  }
  return true;
}

std::string trimText(const std::string &value) {
  size_t begin = 0;
  while (begin < value.size() && std::isspace(static_cast<unsigned char>(value[begin]))) ++begin;
  size_t end = value.size();
  while (end > begin && std::isspace(static_cast<unsigned char>(value[end - 1]))) --end;
  return value.substr(begin, end - begin);
}

std::string truncateUtf8(const std::string &value, size_t maxBytes) {
  if (value.size() <= maxBytes) return value;
  size_t cut = maxBytes;
  while (cut > 0 && (static_cast<unsigned char>(value[cut]) & 0xc0u) == 0x80u) --cut;
  return value.substr(0, cut);
}

std::string lowerAscii(std::string value) {
  for (char &c : value) {
    if (c >= 'A' && c <= 'Z') c = static_cast<char>(c - 'A' + 'a');
  }
  return value;
}

const std::vector<FormatSpec> &supportedFormats() {
  static const std::vector<FormatSpec> specs = {
      {Format::Pdf, "pdf", "PDF 文档", 8, true, true, false, kMaxLargeDocumentBytes, {"pdf"}},
      {Format::Epub, "epub", "EPUB 电子书", 4, false, true, true, kMaxImportBytes,
       {"epub"}},
      {Format::Cbz, "cbz", "CBZ 漫画", 9, true, false, false, kMaxLargeDocumentBytes, {"cbz"}},
      {Format::Txt, "txt", "TXT 纯文本", 1, false, true, true, kMaxImportBytes, {"txt"}},
      {Format::Html, "html", "HTML 网页书", 2, false, true, false, kMaxImportBytes,
       {"html", "htm", "xhtml"}},
      {Format::Fb2, "fb2", "FB2 电子书", 3, false, true, false, kMaxImportBytes,
       {"fb2", "fbz"}},
      {Format::Docx, "docx", "DOCX 文档", 5, false, true, false, kMaxImportBytes, {"docx"}},
      {Format::Rtf, "rtf", "RTF 文档", 6, false, true, false, kMaxImportBytes, {"rtf"}},
      {Format::Mobi, "mobi", "MOBI 电子书", 7, false, true, false, kMaxImportBytes,
       {"mobi", "prc", "azw", "azw3", "kf8"}},
      {Format::Ppt, "ppt", "PPT 演示文稿", 10, true, false, false, kMaxImportBytes, {"ppt"}},
      {Format::Pptx, "pptx", "PPTX 演示文稿", 11, true, false, false, kMaxImportBytes, {"pptx"}},
  };
  return specs;
}

const FormatSpec *formatSpec(Format format) {
  for (const auto &spec : supportedFormats()) {
    if (spec.format == format) return &spec;
  }
  return nullptr;
}

Format formatFromId(const std::string &id) {
  std::string lower = lowerAscii(id);
  for (const auto &spec : supportedFormats()) {
    if (lower == spec.id) return spec.format;
  }
  return Format::Unknown;
}

std::string formatId(Format format) {
  const auto *spec = formatSpec(format);
  return spec ? spec->id : "";
}

Format formatFromSdkCode(int sdkCode) {
  for (const auto &spec : supportedFormats()) {
    if (spec.sdkCode == sdkCode) return spec.format;
  }
  return Format::Unknown;
}

Format formatFromExtension(const std::string &fileName) {
  size_t slash = fileName.find_last_of("/\\");
  size_t dot = fileName.find_last_of('.');
  if (dot == std::string::npos || (slash != std::string::npos && dot < slash)) return Format::Unknown;
  std::string ext = lowerAscii(fileName.substr(dot + 1));
  for (const auto &spec : supportedFormats()) {
    for (const auto &candidate : spec.extensions) {
      if (ext == candidate) return spec.format;
    }
  }
  return Format::Unknown;
}

Format detectFormat(const std::string &fileName, const std::string &mimeHint,
                    const uint8_t *head, size_t headSize) {
  Format byName = formatFromExtension(fileName);
  std::string mime = lowerAscii(trimText(mimeHint));
  Format byMime = Format::Unknown;
  if (mime == "application/pdf") byMime = Format::Pdf;
  else if (mime == "application/epub+zip") byMime = Format::Epub;
  else if (mime == "application/x-cbz" || mime == "application/vnd.comicbook+zip") byMime = Format::Cbz;
  else if (mime == "text/plain") byMime = Format::Txt;
  else if (mime == "text/html" || mime == "application/xhtml+xml") byMime = Format::Html;
  else if (mime == "application/x-fictionbook+xml" || mime == "application/x-fb2" ||
           mime == "application/x-fictionbook+zip" || mime == "application/x-fbz") byMime = Format::Fb2;
  else if (mime == "application/vnd.openxmlformats-officedocument.wordprocessingml.document") byMime = Format::Docx;
  else if (mime == "application/rtf" || mime == "text/rtf") byMime = Format::Rtf;
  else if (mime == "application/x-mobipocket-ebook" || mime == "application/vnd.amazon.ebook" ||
           mime == "application/x-mobi8-ebook" || mime == "application/vnd.amazon.mobi8-ebook") byMime = Format::Mobi;
  else if (mime == "application/vnd.ms-powerpoint") byMime = Format::Ppt;
  else if (mime == "application/vnd.openxmlformats-officedocument.presentationml.presentation") byMime = Format::Pptx;

  if (byName != Format::Unknown) return byName;
  if (byMime != Format::Unknown) return byMime;
  if (!head || headSize == 0) return Format::Unknown;
  size_t sniff = std::min<size_t>(headSize, 1024);
  auto contains = [&](const char *needle, size_t at = 0, size_t limit = 0) {
    size_t n = std::strlen(needle);
    if (n == 0) return false;
    size_t end = limit ? std::min(limit, headSize) : headSize;
    if (end < n) return false;
    for (size_t i = at; i + n <= end; ++i) {
      if (std::memcmp(head + i, needle, n) == 0) return true;
    }
    return false;
  };
  auto containsBytes = [&](const uint8_t *needle, size_t n, size_t limit = 0) {
    if (n == 0) return false;
    size_t end = limit ? std::min(limit, headSize) : headSize;
    if (end < n) return false;
    for (size_t i = 0; i + n <= end; ++i) {
      if (std::memcmp(head + i, needle, n) == 0) return true;
    }
    return false;
  };
  if (contains("%PDF-", 0, sniff)) return Format::Pdf;
  if (sniff >= 4 && head[0] == 'P' && head[1] == 'K' && head[2] == 3 && head[3] == 4) {
    if (headSize >= 58 && std::memcmp(head + 30, "mimetypeapplication/epub+zip", 28) == 0)
      return Format::Epub;
    // Only recognize unambiguous PresentationML ZIP entry signatures; raw ZIP stays Unknown.
    if (contains("ppt/presentation.xml", 0, std::min<size_t>(headSize, 65536)))
      return Format::Pptx;
    return Format::Unknown;
  }
  static const uint8_t kOle2Magic[8] = {0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1};
  if (headSize >= sizeof(kOle2Magic) && std::memcmp(head, kOle2Magic, sizeof(kOle2Magic)) == 0) {
    // Only classify OLE2 as PPT when the UTF-16LE "PowerPoint Document" stream marker is present.
    static const uint8_t kPptStreamUtf16[] = {
        'P', 0, 'o', 0, 'w', 0, 'e', 0, 'r', 0, 'P', 0, 'o', 0, 'i', 0, 'n', 0, 't', 0,
        ' ', 0, 'D', 0, 'o', 0, 'c', 0, 'u', 0, 'm', 0, 'e', 0, 'n', 0, 't', 0};
    if (containsBytes(kPptStreamUtf16, sizeof(kPptStreamUtf16), std::min<size_t>(headSize, 65536)))
      return Format::Ppt;
    return Format::Unknown;
  }
  if (headSize >= 5 && std::memcmp(head, "{\\rtf", 5) == 0) return Format::Rtf;
  if (headSize >= 68 && std::memcmp(head + 60, "BOOKMOBI", 8) == 0) return Format::Mobi;
  if (contains("<FictionBook", 0, sniff)) return Format::Fb2;
  std::string prefix(reinterpret_cast<const char *>(head), std::min<size_t>(sniff, 64));
  std::string lower = lowerAscii(prefix);
  if (lower.rfind("<!doctype html", 0) == 0 || lower.rfind("<html", 0) == 0) return Format::Html;
  return Format::Unknown;
}

ThemeColors themeColors(ThemePreset preset, bool systemDark) {
  const Rgba paperFg{0x2b, 0x27, 0x22, 0xff};
  const Rgba paperBg{0xf5, 0xf0, 0xe4, 0xff};
  const Rgba dayFg{0x1a, 0x1a, 0x1a, 0xff};
  const Rgba dayBg{0xff, 0xff, 0xff, 0xff};
  const Rgba sepiaFg{0x3b, 0x2f, 0x1e, 0xff};
  const Rgba sepiaBg{0xf2, 0xe8, 0xcf, 0xff};
  const Rgba nightFg{0xe5, 0xe1, 0xd8, 0xff};
  const Rgba nightBg{0x17, 0x17, 0x16, 0xff};
  ThemeColors colors;
  colors.lightForeground = paperFg;
  colors.lightBackground = paperBg;
  colors.darkForeground = nightFg;
  colors.darkBackground = nightBg;
  switch (preset) {
    case ThemePreset::Paper:
      colors.nativeTheme = 1;
      colors.resolvedDark = false;
      colors.foreground = paperFg;
      colors.background = paperBg;
      break;
    case ThemePreset::Day:
      colors.nativeTheme = 1;
      colors.resolvedDark = false;
      colors.lightForeground = dayFg;
      colors.lightBackground = dayBg;
      colors.foreground = dayFg;
      colors.background = dayBg;
      break;
    case ThemePreset::Sepia:
      colors.nativeTheme = 1;
      colors.resolvedDark = false;
      colors.lightForeground = sepiaFg;
      colors.lightBackground = sepiaBg;
      colors.foreground = sepiaFg;
      colors.background = sepiaBg;
      break;
    case ThemePreset::Night:
      colors.nativeTheme = 2;
      colors.resolvedDark = true;
      colors.foreground = nightFg;
      colors.background = nightBg;
      break;
    case ThemePreset::System:
    default:
      colors.nativeTheme = 3;
      colors.resolvedDark = systemDark;
      colors.foreground = systemDark ? nightFg : paperFg;
      colors.background = systemDark ? nightBg : paperBg;
      break;
  }
  return colors;
}

ReaderSettings defaultSettings() { return ReaderSettings{}; }

void normalizeSettings(ReaderSettings &s) {
  s.fontPoint = std::clamp(s.fontPoint, 12, 34);
  s.linePercent = std::clamp(s.linePercent, 120, 240);
  s.paragraphPoint = std::clamp(s.paragraphPoint, 0, 24);
  s.marginPoint = std::clamp(s.marginPoint, 16, 64);
  int theme = static_cast<int>(s.theme);
  if (theme < 0 || theme > 4) s.theme = ThemePreset::Paper;
  int direction = static_cast<int>(s.direction);
  if (direction < 0 || direction > 2) s.direction = PageDirection::Ltr;
  s.fixedZoomPercent = std::clamp(s.fixedZoomPercent, 50, 300);
  int layout = static_cast<int>(s.comicLayout);
  if (layout < 0 || layout > 1) s.comicLayout = ComicLayout::Single;
  s.comicSafetyPermille = std::clamp(s.comicSafetyPermille, 0, 80);
  s.dailyGoalMinutes = std::clamp(s.dailyGoalMinutes, 5, 600);
}

bool DataStore::validSha256(const std::string &value) {
  if (value.size() != 64) return false;
  for (char c : value) {
    if (!((c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'))) return false;
  }
  return true;
}

bool DataStore::validBookKey(const std::string &key) {
  size_t colon = key.find(':');
  if (colon == std::string::npos || key.find(':', colon + 1) != std::string::npos) return false;
  std::string format = key.substr(0, colon);
  if (formatFromId(format) == Format::Unknown) return false;
  return validSha256(key.substr(colon + 1));
}

std::string DataStore::annotationKindLabel(AnnotationKind kind) {
  switch (kind) {
    case AnnotationKind::Highlight: return "高亮";
    case AnnotationKind::Note: return "笔记";
    case AnnotationKind::Bookmark: return "书签";
    case AnnotationKind::PageNote: return "页面笔记";
  }
  return "标注";
}

std::string DataStore::annotationColorLabel(int color) {
  static const char *labels[] = {"琥珀黄", "青柠绿", "天空蓝", "珊瑚粉", "薰衣草"};
  return labels[std::clamp(color, 0, 4)];
}

DataStore::DataStore(std::filesystem::path directory) : directory_(std::move(directory)) {}

bool DataStore::load(std::string *error) {
  settings_ = defaultSettings();
  books_.clear();
  annotations_.clear();
  annotationSequence_ = 1;
  corruptOnLoad_ = false;
  dirty_ = false;
  loadNotice_.clear();
  auto path = directory_ / "client-state.json";
  std::error_code ec;
  if (!std::filesystem::exists(path, ec)) return true;
  auto markCorrupt = [&](const std::string &reason) {
    corruptOnLoad_ = true;
    auto backup = backupCorrupt(path, "client-state");
    loadNotice_ = backup.empty()
                      ? "状态文件损坏（" + reason + "），已恢复默认设置"
                      : "状态文件损坏（" + reason + "），已保留备份 " +
                            backup.filename().string() + " 并恢复默认设置";
    if (error) *error = loadNotice_;
    settings_ = defaultSettings();
    books_.clear();
    annotations_.clear();
    annotationSequence_ = 1;
    return false;
  };
  std::string text;
  if (!readBounded(path, kMaxStateBytes, text)) return markCorrupt("状态文件无法读取或过大");
  Value root;
  std::string parseError;
  if (!json::parse(text, root, &parseError) || root.type != Value::Type::Object)
    return markCorrupt("状态文件格式错误");
  if (numberOf(root, "version", 0) != 1) return markCorrupt("状态文件版本不受支持");

  if (const Value *value = root.find("settings"); value && value->type == Value::Type::Object) {
    ReaderSettings candidate = defaultSettings();
    candidate.fontPoint = static_cast<int>(numberOf(*value, "fontPoint", 24));
    candidate.linePercent = static_cast<int>(numberOf(*value, "linePercent", 160));
    candidate.paragraphPoint = static_cast<int>(numberOf(*value, "paragraphPoint", 12));
    candidate.marginPoint = static_cast<int>(numberOf(*value, "marginPoint", 48));
    candidate.theme = static_cast<ThemePreset>(numberOf(*value, "theme", 0));
    candidate.originalColors = boolOf(*value, "originalColors", false);
    candidate.direction = static_cast<PageDirection>(numberOf(*value, "direction", 0));
    candidate.fixedZoomPercent = static_cast<int>(numberOf(*value, "fixedZoomPercent", 100));
    candidate.comicLayout = static_cast<ComicLayout>(numberOf(*value, "comicLayout", 0));
    candidate.comicRtl = boolOf(*value, "comicRtl", false);
    candidate.comicCoverAlone = boolOf(*value, "comicCoverAlone", true);
    candidate.comicAutoCrop = boolOf(*value, "comicAutoCrop", false);
    candidate.comicShowOriginal = boolOf(*value, "comicShowOriginal", false);
    candidate.comicSafetyPermille = static_cast<int>(numberOf(*value, "comicSafetyPermille", 15));
    candidate.dailyGoalMinutes = static_cast<int>(numberOf(*value, "dailyGoalMinutes", 30));
    candidate.saveHistory = boolOf(*value, "saveHistory", true);
    normalizeSettings(candidate);
    settings_ = candidate;
  }
  if (const Value *list = root.find("books"); list && list->type == Value::Type::Array) {
    std::unordered_set<std::string> seen;
    for (const Value &item : list->array) {
      if (item.type != Value::Type::Object) continue;
      Book book;
      book.key = stringOf(item, "key");
      if (!validBookKey(book.key) || seen.count(book.key)) continue;
      book.sha256 = stringOf(item, "sha256");
      if (!validSha256(book.sha256) || book.key.substr(book.key.find(':') + 1) != book.sha256) continue;
      book.title = cleanSingleLine(stringOf(item, "title"), 1024);
      if (book.title.empty()) book.title = "未命名";
      book.author = cleanSingleLine(stringOf(item, "author"), 512);
      book.series = cleanSingleLine(stringOf(item, "series"), 512);
      book.seriesIndex = static_cast<int>(std::clamp<int64_t>(numberOf(item, "seriesIndex", 0), 0, 9999));
      if (const Value *tagList = item.find("tags"); tagList && tagList->type == Value::Type::Array) {
        std::vector<std::string> rawTags;
        rawTags.reserve(std::min(tagList->array.size(), kMaxBookTags));
        for (const Value &tv : tagList->array) {
          if (tv.type == Value::Type::String) rawTags.push_back(tv.string);
        }
        book.tags = cleanTags(rawTags);
      }
      book.format = stringOf(item, "format");
      if (formatFromId(book.format) == Format::Unknown) continue;
      int64_t bytes = numberOf(item, "bytes", 0);
      if (bytes <= 0 || static_cast<uint64_t>(bytes) > kMaxBookBytes) continue;
      book.bytes = static_cast<uint64_t>(bytes);
      book.sdkId = numberOf(item, "sdkId", 0);
      book.favorite = boolOf(item, "favorite", false);
      book.metaEdited = boolOf(item, "metaEdited", false);
      int64_t metaTs = numberOf(item, "metaUpdatedAt", 0);
      book.metaUpdatedAt = metaTs > 0 ? static_cast<uint64_t>(metaTs) : 0;
      int64_t added = numberOf(item, "addedAt", 0);
      int64_t opened = numberOf(item, "lastOpenedAt", 0);
      book.addedAt = added > 0 ? static_cast<uint64_t>(added) : 0;
      book.lastOpenedAt = opened > 0 ? static_cast<uint64_t>(opened) : 0;
      book.page = static_cast<int>(std::clamp<int64_t>(numberOf(item, "page", 0), 0, 200000));
      book.totalPages = static_cast<int>(std::clamp<int64_t>(numberOf(item, "totalPages", 0), 0, 200000));
      book.progressPermille = static_cast<int>(std::clamp<int64_t>(numberOf(item, "progressPermille", 0), 0, 1000));
      book.finished = boolOf(item, "finished", false);
      if (book.totalPages > 0 && book.page >= book.totalPages) book.page = book.totalPages - 1;
      book.isFlow = boolOf(item, "isFlow", false);
      book.flowPart = static_cast<int>(std::clamp<int64_t>(numberOf(item, "flowPart", -1), -1, 100000));
      int64_t flowOff = numberOf(item, "flowOffset", 0);
      book.flowOffset = flowOff > 0 ? std::min<uint64_t>(static_cast<uint64_t>(flowOff), kMaxFlowOffsetBytes) : 0;
      book.rotation = static_cast<int>(std::clamp<int64_t>(numberOf(item, "rotation", 0), 0, 3));
      book.fraction = microsToFloat(numberOf(item, "fractionMicros", 500000), 0.0f, 1.0f);
      book.ratio = microsToFloat(numberOf(item, "ratioMicros", 1000000), 0.1f, 8.0f);
      book.pan = microsToFloat(numberOf(item, "panMicros", 500000), 0.0f, 1.0f);
      book.zoomMode = static_cast<int>(std::clamp<int64_t>(numberOf(item, "zoomMode", 1), 0, 2));
      int64_t readingTs = numberOf(item, "readingUpdatedAt", 0);
      book.readingUpdatedAt = readingTs > 0 ? static_cast<uint64_t>(readingTs) : 0;
      seen.insert(book.key);
      books_.push_back(std::move(book));
    }
  }
  if (const Value *list = root.find("annotations"); list && list->type == Value::Type::Array) {
    std::unordered_set<std::string> seen;
    for (const Value &item : list->array) {
      if (annotations_.size() >= kMaxAnnotations) break;
      if (item.type != Value::Type::Object) continue;
      Annotation annotation;
      annotation.id = cleanSingleLine(stringOf(item, "id"), 64);
      if (annotation.id.empty() || seen.count(annotation.id)) continue;
      annotation.bookKey = stringOf(item, "bookKey");
      if (!validBookKey(annotation.bookKey)) continue;
      int kind = static_cast<int>(numberOf(item, "kind", 0));
      if (kind < 0 || kind > 3) continue;
      annotation.kind = static_cast<AnnotationKind>(kind);
      annotation.color = static_cast<int>(std::clamp<int64_t>(numberOf(item, "color", 0), 0, 4));
      annotation.page = static_cast<int>(std::clamp<int64_t>(numberOf(item, "page", 0), 0, 200000));
      annotation.endPage = static_cast<int>(std::clamp<int64_t>(numberOf(item, "endPage", annotation.page), annotation.page, 200000));
      annotation.start = std::max<int64_t>(0, numberOf(item, "start", 0));
      annotation.end = std::max<int64_t>(annotation.start, numberOf(item, "end", annotation.start));
      annotation.isFlow = boolOf(item, "isFlow", false);
      annotation.quoteRedacted = boolOf(item, "quoteRedacted", false);
      annotation.part = static_cast<int>(std::clamp<int64_t>(numberOf(item, "part", -1), -1, 100000));
      int64_t bs = numberOf(item, "byteStart", 0);
      int64_t be = numberOf(item, "byteEnd", bs);
      annotation.byteStart = bs > 0 ? std::min<uint64_t>(static_cast<uint64_t>(bs), kMaxFlowOffsetBytes) : 0;
      annotation.byteEnd = be > 0 ? std::clamp<uint64_t>(static_cast<uint64_t>(be), annotation.byteStart, kMaxFlowOffsetBytes) : annotation.byteStart;
      int64_t cs = numberOf(item, "charStart", 0);
      int64_t ce = numberOf(item, "charEnd", cs);
      annotation.charStart = cs > 0 ? std::min<uint64_t>(static_cast<uint64_t>(cs), kMaxFlowOffsetBytes) : 0;
      annotation.charEnd = ce > 0 ? std::clamp<uint64_t>(static_cast<uint64_t>(ce), annotation.charStart, kMaxFlowOffsetBytes) : annotation.charStart;
      annotation.pageLabel = stringOf(item, "pageLabel");
      annotation.chapter = stringOf(item, "chapter");
      annotation.prefix = stringOf(item, "prefix");
      annotation.suffix = stringOf(item, "suffix");
      annotation.spans = parseSpansJson(item.find("spans"));
      annotation.quote = stringOf(item, "quote");
      annotation.note = stringOf(item, "note");
      sanitizeAnnotationFields(annotation);
      annotation.sdkNoteId = numberOf(item, "sdkNoteId", 0);
      int64_t created = numberOf(item, "createdAt", 0);
      int64_t updated = numberOf(item, "updatedAt", created);
      annotation.createdAt = created > 0 ? static_cast<uint64_t>(created) : 0;
      annotation.updatedAt = updated > 0 ? static_cast<uint64_t>(updated) : annotation.createdAt;
      seen.insert(annotation.id);
      annotations_.push_back(std::move(annotation));
    }
  }
  annotationSequence_ = annotations_.size() + 1;
  return true;
}

bool DataStore::save(std::string *error) {
  Value settings = Value::makeObject({
      {"fontPoint", Value::makeInt(settings_.fontPoint)},
      {"linePercent", Value::makeInt(settings_.linePercent)},
      {"paragraphPoint", Value::makeInt(settings_.paragraphPoint)},
      {"marginPoint", Value::makeInt(settings_.marginPoint)},
      {"theme", Value::makeInt(static_cast<int>(settings_.theme))},
      {"originalColors", Value::makeBool(settings_.originalColors)},
      {"direction", Value::makeInt(static_cast<int>(settings_.direction))},
      {"fixedZoomPercent", Value::makeInt(settings_.fixedZoomPercent)},
      {"comicLayout", Value::makeInt(static_cast<int>(settings_.comicLayout))},
      {"comicRtl", Value::makeBool(settings_.comicRtl)},
      {"comicCoverAlone", Value::makeBool(settings_.comicCoverAlone)},
      {"comicAutoCrop", Value::makeBool(settings_.comicAutoCrop)},
      {"comicShowOriginal", Value::makeBool(settings_.comicShowOriginal)},
      {"comicSafetyPermille", Value::makeInt(settings_.comicSafetyPermille)},
      {"dailyGoalMinutes", Value::makeInt(settings_.dailyGoalMinutes)},
      {"saveHistory", Value::makeBool(settings_.saveHistory)},
  });
  Value books = Value::makeArray();
  for (const auto &book : books_) books.array.push_back(bookJson(book));
  Value annotations = Value::makeArray();
  for (const auto &annotation : annotations_) annotations.array.push_back(annotationJson(annotation));
  Value root = Value::makeObject({
      {"version", Value::makeInt(1)},
      {"app", Value::makeString("EXReader 2.0")},
      {"settings", std::move(settings)},
      {"books", std::move(books)},
      {"annotations", std::move(annotations)},
  });
  const std::string text = json::stringify(root, true);
  // load() rejects anything larger, so keep the previous readable file instead.
  if (text.size() > kMaxStateBytes) {
    if (error) *error = "书库与批注数据超过 16 MB 上限，新修改未保存，原文件未改动；请删减部分批注后重试";
    return false;
  }
  if (!atomicWrite(directory_ / "client-state.json", text, error)) return false;
  dirty_ = false;
  return true;
}

bool DataStore::setSettings(const ReaderSettings &value, std::string *error) {
  ReaderSettings next = value;
  normalizeSettings(next);
  settings_ = next;
  dirty_ = true;
  return save(error);
}

Book *DataStore::findBook(const std::string &key) {
  for (auto &book : books_) {
    if (book.key == key) return &book;
  }
  return nullptr;
}

const Book *DataStore::findBook(const std::string &key) const {
  for (const auto &book : books_) {
    if (book.key == key) return &book;
  }
  return nullptr;
}

Book &DataStore::upsertBook(const std::string &sha256In, const std::string &title,
                            const std::string &author, const std::string &format,
                            uint64_t bytes, int64_t sdkId, uint64_t nowMs) {
  std::string sha = lowerAscii(trimText(sha256In));
  if (!validSha256(sha)) throw std::invalid_argument("书籍内容校验值无效");
  std::string fmt = lowerAscii(trimText(format));
  if (formatFromId(fmt) == Format::Unknown) throw std::invalid_argument("不支持的书籍格式");
  if (bytes == 0 || bytes > kMaxBookBytes) throw std::invalid_argument("书籍大小无效");
  std::string key = fmt + ":" + sha;
  std::string cleanTitle = cleanSingleLine(title, 1024);
  if (cleanTitle.empty()) cleanTitle = "未命名";
  std::string cleanAuthor = cleanSingleLine(author, 512);
  Book *existing = findBook(key);
  if (existing) {
    if (existing->title.empty()) existing->title = cleanTitle;
    if (existing->author.empty()) existing->author = cleanAuthor;
    existing->bytes = bytes;
    if (sdkId > 0) existing->sdkId = sdkId;
    dirty_ = true;
    return *existing;
  }
  Book book;
  book.key = key;
  book.sha256 = sha;
  book.title = cleanTitle;
  book.author = cleanAuthor;
  book.format = fmt;
  book.bytes = bytes;
  book.sdkId = sdkId;
  book.addedAt = nowMs > 0 ? nowMs : 1;
  books_.push_back(std::move(book));
  dirty_ = true;
  return books_.back();
}

bool DataStore::removeBook(const std::string &key) {
  bool removed = false;
  auto it = std::remove_if(books_.begin(), books_.end(), [&](const Book &book) {
    if (book.key == key) {
      removed = true;
      return true;
    }
    return false;
  });
  if (!removed) return false;
  books_.erase(it, books_.end());
  annotations_.erase(
      std::remove_if(annotations_.begin(), annotations_.end(),
                     [&](const Annotation &annotation) { return annotation.bookKey == key; }),
      annotations_.end());
  dirty_ = true;
  return true;
}

bool DataStore::setFavorite(const std::string &key, bool favorite, uint64_t nowMs) {
  Book *book = findBook(key);
  if (!book) return false;
  if (book->favorite != favorite) {
    book->favorite = favorite;
    if (nowMs > 0) book->metaUpdatedAt = nowMs;
    dirty_ = true;
  }
  return true;
}

bool DataStore::updateBookMeta(const std::string &key, const std::string &title,
                               const std::string &author, uint64_t nowMs) {
  Book *book = findBook(key);
  if (!book) return false;
  std::string cleanTitle = cleanSingleLine(title, 1024);
  if (cleanTitle.empty()) throw std::invalid_argument("书名不能为空");
  std::string cleanAuthor = cleanSingleLine(author, 512);
  bool changed = (book->title != cleanTitle || book->author != cleanAuthor || !book->metaEdited);
  book->title = cleanTitle;
  book->author = cleanAuthor;
  book->metaEdited = true;
  if (changed && nowMs > 0) book->metaUpdatedAt = nowMs;
  dirty_ = true;
  return true;
}

bool DataStore::updateBookDetails(const std::string &key, const std::string &title,
                                  const std::string &author, const std::string &series,
                                  int seriesIndex, const std::vector<std::string> &tags,
                                  bool metaEdited, uint64_t nowMs) {
  Book *book = findBook(key);
  if (!book) return false;
  std::string cleanTitle = cleanSingleLine(title, 1024);
  if (cleanTitle.empty()) throw std::invalid_argument("书名不能为空");
  std::string cleanAuthor = cleanSingleLine(author, 512);
  std::string cleanSeries = cleanSingleLine(series, 512);
  int cleanIdx = std::clamp(seriesIndex, 0, 9999);
  std::vector<std::string> sanitizedTags = cleanTags(tags);
  bool changed = (book->title != cleanTitle || book->author != cleanAuthor ||
                  book->series != cleanSeries || book->seriesIndex != cleanIdx ||
                  book->tags != sanitizedTags || book->metaEdited != metaEdited);
  book->title = std::move(cleanTitle);
  book->author = std::move(cleanAuthor);
  book->series = std::move(cleanSeries);
  book->seriesIndex = cleanIdx;
  book->tags = std::move(sanitizedTags);
  book->metaEdited = metaEdited;
  if (changed && nowMs > 0) book->metaUpdatedAt = nowMs;
  dirty_ = true;
  return true;
}

bool DataStore::updateProgress(const std::string &key, int page, int totalPages,
                               int progressPermille, bool finished, uint64_t nowMs) {
  Book *book = findBook(key);
  if (!book) return false;
  totalPages = std::max(0, totalPages);
  page = std::max(0, page);
  if (totalPages > 0) page = std::min(page, totalPages - 1);
  if (totalPages > 0 && progressPermille <= 0)
    progressPermille = static_cast<int>((static_cast<int64_t>(page) + 1) * 1000 / totalPages);
  int clampedPermille = std::clamp(progressPermille, 0, 1000);
  bool changed = (book->page != page || book->totalPages != totalPages ||
                  book->finished != finished);
  book->page = page;
  book->totalPages = totalPages;
  book->progressPermille = clampedPermille;
  book->finished = finished;
  if (nowMs > 0) {
    book->lastOpenedAt = nowMs;
    if (!book->isFlow && (changed || book->readingUpdatedAt == 0)) {
      book->readingUpdatedAt = nowMs;
    }
  }
  dirty_ = true;
  return true;
}

bool DataStore::updateFlowProgress(const std::string &key, int part, uint64_t offset,
                                   int displayPage, int progressPermille, bool finished,
                                   uint64_t nowMs) {
  Book *book = findBook(key);
  if (!book) return false;
  if (part < 0 || part > 100000) throw std::invalid_argument("章节编号无效");
  uint64_t clampedOffset = std::min<uint64_t>(offset, kMaxFlowOffsetBytes);
  int nextPage = std::max(0, displayPage);
  int nextPermille = std::clamp(progressPermille, 0, 1000);
  bool flowChanged = (!book->isFlow || book->flowPart != part || book->flowOffset != clampedOffset ||
                      book->finished != finished);
  book->isFlow = true;
  book->flowPart = part;
  book->flowOffset = clampedOffset;
  book->page = nextPage;
  book->progressPermille = nextPermille;
  book->finished = finished;
  if (nowMs > 0) {
    book->lastOpenedAt = nowMs;
    if (flowChanged || book->readingUpdatedAt == 0) {
      book->readingUpdatedAt = nowMs;
    }
  }
  dirty_ = true;
  return true;
}

bool DataStore::updateFixedViewState(const std::string &key, int rotation, float fraction,
                                     float ratio, float pan, int zoomMode,
                                     uint64_t nowMs) {
  Book *book = findBook(key);
  if (!book) return false;
  int nextRot = std::clamp(rotation, 0, 3);
  float nextFrac = std::isfinite(fraction) ? std::clamp(fraction, 0.0f, 1.0f) : 0.5f;
  float nextRatio = std::isfinite(ratio) ? std::clamp(ratio, 0.1f, 8.0f) : 1.0f;
  float nextPan = std::isfinite(pan) ? std::clamp(pan, 0.0f, 1.0f) : 0.5f;
  int nextZoom = std::clamp(zoomMode, 0, 2);
  bool changed = (book->rotation != nextRot ||
                  floatToMicros(book->fraction, 0.0f, 1.0f) != floatToMicros(nextFrac, 0.0f, 1.0f) ||
                  floatToMicros(book->ratio, 0.1f, 8.0f) != floatToMicros(nextRatio, 0.1f, 8.0f) ||
                  floatToMicros(book->pan, 0.0f, 1.0f) != floatToMicros(nextPan, 0.0f, 1.0f) ||
                  book->zoomMode != nextZoom);
  book->rotation = nextRot;
  book->fraction = nextFrac;
  book->ratio = nextRatio;
  book->pan = nextPan;
  book->zoomMode = nextZoom;
  if (changed && nowMs > 0 && !book->isFlow) {
    book->readingUpdatedAt = nowMs;
  }
  dirty_ = true;
  return true;
}

std::vector<Book> DataStore::shelf(int filter, int sort, bool ascending,
                                   const std::string &query) const {
  std::string needle = lowerAscii(trimText(query));
  auto matches = [&](const Book &book) {
    if (needle.empty()) return true;
    std::string title = lowerAscii(book.title);
    std::string author = lowerAscii(book.author);
    if (title.find(needle) != std::string::npos ||
        author.find(needle) != std::string::npos ||
        book.format.find(needle) != std::string::npos ||
        lowerAscii(book.series).find(needle) != std::string::npos) {
      return true;
    }
    for (const auto &tag : book.tags) {
      if (lowerAscii(tag).find(needle) != std::string::npos) return true;
    }
    return false;
  };
  auto reading = [](const Book &book) {
    bool started = book.lastOpenedAt > 0 || book.page > 0 || book.progressPermille > 0;
    bool done = book.finished || (book.totalPages > 0 && book.page + 1 >= book.totalPages && started);
    return started && !done;
  };
  auto finished = [](const Book &book) {
    bool started = book.lastOpenedAt > 0 || book.progressPermille > 0;
    return book.finished || (book.totalPages > 0 && book.page + 1 >= book.totalPages && started);
  };
  std::vector<Book> result;
  for (const auto &book : books_) {
    if (!matches(book)) continue;
    bool keep = true;
    switch (filter) {
      case 1: keep = reading(book); break;
      case 2: keep = book.favorite; break;
      case 3: keep = finished(book); break;
      default: keep = true; break;
    }
    if (keep) result.push_back(book);
  }
  auto lowerTitle = [](const Book &a, const Book &b) {
    std::string ta = lowerAscii(a.title), tb = lowerAscii(b.title);
    if (ta != tb) return ta < tb;
    return a.key < b.key;
  };
  auto compare = [&](const Book &a, const Book &b) {
    switch (sort) {
      case 0:
        if (a.lastOpenedAt != b.lastOpenedAt) return a.lastOpenedAt < b.lastOpenedAt ? -1 : 1;
        if (a.addedAt != b.addedAt) return a.addedAt < b.addedAt ? -1 : 1;
        return lowerTitle(a, b) ? -1 : (lowerTitle(b, a) ? 1 : 0);
      case 1:
        if (a.addedAt != b.addedAt) return a.addedAt < b.addedAt ? -1 : 1;
        return lowerTitle(a, b) ? -1 : (lowerTitle(b, a) ? 1 : 0);
      case 2:
        return lowerTitle(a, b) ? -1 : (lowerTitle(b, a) ? 1 : 0);
      case 3:
        if (a.progressPermille != b.progressPermille)
          return a.progressPermille < b.progressPermille ? -1 : 1;
        if (a.lastOpenedAt != b.lastOpenedAt) return a.lastOpenedAt < b.lastOpenedAt ? -1 : 1;
        return lowerTitle(a, b) ? -1 : (lowerTitle(b, a) ? 1 : 0);
      default:
        return lowerTitle(a, b) ? -1 : (lowerTitle(b, a) ? 1 : 0);
    }
  };
  std::stable_sort(result.begin(), result.end(), [&](const Book &a, const Book &b) {
    int order = compare(a, b);
    return ascending ? order < 0 : order > 0;
  });
  return result;
}

const Annotation *DataStore::findAnnotation(const std::string &id) const {
  for (const auto &annotation : annotations_) {
    if (annotation.id == id) return &annotation;
  }
  return nullptr;
}

std::string DataStore::addAnnotation(const Annotation &input, uint64_t nowMs) {
  if (!validBookKey(input.bookKey)) throw std::invalid_argument("批注所属书籍无效");
  if (annotations_.size() >= kMaxAnnotations) throw std::invalid_argument("批注数量已达到上限");
  int kind = static_cast<int>(input.kind);
  if (kind < 0 || kind > 3) throw std::invalid_argument("批注类型无效");
  if (input.page < 0 || input.start < 0 || input.end < input.start)
    throw std::invalid_argument("批注位置无效");
  if (hasNul(input.quote) || hasNul(input.note)) throw std::invalid_argument("批注包含不支持的字符");
  if (!isValidUtf8(input.quote) || !isValidUtf8(input.note))
    throw std::invalid_argument("批注文字编码无效");
  size_t perBook = 0;
  for (const auto &existing : annotations_) if (existing.bookKey == input.bookKey) ++perBook;
  if (perBook >= 4096) throw std::invalid_argument("本书批注数量已达到上限");
  Annotation annotation = input;
  sanitizeAnnotationFields(annotation);
  if (annotation.id.empty()) {
    char buffer[64];
    std::snprintf(buffer, sizeof(buffer), "n-%llx-%llx",
                  static_cast<unsigned long long>(nowMs),
                  static_cast<unsigned long long>(annotationSequence_++));
    annotation.id = buffer;
  } else {
    annotation.id = cleanSingleLine(annotation.id, 64);
    if (annotation.id.empty()) throw std::invalid_argument("批注标识无效");
    if (findAnnotation(annotation.id)) throw std::invalid_argument("批注标识已存在");
  }
  annotation.createdAt = annotation.createdAt ? annotation.createdAt : nowMs;
  annotation.updatedAt = nowMs ? nowMs : annotation.createdAt;
  annotations_.push_back(std::move(annotation));
  dirty_ = true;
  return annotations_.back().id;
}

bool DataStore::upsertAnnotation(const Annotation &input, uint64_t nowMs) {
  if (input.id.empty()) {
    addAnnotation(input, nowMs);
    return true;
  }
  std::string cleanId = cleanSingleLine(input.id, 64);
  if (cleanId.empty()) throw std::invalid_argument("批注标识无效");
  for (auto &existing : annotations_) {
    if (existing.id != cleanId) continue;
    if (!validBookKey(input.bookKey)) throw std::invalid_argument("批注所属书籍无效");
    int kind = static_cast<int>(input.kind);
    if (kind < 0 || kind > 3) throw std::invalid_argument("批注类型无效");
    if (input.page < 0 || input.start < 0 || input.end < input.start)
      throw std::invalid_argument("批注位置无效");
    if (hasNul(input.quote) || hasNul(input.note) || hasNul(input.prefix) || hasNul(input.suffix))
      throw std::invalid_argument("批注包含不支持的字符");
    if (!isValidUtf8(input.quote) || !isValidUtf8(input.note) ||
        !isValidUtf8(input.prefix) || !isValidUtf8(input.suffix))
      throw std::invalid_argument("批注文字编码无效");
    bool stickyRedacted = existing.quoteRedacted || input.quoteRedacted;
    uint64_t createdAt = existing.createdAt ? existing.createdAt : (input.createdAt ? input.createdAt : nowMs);
    Annotation next = input;
    next.id = cleanId;
    next.quoteRedacted = stickyRedacted;
    next.createdAt = createdAt;
    next.updatedAt = nowMs ? nowMs : (input.updatedAt ? input.updatedAt : existing.updatedAt);
    if (next.sdkNoteId == 0 && existing.sdkNoteId > 0) next.sdkNoteId = existing.sdkNoteId;
    sanitizeAnnotationFields(next);
    existing = std::move(next);
    dirty_ = true;
    return true;
  }
  addAnnotation(input, nowMs);
  return true;
}

bool DataStore::updateAnnotation(const std::string &id, int color, const std::string &note,
                                 uint64_t nowMs, bool replaceNote) {
  for (auto &annotation : annotations_) {
    if (annotation.id != id) continue;
    annotation.color = std::clamp(color, 0, 4);
    if (replaceNote) {
      if (hasNul(note) || !isValidUtf8(note)) throw std::invalid_argument("笔记文字编码无效");
      annotation.note = cleanMultiline(note, kMaxAnnotationNoteBytes);
    }
    if (annotation.quoteRedacted) {
      annotation.quote.clear();
      annotation.prefix.clear();
      annotation.suffix.clear();
    }
    annotation.updatedAt = nowMs ? nowMs : annotation.updatedAt;
    dirty_ = true;
    return true;
  }
  return false;
}

bool DataStore::setAnnotationRedacted(const std::string &id, uint64_t nowMs) {
  for (auto &annotation : annotations_) {
    if (annotation.id != id) continue;
    bool changed = !annotation.quoteRedacted || !annotation.quote.empty() ||
                   !annotation.prefix.empty() || !annotation.suffix.empty();
    annotation.quoteRedacted = true;
    annotation.quote.clear();
    annotation.prefix.clear();
    annotation.suffix.clear();
    if (changed && nowMs > 0) annotation.updatedAt = nowMs;
    dirty_ = true;
    return true;
  }
  return false;
}

bool DataStore::removeAnnotation(const std::string &id) {
  auto before = annotations_.size();
  annotations_.erase(
      std::remove_if(annotations_.begin(), annotations_.end(),
                     [&](const Annotation &annotation) { return annotation.id == id; }),
      annotations_.end());
  if (annotations_.size() == before) return false;
  dirty_ = true;
  return true;
}

std::vector<Annotation> DataStore::annotationsFor(const std::string &bookKey) const {
  std::vector<Annotation> result;
  for (const auto &annotation : annotations_) {
    if (annotation.bookKey == bookKey) result.push_back(annotation);
  }
  std::sort(result.begin(), result.end(), [](const Annotation &a, const Annotation &b) {
    if (a.page != b.page) return a.page < b.page;
    if (a.start != b.start) return a.start < b.start;
    if (a.createdAt != b.createdAt) return a.createdAt < b.createdAt;
    return a.id < b.id;
  });
  return result;
}

std::string DataStore::exportAnnotationsMarkdown(const std::string &bookKey,
                                                 const std::string &title) const {
  const Book *book = findBook(bookKey);
  std::string bookTitle = cleanSingleLine(title, 1024);
  if (bookTitle.empty()) bookTitle = book ? book->title : "未命名";
  auto list = annotationsFor(bookKey);
  std::ostringstream out;
  out << "# EXReader 2.0 批注与书签\n\n";
  out << "- 书籍：" << bookTitle << "\n";
  out << "- 标识：" << bookKey << "\n";
  out << "- 条目：" << list.size() << "\n\n";
  if (list.empty()) out << "_本书暂无书签或批注。_\n";
  for (const auto &item : list) {
    out << "## " << annotationKindLabel(item.kind) << " · 第 " << (item.page + 1) << " 页";
    if (item.kind == AnnotationKind::Highlight || item.kind == AnnotationKind::Note)
      out << " · " << annotationColorLabel(item.color);
    out << "\n\n";
    if (!item.quote.empty()) {
      std::istringstream lines(item.quote);
      std::string line;
      while (std::getline(lines, line)) out << "> " << line << "\n";
      out << "\n";
    }
    if (!item.note.empty()) {
      if (item.kind == AnnotationKind::Bookmark) out << "备注：" << item.note << "\n\n";
      else out << "笔记：" << item.note << "\n\n";
    }
    if (!item.quote.empty() && item.note.empty() && item.kind != AnnotationKind::Bookmark)
      out << "\n";
  }
  return out.str();
}

std::string DataStore::exportAnnotationsJson(const std::string &bookKey,
                                             const std::string &title) const {
  const Book *book = findBook(bookKey);
  std::string bookTitle = cleanSingleLine(title, 1024);
  if (bookTitle.empty()) bookTitle = book ? book->title : "未命名";
  auto list = annotationsFor(bookKey);
  Value items = Value::makeArray();
  for (const auto &item : list) {
    items.array.push_back(Value::makeObject({
        {"id", Value::makeString(item.id)},
        {"kind", Value::makeString(annotationKindLabel(item.kind))},
        {"kindCode", Value::makeInt(static_cast<int>(item.kind))},
        {"color", Value::makeString(annotationColorLabel(item.color))},
        {"page", Value::makeInt(item.page + 1)},
        {"endPage", Value::makeInt(std::max(item.page, item.endPage) + 1)},
        {"start", Value::makeInt(item.start)},
        {"end", Value::makeInt(item.end)},
        {"isFlow", Value::makeBool(item.isFlow)},
        {"quoteRedacted", Value::makeBool(item.quoteRedacted)},
        {"part", Value::makeInt(item.part)},
        {"byteStart", Value::makeInt(static_cast<int64_t>(item.byteStart))},
        {"byteEnd", Value::makeInt(static_cast<int64_t>(item.byteEnd))},
        {"charStart", Value::makeInt(static_cast<int64_t>(item.charStart))},
        {"charEnd", Value::makeInt(static_cast<int64_t>(item.charEnd))},
        {"pageLabel", Value::makeString(item.pageLabel)},
        {"chapter", Value::makeString(item.chapter)},
        {"quote", Value::makeString(item.quoteRedacted ? std::string{} : item.quote)},
        {"note", Value::makeString(item.note)},
        {"createdAt", Value::makeInt(static_cast<int64_t>(item.createdAt))},
        {"updatedAt", Value::makeInt(static_cast<int64_t>(item.updatedAt))},
    }));
  }
  Value root = Value::makeObject({
      {"schema", Value::makeString("exreader2-annotations-v1")},
      {"bookKey", Value::makeString(bookKey)},
      {"title", Value::makeString(bookTitle)},
      {"items", std::move(items)},
  });
  return json::stringify(root, true);
}

StatsStore::StatsStore(std::filesystem::path directory) : directory_(std::move(directory)) {}

bool StatsStore::parseDateKey(const std::string &key, int &year, int &month, int &day) {
  return parseDateKeyInts(key, year, month, day);
}

std::string StatsStore::localDateKey(int64_t epochMs, int tzOffsetMinutes) {
  constexpr int64_t kDayMs = 86400000LL;
  int64_t shifted = epochMs + static_cast<int64_t>(tzOffsetMinutes) * 60000LL;
  int64_t days = shifted >= 0 ? shifted / kDayMs : (shifted - kDayMs + 1) / kDayMs;
  return dateKeyFromIndex(days);
}

std::string StatsStore::addDays(const std::string &key, int days) {
  int64_t index = dateKeyIndex(key);
  if (index == std::numeric_limits<int64_t>::min()) return "";
  return dateKeyFromIndex(index + days);
}

int StatsStore::heatmapLevel(uint64_t seconds, int goalMinutes) {
  if (seconds == 0) return 0;
  uint64_t goalSeconds = static_cast<uint64_t>(std::clamp(goalMinutes, 5, 600)) * 60ull;
  if (seconds >= goalSeconds) return 4;
  if (seconds * 4 >= goalSeconds * 2) return 3;
  if (seconds * 4 >= goalSeconds) return 2;
  return 1;
}

std::string StatsStore::formatDuration(uint64_t seconds) {
  if (seconds < 60) return std::to_string(seconds) + " 秒";
  uint64_t minutes = seconds / 60;
  if (minutes < 60) return std::to_string(minutes) + " 分钟";
  uint64_t hours = minutes / 60;
  uint64_t rem = minutes % 60;
  if (rem == 0) return std::to_string(hours) + " 小时";
  return std::to_string(hours) + " 小时 " + std::to_string(rem) + " 分钟";
}

bool StatsStore::load(std::string *error) {
  goalMinutes_ = 30;
  days_.clear();
  books_.clear();
  corruptOnLoad_ = false;
  dirty_ = false;
  auto path = directory_ / "stats.json";
  std::error_code ec;
  if (!std::filesystem::exists(path, ec)) return true;
  auto markCorrupt = [&](const std::string &reason) {
    corruptOnLoad_ = true;
    backupCorrupt(path, "stats");
    if (error) *error = reason;
    goalMinutes_ = 30;
    days_.clear();
    books_.clear();
    return false;
  };
  std::string text;
  if (!readBounded(path, kMaxStatsBytes, text)) return markCorrupt("阅读统计数据无法读取");
  Value root;
  std::string parseError;
  if (!json::parse(text, root, &parseError) || root.type != Value::Type::Object)
    return markCorrupt("阅读统计文件格式错误");
  if (numberOf(root, "version", 0) != 1) return markCorrupt("阅读统计版本不受支持");
  goalMinutes_ = static_cast<int>(std::clamp<int64_t>(numberOf(root, "dailyGoalMinutes", 30), 5, 600));
  if (const Value *days = root.find("days"); days && days->type == Value::Type::Object) {
    for (const auto &entry : days->object) {
      int y = 0, m = 0, d = 0;
      if (!parseDateKeyInts(entry.first, y, m, d)) continue;
      if (entry.second.type != Value::Type::Object) continue;
      DayStats day;
      day.seconds = static_cast<uint64_t>(std::clamp<int64_t>(numberOf(entry.second, "seconds", 0), 0, 172800));
      day.pageTurns = static_cast<int>(std::clamp<int64_t>(numberOf(entry.second, "pageTurns", 0), 0, 1000000));
      day.sessions = static_cast<int>(std::clamp<int64_t>(numberOf(entry.second, "sessions", 0), 0, 100000));
      if (day.seconds == 0 && day.pageTurns == 0 && day.sessions == 0) continue;
      days_[entry.first] = day;
    }
  }
  if (const Value *books = root.find("books"); books && books->type == Value::Type::Object) {
    for (const auto &entry : books->object) {
      if (entry.second.type != Value::Type::Object) continue;
      BookStats book;
      book.bookKey = cleanSingleLine(entry.first, 256);
      book.title = cleanSingleLine(stringOf(entry.second, "title"), 1024);
      book.format = cleanSingleLine(stringOf(entry.second, "format"), 16);
      book.totalPages = static_cast<int>(std::clamp<int64_t>(numberOf(entry.second, "totalPages", 0), 0, 200000));
      book.lastPage = static_cast<int>(std::clamp<int64_t>(numberOf(entry.second, "lastPage", 0), 0, 200000));
      book.maxPage = static_cast<int>(std::clamp<int64_t>(numberOf(entry.second, "maxPage", 0), 0, 200000));
      if (book.maxPage < book.lastPage) book.maxPage = book.lastPage;
      if (book.totalPages > 0) {
        book.lastPage = std::min(book.lastPage, book.totalPages - 1);
        book.maxPage = std::min(book.maxPage, book.totalPages - 1);
      }
      book.seconds = static_cast<uint64_t>(std::max<int64_t>(0, numberOf(entry.second, "seconds", 0)));
      book.pageTurns = static_cast<int>(std::clamp<int64_t>(numberOf(entry.second, "pageTurns", 0), 0, 100000000));
      book.firstDate = stringOf(entry.second, "firstDate");
      book.lastDate = stringOf(entry.second, "lastDate");
      int y = 0, m = 0, d = 0;
      if (!parseDateKeyInts(book.firstDate, y, m, d)) book.firstDate.clear();
      if (!parseDateKeyInts(book.lastDate, y, m, d)) book.lastDate.clear();
      book.lastMs = static_cast<uint64_t>(std::max<int64_t>(0, numberOf(entry.second, "lastMs", 0)));
      books_[book.bookKey] = std::move(book);
    }
  }
  return true;
}

bool StatsStore::save(std::string *error) {
  Value days = Value::makeObject();
  for (const auto &entry : days_) {
    days.object.emplace_back(entry.first, Value::makeObject({
        {"seconds", Value::makeInt(static_cast<int64_t>(entry.second.seconds))},
        {"pageTurns", Value::makeInt(entry.second.pageTurns)},
        {"sessions", Value::makeInt(entry.second.sessions)},
    }));
  }
  Value books = Value::makeObject();
  for (const auto &entry : books_) {
    const auto &book = entry.second;
    books.object.emplace_back(entry.first, Value::makeObject({
        {"title", Value::makeString(book.title)},
        {"format", Value::makeString(book.format)},
        {"totalPages", Value::makeInt(book.totalPages)},
        {"lastPage", Value::makeInt(book.lastPage)},
        {"maxPage", Value::makeInt(book.maxPage)},
        {"seconds", Value::makeInt(static_cast<int64_t>(book.seconds))},
        {"pageTurns", Value::makeInt(book.pageTurns)},
        {"firstDate", Value::makeString(book.firstDate)},
        {"lastDate", Value::makeString(book.lastDate)},
        {"lastMs", Value::makeInt(static_cast<int64_t>(book.lastMs))},
    }));
  }
  Value root = Value::makeObject({
      {"version", Value::makeInt(1)},
      {"app", Value::makeString("EXReader 2.0")},
      {"privacyNote", Value::makeString("仅保存本机聚合阅读时长与翻页统计，不保存正文、笔记、密码或搜索词。")},
      {"dailyGoalMinutes", Value::makeInt(goalMinutes_)},
      {"days", std::move(days)},
      {"books", std::move(books)},
  });
  if (!atomicWrite(directory_ / "stats.json", json::stringify(root, true), error)) return false;
  dirty_ = false;
  return true;
}

void StatsStore::setGoal(int minutes) {
  int next = std::clamp(minutes, 5, 600);
  if (next == goalMinutes_) return;
  goalMinutes_ = next;
  dirty_ = true;
}

bool StatsStore::addReading(const std::string &bookKeyIn, const std::string &titleIn,
                            const std::string &formatIn, int totalPages, int page,
                            uint64_t seconds, int pageTurns, uint64_t nowMs,
                            int tzOffsetMinutes) {
  std::string bookKey = cleanSingleLine(bookKeyIn, 256);
  if (bookKey.empty() || nowMs == 0) return false;
  seconds = std::min<uint64_t>(seconds, 86400ull);
  pageTurns = std::clamp(pageTurns, 0, 10000);
  if (seconds == 0 && pageTurns == 0) return true;
  totalPages = std::max(0, totalPages);
  page = std::max(0, page);
  if (totalPages > 0) page = std::min(page, totalPages - 1);
  std::string title = cleanSingleLine(titleIn, 1024);
  if (title.empty()) title = "未命名";
  std::string format = cleanSingleLine(formatIn, 16);
  std::string todayKey = localDateKey(static_cast<int64_t>(nowMs), tzOffsetMinutes);
  if (seconds > 0) {
    constexpr int64_t kDayMs = 86400000LL;
    int64_t start = static_cast<int64_t>(nowMs) - static_cast<int64_t>(seconds) * 1000LL;
    int64_t end = static_cast<int64_t>(nowMs);
    int64_t cursor = start;
    int guard = 0;
    while (cursor < end && guard++ < 8) {
      std::string key = localDateKey(cursor, tzOffsetMinutes);
      int64_t dayIndex = dateKeyIndex(key);
      int64_t nextMidnight = (dayIndex + 1) * kDayMs - static_cast<int64_t>(tzOffsetMinutes) * 60000LL;
      int64_t segmentEnd = std::min(end, nextMidnight);
      if (segmentEnd <= cursor) segmentEnd = end;
      uint64_t partMs = static_cast<uint64_t>(segmentEnd - cursor);
      uint64_t partSeconds = partMs / 1000ull;
      if (segmentEnd == end) partSeconds += (partMs % 1000ull >= 500ull ? 1ull : 0ull);
      if (partSeconds > 0) {
        DayStats &day = days_[key];
        bool first = day.seconds == 0;
        day.seconds += partSeconds;
        if (first) ++day.sessions;
      }
      cursor = segmentEnd;
    }
  }
  {
    DayStats &day = days_[todayKey];
    bool firstTurns = day.pageTurns == 0 && pageTurns > 0;
    day.pageTurns += pageTurns;
    if (firstTurns && day.sessions == 0) day.sessions = 1;
  }
  BookStats &book = books_[bookKey];
  book.bookKey = bookKey;
  book.title = title;
  if (!format.empty()) book.format = format;
  if (totalPages > 0) book.totalPages = totalPages;
  book.lastPage = page;
  book.maxPage = std::max(book.maxPage, page);
  if (book.totalPages > 0) {
    book.lastPage = std::min(book.lastPage, book.totalPages - 1);
    book.maxPage = std::min(book.maxPage, book.totalPages - 1);
  }
  book.seconds += seconds;
  book.pageTurns += pageTurns;
  if (book.firstDate.empty() || todayKey < book.firstDate) book.firstDate = todayKey;
  if (book.lastDate.empty() || todayKey > book.lastDate) book.lastDate = todayKey;
  if (nowMs > book.lastMs) book.lastMs = nowMs;
  dirty_ = true;
  return true;
}

void StatsStore::clear() {
  days_.clear();
  books_.clear();
  dirty_ = true;
}

StatsSummary StatsStore::summary(const std::string &todayKey) const {
  StatsSummary out;
  int year = 0, month = 0, day = 0;
  if (!parseDateKeyInts(todayKey, year, month, day)) return out;
  int64_t todayIndex = dateKeyIndex(todayKey);
  uint64_t goalSeconds = static_cast<uint64_t>(goalMinutes_) * 60ull;
  std::vector<int64_t> activeIndices;
  std::vector<int64_t> goalIndices;
  for (const auto &entry : days_) {
    const auto &stats = entry.second;
    out.totalSeconds += stats.seconds;
    out.totalPageTurns += stats.pageTurns;
    int64_t index = dateKeyIndex(entry.first);
    if (index == std::numeric_limits<int64_t>::min()) continue;
    int y = 0, m = 0, d = 0;
    if (!parseDateKeyInts(entry.first, y, m, d)) continue;
    if (index == todayIndex) {
      out.todaySeconds += stats.seconds;
      out.todayPageTurns += stats.pageTurns;
    }
    if (index <= todayIndex && index >= todayIndex - 6) out.weekSeconds += stats.seconds;
    if (y == year && m == month) out.monthSeconds += stats.seconds;
    bool active = stats.seconds >= 60 || stats.pageTurns >= 1;
    if (active) {
      ++out.activeDays;
      activeIndices.push_back(index);
    }
    if (stats.seconds >= goalSeconds) {
      ++out.goalDays;
      goalIndices.push_back(index);
    }
  }
  auto streaks = [&](std::vector<int64_t> &indices, int &current, int &longest) {
    std::sort(indices.begin(), indices.end());
    indices.erase(std::unique(indices.begin(), indices.end()), indices.end());
    longest = 0;
    int run = 0;
    for (size_t i = 0; i < indices.size(); ++i) {
      if (i == 0 || indices[i] == indices[i - 1] + 1) ++run;
      else run = 1;
      longest = std::max(longest, run);
    }
    current = 0;
    if (indices.empty()) return;
    size_t last = indices.size();
    while (last > 0 && indices[last - 1] > todayIndex) --last;
    if (last == 0) return;
    int64_t end = indices[last - 1];
    if (end < todayIndex - 1) return;
    current = 1;
    for (size_t i = last - 1; i > 0; --i) {
      if (indices[i - 1] == indices[i] - 1) ++current;
      else break;
    }
  };
  streaks(activeIndices, out.currentStreak, out.longestStreak);
  int unusedCurrent = 0;
  streaks(goalIndices, out.goalStreak, unusedCurrent);
  out.totalBooks = static_cast<int>(books_.size());
  return out;
}

std::string StatsStore::reportJson(int64_t nowMs, int tzOffsetMinutes) const {
  std::string todayKey = localDateKey(nowMs, tzOffsetMinutes);
  StatsSummary s = summary(todayKey);
  Value days = Value::makeArray();
  for (int offset = 29; offset >= 0; --offset) {
    std::string key = addDays(todayKey, -offset);
    auto found = days_.find(key);
    uint64_t seconds = found == days_.end() ? 0 : found->second.seconds;
    int turns = found == days_.end() ? 0 : found->second.pageTurns;
    days.array.push_back(Value::makeObject({
        {"date", Value::makeString(key)},
        {"seconds", Value::makeInt(static_cast<int64_t>(seconds))},
        {"pageTurns", Value::makeInt(turns)},
        {"level", Value::makeInt(heatmapLevel(seconds, goalMinutes_))},
    }));
  }
  std::vector<const BookStats *> sortedBooks;
  for (const auto &entry : books_) sortedBooks.push_back(&entry.second);
  std::sort(sortedBooks.begin(), sortedBooks.end(), [](const BookStats *a, const BookStats *b) {
    if (a->seconds != b->seconds) return a->seconds > b->seconds;
    if (a->lastMs != b->lastMs) return a->lastMs > b->lastMs;
    return a->bookKey < b->bookKey;
  });
  Value books = Value::makeArray();
  for (const auto *book : sortedBooks) {
    int permille = book->totalPages > 0
                       ? static_cast<int>((static_cast<int64_t>(book->maxPage) + 1) * 1000 / book->totalPages)
                       : 0;
    books.array.push_back(Value::makeObject({
        {"key", Value::makeString(book->bookKey)},
        {"title", Value::makeString(book->title)},
        {"format", Value::makeString(book->format)},
        {"seconds", Value::makeInt(static_cast<int64_t>(book->seconds))},
        {"pageTurns", Value::makeInt(book->pageTurns)},
        {"totalPages", Value::makeInt(book->totalPages)},
        {"lastPage", Value::makeInt(book->lastPage)},
        {"progressPermille", Value::makeInt(std::clamp(permille, 0, 1000))},
        {"lastDate", Value::makeString(book->lastDate)},
    }));
  }
  Value root = Value::makeObject({
      {"schema", Value::makeString("exreader2-stats-v1")},
      {"app", Value::makeString("EXReader 2.0")},
      {"generatedAt", Value::makeInt(nowMs)},
      {"today", Value::makeString(todayKey)},
      {"dailyGoalMinutes", Value::makeInt(goalMinutes_)},
      {"summary", Value::makeObject({
          {"totalSeconds", Value::makeInt(static_cast<int64_t>(s.totalSeconds))},
          {"todaySeconds", Value::makeInt(static_cast<int64_t>(s.todaySeconds))},
          {"weekSeconds", Value::makeInt(static_cast<int64_t>(s.weekSeconds))},
          {"monthSeconds", Value::makeInt(static_cast<int64_t>(s.monthSeconds))},
          {"totalPageTurns", Value::makeInt(s.totalPageTurns)},
          {"todayPageTurns", Value::makeInt(s.todayPageTurns)},
          {"activeDays", Value::makeInt(s.activeDays)},
          {"currentStreak", Value::makeInt(s.currentStreak)},
          {"longestStreak", Value::makeInt(s.longestStreak)},
          {"goalDays", Value::makeInt(s.goalDays)},
          {"goalStreak", Value::makeInt(s.goalStreak)},
          {"totalBooks", Value::makeInt(s.totalBooks)},
      })},
      {"days", std::move(days)},
      {"books", std::move(books)},
      {"privacyNote", Value::makeString("仅聚合统计；不包含正文、批注、搜索词、密码或本机路径。")},
  });
  return json::stringify(root, true);
}

std::string StatsStore::exportJson(int64_t nowMs, int tzOffsetMinutes) const {
  return reportJson(nowMs, tzOffsetMinutes);
}

std::string StatsStore::exportMarkdown(int64_t nowMs, int tzOffsetMinutes) const {
  std::string todayKey = localDateKey(nowMs, tzOffsetMinutes);
  StatsSummary s = summary(todayKey);
  std::ostringstream out;
  out << "# EXReader 2.0 阅读统计\n\n";
  out << "- 今日阅读：" << formatDuration(s.todaySeconds) << "\n";
  out << "- 累计阅读：" << formatDuration(s.totalSeconds) << "\n";
  out << "- 最近 7 天：" << formatDuration(s.weekSeconds) << "\n";
  out << "- 本月阅读：" << formatDuration(s.monthSeconds) << "\n";
  out << "- 累计翻页：" << s.totalPageTurns << " 次\n";
  out << "- 每日目标：" << goalMinutes_ << " 分钟\n";
  out << "- 连续阅读：" << s.currentStreak << " 天（最长 " << s.longestStreak << " 天）\n";
  out << "- 达标天数：" << s.goalDays << " 天（连续 " << s.goalStreak << " 天）\n\n";
  out << "## 最近 30 天\n\n| 日期 | 阅读时长 | 翻页 |\n| --- | --- | --- |\n";
  bool any = false;
  for (int offset = 29; offset >= 0; --offset) {
    std::string key = addDays(todayKey, -offset);
    auto found = days_.find(key);
    if (found == days_.end() || (found->second.seconds == 0 && found->second.pageTurns == 0)) continue;
    any = true;
    out << "| " << key << " | " << formatDuration(found->second.seconds)
        << " | " << found->second.pageTurns << " |\n";
  }
  if (!any) out << "| — | 暂无记录 | 0 |\n";
  out << "\n## 书籍\n\n";
  if (books_.empty()) {
    out << "_暂无阅读记录。_\n";
  } else {
    for (const auto &entry : books_) {
      const auto &book = entry.second;
      out << "- " << book.title << (book.format.empty() ? "" : "（" + book.format + "）")
          << "：" << formatDuration(book.seconds) << "，" << book.pageTurns << " 次翻页";
      if (book.totalPages > 0)
        out << "，进度 " << ((book.maxPage + 1) * 100 / book.totalPages) << "%";
      out << "\n";
    }
  }
  out << "\n> 仅聚合统计；不包含正文、批注、搜索词、密码或本机路径。\n";
  return out.str();
}

CropBox analyzeComicCrop(const uint8_t *rgba, int width, int height) {
  CropBox result;
  result.sampleW = width;
  result.sampleH = height;
  if (!rgba || width < 16 || height < 16) return result;
  result.valid = true;
  auto pixel = [&](int x, int y, int &lum, int &chroma) {
    const uint8_t *p = rgba + (static_cast<size_t>(y) * width + x) * 4;
    int r = p[0], g = p[1], b = p[2];
    lum = (54 * r + 183 * g + 19 * b) >> 8;
    int hi = std::max({r, g, b});
    int lo = std::min({r, g, b});
    chroma = hi - lo;
  };
  int borderTotal = 0, lightCount = 0, darkCount = 0;
  std::vector<int> lightLums, darkLums;
  lightLums.reserve(static_cast<size_t>(width + height) * 2);
  darkLums.reserve(static_cast<size_t>(width + height) * 2);
  auto sampleBorder = [&](int x, int y) {
    int lum = 0, chroma = 0;
    pixel(x, y, lum, chroma);
    ++borderTotal;
    if (lum >= 228 && chroma <= 28) {
      ++lightCount;
      lightLums.push_back(lum);
    } else if (lum <= 32 && chroma <= 24) {
      ++darkCount;
      darkLums.push_back(lum);
    }
  };
  for (int x = 0; x < width; ++x) {
    sampleBorder(x, 0);
    sampleBorder(x, height - 1);
  }
  for (int y = 1; y < height - 1; ++y) {
    sampleBorder(0, y);
    sampleBorder(width - 1, y);
  }
  bool isLight = lightCount * 100 >= borderTotal * 88;
  bool isDark = !isLight && darkCount * 100 >= borderTotal * 88;
  if (!isLight && !isDark) return result;
  auto &samples = isDark ? darkLums : lightLums;
  std::nth_element(samples.begin(), samples.begin() + samples.size() / 2, samples.end());
  int backgroundLum = samples[samples.size() / 2];
  result.darkBorder = isDark;
  auto isContent = [&](int x, int y, bool &strong) {
    int lum = 0, chroma = 0;
    pixel(x, y, lum, chroma);
    int diff = std::abs(lum - backgroundLum);
    strong = diff > 54 || chroma > 44;
    return strong || diff > 22 || chroma > 24;
  };
  auto rowHasContent = [&](int y) {
    int hits = 0;
    for (int x = 0; x < width; ++x) {
      bool strong = false;
      if (isContent(x, y, strong)) {
        if (strong || ++hits >= 2) return true;
      }
    }
    return false;
  };
  auto colHasContent = [&](int x, int y0, int y1) {
    int hits = 0;
    for (int y = y0; y <= y1; ++y) {
      bool strong = false;
      if (isContent(x, y, strong)) {
        if (strong || ++hits >= 2) return true;
      }
    }
    return false;
  };
  int top = 0;
  while (top < height && !rowHasContent(top)) ++top;
  if (top >= height) {
    result.blank = true;
    return result;
  }
  int bottom = height - 1;
  while (bottom > top && !rowHasContent(bottom)) --bottom;
  int left = 0;
  while (left < width && !colHasContent(left, top, bottom)) ++left;
  int right = width - 1;
  while (right > left && !colHasContent(right, top, bottom)) --right;
  int maxTrimX = static_cast<int>(width * 0.30f);
  int maxTrimY = static_cast<int>(height * 0.30f);
  int trimL = std::min(left, maxTrimX);
  int trimR = std::min(width - 1 - right, maxTrimX);
  int trimT = std::min(top, maxTrimY);
  int trimB = std::min(height - 1 - bottom, maxTrimY);
  int minTrimX = std::max(2, static_cast<int>(width * 0.018f));
  int minTrimY = std::max(2, static_cast<int>(height * 0.018f));
  int finalL = trimL >= minTrimX ? trimL : 0;
  int finalR = trimR >= minTrimX ? width - trimR : width;
  int finalT = trimT >= minTrimY ? trimT : 0;
  int finalB = trimB >= minTrimY ? height - trimB : height;
  if (finalR - finalL < static_cast<int>(width * 0.45f) ||
      finalB - finalT < static_cast<int>(height * 0.45f)) {
    return result;
  }
  result.l = static_cast<float>(finalL) / static_cast<float>(width);
  result.t = static_cast<float>(finalT) / static_cast<float>(height);
  result.r = static_cast<float>(finalR) / static_cast<float>(width);
  result.b = static_cast<float>(finalB) / static_cast<float>(height);
  result.trimmed = !result.isFull();
  return result;
}

CropBox effectiveComicCrop(const CropBox &raw, const ReaderSettings &settings) {
  if (!settings.comicAutoCrop || settings.comicShowOriginal || !raw.valid || !raw.trimmed || raw.blank)
    return CropBox{};
  float safety = std::clamp(static_cast<float>(settings.comicSafetyPermille) / 1000.0f, 0.0f, 0.08f);
  CropBox result;
  result.l = std::max(0.0f, raw.l - safety);
  result.t = std::max(0.0f, raw.t - safety);
  result.r = std::min(1.0f, raw.r + safety);
  result.b = std::min(1.0f, raw.b + safety);
  if (result.r - result.l < 0.45f || result.b - result.t < 0.45f) return CropBox{};
  result.valid = true;
  result.trimmed = !result.isFull();
  result.darkBorder = raw.darkBorder;
  result.sampleW = raw.sampleW;
  result.sampleH = raw.sampleH;
  return result;
}

bool isWideComicPage(int width, int height) {
  return width > 0 && height > 0 && static_cast<double>(width) > static_cast<double>(height) * 1.12;
}

std::vector<std::vector<int>> buildComicSpreads(int pageCount, bool coverAlone,
                                                const std::vector<bool> &wide) {
  std::vector<std::vector<int>> spreads;
  if (pageCount <= 0) return spreads;
  pageCount = std::min(pageCount, 100000);
  auto isWide = [&](int page) { return page >= 0 && static_cast<size_t>(page) < wide.size() && wide[page]; };
  for (int i = 0; i < pageCount; ++i) {
    if (isWide(i)) {
      spreads.push_back({i});
      continue;
    }
    if (i == 0 && coverAlone) {
      spreads.push_back({0});
      continue;
    }
    if (i + 1 < pageCount && !isWide(i + 1)) {
      spreads.push_back({i, i + 1});
      ++i;
      continue;
    }
    spreads.push_back({i});
  }
  return spreads;
}

std::vector<int> visualSpreadOrder(const std::vector<int> &pages, bool rtl) {
  if (pages.size() == 2 && rtl) return {pages[1], pages[0]};
  return pages;
}

std::vector<int> comicSpreadAt(int pageCount, bool coverAlone, int page,
                               const std::vector<bool> &wide) {
  if (page < 0 || page >= pageCount) return {};
  auto spreads = buildComicSpreads(pageCount, coverAlone, wide);
  for (const auto &spread : spreads) {
    if (std::find(spread.begin(), spread.end(), page) != spread.end()) return spread;
  }
  return {};
}

namespace {
Value settingsJson(const ReaderSettings &settings) {
  return Value::makeObject({
      {"fontPoint", Value::makeInt(settings.fontPoint)},
      {"linePercent", Value::makeInt(settings.linePercent)},
      {"paragraphPoint", Value::makeInt(settings.paragraphPoint)},
      {"marginPoint", Value::makeInt(settings.marginPoint)},
      {"theme", Value::makeInt(static_cast<int>(settings.theme))},
      {"originalColors", Value::makeBool(settings.originalColors)},
      {"direction", Value::makeInt(static_cast<int>(settings.direction))},
      {"fixedZoomPercent", Value::makeInt(settings.fixedZoomPercent)},
      {"comicLayout", Value::makeInt(static_cast<int>(settings.comicLayout))},
      {"comicRtl", Value::makeBool(settings.comicRtl)},
      {"comicCoverAlone", Value::makeBool(settings.comicCoverAlone)},
      {"comicAutoCrop", Value::makeBool(settings.comicAutoCrop)},
      {"comicShowOriginal", Value::makeBool(settings.comicShowOriginal)},
      {"comicSafetyPermille", Value::makeInt(settings.comicSafetyPermille)},
      {"dailyGoalMinutes", Value::makeInt(settings.dailyGoalMinutes)},
      {"saveHistory", Value::makeBool(settings.saveHistory)},
  });
}
} // namespace

std::string supportedFormatsJson() {
  Value list = Value::makeArray();
  for (const auto &spec : supportedFormats()) {
    Value extensions = Value::makeArray();
    for (const auto &extension : spec.extensions) {
      extensions.array.push_back(Value::makeString(extension));
    }
    list.array.push_back(Value::makeObject({
        {"id", Value::makeString(spec.id)},
        {"label", Value::makeString(spec.label)},
        {"sdkCode", Value::makeInt(spec.sdkCode)},
        {"fixed", Value::makeBool(spec.fixed)},
        {"searchable", Value::makeBool(spec.searchable)},
        {"pageTheme", Value::makeBool(spec.pageTheme)},
        {"maxBytes", Value::makeInt(static_cast<int64_t>(spec.maxBytes))},
        {"extensions", std::move(extensions)},
    }));
  }
  return json::stringify(list, false);
}

std::string storeSnapshotJson(const DataStore &store) {
  Value books = Value::makeArray();
  for (const auto &book : store.books()) books.array.push_back(bookJson(book));
  Value annotations = Value::makeArray();
  for (const auto &annotation : store.annotations())
    annotations.array.push_back(annotationJson(annotation));
  Value root = Value::makeObject({
      {"version", Value::makeInt(1)},
      {"settings", settingsJson(store.settings())},
      {"books", std::move(books)},
      {"annotations", std::move(annotations)},
      {"corrupt", Value::makeBool(store.corruptOnLoad())},
      {"notice", Value::makeString(store.loadNotice())},
  });
  return json::stringify(root, true);
}

std::string shelfQueryJson(const DataStore &store, int filter, int sort, bool ascending,
                           const std::string &query) {
  Value keys = Value::makeArray();
  for (const auto &book : store.shelf(filter, sort, ascending, query))
    keys.array.push_back(Value::makeString(book.key));
  return json::stringify(keys, false);
}

std::string annotationsJson(const DataStore &store, const std::string &bookKey) {
  Value list = Value::makeArray();
  for (const auto &annotation : store.annotationsFor(bookKey))
    list.array.push_back(annotationJson(annotation));
  return json::stringify(list, true);
}
} // namespace exreader2
