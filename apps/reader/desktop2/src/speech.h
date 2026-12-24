// SPDX-License-Identifier: MIT
#pragma once
#include "reader.h"
#include <deque>

namespace desk {
constexpr UINT SpeechMessage = WM_APP + 7;

struct SpeechVoiceInfo {
    wstring name;
    wstring id;
    wstring language;
};

enum class SpeechEventType {
    Ready, Voices, Started, Finished, Paused, Resumed, Stopped, Error
};

struct SpeechEvent {
    SpeechEventType type = SpeechEventType::Error;
    u64 utterance = 0;
    wstring message;
};

struct SpeechPrefs {
    int voiceIndex = 0;
    int rate = 0;
    bool continuePages = true;
};

class SpeechStore {
    fs::path base;
public:
    SpeechPrefs prefs;
    explicit SpeechStore(fs::path folder) : base(std::move(folder)) {}
    void load();
    bool save() const;
    fs::path configPath() const { return base / "speech.cfg"; }
};

// Real SAPI synthesis into an in-memory WAV buffer (used by self-tests and
// silent checks; never touches audio output devices or the filesystem).
// Returns true when a valid non-empty RIFF/WAVE buffer was produced.
bool speechSynthToMemory(const wstring &text, int voiceIndex, int rate, wstring &errorOut,
                         int *bytesOut = nullptr, bool *nonSilentOut = nullptr);
vector<SpeechVoiceInfo> speechEnumerateVoices(wstring &errorOut);

// Background STA SAPI speech engine. The voice object is created, owned and
// driven exclusively on a dedicated COM apartment thread. In silent mode the
// output is bound to an in-memory stream instead of audio speakers (used by
// headless tests and quiet native checks; no audible playback or files).
class SpeechEngine {
    struct Impl;
    std::unique_ptr<Impl> impl;
public:
    explicit SpeechEngine(bool silent = false);
    SpeechEngine(const SpeechEngine &) = delete;
    SpeechEngine &operator=(const SpeechEngine &) = delete;
    ~SpeechEngine();

    // Starts the STA thread and waits briefly until the SAPI voice is ready.
    bool start(HWND notify, wstring &errorOut);
    void setVoice(int index);
    void setRate(int rate);
    void speak(const wstring &text, u64 utterance);
    void pause();
    void resume();
    void stop();
    void shutdown();

    vector<SpeechVoiceInfo> voices() const;
    int selectedVoice() const;
    int rate() const;
    bool ready() const;
    bool silent() const;
    void take(std::deque<SpeechEvent> &out);
};
} // namespace desk
