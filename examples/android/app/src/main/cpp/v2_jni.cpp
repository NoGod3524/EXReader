// SPDX-License-Identifier: MIT
// Thin Android JNI bridge over the portable EXReader 2.0 client product core.
// Document rendering, SDK access and persistence of original bytes stay in the
// existing reviewed host bridge; this library owns only client feature logic.
#include <jni.h>
#include <exreader2/client_core.h>
#include <algorithm>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <map>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <string>
#include <vector>

namespace {
using exreader2::Annotation;
using exreader2::AnnotationKind;
using exreader2::Book;
using exreader2::DataStore;
using exreader2::ReaderSettings;
using exreader2::StatsStore;

struct Holder {
  std::mutex mutex;
  explicit Holder(const std::string &directory)
      : store(directory), stats(directory) {}
  DataStore store;
  StatsStore stats;
};

std::mutex registryMutex;
std::map<jlong, std::shared_ptr<Holder>> registry;
jlong nextHandle = 1;

void throwType(JNIEnv *env, const char *typeName, const std::string &message) {
  if (env->ExceptionCheck()) return;
  jclass type = env->FindClass(typeName);
  if (!type) return;
  env->ThrowNew(type, message.c_str());
  env->DeleteLocalRef(type);
}

void throwArgument(JNIEnv *env, const std::string &message) {
  throwType(env, "java/lang/IllegalArgumentException", message);
}

std::shared_ptr<Holder> holderFor(JNIEnv *env, jlong handle) {
  std::lock_guard<std::mutex> lock(registryMutex);
  auto found = registry.find(handle);
  if (found == registry.end()) {
    throwArgument(env, "客户端数据存储已关闭或无效");
    return nullptr;
  }
  return found->second;
}

bool inputString(JNIEnv *env, jstring input, std::string &out) {
  out.clear();
  if (!input) {
    throwArgument(env, "缺少字符串参数");
    return false;
  }
  jsize length = env->GetStringLength(input);
  if (length > 512 * 1024) {
    throwArgument(env, "文本参数过长");
    return false;
  }
  const jchar *chars = env->GetStringChars(input, nullptr);
  if (!chars) {
    throwType(env, "java/lang/OutOfMemoryError", "无法读取字符串参数");
    return false;
  }
  out.reserve(static_cast<size_t>(length) * 3);
  bool valid = true;
  for (jsize i = 0; i < length && valid; ++i) {
    uint32_t cp = chars[i];
    if (cp == 0) {
      valid = false;
      break;
    }
    if (cp >= 0xd800u && cp <= 0xdbffu) {
      if (i + 1 >= length || chars[i + 1] < 0xdc00u || chars[i + 1] > 0xdfffu) {
        valid = false;
        break;
      }
      cp = 0x10000u + ((cp - 0xd800u) << 10) + (chars[++i] - 0xdc00u);
    } else if (cp >= 0xdc00u && cp <= 0xdfffu) {
      valid = false;
      break;
    }
    if (cp < 0x80u) {
      out.push_back(static_cast<char>(cp));
    } else if (cp < 0x800u) {
      out.push_back(static_cast<char>(0xc0u | (cp >> 6)));
      out.push_back(static_cast<char>(0x80u | (cp & 0x3fu)));
    } else if (cp < 0x10000u) {
      out.push_back(static_cast<char>(0xe0u | (cp >> 12)));
      out.push_back(static_cast<char>(0x80u | ((cp >> 6) & 0x3fu)));
      out.push_back(static_cast<char>(0x80u | (cp & 0x3fu)));
    } else {
      out.push_back(static_cast<char>(0xf0u | (cp >> 18)));
      out.push_back(static_cast<char>(0x80u | ((cp >> 12) & 0x3fu)));
      out.push_back(static_cast<char>(0x80u | ((cp >> 6) & 0x3fu)));
      out.push_back(static_cast<char>(0x80u | (cp & 0x3fu)));
    }
  }
  env->ReleaseStringChars(input, chars);
  if (!valid) {
    throwArgument(env, "文本包含 NUL 或无效的 UTF-16 代理对");
    return false;
  }
  return true;
}

jstring outputString(JNIEnv *env, const std::string &text) {
  if (text.empty()) return env->NewStringUTF("");
  std::vector<jchar> units;
  units.reserve(text.size() + 8);
  size_t index = 0;
  while (index < text.size()) {
    unsigned char lead = static_cast<unsigned char>(text[index++]);
    uint32_t cp = 0xfffdu;
    unsigned extra = 0;
    if (lead < 0x80u) {
      cp = lead;
    } else if (lead >= 0xc2u && lead <= 0xdfu) {
      cp = lead & 0x1fu;
      extra = 1;
    } else if (lead >= 0xe0u && lead <= 0xefu) {
      cp = lead & 0x0fu;
      extra = 2;
    } else if (lead >= 0xf0u && lead <= 0xf4u) {
      cp = lead & 0x07u;
      extra = 3;
    }
    if (extra) {
      if (index + extra > text.size()) {
        cp = 0xfffdu;
        extra = 0;
      } else {
        for (unsigned k = 0; k < extra; ++k) {
          unsigned char part = static_cast<unsigned char>(text[index + k]);
          if ((part & 0xc0u) != 0x80u) {
            cp = 0xfffdu;
            break;
          }
          cp = (cp << 6) | (part & 0x3fu);
        }
        index += extra;
        if ((extra == 1 && cp < 0x80u) || (extra == 2 && cp < 0x800u) ||
            (extra == 3 && cp < 0x10000u) || cp > 0x10ffffu ||
            (cp >= 0xd800u && cp <= 0xdfffu)) {
          cp = 0xfffdu;
        }
      }
    }
    if (cp > 0xffffu) {
      cp -= 0x10000u;
      units.push_back(static_cast<jchar>(0xd800u + (cp >> 10)));
      units.push_back(static_cast<jchar>(0xdc00u + (cp & 0x3ffu)));
    } else {
      units.push_back(static_cast<jchar>(cp));
    }
  }
  return env->NewString(units.empty() ? nullptr : units.data(), static_cast<jsize>(units.size()));
}

template <class Result, class Function>
Result guarded(JNIEnv *env, Result fallback, Function &&function) {
  try {
    return function();
  } catch (const std::invalid_argument &error) {
    throwArgument(env, error.what());
  } catch (const std::exception &error) {
    throwType(env, "java/lang/IllegalStateException", error.what());
  } catch (...) {
    throwType(env, "java/lang/OutOfMemoryError", "客户端核心发生未知错误");
  }
  return fallback;
}

bool saveBoth(Holder &holder) {
  std::string error;
  if (!holder.store.save(&error)) return false;
  return holder.stats.save(&error);
}
} // namespace

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeVersion(JNIEnv *env, jclass) {
  return guarded<jstring>(env, nullptr, [&]() {
    return outputString(env, exreader2::kClientVersion);
  });
}

