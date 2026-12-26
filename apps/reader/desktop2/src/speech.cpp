// SPDX-License-Identifier: MIT
#include "speech.h"
#include <sapi.h>
#include <objbase.h>
#include <algorithm>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <sstream>
#include <thread>

namespace desk {
namespace {
const GUID kSpdfidWaveFormatEx = {0xc31adbae, 0x527f, 0x4ff5, {0xa2, 0x30, 0xf6, 0x2b, 0xb6, 0x1f, 0xf7, 0x0c}};
const CLSID kClsidSpVoice = {0x96749377, 0x3391, 0x11d2, {0x9e, 0xe3, 0x00, 0xc0, 0x4f, 0x79, 0x73, 0x96}};
const CLSID kClsidSpStream = {0x715d9c59, 0x4442, 0x11d2, {0x96, 0x05, 0x00, 0xc0, 0x4f, 0x8e, 0xe6, 0x28}};
const CLSID kClsidSpCategory = {0xa910187f, 0x0c7a, 0x45ac, {0x92, 0xcc, 0x59, 0xed, 0xaf, 0xb7, 0x7b, 0x53}};

WAVEFORMATEX pcmFormat() {
    WAVEFORMATEX w{};
    w.wFormatTag = WAVE_FORMAT_PCM;
    w.nChannels = 1;
    w.nSamplesPerSec = 16000;
    w.wBitsPerSample = 16;
    w.nBlockAlign = 2;
    w.nAvgBytesPerSec = 32000;
    w.cbSize = 0;
    return w;
}

struct MemorySpStream {
    IStream *base = nullptr;
    ISpStream *stream = nullptr;
    ~MemorySpStream() { discard(); }
    HRESULT open(const WAVEFORMATEX &wfx) {
        HRESULT hr = CreateStreamOnHGlobal(nullptr, TRUE, &base);
        if (FAILED(hr) || !base) return FAILED(hr) ? hr : E_OUTOFMEMORY;
        hr = CoCreateInstance(kClsidSpStream, nullptr, CLSCTX_INPROC_SERVER, IID_ISpStream,
                              reinterpret_cast<void **>(&stream));
        if (FAILED(hr) || !stream) return FAILED(hr) ? hr : E_NOINTERFACE;
        return stream->SetBaseStream(base, kSpdfidWaveFormatEx, &wfx);
    }
    IStream *finish() {
        if (stream) {
            stream->Close();
            stream->Release();
            stream = nullptr;
        }
        IStream *result = base;
        base = nullptr;
        return result;
    }
    void discard() {
        if (stream) {
            stream->Close();
            stream->Release();
            stream = nullptr;
        }
        if (base) {
            base->Release();
            base = nullptr;
        }
    }
};

bool readMemoryStream(IStream *source, string &bytes) {
    if (!source) return false;
    LARGE_INTEGER zero{};
    if (FAILED(source->Seek(zero, STREAM_SEEK_SET, nullptr))) return false;
    STATSTG stat{};
    if (FAILED(source->Stat(&stat, STATFLAG_NONAME))) return false;
    if (stat.cbSize.QuadPart < 44 || stat.cbSize.QuadPart > 64ull * 1024 * 1024) return false;
    bytes.assign(size_t(stat.cbSize.QuadPart), '\0');
    size_t offset = 0;
    while (offset < bytes.size()) {
        ULONG got = 0;
        ULONG want = ULONG(std::min<size_t>(bytes.size() - offset, 1u << 20));
        HRESULT hr = source->Read(bytes.data() + offset, want, &got);
        if (FAILED(hr) || got == 0) break;
        offset += got;
    }
    bytes.resize(offset);
    return offset >= 44;
}

struct VoiceEnum {
    vector<SpeechVoiceInfo> info;
    vector<ISpObjectToken *> tokens;
    wstring error;
    bool ok() const { return !tokens.empty(); }
};

VoiceEnum enumerateVoiceTokens(bool keepTokens) {
    VoiceEnum out;
    ISpObjectTokenCategory *cat = nullptr;
    HRESULT hr = CoCreateInstance(kClsidSpCategory, nullptr, CLSCTX_INPROC_SERVER,
                                  IID_ISpObjectTokenCategory, reinterpret_cast<void **>(&cat));
    if (FAILED(hr) || !cat) {
        out.error = L"无法访问 Windows SAPI 语音目录。";
        return out;
    }
    hr = cat->SetId(SPCAT_VOICES, FALSE);
    IEnumSpObjectTokens *en = nullptr;
    if (SUCCEEDED(hr)) hr = cat->EnumTokens(nullptr, nullptr, &en);
    cat->Release();
    if (FAILED(hr) || !en) {
        out.error = L"未找到已安装的 Windows SAPI 语音。";
        return out;
    }
    ULONG count = 0;
    en->GetCount(&count);
    for (ULONG i = 0; i < count && out.info.size() < 64; ++i) {
        ISpObjectToken *tok = nullptr;
        if (FAILED(en->Item(i, &tok)) || !tok) continue;
        LPWSTR desc = nullptr;
        wstring name;
        if (SUCCEEDED(tok->GetStringValue(L"", &desc)) && desc) name = desc;
        if (desc) CoTaskMemFree(desc);
        if (name.empty()) name = L"语音 " + std::to_wstring(i + 1);
        LPWSTR id = nullptr;
        wstring tokenId;
        if (SUCCEEDED(tok->GetId(&id)) && id) tokenId = id;
        if (id) CoTaskMemFree(id);
        LPWSTR lang = nullptr;
        wstring language;
        if (SUCCEEDED(tok->GetStringValue(L"Language", &lang)) && lang) language = lang;
        if (lang) CoTaskMemFree(lang);
        out.info.push_back({std::move(name), std::move(tokenId), std::move(language)});
        if (keepTokens) out.tokens.push_back(tok);
        else tok->Release();
    }
    en->Release();
    if (out.info.empty()) out.error = L"未找到已安装的 Windows SAPI 语音。";
    return out;
}

struct SynthJob {
    wstring text;
    int voiceIndex = 0;
    int rate = 0;
    bool ok = false;
    bool nonSilent = false;
    int bytes = 0;
    wstring error;
};

void synthOnSta(SynthJob *job) {
    HRESULT init = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    bool uninit = SUCCEEDED(init);
    auto fail = [&](const wstring &msg) { job->error = msg; };
    if (FAILED(init) && init != RPC_E_CHANGED_MODE) { fail(L"无法初始化语音线程。"); return; }
    auto voices = enumerateVoiceTokens(true);
    if (!voices.ok()) {
        fail(voices.error.empty() ? L"未找到 Windows SAPI 语音。" : voices.error);
        for (auto *t : voices.tokens) if (t) t->Release();
        if (uninit) CoUninitialize();
        return;
    }
    ISpVoice *voice = nullptr;
    HRESULT hr = CoCreateInstance(kClsidSpVoice, nullptr, CLSCTX_INPROC_SERVER, IID_ISpVoice,
                                  reinterpret_cast<void **>(&voice));
    if (FAILED(hr) || !voice) {
        fail(L"无法创建 Windows SAPI 语音合成引擎。");
        for (auto *t : voices.tokens) if (t) t->Release();
        if (uninit) CoUninitialize();
        return;
    }
    int idx = std::clamp(job->voiceIndex, 0, int(voices.tokens.size()) - 1);
    voice->SetVoice(voices.tokens[size_t(idx)]);
    voice->SetRate(std::clamp(job->rate, -10, 10));
    MemorySpStream memory;
    WAVEFORMATEX wfx = pcmFormat();
    hr = memory.open(wfx);
    if (SUCCEEDED(hr)) hr = voice->SetOutput(memory.stream, TRUE);
    if (FAILED(hr) || !memory.stream) {
        fail(L"无法创建内存语音输出流。");
        memory.discard();
        voice->Release();
        for (auto *t : voices.tokens) if (t) t->Release();
        if (uninit) CoUninitialize();
        return;
    }
    ULONG streamNo = 0;
    hr = voice->Speak(job->text.c_str(), SPF_IS_NOT_XML, &streamNo);
    if (FAILED(hr)) fail(L"Windows 语音合成失败。");
    IStream *captured = memory.finish();
    voice->Release();
    for (auto *t : voices.tokens) if (t) t->Release();
    if (!job->error.empty()) {
        if (captured) captured->Release();
        if (uninit) CoUninitialize();
        return;
    }
    string pcm;
    bool valid = readMemoryStream(captured, pcm);
    if (captured) captured->Release();
    if (uninit) CoUninitialize();
    if (!valid || pcm.size() < 256) {
        fail(L"Windows 语音合成未在内存中生成有效的 PCM 数据。");
        return;
    }
    string wav;
    if (pcm.size() > 12 && std::memcmp(pcm.data(), "RIFF", 4) == 0 &&
        std::memcmp(pcm.data() + 8, "WAVE", 4) == 0) {
        wav = std::move(pcm);
    } else {
        // ISpStream::SetBaseStream writes raw PCM into the memory stream.
        // Wrap it in a canonical 44-byte RIFF/WAVE header in memory.
        auto u16=[&](string &out,uint16_t v){
            out.push_back(char(v&0xffu));out.push_back(char((v>>8)&0xffu));
        };
        auto u32=[&](string &out,uint32_t v){
            for(int i=0;i<4;++i)out.push_back(char((v>>(i*8))&0xffu));
        };
        WAVEFORMATEX wfx=pcmFormat();
        uint32_t dataBytes=uint32_t(std::min<size_t>(pcm.size(),0xfffffff0u));
        pcm.resize(dataBytes);
        wav.reserve(44+dataBytes);
        wav.append("RIFF",4);u32(wav,36u+dataBytes);wav.append("WAVE",4);
        wav.append("fmt ",4);u32(wav,16);u16(wav,wfx.wFormatTag);u16(wav,wfx.nChannels);
        u32(wav,wfx.nSamplesPerSec);u32(wav,wfx.nAvgBytesPerSec);
        u16(wav,wfx.nBlockAlign);u16(wav,wfx.wBitsPerSample);
        wav.append("data",4);u32(wav,dataBytes);wav+=pcm;
    }
    job->nonSilent = false;
    for (size_t i = 44; i < wav.size(); ++i) {
        if (wav[i] != 0) { job->nonSilent = true; break; }
    }
    job->bytes = int(wav.size());
    job->ok = true;
}

struct SpeakCmd {
    wstring text;
    u64 utterance = 0;
};

constexpr UINT WM_SPEECH_SETVOICE = WM_APP + 101;
constexpr UINT WM_SPEECH_SETRATE = WM_APP + 102;
constexpr UINT WM_SPEECH_SPEAK = WM_APP + 103;
constexpr UINT WM_SPEECH_PAUSE = WM_APP + 104;
constexpr UINT WM_SPEECH_RESUME = WM_APP + 105;
constexpr UINT WM_SPEECH_STOP = WM_APP + 106;
constexpr UINT WM_SPEECH_SHUTDOWN = WM_APP + 107;
} // namespace

bool speechSynthToMemory(const wstring &text, int voiceIndex, int rate, wstring &errorOut,
                         int *bytesOut, bool *nonSilentOut) {
    errorOut.clear();
    if (bytesOut) *bytesOut = 0;
    if (nonSilentOut) *nonSilentOut = false;
    if (text.empty()) { errorOut = L"没有可合成的文字。"; return false; }
    SynthJob job;
    job.text = text;
    job.voiceIndex = voiceIndex;
    job.rate = rate;
    std::thread th([&] { synthOnSta(&job); });
    th.join();
    if (!job.ok) { errorOut = job.error.empty() ? L"语音合成失败。" : job.error; return false; }
    if (bytesOut) *bytesOut = job.bytes;
    if (nonSilentOut) *nonSilentOut = job.nonSilent;
    return true;
}

vector<SpeechVoiceInfo> speechEnumerateVoices(wstring &errorOut) {
    errorOut.clear();
    struct Holder {
        vector<SpeechVoiceInfo> info;
        wstring error;
    } holder;
    std::thread th([&] {
        HRESULT hr = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
        bool uninit = SUCCEEDED(hr);
        if (FAILED(hr) && hr != RPC_E_CHANGED_MODE) { holder.error = L"无法初始化语音线程。"; return; }
        auto r = enumerateVoiceTokens(false);
        holder.info = std::move(r.info);
        holder.error = std::move(r.error);
        if (uninit) CoUninitialize();
    });
    th.join();
    errorOut = holder.error;
    return holder.info;
}

struct SpeechEngine::Impl {
    bool silent = false;
    std::thread thread;
    HANDLE readyEvent = nullptr;
    std::atomic<bool> readyFlag{false};
    std::atomic<bool> started{false};
    std::atomic<bool> stopping{false};
    std::atomic<int> selected{0};
    std::atomic<int> currentRate{0};
    HWND notify = nullptr;
    HWND hidden = nullptr;
    std::mutex gate;
    std::deque<SpeechEvent> events;
    vector<SpeechVoiceInfo> voices;
    wstring startError;
    // Owned exclusively by the STA thread after start:
    vector<ISpObjectToken *> tokens;
    ISpVoice *voice = nullptr;
    ISpStream *stream = nullptr;
    IStream *baseStream = nullptr;
    u64 active = 0;
    bool paused = false;

