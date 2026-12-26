// SPDX-License-Identifier: MIT
#pragma once
#include "reader.h"
#include <atomic>
#include <condition_variable>
#include <deque>
#include <mutex>
#include <optional>
#include <thread>

namespace desk {
constexpr UINT TranslateNotifyMessage = WM_APP + 8;
constexpr size_t maxTranslateTextChars = 5000;

struct TranslateLanguage {
    const wchar_t *name;
    const char *code;
};
inline constexpr TranslateLanguage translateLanguages[] = {
    {L"自动检测", "auto"},
    {L"简体中文", "zh"},
    {L"English", "en"},
    {L"日本語", "ja"},
    {L"한국어", "ko"},
    {L"Français", "fr"},
    {L"Deutsch", "de"},
    {L"Español", "es"},
};
inline constexpr int translateLanguageCount = int(std::size(translateLanguages));

struct TranslateConfig {
    wstring endpoint;
    int sourceLang = 0;
    int targetLang = 1;
    string accountId;
    bool hasStoredKey = false;
};

struct TranslateOutcome {
    bool ok = false;
    bool cancelled = false;
    wstring result;
    wstring error;
    wstring note;
};

// Validates/normalizes a LibreTranslate-compatible endpoint URL. HTTPS is
// required except for loopback self-hosting when allowLoopbackHttp is set.
// The normalized endpoint always ends with /translate (or the user's .../translate).
bool validateTranslateEndpoint(const wstring &rawUrl, bool allowLoopbackHttp,
                               string &normalizedUtf8, string &originUtf8, wstring &errorOut);

// Bundled offline dictionary (assets/translate-offline.tsv, CC0-1.0 terms).
class OfflineDictionary {
    struct Entry {
        wstring en;
        wstring zh;
        wstring zhPrimary;
        wstring enPrimary;
    };
    vector<Entry> entries;
    wstring loadError;
public:
    bool load(const fs::path &file);
    bool loaded() const { return !entries.empty(); }
    size_t size() const { return entries.size(); }
    const wstring &error() const { return loadError; }
    bool translate(const wstring &text, const wstring &sourceCode, const wstring &targetCode,
                   wstring &result, wstring &note, wstring &errorOut) const;
};

// Performs one LibreTranslate-compatible POST /translate request using WinHTTP.
// TLS validation uses the Windows trust store, redirects/cookies/auto-auth are
// disabled, no credentials are placed in URLs, and responses are bounded.
bool libreTranslateRequest(const string &normalizedEndpoint, const string &sourceCode,
                           const string &targetCode, const string &textUtf8,
                           const string &apiKey, bool allowLoopbackHttp,
                           std::atomic<bool> *cancel, TranslateOutcome &out,
                           unsigned timeoutMs = 15000);

struct TranslateWorkerResult {
    u64 generation = 0;
    TranslateOutcome outcome;
};

class TranslationWorker {
    struct Job {
        u64 generation = 0;
        string endpoint, source, target, text, apiKey;
        bool allowLoopbackHttp = false;
    };
    std::mutex gate;
    std::condition_variable cv;
    HWND window = nullptr;
    std::optional<Job> pending;
    std::deque<TranslateWorkerResult> results;
    std::atomic<bool> busyFlag{false};
    std::atomic<bool> cancelFlag{false};
    bool stopping = false;
    std::thread thread;
    u64 genSeq = 0;
    void run();
public:
    explicit TranslationWorker(HWND notify);
    TranslationWorker(const TranslationWorker &) = delete;
    TranslationWorker &operator=(const TranslationWorker &) = delete;
    ~TranslationWorker();
    u64 start(const string &endpoint, const string &source, const string &target,
              const string &textUtf8, const string &apiKey, bool allowLoopbackHttp);
    void cancel() { cancelFlag.store(true); }
    bool busy() const { return busyFlag.load(); }
    void take(std::deque<TranslateWorkerResult> &out);
    bool waitIdle(unsigned timeoutMs);
};

// Line-based local config store (data/translate.cfg). Never stores secrets.
class TranslateStore {
    fs::path base;
public:
    TranslateConfig config;
    explicit TranslateStore(fs::path folder) : base(std::move(folder)) {}
    void load();
    bool save() const;
    fs::path configPath() const { return base / "translate.cfg"; }
};

// Windows Credential Manager helpers scoped by a random per-install account ID
// and bound to the normalized endpoint URL. Fallback is memory-only in the App.
bool translateCredPut(const string &accountId, const string &normalizedEndpoint,
                      const string &key, DWORD *errOut = nullptr);
bool translateCredGet(const string &accountId, const string &normalizedEndpoint,
                      string &keyOut, DWORD *errOut = nullptr);
bool translateCredDelete(const string &accountId, DWORD *errOut = nullptr);
wstring translateLanguageName(int index);
string translateLanguageCode(int index);
} // namespace desk