extern "C" JNIEXPORT jlong JNICALL
Java_org_exreader_host_ExReader2Core_nativeOpen(JNIEnv *env, jclass, jstring directory) {
  return guarded<jlong>(env, 0, [&]() -> jlong {
    std::string path;
    if (!inputString(env, directory, path)) return 0;
    if (path.empty()) {
      throwArgument(env, "数据目录不能为空");
      return 0;
    }
    auto holder = std::make_shared<Holder>(path);
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      std::string error;
      holder->store.load(&error);
      holder->stats.load(&error);
      holder->stats.setGoal(holder->store.settings().dailyGoalMinutes);
    }
    std::lock_guard<std::mutex> lock(registryMutex);
    jlong handle = nextHandle++;
    registry.emplace(handle, std::move(holder));
    return handle;
  });
}

extern "C" JNIEXPORT void JNICALL
Java_org_exreader_host_ExReader2Core_nativeClose(JNIEnv *, jclass, jlong handle) {
  std::lock_guard<std::mutex> lock(registryMutex);
  registry.erase(handle);
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeSave(JNIEnv *env, jclass, jlong handle) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::lock_guard<std::mutex> lock(holder->mutex);
    return saveBoth(*holder) ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeSnapshot(JNIEnv *env, jclass, jlong handle) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    std::string text;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      text = exreader2::storeSnapshotJson(holder->store);
    }
    return outputString(env, text);
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeSetSettings(
    JNIEnv *env, jclass, jlong handle, jint fontPoint, jint linePercent,
    jint paragraphPoint, jint marginPoint, jint theme, jboolean originalColors,
    jint direction, jint zoomPercent, jint comicLayout, jboolean comicRtl,
    jboolean comicCoverAlone, jboolean comicAutoCrop, jboolean comicShowOriginal,
    jint comicSafetyPermille, jint dailyGoalMinutes, jboolean saveHistory) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    ReaderSettings settings;
    settings.fontPoint = fontPoint;
    settings.linePercent = linePercent;
    settings.paragraphPoint = paragraphPoint;
    settings.marginPoint = marginPoint;
    settings.theme = static_cast<exreader2::ThemePreset>(theme);
    settings.originalColors = originalColors == JNI_TRUE;
    settings.direction = static_cast<exreader2::PageDirection>(direction);
    settings.fixedZoomPercent = zoomPercent;
    settings.comicLayout = static_cast<exreader2::ComicLayout>(comicLayout);
    settings.comicRtl = comicRtl == JNI_TRUE;
    settings.comicCoverAlone = comicCoverAlone == JNI_TRUE;
    settings.comicAutoCrop = comicAutoCrop == JNI_TRUE;
    settings.comicShowOriginal = comicShowOriginal == JNI_TRUE;
    settings.comicSafetyPermille = comicSafetyPermille;
    settings.dailyGoalMinutes = dailyGoalMinutes;
    settings.saveHistory = saveHistory == JNI_TRUE;
    exreader2::normalizeSettings(settings);
    std::lock_guard<std::mutex> lock(holder->mutex);
    std::string error;
    holder->stats.setGoal(settings.dailyGoalMinutes);
    if (!holder->store.setSettings(settings, &error) || !holder->stats.save(&error))
      throw std::runtime_error("无法保存客户端设置");
    return outputString(env, exreader2::storeSnapshotJson(holder->store));
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeQueryShelf(
    JNIEnv *env, jclass, jlong handle, jint filter, jint sort, jboolean ascending,
    jstring query) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    std::string search;
    if (!inputString(env, query, search)) return nullptr;
    std::string result;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      result = exreader2::shelfQueryJson(holder->store, filter, sort,
                                         ascending == JNI_TRUE, search);
    }
    return outputString(env, result);
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeUpsertBook(
    JNIEnv *env, jclass, jlong handle, jstring sha256, jstring title, jstring author,
    jstring format, jlong bytes, jlong sdkId, jlong nowMs) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::string sha, titleText, authorText, formatText;
    if (!inputString(env, sha256, sha) || !inputString(env, title, titleText) ||
        !inputString(env, author, authorText) || !inputString(env, format, formatText))
      return JNI_FALSE;
    if (bytes < 0 || sdkId < 0 || nowMs < 0) {
      throwArgument(env, "书籍数值参数无效");
      return JNI_FALSE;
    }
    bool saved = false;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      holder->store.upsertBook(sha, titleText, authorText, formatText,
                               static_cast<uint64_t>(bytes), sdkId,
                               static_cast<uint64_t>(nowMs));
      saved = holder->store.save();
    }
    return saved ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeRemoveBook(
    JNIEnv *env, jclass, jlong handle, jstring key) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::string bookKey;
    if (!inputString(env, key, bookKey)) return JNI_FALSE;
    std::lock_guard<std::mutex> lock(holder->mutex);
    if (!holder->store.removeBook(bookKey)) return JNI_FALSE;
    return holder->store.save() ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeSetFavorite(
    JNIEnv *env, jclass, jlong handle, jstring key, jboolean favorite) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::string bookKey;
    if (!inputString(env, key, bookKey)) return JNI_FALSE;
    std::lock_guard<std::mutex> lock(holder->mutex);
    if (!holder->store.setFavorite(bookKey, favorite == JNI_TRUE)) return JNI_FALSE;
    return holder->store.save() ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeUpdateBookMeta(
    JNIEnv *env, jclass, jlong handle, jstring key, jstring title, jstring author) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::string bookKey, titleText, authorText;
    if (!inputString(env, key, bookKey) || !inputString(env, title, titleText) ||
        !inputString(env, author, authorText))
      return JNI_FALSE;
    std::lock_guard<std::mutex> lock(holder->mutex);
    if (!holder->store.updateBookMeta(bookKey, titleText, authorText)) return JNI_FALSE;
    return holder->store.save() ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeUpdateProgress(
    JNIEnv *env, jclass, jlong handle, jstring key, jint page, jint totalPages,
    jint progressPermille, jboolean finished, jlong nowMs) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::string bookKey;
    if (!inputString(env, key, bookKey)) return JNI_FALSE;
    if (page < 0 || totalPages < 0 || progressPermille < 0 || progressPermille > 1000 ||
        nowMs < 0) {
      throwArgument(env, "阅读进度参数无效");
      return JNI_FALSE;
    }
    std::lock_guard<std::mutex> lock(holder->mutex);
    if (!holder->store.updateProgress(bookKey, page, totalPages, progressPermille,
                                      finished == JNI_TRUE, static_cast<uint64_t>(nowMs)))
      return JNI_FALSE;
    return holder->store.save() ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeAddAnnotation(
    JNIEnv *env, jclass, jlong handle, jstring bookKey, jint kind, jint color,
    jint page, jlong start, jlong end, jstring quote, jstring note,
    jlong sdkNoteId, jlong nowMs) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    std::string key, quoteText, noteText;
    if (!inputString(env, bookKey, key) || !inputString(env, quote, quoteText) ||
        !inputString(env, note, noteText))
      return nullptr;
    if (kind < 0 || kind > 3 || color < 0 || color > 4 || page < 0 || start < 0 ||
        end < start || nowMs < 0) {
      throwArgument(env, "标注参数无效");
      return nullptr;
    }
    Annotation annotation;
    annotation.bookKey = key;
    annotation.kind = static_cast<AnnotationKind>(kind);
    annotation.color = color;
    annotation.page = page;
    annotation.start = start;
    annotation.end = end;
    annotation.quote = quoteText;
    annotation.note = noteText;
    annotation.sdkNoteId = sdkNoteId;
    annotation.createdAt = static_cast<uint64_t>(nowMs);
    annotation.updatedAt = static_cast<uint64_t>(nowMs);
    std::string id;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      id = holder->store.addAnnotation(annotation, static_cast<uint64_t>(nowMs));
      if (!holder->store.save()) throw std::runtime_error("无法保存批注");
    }
    return outputString(env, id);
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeUpdateAnnotation(
    JNIEnv *env, jclass, jlong handle, jstring id, jint color, jstring note, jlong nowMs) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::string annotationId, noteText;
    if (!inputString(env, id, annotationId) || !inputString(env, note, noteText))
      return JNI_FALSE;
    if (color < 0 || color > 4 || nowMs < 0) {
      throwArgument(env, "标注更新参数无效");
      return JNI_FALSE;
    }
    std::lock_guard<std::mutex> lock(holder->mutex);
    if (!holder->store.updateAnnotation(annotationId, color, noteText,
                                        static_cast<uint64_t>(nowMs), true))
      return JNI_FALSE;
    return holder->store.save() ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeRemoveAnnotation(
    JNIEnv *env, jclass, jlong handle, jstring id) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::string annotationId;
    if (!inputString(env, id, annotationId)) return JNI_FALSE;
    std::lock_guard<std::mutex> lock(holder->mutex);
    if (!holder->store.removeAnnotation(annotationId)) return JNI_FALSE;
    return holder->store.save() ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeQueryAnnotations(
    JNIEnv *env, jclass, jlong handle, jstring bookKey) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    std::string key;
    if (!inputString(env, bookKey, key)) return nullptr;
    std::string result;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      result = exreader2::annotationsJson(holder->store, key);
    }
    return outputString(env, result);
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeExportAnnotations(
    JNIEnv *env, jclass, jlong handle, jstring bookKey, jstring title, jstring format) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    std::string key, titleText, formatName;
    if (!inputString(env, bookKey, key) || !inputString(env, title, titleText) ||
        !inputString(env, format, formatName))
      return nullptr;
    std::string result;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      if (formatName == "md" || formatName == "markdown") {
        result = holder->store.exportAnnotationsMarkdown(key, titleText);
      } else if (formatName == "json") {
        result = holder->store.exportAnnotationsJson(key, titleText);
      } else {
        throwArgument(env, "不支持的导出格式");
        return nullptr;
      }
    }
    return outputString(env, result);
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeStatsAdd(
    JNIEnv *env, jclass, jlong handle, jstring bookKey, jstring title, jstring format,
    jint totalPages, jint page, jlong seconds, jint pageTurns, jlong nowMs,
    jint tzOffsetMinutes) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::string key, titleText, formatText;
    if (!inputString(env, bookKey, key) || !inputString(env, title, titleText) ||
        !inputString(env, format, formatText))
      return JNI_FALSE;
    if (totalPages < 0 || page < 0 || seconds < 0 || pageTurns < 0 || nowMs < 0 ||
        tzOffsetMinutes < -840 || tzOffsetMinutes > 840) {
      throwArgument(env, "阅读统计参数无效");
      return JNI_FALSE;
    }
    std::lock_guard<std::mutex> lock(holder->mutex);
    if (!holder->stats.addReading(key, titleText, formatText, totalPages, page,
                                  static_cast<uint64_t>(seconds), pageTurns,
                                  static_cast<uint64_t>(nowMs), tzOffsetMinutes))
      return JNI_FALSE;
    return holder->stats.save() ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeStatsReport(
    JNIEnv *env, jclass, jlong handle, jlong nowMs, jint tzOffsetMinutes) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    if (nowMs < 0 || tzOffsetMinutes < -840 || tzOffsetMinutes > 840) {
      throwArgument(env, "统计时间参数无效");
      return nullptr;
    }
    std::string result;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      result = holder->stats.reportJson(nowMs, tzOffsetMinutes);
    }
    return outputString(env, result);
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeStatsSetGoal(
    JNIEnv *env, jclass, jlong handle, jint minutes) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::lock_guard<std::mutex> lock(holder->mutex);
    holder->store.settings().dailyGoalMinutes = std::clamp(minutes, 5, 600);
    holder->stats.setGoal(holder->store.settings().dailyGoalMinutes);
    return saveBoth(*holder) ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeStatsClear(
    JNIEnv *env, jclass, jlong handle) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::lock_guard<std::mutex> lock(holder->mutex);
    holder->stats.clear();
    return holder->stats.save() ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeStatsExport(
    JNIEnv *env, jclass, jlong handle, jstring format, jlong nowMs,
    jint tzOffsetMinutes) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    std::string formatName;
    if (!inputString(env, format, formatName)) return nullptr;
    std::string result;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      if (formatName == "json") {
        result = holder->stats.exportJson(nowMs, tzOffsetMinutes);
      } else if (formatName == "md" || formatName == "markdown") {
        result = holder->stats.exportMarkdown(nowMs, tzOffsetMinutes);
      } else {
        throwArgument(env, "不支持的统计导出格式");
        return nullptr;
      }
    }
    return outputString(env, result);
  });
}