    void push(SpeechEventType type, u64 utterance = 0, wstring message = {}) {
        {
            std::lock_guard hold(gate);
            if (events.size() < 128) events.push_back({type, utterance, std::move(message)});
        }
        if (notify) PostMessageW(notify, SpeechMessage, 0, 0);
    }

    void fail(const wstring &msg) {
        startError = msg;
        readyFlag.store(false);
        if (readyEvent) SetEvent(readyEvent);
    }

    void handleSetVoice(int index) {
        if (!voice || index < 0 || size_t(index) >= tokens.size()) return;
        if (SUCCEEDED(voice->SetVoice(tokens[size_t(index)]))) selected.store(index);
        else push(SpeechEventType::Error, 0, L"无法切换到所选语音。");
    }
    void handleSetRate(int rate) {
        if (!voice) return;
        int r = std::clamp(rate, -10, 10);
        if (SUCCEEDED(voice->SetRate(r))) currentRate.store(r);
    }
    void handleSpeak(SpeakCmd *cmd) {
        if (!cmd) return;
        u64 id = cmd->utterance;
        if (!voice) {
            delete cmd;
            push(SpeechEventType::Error, id, L"语音引擎尚未就绪。");
            return;
        }
        active = id;
        paused = false;
        voice->Resume();
        if (HANDLE ev = voice->SpeakCompleteEvent()) ResetEvent(ev);
        ULONG streamNo = 0;
        HRESULT hr = voice->Speak(cmd->text.c_str(), SPF_ASYNC | SPF_PURGEBEFORESPEAK | SPF_IS_NOT_XML, &streamNo);
        delete cmd;
        if (FAILED(hr)) {
            active = 0;
            push(SpeechEventType::Error, id, L"Windows 语音合成失败。");
            return;
        }
        push(SpeechEventType::Started, id);
        if (hidden) SetTimer(hidden, 1, 15, nullptr);
    }
    void handlePause() {
        if (!voice || active == 0) return;
        if (SUCCEEDED(voice->Pause())) {
            paused = true;
            push(SpeechEventType::Paused, active);
        }
    }
    void handleResume() {
        if (!voice || active == 0) return;
        if (SUCCEEDED(voice->Resume())) {
            paused = false;
            push(SpeechEventType::Resumed, active);
        }
    }
    void handleStop() {
        active = 0;
        paused = false;
        if (hidden) KillTimer(hidden, 1);
        if (voice) {
            voice->Resume();
            voice->Speak(nullptr, SPF_PURGEBEFORESPEAK, nullptr);
        }
        push(SpeechEventType::Stopped);
    }
    void handleTimer() {
        if (!voice || active == 0) {
            if (hidden) KillTimer(hidden, 1);
            return;
        }
        HANDLE ev = voice->SpeakCompleteEvent();
        if (ev && WaitForSingleObject(ev, 0) == WAIT_OBJECT_0) {
            // A paused engine must not report completion until resumed.
            if (paused) return;
            u64 id = active;
            active = 0;
            if (hidden) KillTimer(hidden, 1);
            push(SpeechEventType::Finished, id);
        }
    }
    void cleanup() {
        if (hidden) { KillTimer(hidden, 1); }
        active = 0;
        if (voice) {
            voice->Resume();
            voice->Speak(nullptr, SPF_PURGEBEFORESPEAK, nullptr);
            voice->SetOutput(nullptr, TRUE);
            voice->Release();
            voice = nullptr;
        }
        if (stream) {
            stream->Close();
            stream->Release();
            stream = nullptr;
        }
        if (baseStream) {
            baseStream->Release();
            baseStream = nullptr;
        }
        for (auto *t : tokens) if (t) t->Release();
        tokens.clear();
    }

