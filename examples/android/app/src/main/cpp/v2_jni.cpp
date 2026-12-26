// SPDX-License-Identifier: MIT
// Thin Android JNI bridge over the portable EXReader 2.0 client product core.
// Document rendering, SDK access and persistence of original bytes stay in the
// existing reviewed host bridge; this library owns only client feature logic.
#include <jni.h>
#include <exreader2/client_core.h>
#include <exreader2/clients2_sync_adapter.h>
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <map>
#include <memory>
#include <mutex>
#include <set>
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
namespace psync = exreader2::sync;

struct Holder {
  std::mutex mutex;
  std::mutex syncMutex;
  std::atomic<uint64_t> syncEpoch{1};
  std::atomic<bool> syncCancel{false};
  std::string directory;
  explicit Holder(const std::string &dir)
      : directory(dir), store(dir), stats(dir), syncStore(dir) {}
  DataStore store;
  StatsStore stats;
  psync::PortableSyncStore syncStore;
  std::set<std::string> redactedAnnotationIds;
  std::set<std::string> editedMetaBookKeys;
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

bool inputStringBounded(JNIEnv *env, jstring input, jsize maxUtf16Units, std::string &out) {
  out.clear();
  if (!input) {
    throwArgument(env, "缺少字符串参数");
    return false;
  }
  jsize length = env->GetStringLength(input);
  if (length > maxUtf16Units) {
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

bool inputString(JNIEnv *env, jstring input, std::string &out) {
  return inputStringBounded(env, input, 512 * 1024, out);
}

bool inputStringOptional(JNIEnv *env, jstring input, jsize maxUtf16Units, std::string &out) {
  if (!input) {
    out.clear();
    return true;
  }
  return inputStringBounded(env, input, maxUtf16Units, out);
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
  auto now = system_clock::now().time_since_epoch();
  auto ms = duration_cast<milliseconds>(now).count();
  return ms > 0 ? static_cast<uint64_t>(ms) : 0;
}

std::filesystem::path localSyncMetaPath(const Holder &holder) {
  return std::filesystem::path(holder.directory) / "sync-local-meta.txt";
}

void reconcileLocalSyncMeta(Holder &holder) {
  bool storeDirty = false;
  for (const auto &ann : holder.store.annotations()) {
    if (ann.quoteRedacted) {
      holder.redactedAnnotationIds.insert(ann.id);
    } else if (holder.redactedAnnotationIds.contains(ann.id)) {
      // Migrate legacy sync-local-meta.txt sticky redactions into DataStore.
      if (holder.store.setAnnotationRedacted(ann.id, 0)) storeDirty = true;
    }
  }
  for (const auto &book : holder.store.books()) {
    if (book.metaEdited) {
      holder.editedMetaBookKeys.insert(book.key);
    }
  }
  if (storeDirty) holder.store.save();
}

void loadLocalSyncMeta(Holder &holder) {
  holder.redactedAnnotationIds.clear();
  holder.editedMetaBookKeys.clear();
  std::ifstream in(localSyncMetaPath(holder), std::ios::binary);
  if (!in.is_open()) return;
  std::string line;
  size_t count = 0;
  while (std::getline(in, line) && count < 20000) {
    if (!line.empty() && line.back() == '\r') line.pop_back();
    if (line.size() <= 2 || line[1] != ':') continue;
    std::string val = line.substr(2);
    if (val.size() > 256 || val.find('\0') != std::string::npos) continue;
    if (line[0] == 'R' && psync::isValidSyncNoteId(val)) {
      holder.redactedAnnotationIds.insert(std::move(val));
      ++count;
    } else if (line[0] == 'M' && DataStore::validBookKey(val)) {
      holder.editedMetaBookKeys.insert(std::move(val));
      ++count;
    }
  }
}

bool saveLocalSyncMeta(const Holder &holder) {
  namespace fs = std::filesystem;
  std::error_code ec;
  fs::path target = localSyncMetaPath(holder);
  fs::create_directories(target.parent_path(), ec);
  fs::path temp = target;
  temp += ".tmp";
  {
    std::ofstream out(temp, std::ios::binary | std::ios::trunc);
    if (!out.is_open()) return false;
    for (const auto &id : holder.redactedAnnotationIds) {
      if (id.find_first_of("\r\n\0", 0, 3) != std::string::npos) continue;
      out << "R:" << id << "\n";
    }
    for (const auto &key : holder.editedMetaBookKeys) {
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

std::string syncStatusJson(const Holder &holder) {
  const auto &cfg = holder.syncStore.config;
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
  out += ",\"seq\":" + std::to_string(holder.syncStore.seq);
  out += ",\"lastSyncAt\":" + std::to_string(holder.syncStore.lastSyncAt);
  out += ",\"lastSummary\":";
  appendJsonString(out, holder.syncStore.lastSummary);
  out += ",\"lastError\":";
  appendJsonString(out, holder.syncStore.lastError);
  out += ",\"baselineBookCount\":" + std::to_string(holder.syncStore.baseline.books.size());
  out += ",\"redactedCount\":" + std::to_string(holder.redactedAnnotationIds.size());
  out += ",\"editedMetaCount\":" + std::to_string(holder.editedMetaBookKeys.size());
  out += ",\"conflicts\":[";
  for (size_t i = 0; i < holder.syncStore.conflicts.size(); ++i) {
    if (i > 0) out.push_back(',');
    const auto &c = holder.syncStore.conflicts[i];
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

bool effectiveLoopbackAllowed(jboolean requested) {
#ifdef EXR_CLIENT2_TEST_LOOPBACK
  return requested == JNI_TRUE;
#else
  (void)requested;
  return false;
#endif
}

std::string takeJavaExceptionMessage(JNIEnv *env, const char *fallback) {
  if (!env->ExceptionCheck()) return fallback;
  jthrowable err = env->ExceptionOccurred();
  env->ExceptionClear();
  std::string out = fallback;
  if (err) {
    jclass cls = env->GetObjectClass(err);
    jmethodID mid = cls ? env->GetMethodID(cls, "getMessage", "()Ljava/lang/String;") : nullptr;
    if (mid) {
      auto msg = static_cast<jstring>(env->CallObjectMethod(err, mid));
      if (env->ExceptionCheck()) {
        env->ExceptionClear();
      } else if (msg) {
        std::string extracted;
        if (inputStringBounded(env, msg, 4096, extracted) && !extracted.empty()) {
          out = std::move(extracted);
        } else if (env->ExceptionCheck()) {
          env->ExceptionClear();
        }
        env->DeleteLocalRef(msg);
      }
    }
    if (cls) env->DeleteLocalRef(cls);
    env->DeleteLocalRef(err);
  }
  return out;
}

class JniDavTransport final : public psync::DavTransport {
 public:
  JniDavTransport(JNIEnv *env, jobject transport, const std::string &rootUrl, bool allowLoopback)
      : env_(env), transport_(transport), rootUrl_(rootUrl), allowLoopback_(allowLoopback) {
    cls_ = env_->GetObjectClass(transport_);
    if (cls_) {
      propfind_ = env_->GetMethodID(cls_, "propfind", "(Ljava/lang/String;)Ljava/lang/String;");
      getSnapshot_ = env_->GetMethodID(
          cls_, "getSnapshot", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;");
      putSnapshot_ = env_->GetMethodID(
          cls_, "putSnapshot", "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V");
    }
  }

  ~JniDavTransport() override {
    if (cls_) env_->DeleteLocalRef(cls_);
  }

  bool ready() const { return cls_ && propfind_ && getSnapshot_ && putSnapshot_; }

  bool listDevices(std::vector<std::string> &deviceIds, int &skippedOut,
                   std::string &errorOut) override {
    deviceIds.clear();
    skippedOut = 0;
    if (!ready()) {
      errorOut = "WebDAV 传输回调不可用。";
      return false;
    }
    jstring jRoot = outputString(env_, rootUrl_);
    auto jXml = static_cast<jstring>(env_->CallObjectMethod(transport_, propfind_, jRoot));
    env_->DeleteLocalRef(jRoot);
    if (env_->ExceptionCheck()) {
      errorOut = takeJavaExceptionMessage(env_, "读取远端设备列表失败。");
      return false;
    }
    if (!jXml) {
      return true;
    }
    std::string xml;
    bool okStr = inputStringBounded(
        env_, jXml, static_cast<jsize>(psync::kMaxDavXmlBytes), xml);
    env_->DeleteLocalRef(jXml);
    if (!okStr) {
      errorOut = takeJavaExceptionMessage(env_, "远端设备列表响应无效或过大。");
      return false;
    }
    if (xml.empty()) return true;
    return psync::parseDavMultiStatusDeviceIds(
        xml, rootUrl_, allowLoopback_, deviceIds, skippedOut, errorOut);
  }

  bool readSnapshot(const std::string &deviceId, std::string &jsonOut,
                    std::string &errorOut) override {
    jsonOut.clear();
    if (!ready()) {
      errorOut = "WebDAV 传输回调不可用。";
      return false;
    }
    if (!psync::isValidDeviceId(deviceId)) {
      errorOut = "远端设备 ID 无效。";
      return false;
    }
    jstring jRoot = outputString(env_, rootUrl_);
    jstring jDev = outputString(env_, deviceId);
    auto jJson = static_cast<jstring>(
        env_->CallObjectMethod(transport_, getSnapshot_, jRoot, jDev));
    env_->DeleteLocalRef(jRoot);
    env_->DeleteLocalRef(jDev);
    if (env_->ExceptionCheck()) {
      errorOut = takeJavaExceptionMessage(env_, "下载远端快照失败。");
      return false;
    }
    if (!jJson) {
      errorOut = "远端快照不存在。";
      return false;
    }
    bool okStr = inputStringBounded(
        env_, jJson, static_cast<jsize>(psync::kMaxSyncSnapshotBytes), jsonOut);
    env_->DeleteLocalRef(jJson);
    if (!okStr) {
      errorOut = takeJavaExceptionMessage(env_, "远端快照无效或超过上限。");
      return false;
    }
    return true;
  }

  bool writeSnapshot(const std::string &deviceId, const std::string &json,
                     std::string &errorOut) override {
    if (!ready()) {
      errorOut = "WebDAV 传输回调不可用。";
      return false;
    }
    if (!psync::isValidDeviceId(deviceId)) {
      errorOut = "本机设备 ID 无效。";
      return false;
    }
    jstring jRoot = outputString(env_, rootUrl_);
    jstring jDev = outputString(env_, deviceId);
    jstring jJson = outputString(env_, json);
    env_->CallVoidMethod(transport_, putSnapshot_, jRoot, jDev, jJson);
    env_->DeleteLocalRef(jRoot);
    env_->DeleteLocalRef(jDev);
    env_->DeleteLocalRef(jJson);
    if (env_->ExceptionCheck()) {
      errorOut = takeJavaExceptionMessage(env_, "上传本机快照失败。");
      return false;
    }
    return true;
  }

 private:
  JNIEnv *env_;
  jobject transport_;
  std::string rootUrl_;
  bool allowLoopback_;
  jclass cls_ = nullptr;
  jmethodID propfind_ = nullptr;
  jmethodID getSnapshot_ = nullptr;
  jmethodID putSnapshot_ = nullptr;
};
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
      holder->syncStore.load();
      holder->syncStore.ensureIdentity();
      loadLocalSyncMeta(*holder);
      reconcileLocalSyncMeta(*holder);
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
    if (!holder->store.setFavorite(bookKey, favorite == JNI_TRUE, currentEpochMs()))
      return JNI_FALSE;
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
    if (!holder->store.updateBookMeta(bookKey, titleText, authorText, currentEpochMs()))
      return JNI_FALSE;
    holder->editedMetaBookKeys.insert(bookKey);
    saveLocalSyncMeta(*holder);
    return holder->store.save() ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeUpdateBookDetails(
    JNIEnv *env, jclass, jlong handle, jstring key, jstring title, jstring author,
    jstring series, jint seriesIndex, jobjectArray tagsArray, jboolean metaEdited,
    jlong nowMs) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::string bookKey, titleText, authorText, seriesText;
    if (!inputString(env, key, bookKey) || !inputString(env, title, titleText) ||
        !inputStringOptional(env, author, 1024, authorText) ||
        !inputStringOptional(env, series, 1024, seriesText))
      return JNI_FALSE;
    if (seriesIndex < 0 || seriesIndex > 9999 || nowMs < 0) {
      throwArgument(env, "书籍详情参数无效");
      return JNI_FALSE;
    }
    std::vector<std::string> tags;
    if (tagsArray) {
      jsize count = env->GetArrayLength(tagsArray);
      if (count < 0 || count > static_cast<jsize>(exreader2::kMaxBookTags * 2)) {
        throwArgument(env, "标签数量超过上限");
        return JNI_FALSE;
      }
      tags.reserve(static_cast<size_t>(std::min<jsize>(count, static_cast<jsize>(exreader2::kMaxBookTags))));
      for (jsize i = 0; i < count; ++i) {
        auto item = static_cast<jstring>(env->GetObjectArrayElement(tagsArray, i));
        if (env->ExceptionCheck()) return JNI_FALSE;
        if (!item) continue;
        std::string tag;
        bool ok = inputStringBounded(env, item, 512, tag);
        env->DeleteLocalRef(item);
        if (!ok) return JNI_FALSE;
        if (!tag.empty()) tags.push_back(std::move(tag));
      }
    }
    uint64_t ts = nowMs > 0 ? static_cast<uint64_t>(nowMs) : currentEpochMs();
    std::lock_guard<std::mutex> lock(holder->mutex);
    if (!holder->store.updateBookDetails(bookKey, titleText, authorText, seriesText,
                                         seriesIndex, tags, metaEdited == JNI_TRUE, ts))
      return JNI_FALSE;
    if (metaEdited == JNI_TRUE) {
      holder->editedMetaBookKeys.insert(bookKey);
      saveLocalSyncMeta(*holder);
    }
    return holder->store.save() ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeUpdateFlowProgress(
    JNIEnv *env, jclass, jlong handle, jstring key, jint part, jlong offset,
    jint displayPage, jint progressPermille, jboolean finished, jlong nowMs) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::string bookKey;
    if (!inputString(env, key, bookKey)) return JNI_FALSE;
    if (part < 0 || part > 100000 || offset < 0 ||
        static_cast<uint64_t>(offset) > exreader2::kMaxFlowOffsetBytes ||
        displayPage < 0 || progressPermille < 0 || progressPermille > 1000 || nowMs < 0) {
      throwArgument(env, "流式阅读进度参数无效");
      return JNI_FALSE;
    }
    std::lock_guard<std::mutex> lock(holder->mutex);
    if (!holder->store.updateFlowProgress(bookKey, part, static_cast<uint64_t>(offset),
                                          displayPage, progressPermille,
                                          finished == JNI_TRUE,
                                          static_cast<uint64_t>(nowMs)))
      return JNI_FALSE;
    return holder->store.save() ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeUpdateFixedViewState(
    JNIEnv *env, jclass, jlong handle, jstring key, jint rotation, jfloat fraction,
    jfloat ratio, jfloat pan, jint zoomMode, jlong nowMs) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::string bookKey;
    if (!inputString(env, key, bookKey)) return JNI_FALSE;
    if (rotation < 0 || rotation > 3 || zoomMode < 0 || zoomMode > 2 || nowMs < 0) {
      throwArgument(env, "固定页视图参数无效");
      return JNI_FALSE;
    }
    std::lock_guard<std::mutex> lock(holder->mutex);
    if (!holder->store.updateFixedViewState(bookKey, rotation, fraction, ratio, pan,
                                            zoomMode, static_cast<uint64_t>(nowMs)))
      return JNI_FALSE;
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

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeAddAnnotationEx(
    JNIEnv *env, jclass, jlong handle, jstring bookKey, jint kind, jint color,
    jint page, jint endPage, jlong start, jlong end, jboolean isFlow,
    jboolean quoteRedacted, jint part, jlong byteStart, jlong byteEnd,
    jlong charStart, jlong charEnd, jstring pageLabel, jstring chapter,
    jstring prefix, jstring suffix, jstring quote, jstring note,
    jlong sdkNoteId, jlong nowMs) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    std::string key, pageLabelText, chapterText, prefixText, suffixText, quoteText, noteText;
    if (!inputString(env, bookKey, key) ||
        !inputStringOptional(env, pageLabel, 256, pageLabelText) ||
        !inputStringOptional(env, chapter, 1024, chapterText) ||
        !inputStringOptional(env, prefix, 512, prefixText) ||
        !inputStringOptional(env, suffix, 512, suffixText) ||
        !inputStringOptional(env, quote, 8192, quoteText) ||
        !inputStringOptional(env, note, 16384, noteText))
      return nullptr;
    if (kind < 0 || kind > 3 || color < 0 || color > 4 || page < 0 || endPage < page ||
        start < 0 || end < start || part < -1 || part > 100000 ||
        byteStart < 0 || byteEnd < byteStart || charStart < 0 || charEnd < charStart ||
        nowMs < 0) {
      throwArgument(env, "扩展标注参数无效");
      return nullptr;
    }
    Annotation annotation;
    annotation.bookKey = key;
    annotation.kind = static_cast<AnnotationKind>(kind);
    annotation.color = color;
    annotation.page = page;
    annotation.endPage = endPage;
    annotation.start = start;
    annotation.end = end;
    annotation.isFlow = isFlow == JNI_TRUE;
    annotation.quoteRedacted = quoteRedacted == JNI_TRUE;
    annotation.part = part;
    annotation.byteStart = static_cast<uint64_t>(byteStart);
    annotation.byteEnd = static_cast<uint64_t>(byteEnd);
    annotation.charStart = static_cast<uint64_t>(charStart);
    annotation.charEnd = static_cast<uint64_t>(charEnd);
    annotation.pageLabel = std::move(pageLabelText);
    annotation.chapter = std::move(chapterText);
    annotation.prefix = std::move(prefixText);
    annotation.suffix = std::move(suffixText);
    annotation.quote = std::move(quoteText);
    annotation.note = std::move(noteText);
    annotation.sdkNoteId = sdkNoteId;
    annotation.createdAt = static_cast<uint64_t>(nowMs);
    annotation.updatedAt = static_cast<uint64_t>(nowMs);
    std::string id;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      id = holder->store.addAnnotation(annotation, static_cast<uint64_t>(nowMs));
      if (annotation.quoteRedacted) {
        holder->redactedAnnotationIds.insert(id);
        saveLocalSyncMeta(*holder);
      }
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

// ---- Portable Cross-Device Sync v2 (Windows Desktop 2.0 compatible) -------------------------

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeSyncValidateUrl(
    JNIEnv *env, jclass, jstring rawUrl, jboolean allowLoopbackHttp) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    std::string raw;
    if (!inputString(env, rawUrl, raw)) return nullptr;
    std::string normalized, error;
    if (!psync::validateWebDavUrl(raw, effectiveLoopbackAllowed(allowLoopbackHttp),
                                  normalized, error)) {
      throwArgument(env, error);
      return nullptr;
    }
    return outputString(env, normalized);
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeSyncRedactUrl(
    JNIEnv *env, jclass, jstring rawUrl) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    std::string raw;
    if (!inputStringOptional(env, rawUrl, 4096, raw)) return nullptr;
    return outputString(env, psync::redactUrlForDisplay(raw));
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeSyncStatus(
    JNIEnv *env, jclass, jlong handle) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    std::string result;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      result = syncStatusJson(*holder);
    }
    return outputString(env, result);
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeSyncConfigure(
    JNIEnv *env, jclass, jlong handle, jboolean enabled, jint backend,
    jstring folderPath, jstring webdavUrl, jstring username,
    jboolean hasStoredCredential, jboolean allowLoopbackHttp) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    if (backend < 0 || backend > 2) {
      throwArgument(env, "不支持的同步模式");
      return nullptr;
    }
    std::string folder, url, user;
    if (!inputStringOptional(env, folderPath, 4096, folder) ||
        !inputStringOptional(env, webdavUrl, 4096, url) ||
        !inputStringOptional(env, username, 512, user)) {
      return nullptr;
    }
    if (user.find_first_of("\r\n\0:", 0, 4) != std::string::npos) {
      throwArgument(env, "用户名包含不支持的字符");
      return nullptr;
    }
    std::string normalizedUrl;
    if (static_cast<psync::SyncBackend>(backend) == psync::SyncBackend::WebDAV && !url.empty()) {
      std::string urlErr;
      if (!psync::validateWebDavUrl(url, effectiveLoopbackAllowed(allowLoopbackHttp),
                                    normalizedUrl, urlErr)) {
        throwArgument(env, urlErr);
        return nullptr;
      }
    }
    std::string result;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      auto &cfg = holder->syncStore.config;
      bool endpointChanged = (cfg.backend != static_cast<psync::SyncBackend>(backend)) ||
                             (cfg.webdavUrl != normalizedUrl) ||
                             (cfg.username != user);
      cfg.enabled = enabled == JNI_TRUE;
      cfg.backend = static_cast<psync::SyncBackend>(backend);
      cfg.folderPath = folder;
      cfg.webdavUrl = normalizedUrl;
      cfg.username = user;
      if (endpointChanged) {
        // Bind credentials strictly to endpoint + username: rotate accountId on change.
        cfg.accountId = psync::randomUuidLower();
        cfg.hasStoredCredential = hasStoredCredential == JNI_TRUE;
      } else {
        cfg.hasStoredCredential = hasStoredCredential == JNI_TRUE;
      }
      holder->syncStore.ensureIdentity();
      if (!holder->syncStore.saveConfig()) {
        throw std::runtime_error("无法保存同步配置");
      }
      result = syncStatusJson(*holder);
    }
    return outputString(env, result);
  });
}

extern "C" JNIEXPORT void JNICALL
Java_org_exreader_host_ExReader2Core_nativeSyncCancel(
    JNIEnv *env, jclass, jlong handle) {
  guarded<int>(env, 0, [&]() -> int {
    auto holder = holderFor(env, handle);
    if (holder) holder->syncCancel.store(true);
    return 0;
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeSyncDisconnect(
    JNIEnv *env, jclass, jlong handle) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    holder->syncCancel.store(true);
    holder->syncEpoch.fetch_add(1);
    std::string result;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      holder->syncStore.disconnectAndForget();
      result = syncStatusJson(*holder);
    }
    return outputString(env, result);
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeSetAnnotationRedacted(
    JNIEnv *env, jclass, jlong handle, jstring annotationId, jboolean redacted) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::string id;
    if (!inputString(env, annotationId, id)) return JNI_FALSE;
    if (!psync::isValidSyncNoteId(id)) {
      throwArgument(env, "批注 ID 无效");
      return JNI_FALSE;
    }
    if (redacted != JNI_TRUE) {
      // Sticky one-way redaction for copy-restricted privacy: never un-redact.
      std::lock_guard<std::mutex> lock(holder->mutex);
      return holder->redactedAnnotationIds.contains(id) ? JNI_FALSE : JNI_TRUE;
    }
    std::lock_guard<std::mutex> lock(holder->mutex);
    holder->redactedAnnotationIds.insert(id);
    if (!holder->store.setAnnotationRedacted(id, currentEpochMs())) {
      // Even if the annotation isn't currently present, persist the sticky ID.
    } else {
      holder->store.save();
    }
    return saveLocalSyncMeta(*holder) ? JNI_TRUE : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jboolean JNICALL
Java_org_exreader_host_ExReader2Core_nativeIsAnnotationRedacted(
    JNIEnv *env, jclass, jlong handle, jstring annotationId) {
  return guarded<jboolean>(env, JNI_FALSE, [&]() -> jboolean {
    auto holder = holderFor(env, handle);
    if (!holder) return JNI_FALSE;
    std::string id;
    if (!inputString(env, annotationId, id)) return JNI_FALSE;
    std::lock_guard<std::mutex> lock(holder->mutex);
    const Annotation *ann = holder->store.findAnnotation(id);
    return (holder->redactedAnnotationIds.contains(id) || (ann && ann->quoteRedacted))
               ? JNI_TRUE
               : JNI_FALSE;
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeSyncRunFolder(
    JNIEnv *env, jclass, jlong handle, jstring folderPath, jlong nowMs) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    std::string folder;
    if (!inputString(env, folderPath, folder)) return nullptr;
    if (nowMs < 0) {
      throwArgument(env, "同步时间参数无效");
      return nullptr;
    }
    std::lock_guard<std::mutex> syncLock(holder->syncMutex);
    holder->syncCancel.store(false);
    uint64_t epoch = holder->syncEpoch.load();
    psync::DataStoreDraft draft;
    psync::SyncConfig cfg;
    psync::SyncSnapshot base;
    std::vector<psync::SyncConflict> conflicts;
    uint64_t seq = 0;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      holder->syncStore.ensureIdentity();
      draft = psync::captureDataStoreDraft(
          holder->store, static_cast<uint64_t>(nowMs),
          holder->redactedAnnotationIds, holder->editedMetaBookKeys);
      cfg = holder->syncStore.config;
      cfg.backend = psync::SyncBackend::Folder;
      cfg.folderPath = folder;
      base = holder->syncStore.baseline;
      conflicts = holder->syncStore.conflicts;
      seq = holder->syncStore.seq;
    }
    psync::SyncSnapshot local = psync::buildSnapshotFromDataStoreDraft(
        draft, base, cfg.deviceId);
    psync::PortableSyncStore runner(holder->directory);
    runner.config = cfg;
    runner.baseline = base;
    runner.conflicts = conflicts;
    runner.seq = seq;
    psync::SyncResult result = runner.runFolderSync(
        cfg, local, draft.includeHistory, static_cast<uint64_t>(nowMs),
        &holder->syncCancel);
    psync::DataStoreApplyReport applyReport;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      if (holder->syncEpoch.load() != epoch) {
        result.report.ok = false;
        result.report.cancelled = true;
        result.report.error = "同步已断开，已丢弃过期同步结果。";
      } else if (result.report.ok) {
        applyReport = psync::applySnapshotToDataStore(
            holder->store, result.merged, draft, draft.includeHistory,
            static_cast<uint64_t>(nowMs));
        reconcileLocalSyncMeta(*holder);
        saveLocalSyncMeta(*holder);
        holder->store.save();
        holder->syncStore.config = cfg;
        holder->syncStore.baseline = std::move(result.merged);
        holder->syncStore.conflicts = std::move(result.newConflicts);
        holder->syncStore.seq = result.nextSeq;
        holder->syncStore.lastSyncAt = result.report.completedAt;
        holder->syncStore.lastSummary = result.report.summary;
        holder->syncStore.lastError.clear();
        holder->syncStore.saveConfig();
        holder->syncStore.saveState();
      } else {
        holder->syncStore.lastError = result.report.error;
        holder->syncStore.saveState();
      }
    }
    return outputString(env, syncReportJson(result.report, applyReport));
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeSyncRunDav(
    JNIEnv *env, jclass, jlong handle, jstring webdavUrl, jstring username,
    jobject transport, jlong nowMs, jboolean allowLoopbackHttp) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    if (!transport) {
      throwArgument(env, "缺少 WebDAV 传输对象");
      return nullptr;
    }
    std::string url, user;
    if (!inputString(env, webdavUrl, url) ||
        !inputStringOptional(env, username, 512, user)) {
      return nullptr;
    }
    if (nowMs < 0) {
      throwArgument(env, "同步时间参数无效");
      return nullptr;
    }
    bool allowLoopback = effectiveLoopbackAllowed(allowLoopbackHttp);
    std::string normalizedUrl, urlErr;
    if (!psync::validateWebDavUrl(url, allowLoopback, normalizedUrl, urlErr)) {
      psync::SyncReport bad;
      bad.error = std::move(urlErr);
      return outputString(env, syncReportJson(bad, {}));
    }
    std::lock_guard<std::mutex> syncLock(holder->syncMutex);
    holder->syncCancel.store(false);
    uint64_t epoch = holder->syncEpoch.load();
    psync::DataStoreDraft draft;
    psync::SyncConfig cfg;
    psync::SyncSnapshot base;
    std::vector<psync::SyncConflict> conflicts;
    uint64_t seq = 0;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      holder->syncStore.ensureIdentity();
      draft = psync::captureDataStoreDraft(
          holder->store, static_cast<uint64_t>(nowMs),
          holder->redactedAnnotationIds, holder->editedMetaBookKeys);
      cfg = holder->syncStore.config;
      cfg.backend = psync::SyncBackend::WebDAV;
      cfg.webdavUrl = normalizedUrl;
      cfg.username = user;
      base = holder->syncStore.baseline;
      conflicts = holder->syncStore.conflicts;
      seq = holder->syncStore.seq;
    }
    psync::SyncSnapshot local = psync::buildSnapshotFromDataStoreDraft(
        draft, base, cfg.deviceId);
    psync::PortableSyncStore runner(holder->directory);
    runner.config = cfg;
    runner.baseline = base;
    runner.conflicts = conflicts;
    runner.seq = seq;
    JniDavTransport dav(env, transport, normalizedUrl, allowLoopback);
    psync::SyncResult result = runner.runDavSync(
        cfg, dav, local, draft.includeHistory, static_cast<uint64_t>(nowMs),
        allowLoopback, &holder->syncCancel);
    psync::DataStoreApplyReport applyReport;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      if (holder->syncEpoch.load() != epoch) {
        result.report.ok = false;
        result.report.cancelled = true;
        result.report.error = "同步已断开，已丢弃过期同步结果。";
      } else if (result.report.ok) {
        applyReport = psync::applySnapshotToDataStore(
            holder->store, result.merged, draft, draft.includeHistory,
            static_cast<uint64_t>(nowMs));
        reconcileLocalSyncMeta(*holder);
        saveLocalSyncMeta(*holder);
        holder->store.save();
        holder->syncStore.config = cfg;
        holder->syncStore.baseline = std::move(result.merged);
        holder->syncStore.conflicts = std::move(result.newConflicts);
        holder->syncStore.seq = result.nextSeq;
        holder->syncStore.lastSyncAt = result.report.completedAt;
        holder->syncStore.lastSummary = result.report.summary;
        holder->syncStore.lastError.clear();
        holder->syncStore.saveConfig();
        holder->syncStore.saveState();
      } else {
        holder->syncStore.lastError = result.report.error;
        holder->syncStore.saveState();
      }
    }
    return outputString(env, syncReportJson(result.report, applyReport));
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeSyncExportSnapshot(
    JNIEnv *env, jclass, jlong handle, jlong nowMs) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    if (nowMs < 0) {
      throwArgument(env, "导出时间参数无效");
      return nullptr;
    }
    std::string payload;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      holder->syncStore.ensureIdentity();
      psync::DataStoreDraft draft = psync::captureDataStoreDraft(
          holder->store, static_cast<uint64_t>(nowMs),
          holder->redactedAnnotationIds, holder->editedMetaBookKeys);
      psync::SyncSnapshot snap = psync::buildSnapshotFromDataStoreDraft(
          draft, holder->syncStore.baseline, holder->syncStore.config.deviceId);
      snap.seq = holder->syncStore.seq;
      payload = psync::serializeSyncSnapshot(snap, draft.includeHistory);
    }
    if (payload.size() > psync::kMaxSyncSnapshotBytes) {
      throw std::runtime_error("导出的同步快照超过 8 MiB 上限");
    }
    return outputString(env, payload);
  });
}

extern "C" JNIEXPORT jstring JNICALL
Java_org_exreader_host_ExReader2Core_nativeSyncImportSnapshot(
    JNIEnv *env, jclass, jlong handle, jstring snapshotJson, jlong nowMs) {
  return guarded<jstring>(env, nullptr, [&]() -> jstring {
    auto holder = holderFor(env, handle);
    if (!holder) return nullptr;
    std::string raw;
    if (!inputStringBounded(env, snapshotJson,
                            static_cast<jsize>(psync::kMaxSyncSnapshotBytes), raw)) {
      return nullptr;
    }
    if (nowMs < 0) {
      throwArgument(env, "导入时间参数无效");
      return nullptr;
    }
    psync::SyncSnapshot incoming;
    std::string parseErr;
    if (!psync::parseSyncSnapshot(raw, incoming, parseErr)) {
      psync::SyncReport bad;
      bad.error = parseErr.empty() ? "同步快照格式无效或不受支持。" : parseErr;
      return outputString(env, syncReportJson(bad, {}));
    }
    psync::SyncReport report;
    psync::DataStoreApplyReport applyReport;
    {
      std::lock_guard<std::mutex> lock(holder->mutex);
      holder->syncStore.ensureIdentity();
      psync::DataStoreDraft draft = psync::captureDataStoreDraft(
          holder->store, static_cast<uint64_t>(nowMs),
          holder->redactedAnnotationIds, holder->editedMetaBookKeys);
      psync::SyncSnapshot local = psync::buildSnapshotFromDataStoreDraft(
          draft, holder->syncStore.baseline, holder->syncStore.config.deviceId);
      psync::SyncSnapshot merged = holder->syncStore.baseline;
      merged.schema = psync::kSyncSchemaVersion;
      merged.deviceId = holder->syncStore.config.deviceId;
      merged.updatedAt = static_cast<uint64_t>(nowMs);
      merged.seq = holder->syncStore.seq + 1;
      std::vector<psync::SyncConflict> workingConflicts = holder->syncStore.conflicts;

      psync::mergeSyncSnapshot(merged, local, holder->syncStore.baseline,
                               workingConflicts, draft.includeHistory,
                               static_cast<uint64_t>(nowMs));
      auto ms = psync::mergeSyncSnapshot(merged, incoming, holder->syncStore.baseline,
                                         workingConflicts, draft.includeHistory,
                                         static_cast<uint64_t>(nowMs));
      merged.conflicts = workingConflicts;
      applyReport = psync::applySnapshotToDataStore(
          holder->store, merged, draft, draft.includeHistory,
          static_cast<uint64_t>(nowMs));
      reconcileLocalSyncMeta(*holder);
      saveLocalSyncMeta(*holder);
      holder->store.save();
      holder->syncStore.baseline = std::move(merged);
      holder->syncStore.conflicts = std::move(workingConflicts);
      holder->syncStore.seq += 1;
      holder->syncStore.lastSyncAt = static_cast<uint64_t>(nowMs);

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
      holder->syncStore.lastSummary = report.summary;
      holder->syncStore.lastError.clear();
      holder->syncStore.saveConfig();
      holder->syncStore.saveState();
    }
    return outputString(env, syncReportJson(report, applyReport));
  });
}