extern "C" JNIEXPORT jintArray JNICALL
Java_org_exreader_host_ExReader2Core_nativeComicSpread(
    JNIEnv *env, jclass, jint pageCount, jboolean coverAlone, jint page,
    jbooleanArray wideArray) {
  return guarded<jintArray>(env, nullptr, [&]() -> jintArray {
    if (pageCount < 0 || pageCount > 100000 || page < 0 || !wideArray) {
      throwArgument(env, "漫画跨页参数无效");
      return nullptr;
    }
    jsize length = env->GetArrayLength(wideArray);
    if (length > 100000) {
      throwArgument(env, "漫画页数超过上限");
      return nullptr;
    }
    std::vector<jboolean> raw(static_cast<size_t>(length));
    if (length > 0) env->GetBooleanArrayRegion(wideArray, 0, length, raw.data());
    std::vector<bool> wide(static_cast<size_t>(length));
    for (jsize i = 0; i < length; ++i) wide[static_cast<size_t>(i)] = raw[static_cast<size_t>(i)] == JNI_TRUE;
    std::vector<int> pages = exreader2::comicSpreadAt(pageCount, coverAlone == JNI_TRUE,
                                                      page, wide);
    jintArray result = env->NewIntArray(static_cast<jsize>(pages.size()));
    if (!result) return nullptr;
    if (!pages.empty()) {
      std::vector<jint> values(pages.begin(), pages.end());
      env->SetIntArrayRegion(result, 0, static_cast<jsize>(values.size()), values.data());
    }
    return result;
  });
}