    static LRESULT CALLBACK wndProc(HWND w, UINT msg, WPARAM wp, LPARAM lp) {
        auto *self = reinterpret_cast<Impl *>(GetWindowLongPtrW(w, GWLP_USERDATA));
        if (msg == WM_NCCREATE) {
            auto *cs = reinterpret_cast<CREATESTRUCTW *>(lp);
            self = static_cast<Impl *>(cs->lpCreateParams);
            SetWindowLongPtrW(w, GWLP_USERDATA, LONG_PTR(self));
            return TRUE;
        }
        if (!self) return DefWindowProcW(w, msg, wp, lp);
        switch (msg) {
        case WM_SPEECH_SETVOICE: self->handleSetVoice(int(wp)); return 0;
        case WM_SPEECH_SETRATE: self->handleSetRate(int(wp)); return 0;
        case WM_SPEECH_SPEAK: self->handleSpeak(reinterpret_cast<SpeakCmd *>(lp)); return 0;
        case WM_SPEECH_PAUSE: self->handlePause(); return 0;
        case WM_SPEECH_RESUME: self->handleResume(); return 0;
        case WM_SPEECH_STOP: self->handleStop(); return 0;
        case WM_SPEECH_SHUTDOWN:
            self->handleStop();
            DestroyWindow(w);
            return 0;
        case WM_TIMER:
            if (wp == 1) self->handleTimer();
            return 0;
        case WM_CLOSE:
            DestroyWindow(w);
            return 0;
        case WM_DESTROY:
            self->hidden = nullptr;
            PostQuitMessage(0);
            return 0;
        default: break;
        }
        return DefWindowProcW(w, msg, wp, lp);
    }

