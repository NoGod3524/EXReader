// SPDX-License-Identifier: MIT
#include "app.h"
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cwctype>

namespace desk {
namespace {
constexpr Color white = 0xffffff;

bool isSpaceChar(wchar_t c) { return c == L' ' || c == L'\t' || c == L'\r' || c == L'\n' || c == 0x3000; }

wstring pctText(float v) { return to_wstring(int(std::lround(std::clamp(v, 0.f, 1.f) * 100.f))) + L"%"; }

wstring rateText(int rate) {
    if (rate > 0) return L"+" + to_wstring(rate);
    return to_wstring(rate);
}

void wipeWString(wstring &s) {
    if (!s.empty()) SecureZeroMemory(s.data(), s.size() * sizeof(wchar_t));
    s.clear();
}

void wipeString(string &s) {
    if (!s.empty()) SecureZeroMemory(s.data(), s.size());
    s.clear();
}
} // namespace

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------
bool App::copyToClipboard(const wstring &s) {
    if (s.empty() || !interactive()) return false;
    size_t bytes = (s.size() + 1) * sizeof(wchar_t);
    HGLOBAL block = GlobalAlloc(GMEM_MOVEABLE, bytes);
    void *mem = block ? GlobalLock(block) : nullptr;
    if (!mem) { if (block) GlobalFree(block); return false; }
    memcpy(mem, s.c_str(), bytes);
    GlobalUnlock(block);
    if (!OpenClipboard(hwnd)) { GlobalFree(block); return false; }
    bool ok = EmptyClipboard() && SetClipboardData(CF_UNICODETEXT, block);
    CloseClipboard();
    if (!ok) GlobalFree(block);
    return ok;
}

EnhanceSettings App::effectiveEnhance() const {
    if (!doc || !fixedDoc() || !enhanceStore.settings.enabled || enhanceShowOriginal)
        return enhanceDefaults(false);
    return enhanceSanitize(enhanceStore.settings);
}

void App::syncEnhanceToWorker() {
    EnhanceSettings eff = effectiveEnhance();
    u64 fx = enhanceFingerprint(eff);
    if (worker) worker->setEnhance(eff);
    enhanceFx = fx;
}

void App::updateEnhance(const EnhanceSettings &next) {
    enhanceStore.settings = enhanceSanitize(next);
    enhanceStore.save();
    syncEnhanceToWorker();
    forgetImages();
    redraw();
}

void App::openEnhanceDialog() {
    clearFocus();
    setPopup(Popup::Enhance);
}

// ---------------------------------------------------------------------------
// Read aloud (SAPI)
// ---------------------------------------------------------------------------
void App::appendSpeechSentences(const wstring &text, int page, int baseOffset, vector<SpeechSentence> &out) {
    const size_t n = text.size();
    auto emit = [&](size_t a, size_t b) {
        while (a < b && isSpaceChar(text[a])) ++a;
        while (b > a && isSpaceChar(text[b - 1])) --b;
        if (b <= a) return;
        size_t pos = a;
        while (b - pos > 240) {
            size_t cut = pos + 240;
            size_t best = wstring::npos;
            for (size_t k = cut; k > pos + 70; --k) {
                wchar_t c = text[k];
                if (c == L'，' || c == L',' || c == L'、' || c == L'；' || c == L';' || c == L' ' || c == L'\t') {
                    best = k + 1;
                    break;
                }
            }
            size_t end = best == wstring::npos ? cut : best;
            if (end >= n) end = b;
            size_t s = pos, e = std::min(end, b);
            while (s < e && isSpaceChar(text[s])) ++s;
            while (e > s && isSpaceChar(text[e - 1])) --e;
            if (e > s) {
                wstring part = text.substr(s, e - s);
                for (auto &ch : part) if (ch == 0) ch = L' ';
                out.push_back({page, int(baseOffset + s), int(baseOffset + e), std::move(part)});
            }
            pos = end;
            while (pos < b && isSpaceChar(text[pos])) ++pos;
        }
        size_t s = pos, e = b;
        while (s < e && isSpaceChar(text[s])) ++s;
        while (e > s && isSpaceChar(text[e - 1])) --e;
        if (e > s) {
            wstring part = text.substr(s, e - s);
            for (auto &ch : part) if (ch == 0) ch = L' ';
            out.push_back({page, int(baseOffset + s), int(baseOffset + e), std::move(part)});
        }
    };
    auto isTerminator = [&](size_t i) {
        wchar_t c = text[i];
        if (c == L'。' || c == L'！' || c == L'？' || c == L'；' || c == L';' || c == L'!' || c == L'?' ||
            c == L'\n' || c == L'\r')
            return true;
        if (c == L'.') {
            bool nextBreak = i + 1 >= n || isSpaceChar(text[i + 1]);
            bool prevDigit = i > 0 && std::iswdigit(text[i - 1]);
            bool nextDigit = i + 1 < n && std::iswdigit(text[i + 1]);
            return nextBreak && !(prevDigit && nextDigit);
        }
        return false;
    };
    size_t start = 0;
    for (size_t i = 0; i < n; ++i) {
        if (!isTerminator(i)) continue;
        size_t end = i + 1;
        while (end < n) {
            wchar_t c = text[end];
            if (c == L'”' || c == L'"' || c == L'’' || c == L'\'' || c == L'）' || c == L')' ||
                c == L'」' || c == L'』' || c == L'】' || c == L']')
                ++end;
            else break;
        }
        emit(start, end);
        start = end;
        i = end > 0 ? end - 1 : i;
    }
    if (start < n) emit(start, n);
}

void App::ensureSpeechEngine() {
    if (speechEngine && speechEngine->ready()) return;
    if (speechEngine) { speechEngine.reset(); }
    speechSilent = testing || quietNative;
    speechEngine = std::make_unique<SpeechEngine>(speechSilent);
    wstring err;
    if (!speechEngine->start(hwnd, err)) {
        speechError = err.empty() ? L"无法启动 Windows SAPI 语音引擎。" : err;
        speechVoices.clear();
        speechEngine.reset();
        return;
    }
    speechVoices = speechEngine->voices();
    if (speechVoices.empty()) {
        speechError = L"未找到已安装的 Windows SAPI 语音。请先在 Windows 设置中安装语音包。";
        return;
    }
    speechVoiceSel = std::clamp(speechVoiceSel, 0, int(speechVoices.size()) - 1);
    speechRate = std::clamp(speechRate, -5, 5);
    speechError.clear();
    syncSpeechEngineSettings();
}

void App::syncSpeechEngineSettings() {
    if (!speechVoices.empty()) speechVoiceSel = std::clamp(speechVoiceSel, 0, int(speechVoices.size()) - 1);
    else speechVoiceSel = 0;
    speechRate = std::clamp(speechRate, -5, 5);
    if (speechEngine && speechEngine->ready()) {
        speechEngine->setVoice(speechVoiceSel);
        speechEngine->setRate(speechRate);
    }
    speechStore.prefs.voiceIndex = speechVoiceSel;
    speechStore.prefs.rate = speechRate;
    speechStore.prefs.continuePages = speechContinue;
    speechStore.save();
}

void App::openSpeechDialog() {
    clearFocus();
    ensureSpeechEngine();
    if (!doc && speechError.empty()) speechNote = L"请先打开文档，再选择文字、本页或本书开始朗读。";
    setPopup(Popup::Speech);
}

void App::stopSpeech(bool clearNote) {
    ++speechSession;
    ++speechUtt;
    speechActiveUtt = 0;
    speechSentences.clear();
    speechIndex = -1;
    speechWantPage = -1;
    speechAwaitPage = -1;
    speechAwaitInitial = false;
    speechAllowContinue = false;
    speechWholeBook = false;
    speechNextPage = -1;
    speechAwaitSession = 0;
    speechRestartOnResume = false;
    if (speechEngine) speechEngine->stop();
    speechPhase = SpeechPhase::Idle;
    if (clearNote) { speechNote.clear(); speechError.clear(); }
    if (hwnd) redraw();
}

void App::startSpeechSelection() {
    if (!doc) { notice(L"请先打开文档。"); return; }
    if (!doc->canSpeak) {
        speechError = L"此文档的 PDF 权限限制文字提取，无法朗读。";
        speechNote.clear();
        notice(speechError, 3200);
        setPopup(Popup::Speech);
        return;
    }
    ensureSpeechEngine();
    if (!speechEngine || !speechEngine->ready()) {
        if (speechError.empty()) speechError = L"Windows 语音引擎不可用。";
        setPopup(Popup::Speech);
        return;
    }
    if (!selection.active) {
        speechError = L"请先在页面中拖选要朗读的文字。";
        setPopup(Popup::Speech);
        return;
    }
    vector<SpeechSentence> list;
    int first = std::min(selection.start.page, selection.end.page);
    int last = std::max(selection.start.page, selection.end.page);
    for (int p = first; p <= last; ++p) {
        auto it = texts.find(p);
        if (it == texts.end() || !it->second.text) continue;
        auto rng = selected(p);
        if (!rng || rng->end <= rng->start) continue;
        const wstring &plain = it->second.text->plain;
        size_t a = std::clamp<size_t>(size_t(std::max(0, rng->start)), 0, plain.size());
        size_t b = std::clamp<size_t>(size_t(std::max(0, rng->end)), 0, plain.size());
        if (b > a) appendSpeechSentences(plain.substr(a, b - a), p, int(a), list);
    }
    if (list.empty()) {
        speechError = L"选中的内容没有可朗读的文字。";
        speechNote.clear();
        setPopup(Popup::Speech);
        return;
    }
    stopSpeech(false);
    speechSentences = std::move(list);
    speechError.clear();
    speechNote.clear();
    speechAllowContinue = false;
    speechWholeBook = false;
    speechNextPage = -1;
    if (popup != Popup::Speech) setPopup(Popup::Speech);
    speakSpeechIndex(0);
}

void App::startSpeechPage(bool wholeBook) {
    if (!doc) { notice(L"请先打开文档。"); return; }
    if (!doc->canSpeak) {
        speechError = L"此文档的 PDF 权限限制文字提取，无法朗读。";
        speechNote.clear();
        notice(speechError, 3200);
        setPopup(Popup::Speech);
        return;
    }
    ensureSpeechEngine();
    if (!speechEngine || !speechEngine->ready()) {
        if (speechError.empty()) speechError = L"Windows 语音引擎不可用。";
        setPopup(Popup::Speech);
        return;
    }
    stopSpeech(false);
    speechError.clear();
    speechNote.clear();
    speechPhase = SpeechPhase::Loading;
    speechWholeBook = wholeBook;
    speechAllowContinue = wholeBook || speechContinue;
    speechNextPage = current + 1;
    speechAwaitInitial = true;
    if (popup != Popup::Speech) setPopup(Popup::Speech);
    if (wholeBook && current > 0) {
        // "本书" starts at page 1 so the full book is read from the beginning.
        jump(0, false);
        speechNextPage = 1;
    }
    requestSpeechPage(current);
}

void App::requestSpeechPage(int page) {
    if (!doc || page < 0 || page >= doc->total()) {
        speechPhase = SpeechPhase::Finished;
        speechNote = L"朗读完成。";
        speechWantPage = -1;
        speechAwaitPage = -1;
        redraw();
        return;
    }
    speechPhase = SpeechPhase::Loading;
    speechAwaitPage = page;
    speechWantPage = page;
    speechAwaitSession = speechSession;
    auto it = texts.find(page);
    if (it != texts.end() && it->second.text) {
        handleSpeechPageText(page);
        return;
    }
    redraw();
}

void App::handleSpeechPageText(int page) {
    if (page != speechAwaitPage || page != speechWantPage) return;
    if (speechAwaitSession != speechSession) return;
    auto it = texts.find(page);
    if (it == texts.end() || !it->second.text) return;
    speechAwaitPage = -1;
    speechWantPage = -1;
    const wstring &plain = it->second.text->plain;
    vector<SpeechSentence> nextList;
    if (!plain.empty()) appendSpeechSentences(plain, page, 0, nextList);
    if (nextList.empty()) {
        if (speechAwaitInitial) {
            speechAwaitInitial = false;
            speechPhase = SpeechPhase::Idle;
            speechError = L"第 " + to_wstring(page + 1) + L" 页没有可提取的文字，可能是扫描图片或纯图像页面。";
            speechNote.clear();
            notice(speechError, 3600);
            redraw();
            return;
        }
        speechNote = L"第 " + to_wstring(page + 1) + L" 页没有可提取的文字，已跳过。";
        if (speechAllowContinue && doc && speechNextPage < doc->total()) {
            int np = speechNextPage++;
            requestSpeechPage(np);
        } else {
            speechPhase = SpeechPhase::Finished;
            speechNote = L"朗读完成。";
            redraw();
        }
        return;
    }
    if (speechAwaitInitial) {
        speechAwaitInitial = false;
        speechSentences = std::move(nextList);
        speechIndex = 0;
        speakSpeechIndex(0);
        return;
    }
    size_t base = speechSentences.size();
    for (auto &s : nextList) speechSentences.push_back(std::move(s));
    speakSpeechIndex(int(base));
}

void App::speakSpeechIndex(int index) {
    if (index < 0 || index >= int(speechSentences.size())) return;
    if (!speechEngine || !speechEngine->ready()) {
        speechPhase = SpeechPhase::Idle;
        speechError = L"Windows 语音引擎不可用。";
        return;
    }
    speechIndex = index;
    const auto &s = speechSentences[size_t(index)];
    if (doc && s.page >= 0 && s.page < doc->total() && s.page != current) jump(s.page, false);
    speechError.clear();
    speechNote.clear();
    speechActiveUtt = ++speechUtt;
    speechRestartOnResume = false;
    speechPhase = SpeechPhase::Speaking;
    speechEngine->speak(s.text, speechActiveUtt);
    redraw();
}

void App::speechNextSentence() {
    if (speechSentences.empty() || speechPhase == SpeechPhase::Idle || speechPhase == SpeechPhase::Loading) return;
    if (speechIndex + 1 < int(speechSentences.size())) {
        speakSpeechIndex(speechIndex + 1);
    } else if (speechAllowContinue && doc && speechNextPage < doc->total()) {
        int np = speechNextPage++;
        requestSpeechPage(np);
    }
}

void App::speechPrevSentence() {
    if (speechSentences.empty() || speechIndex <= 0 || speechPhase == SpeechPhase::Idle || speechPhase == SpeechPhase::Loading) return;
    speakSpeechIndex(speechIndex - 1);
}

void App::toggleSpeechPause() {
    if (!speechEngine || !speechEngine->ready()) return;
    collectSpeech();
    if (speechPhase == SpeechPhase::Speaking) {
        speechEngine->pause();
        speechPhase = SpeechPhase::Paused;
        redraw();
    } else if (speechPhase == SpeechPhase::Paused) {
        if (speechRestartOnResume) {
            speechRestartOnResume = false;
            speakSpeechIndex(speechIndex >= 0 ? speechIndex : 0);
        } else {
            speechEngine->resume();
            speechPhase = SpeechPhase::Speaking;
            redraw();
        }
    }
}

void App::collectSpeech() {
    if (!speechEngine) return;
    std::deque<SpeechEvent> batch;
    speechEngine->take(batch);
    if (batch.empty()) return;
    for (auto &e : batch) {
        switch (e.type) {
        case SpeechEventType::Ready:
        case SpeechEventType::Voices:
            break;
        case SpeechEventType::Started:
            if (speechActiveUtt && e.utterance == speechActiveUtt && speechPhase != SpeechPhase::Idle &&
                speechPhase != SpeechPhase::Paused)
                speechPhase = SpeechPhase::Speaking;
            break;
        case SpeechEventType::Paused:
            if (e.utterance == speechActiveUtt && speechPhase == SpeechPhase::Speaking) speechPhase = SpeechPhase::Paused;
            break;
        case SpeechEventType::Resumed:
            if (e.utterance == speechActiveUtt && speechPhase == SpeechPhase::Paused) speechPhase = SpeechPhase::Speaking;
            break;
        case SpeechEventType::Finished:
            if (speechActiveUtt && e.utterance == speechActiveUtt) {
                if (speechPhase == SpeechPhase::Paused) {
                    // The engine already completed just as the user paused; hold the
                    // sentence finished state and re-speak it only if resumed.
                    speechRestartOnResume = true;
                    break;
                }
                speechActiveUtt = 0;
                if (speechIndex + 1 < int(speechSentences.size())) {
                    speakSpeechIndex(speechIndex + 1);
                } else if (speechAllowContinue && doc && speechNextPage >= 0 && speechNextPage < doc->total()) {
                    int np = speechNextPage++;
                    requestSpeechPage(np);
                } else {
                    speechPhase = SpeechPhase::Finished;
                    speechNote = L"朗读完成。";
                    redraw();
                }
            }
            break;
        case SpeechEventType::Stopped:
            break;
        case SpeechEventType::Error:
            if (e.utterance == 0 || e.utterance == speechActiveUtt) {
                speechActiveUtt = 0;
                speechError = e.message.empty() ? L"Windows 语音合成失败。" : e.message;
                speechNote.clear();
                speechPhase = SpeechPhase::Idle;
                notice(speechError, 3600);
                redraw();
            }
            break;
        }
    }
}

// ---------------------------------------------------------------------------
// Translation (offline dictionary + LibreTranslate-compatible endpoint)
// ---------------------------------------------------------------------------
void App::openTranslateDialog() {
    cancelTranslation(true);
    translateMode=0;
    clearFocus();
    translateSourceLang = std::clamp(translateStore.config.sourceLang, 0, translateLanguageCount - 1);
    translateTargetLang = std::clamp(translateStore.config.targetLang, 1, translateLanguageCount - 1);
    translateError.clear();
    translateStatus.clear();
    if (doc && !doc->canCopy) {
        translateError = L"此文档的 PDF 权限限制复制文字，无法翻译选中内容。";
        translateSource.clear();
        translateSourcePage = -1;
    } else if (doc && selection.active) {
        captureTranslateSelection();
    }
    if (hwnd) {
        setEntry(Edit::TransUrl, translateStore.config.endpoint);
        setEntry(Edit::TransKey, L"");
        SendMessageW(edits[int(Edit::TransKey)], EM_SETPASSWORDCHAR, 0x25cf, 0);
    }
    translateRevealKey = false;
    setPopup(Popup::Translate);
}

bool App::translationCurrent() const {
    return doc && doc->canCopy && !busy && !reflowing && generation==translateDocument &&
           (translatePage || (selection.active && selection.start==translateSelection.start &&
                              selection.end==translateSelection.end)) &&
           current==translateSourcePage && relayoutToken==translateLayout && !translateSource.empty();
}

void App::chooseTranslateBlock(int index) {
    if(index<0 || index>=int(translateBlocks.size()))return;
    cancelTranslation(false);
    translateBlock=index;
    translateSource=translateBlocks[index];
    translateScroll=translateLimit=0;
    translateResult.clear();
    translateError.clear();
    translateStatus.clear();
}

void App::captureTranslateSelection(bool page) {
    cancelTranslation(true);
    if(!doc || busy || reflowing){translateError=L"请等待页面加载后再试。";return;}
    if(!doc->canCopy){translateError=L"此文档的 PDF 权限限制复制文字，无法翻译。";return;}
    if(!page && !selection.active){translateError=L"请先拖选文字，或选择当前页。";return;}
    int first=page?current:min(selection.start.page,selection.end.page);
    int last=page?current:max(selection.start.page,selection.end.page);
    constexpr size_t maxUnits=32768, blockUnits=1024;
    wstring text;
    for(int i=first;i<=last;++i){
        auto it=texts.find(i);
        if(it==texts.end() || !it->second.text){
            translateWantPage=i;
            translateError=L"正在加载页面文字，请稍后重新获取。";redraw();return;
        }
        if(it->second.error!=EXR_OK){translateError=L"无法完整提取此页文字。";return;}
        const auto &plain=it->second.text->plain;
        size_t start=0,end=plain.size();
        if(!page){
            auto range=selected(i);
            if(!range || range->start<0 || range->end<=range->start || size_t(range->end)>end){
                translateError=L"无法完整读取选区，请重新选择。";return;
            }
            start=range->start;end=range->end;
        }
        if(!text.empty())text+=L"\r\n";
        if(text.size()+end-start>maxUnits){
            translateError=L"超过 32,768 个 UTF-16 单元，请缩小选区。";return;
        }
        text.append(plain,start,end-start);
    }
    if(text.find_first_not_of(L" \r\n\t")==wstring::npos){
        translateError=L"没有可提取的文字，图片页不支持翻译。";return;
    }
    if(text.find(L'\0')!=wstring::npos ||
       !WideCharToMultiByte(CP_UTF8,WC_ERR_INVALID_CHARS,text.data(),int(text.size()),nullptr,0,nullptr,nullptr)){
        translateError=L"文字编码无效，请重新选择。";return;
    }
    // Prefer paragraph/sentence boundaries. Keep CRLF, surrogate pairs,
    // combining marks and joined emoji together on long unbroken lines.
    for(size_t pos=0;pos<text.size();){
        size_t end=std::min(text.size(),pos+blockUnits);
        if(end<text.size()){
            size_t split=text.find_last_of(L"\n。！？.!? ",end-1);
            if(split!=wstring::npos && split>=pos+blockUnits/2)end=split+1;
            while(end>pos){
                WORD type=0;
                GetStringTypeW(CT_CTYPE3,&text[end],1,&type);
                wchar_t c=text[end],prev=text[end-1];
                if(!IS_LOW_SURROGATE(c) && !(prev==L'\r' && c==L'\n') &&
                   c!=0x200d && prev!=0x200d && !(type&(C3_NONSPACING|C3_DIACRITIC)) &&
                   !(c==0xd83c && text[end+1]>=0xdffb && text[end+1]<=0xdfff))break;
                --end;
            }
            if(end==pos){translateBlocks.clear();translateError=L"字符组合过长，请缩小选区。";return;}
        }
        translateBlocks.push_back(text.substr(pos,end-pos));pos=end;
    }
    translateSelection=selection;
    translatePage=page;
    translateSourcePage=current;
    translateDocument=generation;
    translateLayout=relayoutToken;
    chooseTranslateBlock(0);
}

bool App::resolveTranslateEndpoint(wstring &normOut, wstring &originOut, wstring &errOut) {
    wstring raw = getEntry(Edit::TransUrl);
    if (raw.empty()) raw = translateStore.config.endpoint;
    string norm, origin;
    if (!validateTranslateEndpoint(raw, true, norm, origin, errOut)) return false;
    normOut = fromUTF8(norm.c_str());
    originOut = fromUTF8(origin.c_str());
    return true;
}

bool App::resolveTranslateKey(const string &normEndpoint, string &keyOut, bool &usedMemory, wstring &errOut) {
    keyOut.clear();
    usedMemory = false;
    errOut.clear();
    wstring typed = getEntry(Edit::TransKey);
    if (!typed.empty()) {
        keyOut = utf8(typed);
        wipeWString(typed);
        return true;
    }
    if (!translateSessionKey.empty() && translateSessionEndpoint == normEndpoint) {
        keyOut = translateSessionKey;
        usedMemory = true;
        return true;
    }
    if (translateStore.config.hasStoredKey) {
        string storedNorm;
        string ignoreOrigin;
        wstring ignoreErr;
        bool matches = !translateStore.config.endpoint.empty() &&
                       validateTranslateEndpoint(translateStore.config.endpoint, true, storedNorm, ignoreOrigin, ignoreErr) &&
                       storedNorm == normEndpoint;
        if (!matches) {
            errOut = L"端点地址已变更，出于安全原因不会复用已保存的 API 密钥，请重新输入并保存。";
            return false;
        }
        DWORD code = 0;
        if (translateCredGet(translateStore.config.accountId, normEndpoint, keyOut, &code)) return true;
        keyOut.clear();
        errOut = L"未能在 Windows 凭据管理器读取已保存的 API 密钥，请重新输入（不会以明文写入磁盘）。";
        return false;
    }
    return true;
}

void App::runOfflineTranslation() {
    if (!translationCurrent()) {
        cancelTranslation(true);
        translateError = L"请重新获取选区或当前页。";
        translateStatus.clear();
        redraw();
        return;
    }
    if (translateBusy) { notice(L"请先取消正在进行的在线翻译。"); return; }
    translateScroll=translateLimit=0;
    if (!offlineLoaded) {
        fs::path file = applicationRoot() / L"assets" / L"translate-offline.tsv";
        offlineLoaded = offlineDict.load(file);
    }
    wstring out, note, err;
    string srcCode = translateLanguageCode(std::clamp(translateSourceLang, 0, translateLanguageCount - 1));
    int tgtIdx = std::clamp(translateTargetLang, 1, translateLanguageCount - 1);
    string tgtCode = translateLanguageCode(tgtIdx);
    if (!offlineDict.translate(translateSource, fromUTF8(srcCode.c_str()), fromUTF8(tgtCode.c_str()),
                               out, note, err)) {
        translateResult.clear();
        translateError = err.empty() ? L"离线翻译失败。" : err;
        translateStatus.clear();
    } else {
        translateResult = std::move(out);
        translateError.clear();
        translateStatus = L"离线词典 · 未联网";
    }
    redraw();
}

void App::startOnlineTranslationConfirmed() {
    if (translateBusy) { notice(L"当前已有翻译请求正在进行。"); return; }
    if(popup!=Popup::TranslateConfirm || !translateReviewed || translateMode!=1)return;
    wstring endpoint,origin,error;
    if(!translationCurrent() || translateSource!=translatePendingText ||
       translateSourceLang!=translatePendingSource || translateTargetLang!=translatePendingTarget ||
       !resolveTranslateEndpoint(endpoint,origin,error) || endpoint!=translatePendingEndpoint){
        cancelTranslation(true);
        translateError=L"页面或翻译设置已变化，请重新获取并确认。";
        setPopup(Popup::Translate);
        return;
    }
    if (translatePendingNorm.empty()) {
        translateError = L"请先点击“在线翻译”并确认要发送的内容。";
        setPopup(Popup::Translate);
        redraw();
        return;
    }
    string key;
    bool usedMemory = false;
    wstring err;
    if (!resolveTranslateKey(translatePendingNorm, key, usedMemory, err)) {
        translateError = err;
        setPopup(Popup::Translate);
        redraw();
        return;
    }
    if(key!=translatePendingKey){
        wipeString(key);
        translateError=L"密钥已变化，请重新确认。";
        setPopup(Popup::Translate);
        return;
    }
    if (!translateWorker) translateWorker = std::make_unique<TranslationWorker>(hwnd);
    string srcCode = translateLanguageCode(translatePendingSource);
    string tgtCode = translateLanguageCode(translatePendingTarget);
    string textUtf8 = utf8(translateSource);
    u64 gen = translateWorker->start(translatePendingNorm, srcCode, tgtCode, textUtf8, key, true);
    wipeString(key);
    wipeString(textUtf8);
    if (gen == 0) {
        translateError = L"上一请求仍在结束中，请稍候再试。";
        setPopup(Popup::Translate);
        redraw();
        return;
    }
    translateGen = gen;
    translateActiveGen = gen;
    translateBusy = true;
    translateResult.clear();
    translateError.clear();
    translateStatus = L"正在请求 " + translatePendingOrigin + L"…";
    setPopup(Popup::Translate);
    redraw();
}

void App::collectTranslate() {
    if (!translateWorker) return;
    std::deque<TranslateWorkerResult> batch;
    translateWorker->take(batch);
    if (batch.empty()) return;
    for (auto &r : batch) {
        if (!translateBusy || r.generation != translateActiveGen) continue;
        if(!translationCurrent()){cancelTranslation(true);translateError=L"页面已变化，请重新获取。";redraw();continue;}
        translateScroll=translateLimit=0;
        translateBusy = false;
        translateActiveGen = 0;
        if (r.outcome.ok) {
            translateResult = r.outcome.result;
            translateError.clear();
            translateStatus = L"来自 " + translatePendingOrigin + L" 的译文";
        } else if (r.outcome.cancelled) {
            translateResult.clear();
            translateError.clear();
            translateStatus = L"请求已取消。";
        } else {
            translateResult.clear();
            translateError = r.outcome.error.empty() ? L"翻译失败。" : r.outcome.error;
            translateStatus.clear();
        }
        redraw();
    }
}

void App::cancelTranslation(bool clearSource) {
    if (translateWorker && translateBusy) translateWorker->cancel();
    if (translateBusy) {
        translateBusy = false;
        translateActiveGen = 0;
        translateResult.clear();
        translateError.clear();
        translateStatus = L"请求已取消。";
        redraw();
    }
    if (clearSource) {
        for(auto &block:translateBlocks)wipeWString(block);
        translateBlocks.clear();
        wipeString(translatePendingKey);
        translateWantPage=-1;
        translateSelection={};
        translatePage=translateReviewed=false;
        translateBlock=0;
        translateScroll=translateLimit=0;
        wipeWString(translatePendingText);
        wipeWString(translateSource);
        translateSource.clear();
        translateSourcePage = -1;
        translateResult.clear();
        translateError.clear();
        translateStatus.clear();
        translatePendingNorm.clear();
        wipeWString(translatePendingEndpoint);
        translatePendingEndpoint.clear();
        wipeWString(translatePendingOrigin);
        translatePendingOrigin.clear();
    }
}

// ---------------------------------------------------------------------------
// Action routing
// ---------------------------------------------------------------------------
bool App::handleMediaAction(Action act, int arg) {
    switch (act) {
    case Action::Cancel:
        if (popup == Popup::TranslateConfirm) { setPopup(Popup::Translate); return true; }
        if (popup == Popup::Translate) {
            cancelTranslation(false);
            auto oldKey = getEntry(Edit::TransKey);
            wipeWString(oldKey);
            setEntry(Edit::TransKey, L"");
            setPopup(Popup::None);
            return true;
        }
        if (popup == Popup::Speech) { setPopup(Popup::None); return true; }
        if (popup == Popup::Enhance) { setPopup(Popup::None); return true; }
        return false;

    case Action::SpeechOpen:
        if (popup == Popup::Speech) setPopup(Popup::None);
        else openSpeechDialog();
        return true;
    case Action::SpeechStartSelection: startSpeechSelection(); return true;
    case Action::SpeechStartPage: startSpeechPage(false); return true;
    case Action::SpeechStartBook: startSpeechPage(true); return true;
    case Action::SpeechPauseToggle: toggleSpeechPause(); return true;
    case Action::SpeechStop:
        stopSpeech(false);
        speechNote = L"已停止朗读。";
        redraw();
        return true;
    case Action::SpeechPrev: speechPrevSentence(); return true;
    case Action::SpeechNext: speechNextSentence(); return true;
    case Action::SpeechContinueToggle:
        speechContinue = !speechContinue;
        if (speechPhase == SpeechPhase::Speaking || speechPhase == SpeechPhase::Paused || speechPhase == SpeechPhase::Finished) {
            speechAllowContinue = speechWholeBook || speechContinue;
            if (speechAllowContinue && doc && speechNextPage <= current) speechNextPage = current + 1;
        }
        syncSpeechEngineSettings();
        redraw();
        return true;
    case Action::SpeechVoicePrev:
        if (!speechVoices.empty()) {
            speechVoiceSel = (speechVoiceSel - 1 + int(speechVoices.size())) % int(speechVoices.size());
            syncSpeechEngineSettings();
            speechNote = L"语音：" + speechVoices[size_t(speechVoiceSel)].name;
            redraw();
        }
        return true;
    case Action::SpeechVoiceNext:
        if (!speechVoices.empty()) {
            speechVoiceSel = (speechVoiceSel + 1) % int(speechVoices.size());
            syncSpeechEngineSettings();
            speechNote = L"语音：" + speechVoices[size_t(speechVoiceSel)].name;
            redraw();
        }
        return true;
    case Action::SpeechRate: {
        if (arg >= 100) speechRate = arg - 100;
        else speechRate += arg;
        speechRate = std::clamp(speechRate, -5, 5);
        syncSpeechEngineSettings();
        redraw();
        return true;
    }

    case Action::EnhanceOpen: openEnhanceDialog(); return true;
    case Action::EnhanceEnable:
        if (!doc || !fixedDoc()) return true;
        {
            EnhanceSettings s = enhanceStore.settings;
            s.enabled = !s.enabled;
            if (s.enabled) enhanceShowOriginal = false;
            updateEnhance(s);
        }
        return true;
    case Action::EnhanceOriginal:
        if (!doc || !fixedDoc() || !enhanceStore.settings.enabled) return true;
        enhanceShowOriginal = !enhanceShowOriginal;
        syncEnhanceToWorker();
        forgetImages();
        redraw();
        return true;
    case Action::EnhancePreset:
        if (!doc || !fixedDoc()) return true;
        enhanceShowOriginal = false;
        if (arg == 0) updateEnhance(enhancePresetScan());
        else if (arg == 1) updateEnhance(enhancePresetComic());
        else updateEnhance(enhanceDefaults(true));
        return true;
    case Action::EnhanceSharp:
    case Action::EnhanceContrast: {
        if (!doc || !fixedDoc()) return true;
        EnhanceSettings s = enhanceStore.settings;
        s.enabled = true;
        enhanceShowOriginal = false;
        bool sharp = act == Action::EnhanceSharp;
        float &v = sharp ? s.sharpness : s.contrast;
        if (arg >= 1000) v = float(arg - 1000) / 100.f;
        else v += float(arg) * 0.05f;
        v = std::clamp(v, 0.f, 1.f);
        updateEnhance(s);
        return true;
    }
    case Action::EnhanceAdaptive:
    case Action::EnhanceGray:
    case Action::EnhanceCleanup: {
        if (!doc || !fixedDoc()) return true;
        EnhanceSettings s = enhanceStore.settings;
        s.enabled = true;
        enhanceShowOriginal = false;
        if (act == Action::EnhanceAdaptive) s.adaptive = !s.adaptive;
        else if (act == Action::EnhanceGray) s.grayscale = !s.grayscale;
        else s.cleanup = !s.cleanup;
        updateEnhance(s);
        return true;
    }

    case Action::TranslateOpen:
        if (popup == Popup::Translate || popup == Popup::TranslateConfirm) {
            cancelTranslation(false);
            setPopup(Popup::None);
        } else {
            openTranslateDialog();
        }
        return true;
    case Action::TranslateScroll:
        translateScroll=std::clamp(translateScroll+arg*40.f,0.f,max(0.f,translateLimit));
        redraw();return true;
    case Action::TranslateBlock:
        chooseTranslateBlock(translateBlock+arg);
        redraw();return true;
    case Action::TranslatePage:
        captureTranslateSelection(true);
        redraw();return true;
    case Action::TranslateModeSet:
        cancelTranslation(false);
        translateScroll=translateLimit=0;
        translateMode = arg == 1 ? 1 : 0;
        translateResult.clear();
        translateError.clear();
        translateStatus.clear();
        redraw();
        return true;
    case Action::TranslateCapture:
        captureTranslateSelection();
        redraw();
        return true;
    case Action::TranslateSourceSet:
        if (arg >= 0 && arg < translateLanguageCount) {
            cancelTranslation(false);
            translateSourceLang = arg;
            translateStore.config.sourceLang = arg;
            translateStore.save();
            translateResult.clear();
            translateError.clear();
        }
        redraw();
        return true;
    case Action::TranslateTargetSet:
        if (arg >= 1 && arg < translateLanguageCount) {
            cancelTranslation(false);
            translateTargetLang = arg;
            translateStore.config.targetLang = arg;
            translateStore.save();
            translateResult.clear();
            translateError.clear();
        }
        redraw();
        return true;
    case Action::TranslateUrlInput: requestEdit(Edit::TransUrl); return true;
    case Action::TranslateKeyInput: requestEdit(Edit::TransKey); return true;
    case Action::TranslateRevealKey:
        translateRevealKey = !translateRevealKey;
        if (interactive()) {
            SendMessageW(edits[int(Edit::TransKey)], EM_SETPASSWORDCHAR, translateRevealKey ? 0 : 0x25cf, 0);
            InvalidateRect(edits[int(Edit::TransKey)], nullptr, TRUE);
            SetFocus(edits[int(Edit::TransKey)]);
        }
        return true;
    case Action::TranslateSave: {
        wstring normS, originS, err;
        if (!resolveTranslateEndpoint(normS, originS, err)) {
            translateError = err;
            redraw();
            return true;
        }
        string norm = utf8(normS);
        wstring typed = getEntry(Edit::TransKey);
        string key;
        if (!typed.empty()) key = utf8(typed);
        wipeWString(typed);
        string oldNorm;
        string ignoreOrigin;
        wstring ignoreErr;
        if (!translateStore.config.endpoint.empty())
            validateTranslateEndpoint(translateStore.config.endpoint, true, oldNorm, ignoreOrigin, ignoreErr);
        bool endpointChanged = !oldNorm.empty() && oldNorm != norm;
        if (endpointChanged) {
            DWORD delErr = 0;
            translateCredDelete(translateStore.config.accountId, &delErr);
            translateStore.config.hasStoredKey = false;
            wipeString(translateSessionKey);
            translateSessionEndpoint.clear();
        }
        if (!key.empty()) {
            DWORD credErr = 0;
            if (translateCredPut(translateStore.config.accountId, norm, key, &credErr)) {
                translateStore.config.hasStoredKey = true;
                wipeString(translateSessionKey);
                translateSessionEndpoint.clear();
                translateStatus = L"翻译设置已保存，API 密钥已存入 Windows 凭据管理器。";
            } else {
                // Never write plaintext secrets to disk: keep strictly in memory for this session.
                translateStore.config.hasStoredKey = false;
                wipeString(translateSessionKey);
                translateSessionKey = key;
                translateSessionEndpoint = norm;
                translateStatus = L"凭据管理器不可用：API 密钥仅保留在本次会话内存中，不会写入磁盘。";
            }
            wipeString(key);
            setEntry(Edit::TransKey, L"");
            if (hwnd) SendMessageW(edits[int(Edit::TransKey)], EM_SETPASSWORDCHAR, 0x25cf, 0);
            translateRevealKey = false;
        } else if (translateStore.config.hasStoredKey && endpointChanged) {
            translateStore.config.hasStoredKey = false;
        }
        translateStore.config.endpoint = fromUTF8(norm.c_str());
        translateStore.config.sourceLang = translateSourceLang;
        translateStore.config.targetLang = translateTargetLang;
        if (!translateStore.save()) {
            translateError = L"无法写入翻译设置文件，请检查本地目录权限。";
            return true;
        }
        translateError.clear();
        if (translateStatus.empty()) translateStatus = L"翻译设置已保存。";
        setEntry(Edit::TransUrl, translateStore.config.endpoint);
        redraw();
        return true;
    }
    case Action::TranslateOffline: runOfflineTranslation(); return true;
    case Action::TranslateOnline: {
        if (!translationCurrent()) {
            cancelTranslation(true);
            translateError = L"请重新获取选区或当前页。";
            translateStatus.clear();
            redraw();
            return true;
        }
        if (translateBusy) { notice(L"请先取消正在进行的在线翻译。"); return true; }
        if (translateSource.size() > maxTranslateTextChars) {
            translateError = L"选中的文字过长（最多约 5000 字），请分段翻译。";
            redraw();
            return true;
        }
        wstring normS, originS, err;
        if (!resolveTranslateEndpoint(normS, originS, err)) {
            translateError = err;
            translateStatus.clear();
            redraw();
            return true;
        }
        translateSourceLang = std::clamp(translateSourceLang, 0, translateLanguageCount - 1);
        translateTargetLang = std::clamp(translateTargetLang, 1, translateLanguageCount - 1);
        if (translateSourceLang == translateTargetLang && translateSourceLang != 0) {
            translateError = L"源语言与目标语言相同。";
            redraw();
            return true;
        }
        string key;
        bool usedMem = false;
        if (!resolveTranslateKey(utf8(normS), key, usedMem, err)) {
            wipeString(key);
            translateError = err;
            redraw();
            return true;
        }
        wipeString(translatePendingKey);
        translatePendingKey=key;
        wipeString(key);
        translateReviewed=false;
        translateScroll=translateLimit=0;
        translatePendingText=translateSource;
        translatePendingNorm = utf8(normS);
        wipeWString(translatePendingEndpoint);
        wipeWString(translatePendingOrigin);
        translatePendingEndpoint = normS;
        translatePendingOrigin = originS;
        translatePendingSource = translateSourceLang;
        translatePendingTarget = translateTargetLang;
        translateError.clear();
        translateStatus.clear();
        setPopup(Popup::TranslateConfirm);
        redraw();
        return true;
    }
    case Action::TranslateConfirmSend: startOnlineTranslationConfirmed(); return true;
    case Action::TranslateCancel: cancelTranslation(false); return true;
    case Action::TranslateCopy:
        if (translateResult.empty()) {
            notice(L"还没有可复制的译文。");
        } else if (copyToClipboard(translateResult)) {
            notice(L"已复制译文", 1500);
        } else if (!interactive()) {
            translateStatus = L"译文已生成（测试模式不写入系统剪贴板）。";
            redraw();
        } else {
            notice(L"无法访问剪贴板，请重试。");
        }
        return true;
    default:
        return false;
    }
}

bool App::mediaKey(UINT vk, bool ctrl, bool shift, bool alt, int edit) {
    if (!alt && ctrl && shift) {
        if (vk == 'R') {
            if (popup == Popup::Speech) setPopup(Popup::None);
            else openSpeechDialog();
            return true;
        }
        if (vk == 'T') {
            if (popup == Popup::Translate || popup == Popup::TranslateConfirm) {
                cancelTranslation(false);
                auto oldKey = getEntry(Edit::TransKey);
                wipeWString(oldKey);
                setEntry(Edit::TransKey, L"");
                setPopup(Popup::None);
            } else openTranslateDialog();
            return true;
        }
        if (vk == 'E') {
            if (popup == Popup::Enhance) setPopup(Popup::None);
            else openEnhanceDialog();
            return true;
        }
    }
    if (popup == Popup::Speech) {
        if (vk == VK_SPACE || vk == VK_RETURN) { toggleSpeechPause(); return true; }
        if (vk == VK_LEFT || vk == VK_UP) { speechPrevSentence(); return true; }
        if (vk == VK_RIGHT || vk == VK_DOWN) { speechNextSentence(); return true; }
        return false;
    }
    if (popup == Popup::Enhance) {
        if (vk == 'O') { handleMediaAction(Action::EnhanceOriginal, 0); return true; }
        if (vk == VK_SPACE) { handleMediaAction(Action::EnhanceEnable, 0); return true; }
        return false;
    }
    if((popup==Popup::TranslateConfirm || popup==Popup::Translate) && (vk==VK_NEXT || vk==VK_PRIOR)){
        doAction(Action::TranslateScroll,vk==VK_NEXT?1:-1);return true;
    }
    if (popup == Popup::TranslateConfirm) {
        if (ctrl && vk == VK_RETURN) { doAction(Action::TranslateConfirmSend); return true; }
        if (vk == VK_ESCAPE) { setPopup(Popup::Translate); return true; }
        return true;
    }
    if (popup == Popup::Translate) {
        if (vk == VK_TAB && translateMode == 1) {
            if (edit == int(Edit::TransUrl)) requestEdit(Edit::TransKey);
            else if (edit == int(Edit::TransKey)) requestEdit(Edit::TransUrl);
            else requestEdit(shift ? Edit::TransKey : Edit::TransUrl);
            return true;
        }
        if (edit == int(Edit::TransUrl) || edit == int(Edit::TransKey)) {
            if (vk == VK_RETURN) { doAction(Action::TranslateSave); return true; }
            return false;
        }
        if(vk=='P' || vk=='S'){doAction(vk=='P'?Action::TranslatePage:Action::TranslateCapture);return true;}
        if(vk==VK_LEFT || vk==VK_RIGHT){doAction(Action::TranslateBlock,vk==VK_LEFT?-1:1);return true;}
        if (vk == VK_RETURN && edit == -1) {
            if (translateMode == 0) doAction(Action::TranslateOffline);
            else doAction(Action::TranslateOnline);
            return true;
        }
        return false;
    }
    return false;
}

// ---------------------------------------------------------------------------
// Painting: read aloud
// ---------------------------------------------------------------------------
void App::paintSpeechPopup() {
    const auto &c = colors;
    hits.clear();
    d.fill(box(0, 0, W, H), 0x172329, 0, settings.dark ? .62f : .34f);
    float pw = std::min(620.f, W - 28.f);
    float ph = std::min(486.f, H - 28.f);
    Rect panel = popupRect = box((W - pw) * .5f, (H - ph) * .5f, pw, ph);
    d.shadow(panel, 16, 2.2f);
    d.fill(panel, c.panel, 16);
    d.border(panel, c.border, 16);
    float x = panel.l + 24, innerW = pw - 48;
    float y = panel.t + 20;

    bool ready = speechEngine && speechEngine->ready();
    d.symbol(Icon::Speaker, x + 11, y + 14, 21, c.accent);
    d.text(L"朗读（Windows 语音）", box(x + 30, y - 1, innerW - 160, 30), 18.5f, c.ink, 650);

    wstring pillText;
    Color pillBg = c.hover, pillFg = c.muted;
    switch (speechPhase) {
    case SpeechPhase::Speaking: pillText = L"正在朗读"; pillBg = c.focus; pillFg = c.accent; break;
    case SpeechPhase::Paused: pillText = L"已暂停"; pillBg = settings.dark ? 0x3f3523 : 0xfdf3e1; pillFg = settings.dark ? 0xffc56b : 0x9a5b08; break;
    case SpeechPhase::Loading: pillText = L"正在加载文字…"; pillBg = c.focus; pillFg = c.accent; break;
    case SpeechPhase::Finished: pillText = L"朗读完成"; pillBg = settings.dark ? 0x203a2f : 0xe7f5ee; pillFg = settings.dark ? 0x7fdca8 : 0x1e6b46; break;
    default: pillText = speechError.empty() ? (ready ? L"已就绪" : L"未启动") : L"需要注意";
        if (!speechError.empty()) { pillBg = settings.dark ? 0x4b2626 : 0xfde8e8; pillFg = settings.dark ? 0xff9e9e : 0xb42318; }
        break;
    }
    float pillW = max(66.f, d.measure(pillText, 12, 600) + 22);
    Rect pill = box(panel.r - 60 - pillW, y + 3, pillW, 24);
    d.fill(pill, pillBg, 12);
    d.text(pillText, pill, 12, pillFg, 600, Align::Center);
    control(box(panel.r - 48, y - 2, 33, 33), Icon::Close, Action::Cancel, L"关闭面板  Esc（朗读继续）", false, true, 0, 19);

    y += 36;
    d.text(L"本机 Windows SAPI 语音合成，不联网，不记录朗读文本。", box(x, y, innerW, 20), 11.8f, c.muted);
    y += 24;

    Rect card = box(x, y, innerW, 96);
    d.fill(card, c.side, 10);
    d.border(card, c.border, 10);
    wstring progress;
    if (!speechSentences.empty() && speechIndex >= 0 && speechIndex < int(speechSentences.size())) {
        progress = L"第 " + to_wstring(speechIndex + 1) + L" / " + to_wstring(speechSentences.size()) + L" 句";
        const auto &ss = speechSentences[size_t(speechIndex)];
        if (doc && ss.page >= 0) progress += L"  ·  第 " + to_wstring(ss.page + 1) + L" / " + to_wstring(doc->total()) + L" 页";
    } else if (speechPhase == SpeechPhase::Loading) {
        progress = L"正在提取页面文字…";
    } else {
        progress = doc ? (doc->canSpeak ? L"选择文字、本页或本书开始朗读" : L"此文档权限禁止提取文字用于朗读") : L"请先打开文档";
    }
    d.text(progress, box(card.l + 14, card.t + 8, card.width() - 28, 20), 11.8f, c.muted, 500);
    wstring currentText;
    if (speechIndex >= 0 && speechIndex < int(speechSentences.size())) currentText = oneLine(speechSentences[size_t(speechIndex)].text, 96);
    if (currentText.empty()) currentText = speechNote.empty() ? L"可朗读选中的文字、当前页，或连续朗读到下一页。" : oneLine(speechNote, 92);
    bool speakingNow = (speechPhase == SpeechPhase::Speaking || speechPhase == SpeechPhase::Paused) &&
                       speechIndex >= 0 && speechIndex < int(speechSentences.size());
    Rect sentenceBox = box(card.l + 10, card.t + 27, card.width() - 20, 28);
    if (speakingNow) {
        d.fill(sentenceBox, settings.dark ? 0x4b3a1f : 0xfff1c9, 6);
        d.fill(box(sentenceBox.l, sentenceBox.t + 4, 3.5f, sentenceBox.height() - 8), 0xf59e0b, 2);
    }
    d.text(currentText, box(sentenceBox.l + (speakingNow ? 11 : 4), sentenceBox.t, sentenceBox.width() - (speakingNow ? 16 : 8), sentenceBox.height()),
           13.5f, c.ink, 550);
    if (!speechError.empty()) {
        d.textWrap(speechError, box(card.l + 14, card.t + 58, card.width() - 28, 34), 11.6f,
                   settings.dark ? 0xffa6a6 : 0xb42318, 500, Align::Left, false, true);
    } else {
        wstring sub = speechNote.empty()
            ? wstring(L"快捷键：空格 暂停/继续 · ←/→ 上/下一句 · Esc 关闭面板")
            : oneLine(speechNote, 92);
        d.text(sub, box(card.l + 14, card.t + 62, card.width() - 28, 26), 11.3f, c.muted);
    }
    y += 108;

    // Voice selector row.
    d.text(L"语音", box(x, y, 46, 32), 12.5f, c.ink, 600);
    Rect vPrev = box(x + 52, y, 32, 32);
    Rect vNext = box(x + innerW - 32, y, 32, 32);
    Rect vBox = box(x + 90, y, innerW - 128, 32);
    bool hasVoices = !speechVoices.empty();
    control(vPrev, Icon::Prev, Action::SpeechVoicePrev, L"上一个语音", false, hasVoices && speechVoices.size() > 1, 0, 16);
    control(vNext, Icon::Next, Action::SpeechVoiceNext, L"下一个语音", false, hasVoices && speechVoices.size() > 1, 0, 16);
    d.fill(vBox, c.side, 7);
    d.border(vBox, c.border, 7);
    wstring vName = hasVoices ? speechVoices[size_t(std::clamp(speechVoiceSel, 0, int(speechVoices.size()) - 1))].name : L"未找到 Windows SAPI 语音";
    d.text(oneLine(vName, 46), box(vBox.l + 12, vBox.t, vBox.width() - 24, vBox.height()), 12.4f, hasVoices ? c.ink : c.muted, 500);
    d.text(to_wstring(speechVoices.size()) + L" 个", box(vBox.r - 56, vBox.t + 4, 48, 24), 10.8f, c.hint, 500, Align::Right);
    y += 42;

    // Rate row with clickable 11-step track.
    d.text(L"语速", box(x, y, 46, 32), 12.5f, c.ink, 600);
    Rect minus = box(x + 52, y, 30, 30);
    Rect plus = box(x + innerW - 30, y, 30, 30);
    control(minus, Icon::Minus, Action::SpeechRate, L"降低语速", false, speechRate > -5, -1, 15);
    control(plus, Icon::Plus, Action::SpeechRate, L"提高语速", false, speechRate < 5, 1, 15);
    Rect track = box(x + 90, y + 7, innerW - 190, 16);
    d.fill(track, c.hover, 8);
    float rateFrac = float(speechRate + 5) / 10.f;
    if (rateFrac > 0.01f) d.fill({track.l, track.t, track.l + track.width() * rateFrac, track.b}, c.accent, 8, .85f);
    int steps = 11;
    for (int i = 0; i < steps; ++i) {
        float cx = track.l + track.width() * (float(i) / float(steps - 1));
        d.dot(cx, track.cy(), i - 5 == speechRate ? 5.0f : 2.2f, i - 5 == speechRate ? c.accent : c.hint, i - 5 == speechRate ? 1.f : .7f);
        float left = track.l + track.width() * (float(i) / steps) - 6;
        Rect hitR = box(max(track.l, left), track.t - 6, min(track.r, track.l + track.width() * (float(i + 1) / steps) + 6), track.b + 6);
        addHit(hitR, Action::SpeechRate, L"语速 " + rateText(i - 5), 100 + (i - 5));
    }
    d.text(rateText(speechRate), box(x + innerW - 82, y, 44, 30), 12.8f, c.ink, 600, Align::Center);
    y += 42;

    auto btn = [&](Rect r, const wstring &label, Icon icon, Action act, int arg, bool primary, bool enabled, const wstring &tip = {}) {
        if (enabled) {
            if (primary) d.fill(r, primaryDown(r) && down.act == act ? 0xad3727 : (highlight(r) ? 0xc7442e : c.brand), 9);
            else d.fill(r, highlight(r) ? c.hover : c.panel, 9);
            if (!primary) d.border(r, c.border, 9);
        } else {
            d.fill(r, c.hover, 9);
            d.border(r, c.border, 9);
        }
        Color fg = !enabled ? c.hint : primary ? white : c.ink;
        float textW = d.measure(label, 12.8f, 600);
        float total = textW + (icon == Icon::None ? 0 : 23);
        float lx = r.cx() - total * .5f;
        if (icon != Icon::None) d.symbol(icon, lx + 8, r.cy(), 17, fg);
        d.text(label, box(lx + (icon == Icon::None ? 0 : 23), r.t, textW + 4, r.height()), 12.8f, fg, 600);
        addHit(r, act, tip, arg, enabled);
    };

    float gap3 = 8;
    float bw3 = (innerW - gap3 * 2) / 3;
    bool docOk = doc && doc->canSpeak && ready;
    bool selOk = docOk && selection.active;
    btn(box(x, y, bw3, 38), L"朗读选中", Icon::Select, Action::SpeechStartSelection, 0, false, selOk,
        selOk ? L"朗读当前选中的文字" : L"请先选中文字并确保文档允许提取文字");
    btn(box(x + bw3 + gap3, y, bw3, 38), L"朗读本页", Icon::Speaker, Action::SpeechStartPage, 0, false, docOk, L"从当前页开始朗读");
    btn(box(x + (bw3 + gap3) * 2, y, bw3, 38), L"朗读本书", Icon::Book, Action::SpeechStartBook, 0, true, docOk, L"从第一页连续朗读到末页");
    y += 46;

    float bw4 = (innerW - 6 * 3) / 4;
    bool canControl = !speechSentences.empty() && (speechPhase == SpeechPhase::Speaking || speechPhase == SpeechPhase::Paused || speechPhase == SpeechPhase::Finished);
    btn(box(x, y, bw4, 36), L"上一句", Icon::Prev, Action::SpeechPrev, 0, false, canControl && speechIndex > 0);
    bool paused = speechPhase == SpeechPhase::Paused;
    btn(box(x + (bw4 + 6), y, bw4, 36), paused ? L"继续" : L"暂停", paused ? Icon::Play : Icon::Pause, Action::SpeechPauseToggle, 0, false,
        speechPhase == SpeechPhase::Speaking || speechPhase == SpeechPhase::Paused);
    btn(box(x + (bw4 + 6) * 2, y, bw4, 36), L"下一句", Icon::Next, Action::SpeechNext, 0, false, canControl);
    btn(box(x + (bw4 + 6) * 3, y, bw4, 36), L"停止", Icon::Stop, Action::SpeechStop, 0, false, speechPhase != SpeechPhase::Idle);
    y += 46;

    Rect cont = box(x, y, innerW, 30);
    if (highlight(cont)) d.fill(cont, c.hover, 7);
    Rect boxR = box(cont.l + 6, cont.cy() - 8, 16, 16);
    d.fill(boxR, speechContinue ? c.brand : c.side, 4);
    d.border(boxR, speechContinue ? c.brand : c.hint, 4, 1.2f);
    if (speechContinue) d.symbol(Icon::Check, boxR.cx(), boxR.cy(), 11, white);
    d.text(L"连续朗读到下一页（跨页继续）", box(boxR.r + 10, cont.t, 300, cont.height()), 12.4f, c.ink, 500);
    d.text(speechContinue ? L"已开启" : L"仅当前页", box(cont.r - 80, cont.t, 74, cont.height()), 11.5f, speechContinue ? c.accent : c.muted, 500, Align::Right);
    addHit(cont, Action::SpeechContinueToggle, L"控制本页读完后是否继续朗读下一页");
    y += 36;

    wstring foot = doc
        ? (speechSilent ? L"测试/静默模式：语音输出到 WAV，不播放到扬声器。" : L"切换或关闭文档时会自动停止并取消待处理内容。")
        : L"打开文档后即可使用本机语音朗读。";
    d.text(foot, box(x, panel.b - 28, innerW, 18), 11.2f, c.muted);
}

// ---------------------------------------------------------------------------
// Painting: enhancement
// ---------------------------------------------------------------------------
void App::paintEnhancePopup() {
    const auto &c = colors;
    hits.clear();
    d.fill(box(0, 0, W, H), 0x172329, 0, settings.dark ? .62f : .34f);
    bool applicable = doc && fixedDoc();
    float pw = std::min(580.f, W - 28.f);
    float ph = std::min(474.f, H - 28.f);
    Rect panel = popupRect = box((W - pw) * .5f, (H - ph) * .5f, pw, ph);
    d.shadow(panel, 16, 2.2f);
    d.fill(panel, c.panel, 16);
    d.border(panel, c.border, 16);
    float x = panel.l + 24, innerW = pw - 48;
    float y = panel.t + 20;
    const auto &s = enhanceStore.settings;
    bool active = applicable && s.enabled && !enhanceShowOriginal;

    d.symbol(Icon::Enhance, x + 11, y + 14, 21, c.accent);
    d.text(L"扫描与漫画图像增强", box(x + 30, y - 1, innerW - 160, 30), 18.5f, c.ink, 650);
    wstring pillText = !applicable ? L"不适用" : enhanceShowOriginal ? L"原图对照" : s.enabled ? L"已启用" : L"未启用";
    Color pillBg = active ? (settings.dark ? 0x203a2f : 0xe7f5ee) : c.hover;
    Color pillFg = active ? (settings.dark ? 0x7fdca8 : 0x1e6b46) : c.muted;
    float pillW = max(66.f, d.measure(pillText, 12, 600) + 22);
    Rect pill = box(panel.r - 60 - pillW, y + 3, pillW, 24);
    d.fill(pill, pillBg, 12);
    d.text(pillText, pill, 12, pillFg, 600, Align::Center);
    control(box(panel.r - 48, y - 2, 33, 33), Icon::Close, Action::Cancel, L"关闭  Esc", false, true, 0, 19);

    y += 38;
    if (!applicable) {
        Rect info = box(x, y, innerW, 46);
        d.fill(info, c.side, 8);
        d.border(info, c.border, 8);
        d.textWrap(L"扫描与漫画增强仅适用于 PDF、CBZ、PPT/PPTX 等固定版式文档。当前没有打开固定版式文档，流式排版保持原样。",
                   info.pad(12, 4), 11.8f, c.muted, 500, Align::Left, false, true);
        y += 56;
    }

    auto toggleCard = [&](Rect r, const wstring &label, const wstring &sub, bool on, Action act, bool enabled) {
        d.fill(r, on ? (settings.dark ? 0x2b2f37 : c.focus) : c.side, 8);
        d.border(r, on ? (settings.dark ? 0x7a4a3c : 0xf1c7b8) : c.border, 8);
        if (enabled && highlight(r)) d.fill(r, c.hover, 8, .5f);
        Rect bx = box(r.l + 12, r.cy() - 8, 16, 16);
        d.fill(bx, on ? c.brand : c.panel, 4);
        d.border(bx, on ? c.brand : c.hint, 4, 1.2f);
        if (on) d.symbol(Icon::Check, bx.cx(), bx.cy(), 11, white);
        d.text(label, box(bx.r + 9, r.t + 5, r.width() - 45, 19), 12.5f, enabled ? c.ink : c.hint, 600);
        d.text(sub, box(bx.r + 9, r.t + 22, r.width() - 45, 16), 10.6f, enabled ? c.muted : c.hint);
        addHit(r, act, {}, 0, enabled);
    };
    float half = (innerW - 10) / 2;
    toggleCard(box(x, y, half, 42), L"启用图像增强", L"处理渲染缓冲，不改原文件", s.enabled && applicable, Action::EnhanceEnable, applicable);
    toggleCard(box(x + half + 10, y, half, 42), L"原图对照", enhanceShowOriginal ? L"正在显示原始图像" : L"显示增强后的图像", s.enabled && enhanceShowOriginal && applicable,
               Action::EnhanceOriginal, applicable && s.enabled);
    y += 52;

    // Presets.
    d.text(L"预设", box(x, y + 4, 44, 30), 12.5f, c.ink, 600);
    float px = x + 50;
    const wchar_t *presetNames[] = {L"扫描件", L"漫画", L"默认"};
    for (int i = 0; i < 3; ++i) {
        Rect r = box(px + i * 88.f, y, 80, 30);
        if (highlight(r) && applicable) d.fill(r, c.hover, 7);
        d.fill(r, c.side, 7);
        d.border(r, c.border, 7);
        d.text(presetNames[i], r, 12.2f, applicable ? c.ink : c.hint, 600, Align::Center);
        addHit(r, Action::EnhancePreset, i == 0 ? L"适合扫描文档：自适应色阶、灰度化、纸张净化与锐化" :
                                     i == 1 ? L"适合彩色漫画：对比度、自适应色阶与锐化，保留彩色" :
                                              L"恢复默认增强参数", i, applicable);
    }
    y += 40;

    auto slider = [&](const wstring &label, float value, Action act, const wstring &tip) {
        float rowH = 40;
        d.text(label, box(x, y, 54, rowH), 12.5f, c.ink, 600);
        Rect minus = box(x + 56, y + 5, 28, 28);
        Rect plus = box(x + innerW - 28, y + 5, 28, 28);
        control(minus, Icon::Minus, act, L"降低" + label, false, applicable && value > 0.005f, -5, 14);
        control(plus, Icon::Plus, act, L"提高" + label, false, applicable && value < 0.995f, 5, 14);
        Rect track = box(x + 90, y + 12, innerW - 196, 16);
        d.fill(track, c.hover, 8);
        if (value > 0.01f && applicable) d.fill({track.l, track.t, track.l + track.width() * value, track.b}, c.accent, 8, .85f);
        d.dot(track.l + track.width() * value, track.cy(), 6.2f, applicable ? c.accent : c.hint);
        for (int i = 0; i <= 10; ++i) {
            float left = track.l + track.width() * (float(i) / 11.f);
            float right = track.l + track.width() * (float(i + 1) / 11.f);
            addHit(box(max(track.l, left), track.t - 6, min(track.r, right), track.b + 6), act, tip, 1000 + i * 10, applicable);
        }
        d.text(pctText(value), box(x + innerW - 92, y, 60, rowH), 12.6f, applicable ? c.ink : c.hint, 600, Align::Right);
        y += rowH;
    };
    slider(L"锐化", s.sharpness, Action::EnhanceSharp, L"锐化蒙版强度（0–100%）");
    slider(L"对比度", s.contrast, Action::EnhanceContrast, L"对比度增强强度（0–100%）");

    // Three option chips.
    float gap3 = 8, cw = (innerW - gap3 * 2) / 3;
    struct ChipDef { const wchar_t *label; const wchar_t *tip; bool on; Action act; };
    ChipDef chips[] = {
        {L"自适应色阶", L"保守拉伸扫描底灰与墨色（1.5%–98.5% 百分位）", s.adaptive, Action::EnhanceAdaptive},
        {L"灰度化", L"以亮度生成中性灰度图像", s.grayscale, Action::EnhanceGray},
        {L"纸张净化", L"净化接近白色的纸底与接近黑色的墨色，保留彩色区域", s.cleanup, Action::EnhanceCleanup},
    };
    for (int i = 0; i < 3; ++i) {
        Rect r = box(x + i * (cw + gap3), y, cw, 34);
        bool on = chips[i].on && applicable;
        d.fill(r, on ? (settings.dark ? 0x2b2f37 : c.focus) : c.side, 8);
        d.border(r, on ? (settings.dark ? 0x7a4a3c : 0xf1c7b8) : c.border, 8);
        if (applicable && highlight(r)) d.fill(r, c.hover, 8, .45f);
        Rect bx = box(r.l + 10, r.cy() - 7, 14, 14);
        d.fill(bx, on ? c.brand : c.panel, 3);
        d.border(bx, on ? c.brand : c.hint, 3, 1.2f);
        if (on) d.symbol(Icon::Check, bx.cx(), bx.cy(), 9.5f, white);
        d.text(chips[i].label, box(bx.r + 7, r.t, r.width() - 32, r.height()), 11.8f, applicable ? c.ink : c.hint, 550);
        addHit(r, chips[i].act, chips[i].tip, 0, applicable);
    }
    y += 46;

    Rect info = box(x, y, innerW, max(46.f, panel.b - 58 - y));
    d.fill(info, c.side, 9);
    d.border(info, c.border, 9);
    wstring stateLine = !applicable ? L"当前文档不支持图像增强" :
                        !s.enabled ? L"增强已关闭：当前显示原始渲染。" :
                        enhanceShowOriginal ? L"原图对照已开启：当前显示未增强的原始渲染。" :
                        L"增强已启用：渲染缓冲只处理一次，缓存结果不会重复增强。";
    d.text(stateLine, box(info.l + 14, info.t + 8, info.width() - 28, 22), 11.8f, active ? c.accent : c.ink, 600);
    d.textWrap(L"仅作用于当前视图的渲染缓冲；PDF/CBZ 原始文件始终只读不改动，缩放、旋转、裁边与文字/批注叠加层保持原坐标；alpha 通道逐字节保留。",
               box(info.l + 14, info.t + 29, info.width() - 28, info.height() - 34), 11.1f, c.muted, 400, Align::Left, false, true);

    Rect done = box(panel.r - 116, panel.b - 46, 92, 34);
    if (highlight(done)) d.fill(done, c.hover, 8);
    d.fill(done, c.side, 8);
    d.border(done, c.border, 8);
    d.text(L"完成", done, 12.8f, c.ink, 600, Align::Center);
    addHit(done, Action::Cancel, L"关闭面板  Esc");
}

// ---------------------------------------------------------------------------
// Painting: translation panel + consent
// ---------------------------------------------------------------------------
void App::paintTranslatePopup() {
    const auto &c = colors;
    hits.clear();
    d.fill(box(0, 0, W, H), 0x172329, 0, settings.dark ? .62f : .34f);
    float pw = std::min(660.f, W - 28.f);
    float ph = std::min(598.f, H - 20.f);
    Rect panel = popupRect = box((W - pw) * .5f, (H - ph) * .5f, pw, ph);
    d.shadow(panel, 16, 2.2f);
    d.fill(panel, c.panel, 16);
    d.border(panel, c.border, 16);
    float x = panel.l + 24, innerW = pw - 48;
    float y = panel.t + 18;

    d.symbol(Icon::Translate, x + 11, y + 13, 20, c.accent);
    d.text(L"选区与整页翻译", box(x + 30, y - 2, innerW - 180, 28), 18.f, c.ink, 650);
    wstring pillText = translateMode == 0 ? L"离线 · 不联网" : L"在线 · LibreTranslate";
    float pillW = max(72.f, d.measure(pillText, 11.8f, 600) + 20);
    Rect pill = box(panel.r - 58 - pillW, y + 2, pillW, 23);
    d.fill(pill, translateMode == 0 ? (settings.dark ? 0x203a2f : 0xe7f5ee) : c.focus, 11);
    d.text(pillText, pill, 11.8f, translateMode == 0 ? (settings.dark ? 0x7fdca8 : 0x1e6b46) : c.accent, 600, Align::Center);
    control(box(panel.r - 47, y - 3, 32, 32), Icon::Close, Action::Cancel, L"关闭  Esc", false, true, 0, 18);
    y += 32;

    // Mode tabs.
    Rect tabs = box(x, y, innerW, 32);
    d.fill(tabs, c.hover, 8);
    float half = (innerW - 4) * .5f;
    Rect t0 = box(tabs.l + 2, tabs.t + 2, half, 28), t1 = box(tabs.l + 2 + half, tabs.t + 2, half, 28);
    if (translateMode == 0) { d.fill(t0, c.panel, 6); d.border(t0, c.border, 6); }
    if (translateMode == 1) { d.fill(t1, c.panel, 6); d.border(t1, c.border, 6); }
    d.text(L"离线词典（无网络）", t0, 12.2f, translateMode == 0 ? c.accent : c.muted, translateMode == 0 ? 650 : 500, Align::Center);
    d.text(L"在线 LibreTranslate", t1, 12.2f, translateMode == 1 ? c.accent : c.muted, translateMode == 1 ? 650 : 500, Align::Center);
    addHit(t0, Action::TranslateModeSet, L"使用内置开放许可词库，不发送任何内容", 0);
    addHit(t1, Action::TranslateModeSet, L"发送到用户配置的 LibreTranslate 兼容服务（每次需确认）", 1);
    y += 38;

    // Source card.
    wstring sourcePreview = translateSource.empty() ? L"点击“当前页”提取本页文字，或返回文档拖选多个段落。" : translateSource;
    wstring label=translateSource.empty()?L"待翻译":(translatePage?L"第 "+to_wstring(translateSourcePage+1)+L" 页":L"选区")+
        L"   ·   第 "+to_wstring(translateBlock+1)+L" / "+to_wstring(translateBlocks.size())+L" 段";
    d.text(label,box(x,y,innerW-322,20),11.6f,c.muted,600);
    auto sourceButton=[&](int pos,const wstring &name,Action act,int arg,bool enabled){
        Rect b=box(x+innerW-312+pos*79,y-2,75,22);
        if(enabled && highlight(b))d.fill(b,c.hover,5);
        d.text(name,b,11.6f,enabled?c.accent:c.hint,600,Align::Center);
        addHit(b,act,name,arg,enabled);
    };
    sourceButton(0,L"上一段  ←",Action::TranslateBlock,-1,translateBlock>0);
    sourceButton(1,L"下一段  →",Action::TranslateBlock,1,translateBlock+1<int(translateBlocks.size()));
    sourceButton(2,L"选区  S",Action::TranslateCapture,0,doc && doc->canCopy && selection.active);
    sourceButton(3,L"当前页  P",Action::TranslatePage,0,doc && doc->canCopy);
    y += 20;
    Rect srcBox = box(x, y, innerW, 46);
    d.fill(srcBox, c.side, 8);
    d.border(srcBox, c.border, 8);
    d.clip(srcBox.pad(10, 3));
    d.textWrap(oneLine(sourcePreview,140), box(srcBox.l + 10, srcBox.t + 3, srcBox.width() - 20, srcBox.height() - 6), 12.2f,
               translateSource.empty() ? c.hint : c.ink, 500, Align::Left, false, true);
    d.releaseClip();
    y += 52;

    // Language chips.
    auto chipRow = [&](const wstring &label, int first, int count, int selected, Action act, bool allowAuto) {
        d.text(label, box(x, y, 58, 26), 11.6f, c.ink, 600);
        float startX = x + 60, gap = 4;
        float avail = innerW - 60;
        float cw = (avail - gap * (count - 1)) / count;
        for (int i = 0; i < count; ++i) {
            int idx = first + i;
            Rect r = box(startX + i * (cw + gap), y, cw, 26);
            bool on = selected == idx;
            if (on) { d.fill(r, c.focus, 6); d.border(r, settings.dark ? 0x7a4a3c : 0xf1c7b8, 6); }
            else if (highlight(r)) d.fill(r, c.hover, 6);
            else { d.fill(r, c.side, 6); d.border(r, c.border, 6); }
            d.text(translateLanguageName(idx), r, 10.8f, on ? c.accent : c.ink, on ? 650 : 500, Align::Center);
            addHit(r, act, (allowAuto && idx == 0) ? L"自动检测源语言" : wstring(L"选择") + translateLanguageName(idx), idx);
        }
        y += 30;
    };
    chipRow(L"源语言", 0, translateLanguageCount, translateSourceLang, Action::TranslateSourceSet, true);
    chipRow(L"目标语言", 1, translateLanguageCount - 1, translateTargetLang, Action::TranslateTargetSet, false);
    y += 2;

    bool hasSource = !translateSource.empty();
    if (translateMode == 0) {
        d.text(L"内置 CC0 开放许可阅读词库，支持简体中文与 English 互译；完全离线，不发送任何内容。",
               box(x, y, innerW, 20), 11.2f, c.muted);
        y += 24;
    } else {
        // Endpoint field.
        d.text(L"端点 URL（本机 localhost 可 HTTP，其他地址必须 HTTPS）", box(x, y, innerW, 17), 11.2f, c.muted, 600);
        y += 17;
        Rect urlField = box(x, y, innerW, 30);
        d.fill(urlField, c.side, 7);
        d.border(urlField, editSelection == int(Edit::TransUrl) ? c.accent : c.border, 7, 1.2f);
        transUrlEdit = {urlField.l + 10, urlField.t + 5, urlField.r - 10, urlField.b - 5};
        if (testing || !interactive()) {
            wstring shown = getEntry(Edit::TransUrl);
            if (shown.empty()) shown = translateStore.config.endpoint;
            d.text(oneLine(shown.empty() ? wstring(L"例如 https://libretranslate.example.com 或 http://127.0.0.1:5000") : shown, 86),
                   transUrlEdit, 12.f, shown.empty() ? c.hint : c.ink);
        }
        addHit(transUrlEdit, Action::TranslateUrlInput, L"配置 LibreTranslate 兼容端点");
        y += 35;
        // API key field.
        d.text(L"API 密钥（可选；仅存 Windows 凭据管理器，不写入明文文件）", box(x, y, innerW, 17), 11.2f, c.muted, 600);
        y += 17;
        Rect keyField = box(x, y, innerW, 30);
        d.fill(keyField, c.side, 7);
        d.border(keyField, editSelection == int(Edit::TransKey) ? c.accent : c.border, 7, 1.2f);
        transKeyEdit = {keyField.l + 10, keyField.t + 5, keyField.r - 42, keyField.b - 5};
        if (testing || !interactive()) {
            wstring placeholder = !translateSessionKey.empty() && !translateSessionEndpoint.empty()
                ? L"已在本次会话内存中保留"
                : translateStore.config.hasStoredKey ? L"已保存（绑定当前端点，更改端点后不复用）" : L"未设置（如服务端不需要可留空）";
            d.text(placeholder, transKeyEdit, 12.f, c.hint);
        }
        addHit(transKeyEdit, Action::TranslateKeyInput, L"输入可选 API 密钥");
        control(box(keyField.r - 36, keyField.t + 1, 32, 28), translateRevealKey ? Icon::EyeOff : Icon::Eye,
                Action::TranslateRevealKey, translateRevealKey ? L"隐藏密钥" : L"显示密钥", false, true, 0, 16);
        y += 35;
        d.text(L"每次在线翻译前都会显示目标地址和将发送的文本，确认后才发送；不跟随重定向。",
               box(x, y, innerW, 18), 11.f, c.muted);
        y += 23;
    }

    // Action row.
    float by = y;
    Rect bSave{}, bMain{}, bCancel{}, bCopy{};
    if (translateMode == 1) {
        bSave = box(x, by, 98, 34);
        bMain = box(x + 106, by, 146, 34);
        if (translateBusy) bCancel = box(x + 260, by, 106, 34);
        bCopy = box(panel.r - 24 - 106, by, 106, 34);
    } else {
        bMain = box(x, by, 132, 34);
        bCopy = box(x + 140, by, 106, 34);
    }
    auto flatBtn = [&](Rect r, const wstring &label, Icon icon, Action act, bool primary, bool enabled) {
        if (!enabled) { d.fill(r, c.hover, 8); d.border(r, c.border, 8); }
        else if (primary) d.fill(r, primaryDown(r) && down.act == act ? 0xad3727 : (highlight(r) ? 0xc7442e : c.brand), 8);
        else { d.fill(r, highlight(r) ? c.hover : c.panel, 8); d.border(r, c.border, 8); }
        Color fg = !enabled ? c.hint : primary ? white : c.ink;
        float tw = d.measure(label, 12.4f, 600);
        float total = tw + (icon == Icon::None ? 0 : 21);
        float lx = r.cx() - total * .5f;
        if (icon != Icon::None) d.symbol(icon, lx + 7, r.cy(), 15, fg);
        d.text(label, box(lx + (icon == Icon::None ? 0 : 21), r.t, tw + 4, r.height()), 12.4f, fg, 600);
        addHit(r, act, {}, 0, enabled);
    };
    if (translateMode == 1) {
        flatBtn(bSave, L"保存设置", Icon::None, Action::TranslateSave, false, !translateBusy);
        flatBtn(bMain, L"在线翻译…", Icon::Globe, Action::TranslateOnline, true, hasSource && !translateBusy);
        if (translateBusy) flatBtn(bCancel, L"取消请求", Icon::Close, Action::TranslateCancel, false, true);
    } else {
        flatBtn(bMain, L"离线翻译", Icon::Translate, Action::TranslateOffline, true, hasSource && !translateBusy);
    }
    flatBtn(bCopy, L"复制结果", Icon::Copy, Action::TranslateCopy, false, !translateResult.empty());
    y += 42;

    // Result / status card uses remaining height.
    bool compact=panel.b-y<104;
    float resH = max(48.f, panel.b - (compact?12:38) - y);
    Rect res = box(x, y, innerW, resH);
    bool hasErr = !translateError.empty();
    d.fill(res, hasErr ? (settings.dark ? 0x3b2323 : 0xfef2f2) : c.side, 9);
    d.border(res, hasErr ? (settings.dark ? 0x7c3b3b : 0xf5c2c2) : c.border, 9);
    d.clip(res.pad(10, 3));
    if (!translateError.empty()) {
        d.textWrap(translateError, box(res.l + 12, res.t + 8, res.width() - 24, res.height() - 16), 12.2f,
                   settings.dark ? 0xffa6a6 : 0xb42318, 550, Align::Left, false, true);
    } else if (!translateResult.empty()) {
        d.text(translateStatus.empty() ? L"译文" : translateStatus, box(res.l + 12, res.t + 6, res.width() - 24, 18), 10.8f, c.muted, 600);
        translateLimit=d.scrollText(translateResult,box(res.l+12,res.t+24,res.width()-24,res.height()-28),translateScroll,c.ink,c.muted);
    } else if(!translateBusy && !translateSource.empty() && translateStatus.empty()){
        d.text(L"本段原文   ·   滚轮或 PgUp / PgDn 浏览",box(res.l+12,res.t+5,res.width()-24,18),11.f,c.muted,600);
        translateLimit=d.scrollText(translateSource,box(res.l+12,res.t+24,res.width()-24,res.height()-28),translateScroll,c.ink,c.muted);
    } else {
        wstring msg = translateBusy ? translateStatus :
                      !translateStatus.empty() ? translateStatus :
                      translateMode == 0 ? L"点击“离线翻译”使用内置词库，结果只在本机生成。"
                                          : L"配置端点后点击“在线翻译…”，每次发送前都会显示目标地址与待发送文本供你确认。";
        d.textWrap(msg, box(res.l + 12, res.t + 8, res.width() - 24, res.height() - 16), 12.f, c.muted, 500, Align::Left, false, true);
    }
    d.releaseClip();

    if(compact)return;
    wstring foot = translateMode == 0 ? L"离线词典仅在本机处理当前段。滚轮或 PgUp / PgDn 浏览译文。"
                                      : L"在线翻译使用系统 TLS 信任库校验，禁用重定向/Cookie/自动认证；不记录文本或密钥。";
    d.text(oneLine(foot, 96), box(x, panel.b - 26, innerW, 16), 10.8f, c.muted);
}

void App::paintTranslateConfirmPopup() {
    const auto &c = colors;
    hits.clear();
    d.fill(box(0, 0, W, H), 0x172329, 0, settings.dark ? .66f : .4f);
    float pw = std::min(620.f, W - 32.f);
    float ph = std::min(532.f, H - 32.f);
    Rect r = popupRect = box((W - pw) * .5f, (H - ph) * .5f, pw, ph);
    d.shadow(r, 16, 2.2f);
    d.fill(r, c.panel, 16);
    d.border(r, c.border, 16);
    float x = r.l + 24, innerW = pw - 48, y = r.t + 18;
    d.symbol(Icon::Lock, x + 10, y + 13, 19, c.accent);
    d.text(L"确认发送翻译请求", box(x + 30, y - 2, innerW - 80, 28), 17.5f, c.ink, 650);
    control(box(r.r - 46, y - 4, 32, 32), Icon::Close, Action::Cancel, L"返回", false, true, 0, 18);
    y += 36;

    d.text(L"本次仅发送第 "+to_wstring(translateBlock+1)+L" / "+to_wstring(translateBlocks.size())+
           L" 段   ·   滚轮或 PgUp / PgDn 查看完整地址和原文", box(x,y,innerW,20),12.f,c.accent,600);
    y+=24;
    d.text(L"语言：" + translateLanguageName(translatePendingSource) + L"  →  " + translateLanguageName(translatePendingTarget),
           box(x, y, innerW, 20), 12.f, c.ink, 600);
    wstring keyLine=translatePendingKey.empty()?L"密钥：未设置（不会发送 API 密钥）":
        L"密钥：本次请求将在 JSON 中附带 API 密钥。";
    d.text(keyLine, box(x, y + 20, innerW, 18), 11.f, c.muted);
    y += 42;

    Rect textBox = box(x, y, innerW, r.b - 104 - y);
    d.fill(textBox, c.side, 9);
    d.border(textBox, c.border, 9);
    wstring preview=L"目标地址\n"+translatePendingEndpoint+L"\n\n本段原文\n"+translatePendingText;
    translateLimit=d.scrollText(preview,textBox.pad(12,10),translateScroll,c.ink,c.muted);
    translateReviewed=translateLimit>=0 && translateScroll>=translateLimit;
    y = textBox.b + 8;
    d.textWrap(translateLimit<0?L"预览失败，无法发送。请取消后重新选择。":
               L"仅发送本段，不附带文件名、路径或 Cookie。读至末尾后可按 Ctrl + Enter 发送。",
               box(x, y, innerW, 34), 11.f, settings.dark ? 0xffc56b : 0x8a5a12, 500, Align::Left, false, true);
    if(translateLimit>0){
        control(box(x,r.b-54,36,36),Icon::Up,Action::TranslateScroll,L"向上浏览",false,translateScroll>0,-1);
        control(box(x+40,r.b-54,36,36),Icon::Down,Action::TranslateScroll,L"向下浏览",false,!translateReviewed,1);
    }
    action(box(r.r - 232, r.b - 54, 88, 36), L"取消", Icon::None, Action::Cancel);
    if(!translateReviewed){
        d.text(L"请读至末尾",box(r.r-136,r.b-54,112,36),12.f,c.muted,600,Align::Center);
        return;
    }
    action(box(r.r - 136, r.b - 54, 112, 36), L"发送并翻译", Icon::Globe, Action::TranslateConfirmSend, true);
}
} // namespace desk