extern "C" JNIEXPORT jfloatArray JNICALL
Java_org_exreader_host_ExReader2Core_nativeComicCrop(
    JNIEnv *env, jclass, jintArray argbArray, jint width, jint height,
    jint safetyPermille, jboolean autoCrop, jboolean showOriginal) {
  return guarded<jfloatArray>(env, nullptr, [&]() -> jfloatArray {
    if (!argbArray || width < 16 || height < 16 || width > 4096 || height > 4096 ||
        safetyPermille < 0 || safetyPermille > 80) {
      throwArgument(env, "漫画裁边像素参数无效");
      return nullptr;
    }
    jsize length = env->GetArrayLength(argbArray);
    if (length != width * height) {
      throwArgument(env, "漫画裁边像素数量不匹配");
      return nullptr;
    }
    std::vector<jint> argb(static_cast<size_t>(length));
    env->GetIntArrayRegion(argbArray, 0, length, argb.data());
    std::vector<uint8_t> rgba(static_cast<size_t>(length) * 4);
    for (size_t i = 0; i < argb.size(); ++i) {
      uint32_t pixel = static_cast<uint32_t>(argb[i]);
      uint32_t alpha = pixel >> 24;
      // Composite transparent pixels over white for border analysis.
      uint32_t r = (pixel >> 16) & 255u, g = (pixel >> 8) & 255u, b = pixel & 255u;
      rgba[i * 4 + 0] = static_cast<uint8_t>((r * alpha + 255u * (255u - alpha)) / 255u);
      rgba[i * 4 + 1] = static_cast<uint8_t>((g * alpha + 255u * (255u - alpha)) / 255u);
      rgba[i * 4 + 2] = static_cast<uint8_t>((b * alpha + 255u * (255u - alpha)) / 255u);
      rgba[i * 4 + 3] = 255;
    }
    exreader2::CropBox raw = exreader2::analyzeComicCrop(rgba.data(), width, height);
    ReaderSettings settings;
    settings.comicAutoCrop = autoCrop == JNI_TRUE;
    settings.comicShowOriginal = showOriginal == JNI_TRUE;
    settings.comicSafetyPermille = safetyPermille;
    exreader2::CropBox crop = exreader2::effectiveComicCrop(raw, settings);
    if (!crop.valid) return nullptr;
    jfloat values[4] = {crop.l, crop.t, crop.r, crop.b};
    jfloatArray result = env->NewFloatArray(4);
    if (!result) return nullptr;
    env->SetFloatArrayRegion(result, 0, 4, values);
    return result;
  });
}