    void runThread() {
        HRESULT init = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
        bool uninit = SUCCEEDED(init);
        if (FAILED(init) && init != RPC_E_CHANGED_MODE) {
            fail(L"无法初始化 Windows 语音线程。");
            if (uninit) CoUninitialize();
            return;
        }
        WNDCLASSEXW wc{};
        wc.cbSize = sizeof(wc);
        wc.lpfnWndProc = &Impl::wndProc;
        wc.hInstance = GetModuleHandleW(nullptr);
        wc.lpszClassName = L"EXReader.SpeechEngine.Sta";
        RegisterClassExW(&wc);
        HWND w = CreateWindowExW(0, wc.lpszClassName, L"EXReaderSpeech", WS_OVERLAPPED,
                                 0, 0, 0, 0, nullptr, nullptr, wc.hInstance, this);
        if (!w) {
            fail(L"无法创建语音后台窗口。");
            if (uninit) CoUninitialize();
            return;
        }
        hidden = w;
        HRESULT hr = CoCreateInstance(kClsidSpVoice, nullptr, CLSCTX_INPROC_SERVER, IID_ISpVoice,
                                      reinterpret_cast<void **>(&voice));
        if (FAILED(hr) || !voice) {
            fail(L"无法创建 Windows SAPI 语音合成引擎。");
            DestroyWindow(w);
            MSG msg{};
            while (GetMessageW(&msg, nullptr, 0, 0) > 0) DispatchMessageW(&msg);
            cleanup();
            if (uninit) CoUninitialize();
            return;
        }
        auto en = enumerateVoiceTokens(true);
        if (!en.ok()) {
            fail(en.error.empty() ? L"未找到已安装的 Windows SAPI 语音。" : en.error);
            DestroyWindow(w);
            MSG msg{};
            while (GetMessageW(&msg, nullptr, 0, 0) > 0) DispatchMessageW(&msg);
            cleanup();
            if (uninit) CoUninitialize();
            return;
        }
        tokens = std::move(en.tokens);
        {
            std::lock_guard hold(gate);
            voices = en.info;
        }
        voice->SetVoice(tokens[0]);
        voice->SetRate(0);
        if (silent) {
            hr = CreateStreamOnHGlobal(nullptr, TRUE, &baseStream);
            WAVEFORMATEX wfx = pcmFormat();
            if (SUCCEEDED(hr) && baseStream) {
                hr = CoCreateInstance(kClsidSpStream, nullptr, CLSCTX_INPROC_SERVER, IID_ISpStream,
                                      reinterpret_cast<void **>(&stream));
            }
            if (SUCCEEDED(hr) && stream) hr = stream->SetBaseStream(baseStream, kSpdfidWaveFormatEx, &wfx);
            if (SUCCEEDED(hr)) hr = voice->SetOutput(stream, TRUE);
            if (FAILED(hr) || !stream) {
                fail(L"无法创建静默语音内存输出，已取消以免播放声音。");
                if (stream) { stream->Release(); stream = nullptr; }
                if (baseStream) { baseStream->Release(); baseStream = nullptr; }
                DestroyWindow(w);
                MSG msg{};
                while (GetMessageW(&msg, nullptr, 0, 0) > 0) DispatchMessageW(&msg);
                cleanup();
                if (uninit) CoUninitialize();
                return;
            }
        }
        readyFlag.store(true);
        if (readyEvent) SetEvent(readyEvent);
        MSG msg{};
        while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        cleanup();
        if (uninit) CoUninitialize();
    }
};

SpeechEngine::SpeechEngine(bool silent) : impl(std::make_unique<Impl>()) {
    impl->silent = silent;
}

SpeechEngine::~SpeechEngine() {
    shutdown();
}

bool SpeechEngine::start(HWND notifyHwnd, wstring &errorOut) {
    errorOut.clear();
    if (!impl) return false;
    if (impl->started.load()) {
        if (!impl->readyFlag.load()) errorOut = impl->startError;
        return impl->readyFlag.load();
    }
    impl->notify = notifyHwnd;
    impl->readyEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    if (!impl->readyEvent) { errorOut = L"无法初始化语音事件。"; return false; }
    impl->started.store(true);
    impl->thread = std::thread([this] { impl->runThread(); });
    DWORD waited = WaitForSingleObject(impl->readyEvent, 5000);
    if (waited != WAIT_OBJECT_0 || !impl->readyFlag.load()) {
        errorOut = impl->startError.empty() ? L"启动 Windows SAPI 语音服务超时。" : impl->startError;
        return false;
    }
    return true;
}

void SpeechEngine::setVoice(int index) {
    if (impl && impl->started.load() && impl->hidden) PostMessageW(impl->hidden, WM_SPEECH_SETVOICE, WPARAM(index), 0);
}
void SpeechEngine::setRate(int rate) {
    if (impl && impl->started.load() && impl->hidden) PostMessageW(impl->hidden, WM_SPEECH_SETRATE, WPARAM(rate), 0);
}
void SpeechEngine::speak(const wstring &text, u64 utterance) {
    if (!impl || !impl->started.load() || !impl->hidden) return;
    auto *cmd = new SpeakCmd{text, utterance};
    if (!PostMessageW(impl->hidden, WM_SPEECH_SPEAK, 0, LPARAM(cmd))) delete cmd;
}
void SpeechEngine::pause() {
    if (impl && impl->started.load() && impl->hidden) PostMessageW(impl->hidden, WM_SPEECH_PAUSE, 0, 0);
}
void SpeechEngine::resume() {
    if (impl && impl->started.load() && impl->hidden) PostMessageW(impl->hidden, WM_SPEECH_RESUME, 0, 0);
}
void SpeechEngine::stop() {
    if (impl && impl->started.load() && impl->hidden) PostMessageW(impl->hidden, WM_SPEECH_STOP, 0, 0);
}
void SpeechEngine::shutdown() {
    if (!impl) return;
    if (impl->started.exchange(false)) {
        HWND w = impl->hidden;
        if (w) PostMessageW(w, WM_SPEECH_SHUTDOWN, 0, 0);
        if (impl->thread.joinable()) impl->thread.join();
        impl->hidden = nullptr;
    }
    if (impl->readyEvent) { CloseHandle(impl->readyEvent); impl->readyEvent = nullptr; }
    impl->readyFlag.store(false);
}
vector<SpeechVoiceInfo> SpeechEngine::voices() const {
    if (!impl) return {};
    std::lock_guard hold(impl->gate);
    return impl->voices;
}
int SpeechEngine::selectedVoice() const { return impl ? impl->selected.load() : 0; }
int SpeechEngine::rate() const { return impl ? impl->currentRate.load() : 0; }
bool SpeechEngine::ready() const { return impl && impl->readyFlag.load(); }
bool SpeechEngine::silent() const { return impl && impl->silent; }
void SpeechEngine::take(std::deque<SpeechEvent> &out) {
    if (!impl) return;
    std::lock_guard hold(impl->gate);
    while (!impl->events.empty()) { out.push_back(std::move(impl->events.front())); impl->events.pop_front(); }
}

void SpeechStore::load() {
    prefs = SpeechPrefs{};
    std::ifstream in(configPath(), std::ios::binary);
    if (!in) return;
    std::string line;
    while (std::getline(in, line)) {
        if (!line.empty() && line.back() == '\r') line.pop_back();
        auto eq = line.find('=');
        if (eq == std::string::npos) continue;
        std::string key = line.substr(0, eq), val = line.substr(eq + 1);
        try {
            if (key == "voice") prefs.voiceIndex = std::clamp(std::stoi(val), 0, 63);
            else if (key == "rate") prefs.rate = std::clamp(std::stoi(val), -5, 5);
            else if (key == "continue") prefs.continuePages = val == "1" || val == "true";
        } catch (...) {
        }
    }
}

bool SpeechStore::save() const {
    std::error_code ec;
    fs::create_directories(configPath().parent_path(), ec);
    std::ostringstream out;
    out << "version=1\n";
    out << "voice=" << std::clamp(prefs.voiceIndex, 0, 63) << "\n";
    out << "rate=" << std::clamp(prefs.rate, -5, 5) << "\n";
    out << "continue=" << (prefs.continuePages ? 1 : 0) << "\n";
    auto tmp = configPath();
    tmp += L".tmp";
    {
        std::ofstream f(tmp, std::ios::binary | std::ios::trunc);
        if (!f) return false;
        auto text = out.str();
        f.write(text.data(), std::streamsize(text.size()));
        f.flush();
        if (!f) return false;
    }
    MoveFileExW(tmp.c_str(), configPath().c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH);
    std::ifstream verify(configPath(), std::ios::binary);
    return bool(verify);
}
} // namespace desk