extern "C" JNIEXPORT jintArray JNICALL
Java_org_exreader_host_ExReader2Core_nativeThemePalette(
    JNIEnv *env, jclass, jint theme, jboolean systemDark) {
  return guarded<jintArray>(env, nullptr, [&]() -> jintArray {
    if (theme < 0 || theme > 4) {
      throwArgument(env, "主题编号无效");
      return nullptr;
    }
    exreader2::ThemeColors colors = exreader2::themeColors(
        static_cast<exreader2::ThemePreset>(theme), systemDark == JNI_TRUE);
    jint values[4] = {
        static_cast<jint>(exreader2::argb(colors.foreground)),
        static_cast<jint>(exreader2::argb(colors.background)),
        colors.resolvedDark ? 1 : 0,
        colors.nativeTheme,
    };
    jintArray result = env->NewIntArray(4);
    if (!result) return nullptr;
    env->SetIntArrayRegion(result, 0, 4, values);
    return result;
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeFormats(JNIEnv *env, jclass) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    return outputString(env, exreader2::supportedFormatsJson());
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeDetectFormat(
    JNIEnv *env, jclass, jstring fileName, jstring mime, jbyteArray head) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    std::string name, mimeText;
    if (!inputString(env, fileName, name) || !inputString(env, mime, mimeText))
      return nullptr;
    std::vector<uint8_t> bytes;
    if (head) {
      jsize length = env->GetArrayLength(head);
      if (length < 0 || length > 4096) {
        throwArgument(env, "格式嗅探数据过长");
        return nullptr;
      }
      bytes.resize(static_cast<size_t>(length));
      if (length > 0)
        env->GetByteArrayRegion(head, 0, length,
                                reinterpret_cast<jbyte *>(bytes.data()));
    }
    exreader2::Format format = exreader2::detectFormat(
        name, mimeText, bytes.empty() ? nullptr : bytes.data(), bytes.size());
    return outputString(env, exreader2::formatId(format));
  });
}
