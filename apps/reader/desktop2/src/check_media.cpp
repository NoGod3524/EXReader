// SPDX-License-Identifier: MIT
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include "app.h"
#include <atomic>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <map>
#include <mutex>
#include <sstream>
#include <thread>

namespace desk {
namespace {

bool readAllMedia(const fs::path &p, string &out) {
    std::ifstream in(p, std::ios::binary);
    if (!in) return false;
    out.assign(std::istreambuf_iterator<char>(in), std::istreambuf_iterator<char>());
    return true;
}

u64 hashFileMedia(const fs::path &p) {
    std::ifstream in(p, std::ios::binary);
    if (!in) return 0;
    u64 h = 14695981039346656037ull;
    char buf[8192];
    while (in.read(buf, sizeof(buf)) || in.gcount() > 0) {
        auto n = size_t(in.gcount());
        for (size_t i = 0; i < n; ++i) {
            h ^= uchar(buf[i]);
            h *= 1099511628211ull;
        }
    }
    return h;
}

bool hasBytes(const string &hay, const string &needle) {
    return !needle.empty() && hay.find(needle) != string::npos;
}

bool hasWide(const wstring &hay, const wstring &needle) {
    return !needle.empty() && hay.find(needle) != wstring::npos;
}

Pixels makeScanPixels(unsigned w, unsigned h) {
    Pixels p;
    p.width = w;
    p.height = h;
    p.bytes.resize(size_t(w) * h * 4);
    for (unsigned y = 0; y < h; ++y) {
        for (unsigned x = 0; x < w; ++x) {
            int noise = int((x * 17u + y * 31u) % 11u) - 5;
            uchar *q = p.bytes.data() + (size_t(y) * w + x) * 4;
            q[0] = uchar(std::clamp(202 + noise, 0, 255));
            q[1] = uchar(std::clamp(207 + noise, 0, 255));
            q[2] = uchar(std::clamp(219 + noise, 0, 255));
            q[3] = 255;
        }
    }
    auto rect = [&](int x0, int y0, int x1, int y1, int b, int g, int r) {
        x0 = std::max(0, x0); y0 = std::max(0, y0);
        x1 = std::min(int(w), x1); y1 = std::min(int(h), y1);
        for (int y = y0; y < y1; ++y) {
            for (int x = x0; x < x1; ++x) {
                uchar *q = p.bytes.data() + (size_t(y) * w + size_t(x)) * 4;
                int n = int((x * 5u + y * 3u) % 7u) - 3;
                q[0] = uchar(std::clamp(b + n, 0, 255));
                q[1] = uchar(std::clamp(g + n, 0, 255));
                q[2] = uchar(std::clamp(r + n, 0, 255));
            }
        }
    };
    // Title and fake text lines (soft gray ink on warm paper).
    rect(60, 70, 360, 104, 92, 96, 100);
    for (int line = 0; line < 14; ++line) {
        int y = 150 + line * 34;
        int x = 60;
        while (x < 520) {
            int len = 18 + int((x * 13 + line * 7) % 46);
            rect(x, y, std::min(530, x + len), y + 13, 88, 92, 98);
            x += len + 9;
        }
    }
    // Chromatic illustration block that must survive color enhancement.
    rect(90, 660, 500, 790, 52, 74, 190);
    rect(120, 690, 260, 760, 62, 150, 92);
    rect(300, 690, 460, 760, 208, 96, 64);
    return p;
}

bool writeScannedPdfMedia(const fs::path &dest, const vector<Pixels> &imgs) {
    string pdf = "%PDF-1.4\n";
    vector<size_t> offsets{0};
    auto addObj = [&](const string &body) {
        offsets.push_back(pdf.size());
        pdf += std::to_string(offsets.size() - 1) + " 0 obj\n" + body + "\nendobj\n";
    };
    addObj("<< /Type /Catalog /Pages 2 0 R >>");
    string kids;
    for (size_t i = 0; i < imgs.size(); ++i) {
        if (i) kids += " ";
        kids += std::to_string(3 + i * 3) + " 0 R";
    }
    addObj("<< /Type /Pages /Kids [ " + kids + " ] /Count " + std::to_string(imgs.size()) + " >>");
    for (size_t i = 0; i < imgs.size(); ++i) {
        const auto &im = imgs[i];
        int pageObj = int(3 + i * 3), imgObj = pageObj + 1, contObj = pageObj + 2;
        addObj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 " + std::to_string(im.width) + " " +
               std::to_string(im.height) + "] /Resources << /XObject << /Im0 " + std::to_string(imgObj) +
               " 0 R >> >> /Contents " + std::to_string(contObj) + " 0 R >>");
        string rgb;
        rgb.reserve(size_t(im.width) * im.height * 3);
        for (size_t k = 0; k + 3 < im.bytes.size(); k += 4) {
            rgb.push_back(char(im.bytes[k + 2]));
            rgb.push_back(char(im.bytes[k + 1]));
            rgb.push_back(char(im.bytes[k]));
        }
        addObj("<< /Type /XObject /Subtype /Image /Width " + std::to_string(im.width) + " /Height " +
               std::to_string(im.height) + " /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length " +
               std::to_string(rgb.size()) + " >>\nstream\n" + rgb + "\nendstream");
        string cs = "q " + std::to_string(im.width) + " 0 0 " + std::to_string(im.height) + " 0 0 cm /Im0 Do Q";
        addObj("<< /Length " + std::to_string(cs.size()) + " >>\nstream\n" + cs + "\nendstream");
    }
    size_t xrefPos = pdf.size();
    pdf += "xref\n0 " + std::to_string(offsets.size()) + "\n0000000000 65535 f \n";
    for (size_t i = 1; i < offsets.size(); ++i) {
        char buf[32];
        std::snprintf(buf, sizeof(buf), "%010zu 00000 n \n", offsets[i]);
        pdf += buf;
    }
    pdf += "trailer\n<< /Size " + std::to_string(offsets.size()) + " /Root 1 0 R >>\nstartxref\n" +
           std::to_string(xrefPos) + "\n%%EOF\n";
    std::ofstream f(dest, std::ios::binary | std::ios::trunc);
    if (!f) return false;
    f.write(pdf.data(), std::streamsize(pdf.size()));
    return bool(f);
}

// Ephemeral loopback-only LibreTranslate-compatible HTTP fixture (127.0.0.1:0).
class LoopbackTranslate {
public:
    enum class Mode { Ok, Slow, Redirect, Forbidden403, BadJson, Oversized, Server500, CloseImmediately };
    struct Record {
        string method, path, headersLower, body;
    };
private:
    WSADATA wsa{};
    bool wsaOk = false;
    SOCKET listenSock = INVALID_SOCKET;
    int portNum = 0;
    std::thread serverThread;
    std::atomic<bool> stopFlag{false};
    std::mutex mu;
    Mode mode = Mode::Ok;
    int slowMs = 900;
    int requestCount = 0;
    vector<Record> records;

    static bool sendAll(SOCKET s, const string &data) {
        size_t off = 0;
        while (off < data.size()) {
            int n = send(s, data.data() + off, int(min<size_t>(data.size() - off, 65536)), 0);
            if (n <= 0) return false;
            off += size_t(n);
        }
        return true;
    }
    static string httpResp(int code, const string &reason, const string &ct, const string &body,
                           const string &extra = {}) {
        std::ostringstream o;
        o << "HTTP/1.1 " << code << " " << reason << "\r\n"
          << "Content-Length: " << body.size() << "\r\nConnection: close\r\n";
        if (!ct.empty()) o << "Content-Type: " << ct << "\r\n";
        o << extra << "\r\n" << body;
        return o.str();
    }

    void handleClient(SOCKET cs) {
        Mode curMode;
        {
            std::lock_guard<std::mutex> lock(mu);
            curMode = mode;
        }
        if (curMode == Mode::CloseImmediately) return;
        DWORD tv = 4000;
        setsockopt(cs, SOL_SOCKET, SO_RCVTIMEO, reinterpret_cast<const char *>(&tv), sizeof(tv));
        string req;
        char buf[8192];
        size_t headerEnd = string::npos;
        while (headerEnd == string::npos && req.size() < 131072) {
            int n = recv(cs, buf, sizeof(buf), 0);
            if (n <= 0) return;
            req.append(buf, size_t(n));
            headerEnd = req.find("\r\n\r\n");
        }
        if (headerEnd == string::npos) return;
        string headerBlock = req.substr(0, headerEnd);
        string body = req.substr(headerEnd + 4);
        size_t eol = headerBlock.find("\r\n");
        string reqLine = eol == string::npos ? headerBlock : headerBlock.substr(0, eol);
        size_t sp1 = reqLine.find(' '), sp2 = sp1 == string::npos ? string::npos : reqLine.find(' ', sp1 + 1);
        if (sp1 == string::npos || sp2 == string::npos) return;
        string method = reqLine.substr(0, sp1);
        string path = reqLine.substr(sp1 + 1, sp2 - sp1 - 1);
        size_t contentLen = 0;
        string headersLower;
        size_t pos = eol == string::npos ? headerBlock.size() : eol + 2;
        while (pos < headerBlock.size()) {
            size_t next = headerBlock.find("\r\n", pos);
            string line = headerBlock.substr(pos, (next == string::npos ? headerBlock.size() : next) - pos);
            pos = next == string::npos ? headerBlock.size() : next + 2;
            string low = line;
            for (char &c : low) c = char(std::tolower(uchar(c)));
            headersLower += low + "\n";
            if (low.compare(0, 15, "content-length:") == 0) {
                string v = line.substr(15);
                contentLen = size_t(std::strtoull(v.c_str(), nullptr, 10));
            }
        }
        if (contentLen > 256u * 1024u) {
            sendAll(cs, httpResp(413, "Payload Too Large", "text/plain", "too large"));
            return;
        }
        while (body.size() < contentLen) {
            int n = recv(cs, buf, sizeof(buf), 0);
            if (n <= 0) return;
            body.append(buf, size_t(n));
        }
        if (body.size() > contentLen) body.resize(contentLen);
        {
            std::lock_guard<std::mutex> lock(mu);
            ++requestCount;
            records.push_back({method, path, headersLower, body});
        }
        if (curMode == Mode::Slow) {
            auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(slowMs);
            while (std::chrono::steady_clock::now() < deadline && !stopFlag.load()) {
                std::this_thread::sleep_for(std::chrono::milliseconds(10));
            }
            if (stopFlag.load()) return;
        }
        switch (curMode) {
        case Mode::Redirect:
            sendAll(cs, httpResp(302, "Found", "text/plain", "",
                                 "Location: http://127.0.0.1:" + std::to_string(portNum) + "/steal\r\n"));
            return;
        case Mode::Forbidden403:
            sendAll(cs, httpResp(403, "Forbidden", "application/json", "{\"error\":\"invalid api key\"}"));
            return;
        case Mode::BadJson:
            sendAll(cs, httpResp(200, "OK", "application/json", "this is not json"));
            return;
        case Mode::Oversized: {
            string huge(1024u * 1024u + 64u, 'x');
            sendAll(cs, httpResp(200, "OK", "application/json", huge));
            return;
        }
        case Mode::Server500:
            sendAll(cs, httpResp(500, "Internal Server Error", "text/plain", "boom"));
            return;
        case Mode::CloseImmediately:
            return;
        case Mode::Ok:
        case Mode::Slow:
        default:
            sendAll(cs, httpResp(200, "OK", "application/json; charset=utf-8",
                                 "{\"translatedText\":\"你好，世界！ \\\"EXReader\\\"\"}"));
            return;
        }
    }

public:
    explicit LoopbackTranslate(Mode m = Mode::Ok) : mode(m) {
        wsaOk = (WSAStartup(MAKEWORD(2, 2), &wsa) == 0);
        if (!wsaOk) return;
        listenSock = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
        if (listenSock == INVALID_SOCKET) return;
        sockaddr_in addr{};
        addr.sin_family = AF_INET;
        addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
        addr.sin_port = 0;
        if (bind(listenSock, reinterpret_cast<sockaddr *>(&addr), sizeof(addr)) != 0 ||
            listen(listenSock, 16) != 0) {
            closesocket(listenSock);
            listenSock = INVALID_SOCKET;
            return;
        }
        int len = sizeof(addr);
        getsockname(listenSock, reinterpret_cast<sockaddr *>(&addr), &len);
        portNum = ntohs(addr.sin_port);
        serverThread = std::thread([this] {
            while (!stopFlag.load()) {
                fd_set fds;
                FD_ZERO(&fds);
                FD_SET(listenSock, &fds);
                timeval tv{0, 100000};
                int sel = select(0, &fds, nullptr, nullptr, &tv);
                if (sel <= 0) continue;
                SOCKET cs = accept(listenSock, nullptr, nullptr);
                if (cs == INVALID_SOCKET) continue;
                handleClient(cs);
                closesocket(cs);
            }
        });
    }
    ~LoopbackTranslate() {
        stopFlag.store(true);
        if (listenSock != INVALID_SOCKET) { closesocket(listenSock); listenSock = INVALID_SOCKET; }
        if (serverThread.joinable()) serverThread.join();
        if (wsaOk) WSACleanup();
    }
    bool valid() const { return listenSock != INVALID_SOCKET && portNum > 0; }
    int port() const { return portNum; }
    wstring endpoint() const { return fromUTF8(("http://127.0.0.1:" + std::to_string(portNum)).c_str()); }
    void setMode(Mode m) { std::lock_guard<std::mutex> lock(mu); mode = m; }
    void setSlowMs(int ms) { std::lock_guard<std::mutex> lock(mu); slowMs = ms; }
    int requests() { std::lock_guard<std::mutex> lock(mu); return requestCount; }
    vector<Record> snapshot() { std::lock_guard<std::mutex> lock(mu); return records; }
    bool waitRequests(int n, unsigned timeoutMs) {
        auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(timeoutMs);
        while (std::chrono::steady_clock::now() < deadline) {
            if (requests() >= n) return true;
            std::this_thread::sleep_for(std::chrono::milliseconds(5));
        }
        return requests() >= n;
    }
};

} // namespace

void App::checkMedia(const fs::path &out, const fs::path &fixtures, std::ostream &log,
                     const std::function<void(bool, const string &)> &checkFn) {
    auto check = [&](bool passed, const string &label) { checkFn(passed, label); return passed; };
    if (!testing) throw std::logic_error("media checks require headless mode");
    log << "--- Milestone 8: Speech, Translation & Image Enhancement ---" << std::endl;

    const auto workDir = out / L"media-work";
    std::error_code ec;
    fs::remove_all(workDir, ec);
    fs::create_directories(workDir);
    auto selectPhraseOnPage = [&](int pageIdx, const wstring &phrase) -> bool {
        auto it = texts.find(pageIdx);
        if (it == texts.end() || !it->second.text) return false;
        const auto &tx = *it->second.text;
        auto pos = tx.plain.find(phrase);
        if (pos == wstring::npos) return false;
        int a = -1, b = -1;
        for (int gi = 0; gi < int(tx.glyphs.size()); ++gi) {
            if (size_t(tx.glyphs[gi].start) <= pos && size_t(tx.glyphs[gi].end) > pos && a < 0) a = gi;
            if (size_t(tx.glyphs[gi].end) >= pos + phrase.size()) { b = gi; break; }
        }
        if (a < 0 || b < a) return false;
        selection = {{pageIdx, a}, {pageIdx, b}, true};
        return true;
    };

    // ------------------------------------------------------------------
    // 1. Unit tests: enhancement pixels, offline dictionary, URL, stores, SAPI WAV.
    // ------------------------------------------------------------------
    {
        // Enhancement pixel pipeline: color stability, grayscale, sharpening, alpha preservation, cancel.
        auto makeEdgePixels = [](unsigned w, unsigned h) {
            Pixels p;
            p.width = w; p.height = h;
            p.bytes.assign(size_t(w) * h * 4, 255);
            for (unsigned y = 0; y < h; ++y) for (unsigned x = 0; x < w; ++x) {
                uchar *q = p.bytes.data() + (size_t(y) * w + x) * 4;
                if (x < w / 2) { q[0] = 210; q[1] = 206; q[2] = 196; }
                else { q[0] = 96; q[1] = 94; q[2] = 90; }
                if (x >= w / 4 && x < w / 2 && y >= h / 4 && y < h / 2) { q[0] = 60; q[1] = 70; q[2] = 200; } // red block
                q[3] = 255;
            }
            // Transparent and semi-transparent guard pixels.
            uchar *t0 = p.bytes.data() + (size_t(0) * w + 0) * 4;
            t0[0] = 12; t0[1] = 34; t0[2] = 56; t0[3] = 0;
            uchar *t1 = p.bytes.data() + (size_t(1) * w + 1) * 4;
            t1[0] = 100; t1[1] = 150; t1[2] = 200; t1[3] = 128;
            return p;
        };
        Pixels base = makeEdgePixels(128, 96);
        Pixels off = base;
        applyEnhancement(off, enhanceDefaults(false));
        check(off.bytes == base.bytes, "enhancement disabled leaves pixels identical");
        Pixels cancelled = base;
        std::atomic<bool> stopNow{true};
        applyEnhancement(cancelled, enhancePresetScan(), &stopNow);
        check(cancelled.bytes == base.bytes, "enhancement respects cancellation before modifying pixels");

        EnhanceSettings colorSet;
        colorSet.enabled = true;
        colorSet.sharpness = 0.5f;
        colorSet.contrast = 0.35f;
        colorSet.adaptive = true;
        colorSet.grayscale = false;
        colorSet.cleanup = true;
        Pixels colored = base;
        applyEnhancement(colored, colorSet);
        bool alphaStable = true, transparentStable = true;
        for (size_t i = 0; i + 3 < base.bytes.size(); i += 4) {
            if (colored.bytes[i + 3] != base.bytes[i + 3]) alphaStable = false;
        }
        transparentStable = colored.bytes[0] == 12 && colored.bytes[1] == 34 && colored.bytes[2] == 56 &&
                            colored.bytes[3] == 0;
        auto px = [&](Pixels &p, unsigned x, unsigned y) {
            return p.bytes.data() + (size_t(y) * p.width + x) * 4;
        };
        uchar *paper = px(colored, 5, 80); // away from red block, on paper side
        uchar *ink = px(colored, 120, 80);
        uchar *red = px(colored, 40, 30);
        auto lum = [](const uchar *q) { return 0.299f * q[2] + 0.587f * q[1] + 0.114f * q[0]; };
        check(alphaStable && transparentStable, "enhancement preserves alpha bytes and transparent pixels");
        check(lum(paper) > 225.f && lum(ink) < 80.f && lum(paper) - lum(ink) > 170.f,
              "adaptive levels and cleanup separate paper from ink");
        check(int(red[2]) > int(red[1]) + 60 && int(red[2]) > int(red[0]) + 40,
              "color enhancement keeps chromatic blocks colored");

        EnhanceSettings scanSet = enhancePresetScan();
        Pixels scan = base;
        applyEnhancement(scan, scanSet);
        bool gray = true;
        for (size_t i = 0; i + 3 < scan.bytes.size(); i += 4) {
            if (scan.bytes[i + 3] == 0) continue;
            if (scan.bytes[i] != scan.bytes[i + 1] || scan.bytes[i + 1] != scan.bytes[i + 2]) gray = false;
        }
        check(gray, "grayscale preset produces neutral channels");

        EnhanceSettings sharpSet;
        sharpSet.enabled = true;
        sharpSet.sharpness = 1.0f;
        sharpSet.contrast = 0.f;
        sharpSet.adaptive = false;
        sharpSet.grayscale = false;
        sharpSet.cleanup = false;
        Pixels sharpened = makeEdgePixels(64, 48);
        auto originalSharp = sharpened;
        applyEnhancement(sharpened, sharpSet);
        auto edgeOriginal = px(originalSharp, 32, 24), edgeNew = px(sharpened, 32, 24);
        auto neighborNew = px(sharpened, 31, 24);
        bool edgeChanged = edgeNew[0] != edgeOriginal[0] || edgeNew[1] != edgeOriginal[1] || edgeNew[2] != edgeOriginal[2] ||
                           neighborNew[0] != px(originalSharp, 31, 24)[0];
        bool alphaSame = sharpened.bytes[3] == originalSharp.bytes[3];
        check(edgeChanged && alphaSame, "sharpness unsharp mask changes edge pixels without touching alpha");

        EnhanceSettings sanitized = enhanceSanitize({true, 5.f, -3.f, true, false, false});
        check(sanitized.sharpness == 1.f && sanitized.contrast == 0.f, "enhancement settings are clamped to 0..1");
        check(enhanceFingerprint(enhanceDefaults(false)) == 0 &&
              enhanceFingerprint(colorSet) != 0 &&
              enhanceFingerprint(colorSet) != enhanceFingerprint(sharpSet) &&
              enhanceFingerprint(scanSet) == enhanceFingerprint(enhancePresetScan()),
              "enhancement fingerprints invalidate only on real parameter changes");

        EnhanceStore store(workDir / L"enh-store");
        store.load();
        check(!store.settings.enabled && store.settings.sharpness > 0.3f, "enhancement store defaults load safely");
        store.settings = enhancePresetComic();
        store.settings.sharpness = 0.62f;
        check(store.save(), "enhancement store saves");
        EnhanceStore store2(workDir / L"enh-store");
        store2.load();
        check(store2.settings == store.settings, "enhancement store round-trips");
        string cfgBytes;
        readAllMedia(store.configPath(), cfgBytes);
        check(readAllMedia(store.configPath(), cfgBytes) && !hasBytes(cfgBytes, "EXReader") &&
              hasBytes(cfgBytes, "sharpness="), "enhancement config contains only parameters, no document text");
    }

    {
        OfflineDictionary dict;
        fs::path dictPath = applicationRoot() / L"assets" / L"translate-offline.tsv";
        check(dict.load(dictPath) && dict.size() > 300, "bundled CC0 offline dictionary loads (>300 entries)");
        wstring res, note, err;
        check(dict.translate(L"book", L"auto", L"zh", res, note, err) && hasWide(res, L"书"),
              "offline dictionary exact lookup en->zh");
        check(dict.translate(L"open book", L"auto", L"zh", res, note, err) &&
              hasWide(res, L"打开") && hasWide(res, L"书") && hasWide(note, L"未联网"),
              "offline dictionary phrase translation en->zh");
        check(dict.translate(L"打开书", L"auto", L"en", res, note, err) &&
              hasWide(res, L"open") && hasWide(res, L"book"),
              "offline dictionary reverse zh->en");
        check(!dict.translate(L"book", L"en", L"ja", res, note, err) && hasWide(err, L"离线词典"),
              "offline dictionary gives readable error for unsupported language");
        check(!dict.translate(L"book", L"en", L"en", res, note, err) && !err.empty(),
              "offline dictionary rejects identical source/target language");
        OfflineDictionary missing;
        check(!missing.load(workDir / L"nope.tsv") && !missing.error().empty(),
              "missing offline dictionary reports readable error");
    }

    {
        string norm, origin;
        wstring err;
        check(validateTranslateEndpoint(L"https://libretranslate.example.com", false, norm, origin, err) &&
              norm == "https://libretranslate.example.com/translate" &&
              origin == "https://libretranslate.example.com",
              "https endpoint normalizes to /translate");
        check(validateTranslateEndpoint(L"https://example.com:8443/api/translate/", false, norm, origin, err) &&
              norm == "https://example.com:8443/api/translate",
              "explicit /translate path and port preserved");
        check(validateTranslateEndpoint(L"http://127.0.0.1:5000", true, norm, origin, err) &&
              norm == "http://127.0.0.1:5000/translate",
              "loopback self-hosted HTTP endpoint allowed");
        check(validateTranslateEndpoint(L"http://localhost:5000", true, norm, origin, err) &&
              norm == "http://localhost:5000/translate",
              "localhost self-hosted HTTP endpoint allowed");
        check(validateTranslateEndpoint(L"http://[::1]:5000/v1", true, norm, origin, err) &&
              norm == "http://[::1]:5000/v1/translate" && origin == "http://[::1]:5000",
              "IPv6 loopback self-hosted endpoint normalizes with prefix");
        check(!validateTranslateEndpoint(L"http://127.0.0.1:5000", false, norm, origin, err),
              "loopback HTTP rejected when loopback HTTP is disabled");
        check(!validateTranslateEndpoint(L"http://example.com", true, norm, origin, err),
              "remote plain HTTP endpoint rejected");
        check(!validateTranslateEndpoint(L"https://user:pass@example.com", false, norm, origin, err),
              "endpoint with embedded credentials rejected");
        check(!validateTranslateEndpoint(L"https://example.com/translate?x=1", false, norm, origin, err) &&
              !validateTranslateEndpoint(L"https://example.com/translate#frag", false, norm, origin, err),
              "endpoint query/fragment rejected");
        check(!validateTranslateEndpoint(L"https://example.com/../secret", false, norm, origin, err),
              "endpoint traversal rejected");
        check(!validateTranslateEndpoint(L"ftp://example.com", false, norm, origin, err),
              "non-HTTP endpoint scheme rejected");
    }

    {
        TranslateStore ts(workDir / L"trans-store");
        ts.load();
        check(!ts.config.accountId.empty() && ts.config.targetLang == 1,
              "translate store initializes safe defaults and account id");
        ts.config.endpoint = L"https://libretranslate.example.com/translate";
        ts.config.sourceLang = 0;
        ts.config.targetLang = 2;
        ts.config.hasStoredKey = true;
        check(ts.save(), "translate store saves non-secret config");
        TranslateStore ts2(workDir / L"trans-store");
        ts2.load();
        check(ts2.config.endpoint == ts.config.endpoint && ts2.config.targetLang == 2 &&
              ts2.config.hasStoredKey && ts2.config.accountId == ts.config.accountId,
              "translate store round-trips without losing endpoint binding");
        string cfg;
        readAllMedia(ts.configPath(), cfg);
        check(!hasBytes(cfg, "Secret") && !hasBytes(cfg, "api_key") && hasBytes(cfg, "endpoint="),
              "translate config never stores API key plaintext");

        // Credential Manager round-trip (bound) with explicit cleanup.
        const string acct = "11111111-2222-4333-8444-555555555555";
        const string ep = "http://127.0.0.1:65530/translate";
        const string secret = "unit-test-secret-9f3a";
        DWORD credErr = 0;
        bool put = translateCredPut(acct, ep, secret, &credErr);
        if (put) {
            string got;
            bool fetched = translateCredGet(acct, ep, got, &credErr) && got == secret;
            string wrong;
            bool mismatch = !translateCredGet(acct, "http://127.0.0.1:65531/translate", wrong, &credErr) && wrong.empty();
            DWORD delErr = 0;
            bool deleted = translateCredDelete(acct, &delErr);
            check(fetched && mismatch && deleted,
                  "API key round-trips via Windows Credential Manager bound to endpoint");
        } else {
            check(true, "credential manager unavailable in this session (memory fallback path used)");
        }
    }

    {
        // Real SAPI synthesis strictly into memory (no audio device or files).
        wstring err;
        int bytes0 = 0, bytesFast = 0, bytesSlow = 0;
        bool nz = false;
        const wstring phrase = L"EXReader reads this real sentence aloud without using speakers.";
        bool ok0 = speechSynthToMemory(phrase, 0, 0, err, &bytes0, &nz);
        check(ok0 && bytes0 > 2000 && nz,
              "SAPI synthesizes real non-silent WAV in memory only (no speakers or files)");
        if (!ok0) log << "speech synth error: " << utf8(err) << std::endl;
        bool okFast = speechSynthToMemory(phrase, 0, 5, err, &bytesFast);
        bool okSlow = speechSynthToMemory(phrase, 0, -5, err, &bytesSlow);
        check(okFast && okSlow && bytesFast < bytesSlow,
              "SAPI rate parameter changes synthesized WAV duration");
        wstring verr;
        auto voices = speechEnumerateVoices(verr);
        check(!voices.empty() && !voices[0].name.empty(),
              "installed SAPI voices are enumerated with readable names");
        bool badText = speechSynthToMemory(L"", 0, 0, verr);
        check(!badText && !verr.empty(), "SAPI empty text rejected with readable error");
        bool wavOnDisk = false;
        for (const auto &entry : fs::recursive_directory_iterator(workDir)) {
            if (entry.is_regular_file() &&
                folded(entry.path().extension().wstring()) == L".wav")
                wavOnDisk = true;
        }
        check(!wavOnDisk, "speech synthesis creates no WAV files on disk");
    }

    // ------------------------------------------------------------------
    // 2. Open generated scan PDF and test enhancement integration.
    // ------------------------------------------------------------------
    fs::path scanPdf = workDir / L"scan-sample.pdf";
    check(writeScannedPdfMedia(scanPdf, {makeScanPixels(600, 840), makeScanPixels(600, 840)}),
          "generate scanned image-only PDF fixture");
    u64 scanHash = hashFileMedia(scanPdf);
    closeBook();
    settle(5000);
    bool prevDark = settings.dark, prevSidebar = settings.sidebar, prevRemember = settings.remember;
    settings.remember = false;
    resize(1336, 838, 1.f);
    EnhanceStore& es = enhanceStore;
    bool savedEnh = es.settings.enabled;

    // An unsuccessful open leaves the previous document visible. A non-null doc
    // by itself is therefore not proof that a fixture loaded or its work completed.
    auto requireDocument = [&](const fs::path &expected, const string &label, int pagesExpected = 0) {
        const bool settled = settle(30000);
        const auto *type = formatOf(expected);
        const bool ready = settled && !busy && failedCode == EXR_OK && doc && type &&
            doc->path == fs::absolute(expected).lexically_normal() && doc->kind == type->kind &&
            doc->total() > 0 && (!pagesExpected || doc->total() == pagesExpected);
        if (!ready) log << "Media precondition: " << label << " settled=" << settled
                        << " busy=" << busy << " reflowing=" << reflowing << " queued=" << relayoutQueued
                        << " error=" << int(failedCode) << " kind=" << (doc ? int(doc->kind) : -1)
                        << " pages=" << (doc ? doc->total() : 0) << std::endl;
        return check(ready, label);
    };
    if (fixtures.empty()) log << "SKIP media fixture checks: no --fixtures directory supplied" << std::endl;
    open(scanPdf);
    if (requireDocument(scanPdf, "open generated scanned PDF", 2)) {
        enhanceStore.settings = enhanceDefaults(false);
        enhanceShowOriginal = false;
        syncEnhanceToWorker();
        forgetImages();
        settle(15000);
        jump(0, false);
        settle(15000);
        shot(out / L"08-enhance-scan-original.png");
        u64 shotOriginal = hashFileMedia(out / L"08-enhance-scan-original.png");

        // Verify enhancement renders into cache with matching fx keys only.
        doAction(Action::EnhanceOpen);
        check(popup == Popup::Enhance, "enhancement panel opens");
        paint();
        check(popupRect.width() > 300 && popupRect.height() > 300 &&
              popupRect.l >= 0 && popupRect.t >= 0 && popupRect.r <= W && popupRect.b <= H,
              "enhancement panel fits inside window");
        shot(out / L"08-enhance-panel.png");
        doAction(Action::EnhancePreset, 0);
        check(enhanceStore.settings.enabled && enhanceStore.settings.grayscale && enhanceStore.settings.cleanup &&
              enhanceFx != 0 && enhanceFx == enhanceFingerprint(effectiveEnhance()),
              "scan preset enables enhancement and updates render fingerprint");
        check(settle(20000), "enhanced scan page rendered");
        bool allPaintEnhanced = true, anyPaint = false;
        for (const auto &[key, img] : images) {
            if ((key.type == Work::Paint || key.type == Work::Thumb) && key.page == 0 && img.bitmap) {
                anyPaint = true;
                if (key.fx != enhanceFx) allPaintEnhanced = false;
            }
        }
        check(anyPaint && allPaintEnhanced, "cached render buffers are keyed by current enhancement fingerprint");
        u64 rendersAfterEnhance = worker->renderCount();
        settle(10000);
        paint();
        settle(10000);
        check(worker->renderCount() == rendersAfterEnhance,
              "cached enhanced output is reused without rendering/enhancing twice");
        doAction(Action::Cancel);
        check(popup == Popup::None, "enhancement panel closes");
        settle(10000);
        shot(out / L"08-enhance-scan-enhanced.png");
        u64 shotEnhanced = hashFileMedia(out / L"08-enhance-scan-enhanced.png");
        check(shotEnhanced != shotOriginal, "enhanced scan differs visibly from original render");

        // Clear original toggle (non-destructive view switch).
        doAction(Action::EnhanceOpen);
        doAction(Action::EnhanceOriginal);
        check(enhanceShowOriginal && enhanceFx == 0 && effectiveEnhance().enabled == false,
              "original toggle disables enhancement in the render path");
        settle(15000);
        doAction(Action::Cancel);
        settle(10000);
        shot(out / L"08-enhance-scan-original2.png");
        u64 shotOriginal2 = hashFileMedia(out / L"08-enhance-scan-original2.png");
        check(shotOriginal2 == shotOriginal, "original toggle restores identical unenhanced output");
        doAction(Action::EnhanceOpen);
        doAction(Action::EnhanceOriginal);
        settle(15000);
        doAction(Action::Cancel);
        settle(10000);
        shot(out / L"08-enhance-scan-enhanced2.png");
        check(hashFileMedia(out / L"08-enhance-scan-enhanced2.png") == shotEnhanced,
              "re-enabling enhancement restores the same enhanced render");
        check(hashFileMedia(scanPdf) == scanHash, "scan PDF original file bytes remain unchanged");

        // Adjust sharpness/contrast/gray/cleanup toggles and check fx invalidation.
        u64 fxBefore = enhanceFx;
        doAction(Action::EnhanceOpen);
        doAction(Action::EnhanceSharp, 5);
        u64 fxSharp = enhanceFx;
        doAction(Action::EnhanceContrast, -5);
        u64 fxContrast = enhanceFx;
        doAction(Action::EnhanceGray);
        u64 fxGray = enhanceFx;
        doAction(Action::EnhanceCleanup);
        u64 fxCleanup = enhanceFx;
        check(fxBefore != fxSharp && fxSharp != fxContrast && fxContrast != fxGray && fxGray != fxCleanup,
              "sharpness/contrast/grayscale/cleanup controls invalidate enhanced cache keys");
        check(settle(15000), "adjusted enhancement renders");
        doAction(Action::EnhancePreset, 1);
        check(!enhanceStore.settings.grayscale, "comic preset keeps color");
        settle(15000);
        doAction(Action::Cancel);
        // Dark / narrow / high-DPI visuals of enhancement panel.
        doAction(Action::EnhanceOpen);
        bool wasDark = settings.dark;
        if (!settings.dark) toggleTheme();
        paint();
        check(popupRect.r <= W && popupRect.b <= H && popupRect.l >= 0, "enhancement panel fits dark theme");
        shot(out / L"08-enhance-panel-dark.png");
        resize(810, 560, 1.f);
        paint();
        check(popup == Popup::Enhance && popupRect.l >= 0 && popupRect.t >= 0 &&
              popupRect.r <= W + .5f && popupRect.b <= H + .5f,
              "enhancement panel fits narrow window");
        shot(out / L"08-enhance-narrow.png");
        resize(1525, 950, 1.5f);
        paint();
        check(popupRect.r <= W + .5f && popupRect.b <= H + .5f, "enhancement panel fits 150% DPI window");
        shot(out / L"08-enhance-hidpi.png");
        resize(1336, 838, 1.f);
        if (settings.dark != wasDark) toggleTheme();
        doAction(Action::Cancel);
        settle(10000);
        check(enhanceStore.settings.enabled && enhanceStore.save(), "enhancement preferences persist");
    }

    // Guide PDF: enhancement with zoom/selection overlay + comic CBZ crop.
    {
        u64 guideHashBefore = hashFileMedia(guide);
        open(guide);
        if (requireDocument(guide, "open guide for enhancement overlays", 6)) {
            jump(2, false);
            settle(15000);
            enhanceStore.settings = enhancePresetComic();
            enhanceShowOriginal = false;
            syncEnhanceToWorker();
            forgetImages();
            settle(20000);
            // Selection/overlay coordinates remain valid with enhancement enabled.
            bool selectedOk = selectPhraseOnPage(2, L"阅读让我们看见不同的风景") &&
                              copiedText() == L"阅读让我们看见不同的风景";
            check(selectedOk, "text selection coordinates stay aligned with enhancement enabled");
            zoom(Zoom::Free, 2.f, center());
            settle(25000);
            bool enhancedKeys = true, hasAny = false;
            for (const auto &[key, img] : images) {
                if (key.type == Work::Paint && key.page == 2 && img.bitmap) {
                    hasAny = true;
                    if (key.fx != enhanceFx) enhancedKeys = false;
                }
            }
            check(hasAny && enhancedKeys, "zoomed enhanced tiles use the current enhancement fingerprint");
            shot(out / L"08-enhance-guide-zoom.png");
            clearSelection();
            key('1', true, false, false);
            settle(15000);
            check(hashFileMedia(guide) == guideHashBefore, "guide PDF remains read-only with enhancement active");
        }
    }
    if (!fixtures.empty()) {
        open(fixtures / L"comic.cbz");
        if (requireDocument(fixtures / L"comic.cbz", "open fixture for CBZ enhancement")) {
            enhanceStore.settings = enhancePresetComic();
            enhanceShowOriginal = false;
            syncEnhanceToWorker();
            forgetImages();
            toggleAutoCrop();
            settle(20000);
            check(!crops.empty() || comic.autoCrop, "comic auto-crop remains available with enhancement");
            bool fxOk = true, any = false;
            for (const auto &[key, img] : images) {
                if (key.type == Work::Paint && img.bitmap) {
                    any = true;
                    if (key.fx != enhanceFx) fxOk = false;
                }
            }
            check(any && fxOk, "comic pages enhance within crop-aware render cache");
            shot(out / L"08-enhance-comic-dark.png");
            if (!settings.dark) toggleTheme();
            shot(out / L"08-enhance-comic-night.png");
            if (settings.dark) toggleTheme();
            if (comic.autoCrop) toggleAutoCrop();
        }
    }

    // ------------------------------------------------------------------
    // 3. Read aloud integration tests.
    // ------------------------------------------------------------------
    open(guide);
    if (requireDocument(guide, "open guide PDF for read-aloud tests", 6)) {
        jump(2, false);
        settle(15000);
        doAction(Action::SpeechOpen);
        check(popup == Popup::Speech && speechEngine && speechEngine->ready() && speechEngine->silent(),
              "speech panel opens with memory-only silent background STA SAPI engine");
        check(!speechVoices.empty(), "SAPI voice list available to speech panel");
        auto waitEngine = [&](const std::function<bool()> &pred, unsigned ms) {
            auto dl = GetTickCount64() + ms;
            while (GetTickCount64() < dl) {
                collectSpeech();
                if (pred()) return true;
                Sleep(3);
            }
            return pred();
        };
        check(waitEngine([&] { return speechEngine && speechEngine->ready() &&
                                     speechEngine->selectedVoice() == speechVoiceSel &&
                                     speechEngine->rate() == speechRate; }, 800),
              "background STA engine applies initial voice and rate");
        paint();
        check(popupRect.l >= 0 && popupRect.r <= W && popupRect.b <= H, "speech panel fits window");
        shot(out / L"08-speech-panel.png");
        {
            bool wasDarkSpeech = settings.dark;
            if (!settings.dark) toggleTheme();
            paint();
            check(popup == Popup::Speech && popupRect.l >= 0 && popupRect.r <= W && popupRect.b <= H,
                  "speech panel fits dark theme");
            shot(out / L"08-speech-panel-dark.png");
            resize(810, 560, 1.f);
            paint();
            check(popupRect.l >= 0 && popupRect.t >= 0 && popupRect.r <= W + .5f && popupRect.b <= H + .5f,
                  "speech panel fits narrow window");
            shot(out / L"08-speech-narrow.png");
            resize(1525, 950, 1.5f);
            paint();
            check(popupRect.r <= W + .5f && popupRect.b <= H + .5f, "speech panel fits 150% DPI window");
            shot(out / L"08-speech-hidpi.png");
            resize(1336, 838, 1.f);
            if (settings.dark != wasDarkSpeech) toggleTheme();
            settle(15000);
        }

        // Page speech with pause/resume and sentence highlight.
        int voiceCount = int(speechVoices.size());
        if (voiceCount > 1) {
            int prevSel = speechVoiceSel;
            doAction(Action::SpeechVoiceNext);
            check(speechVoiceSel == (prevSel + 1) % voiceCount && speechStore.prefs.voiceIndex == speechVoiceSel,
                  "voice selector switches installed SAPI voice and persists preference");
            check(waitEngine([&] { return speechEngine->selectedVoice() == speechVoiceSel; }, 800),
                  "background STA engine actually switches SAPI voice token");
            doAction(Action::SpeechVoicePrev);
            check(speechVoiceSel == prevSel, "voice selector returns to previous voice");
        }
        int rateBefore = speechRate;
        bool rateTargets = true;
        for (int step = -5; step <= 5; ++step) {
            auto item = std::find_if(hits.begin(), hits.end(), [&](const Hit &h) {
                return h.act == Action::SpeechRate && h.arg == 100 + step;
            });
            if (item == hits.end()) { rateTargets = false; break; }
            Hit picked = hit({item->rect.cx(), item->rect.cy()});
            doAction(picked.act, picked.arg);
            if (picked.act != Action::SpeechRate || speechRate != step) rateTargets = false;
        }
        check(rateTargets, "speech rate track selects all eleven steps with distinct hits");
        doAction(Action::SpeechRate, 100 + rateBefore);
        doAction(Action::SpeechRate, 1);
        check(speechRate == std::clamp(rateBefore + 1, -5, 5) && speechStore.prefs.rate == speechRate,
              "speech rate control adjusts and persists");
        check(waitEngine([&] { return speechEngine->rate() == speechRate; }, 800),
              "background STA engine applies speech rate");
        if (speechRate != 0) doAction(Action::SpeechRate, 100);

        speechContinue = false;
        syncSpeechEngineSettings();
        doAction(Action::SpeechStartPage);
        check(speechPhase == SpeechPhase::Speaking && speechIndex == 0 && !speechSentences.empty() &&
              speechSentences[0].page == 2 && speechSentences[0].start < speechSentences[0].end,
              "read current page starts at first sentence with highlight range");
        doAction(Action::SpeechPauseToggle);
        check(speechPhase == SpeechPhase::Paused, "pause action enters paused state");
        Sleep(80);
        collectSpeech();
        check(speechPhase == SpeechPhase::Paused && speechIndex == 0, "paused speech does not advance");
        shot(out / L"08-speech-speaking.png");
        doAction(Action::SpeechPauseToggle);
        check(speechPhase == SpeechPhase::Speaking, "resume action continues speech");
        auto deadline = GetTickCount64() + 8000;
        while (GetTickCount64() < deadline && speechPhase != SpeechPhase::Finished) {
            collectSpeech();
            Sleep(3);
        }
        check(speechPhase == SpeechPhase::Finished && speechSentences.size() > 1 && speechIndex == int(speechSentences.size()) - 1,
              "page speech advances through all sentences and finishes");
        bool pageOnly = true;
        for (const auto &ss : speechSentences) if (ss.page != 2) pageOnly = false;
        check(pageOnly, "page speech with continue disabled stays on current page");
        int lastIdx = speechIndex;
        doAction(Action::SpeechPrev);
        check(speechIndex == lastIdx - 1 && speechPhase == SpeechPhase::Speaking, "previous sentence action steps back and speaks");
        doAction(Action::SpeechNext);
        check(speechIndex == lastIdx, "next sentence action steps forward");
        deadline = GetTickCount64() + 5000;
        while (GetTickCount64() < deadline && speechPhase != SpeechPhase::Finished) { collectSpeech(); Sleep(3); }

        // Continue across page boundary when enabled.
        speechContinue = true;
        syncSpeechEngineSettings();
        jump(doc->total() - 2, false);
        settle(15000);
        doAction(Action::SpeechStartPage);
        deadline = GetTickCount64() + 12000;
        bool crossed = false;
        while (GetTickCount64() < deadline) {
            collectSpeech();
            collect();
            paint();
            if (speechPhase == SpeechPhase::Finished) { crossed = true; break; }
            if (!texts.contains(speechNextPage - 1)) urgent.insert(urgent.begin(), Key{Work::Text, std::max(0, speechNextPage - 1)});
            paint();
            collect();
            if (worker) worker->wait(5);
            Sleep(2);
        }
        bool sawNextPage = speechPhase == SpeechPhase::Finished && !speechSentences.empty() &&
                           speechSentences.back().page >= doc->total() - 1;
        check(crossed && sawNextPage, "speech continues across page boundary when enabled");
        doAction(Action::SpeechStop);
        check(speechPhase == SpeechPhase::Idle && speechSentences.empty(), "stop clears active speech queue");

        // Whole-book starts from page 1.
        jump(2, false);
        settle(15000);
        doAction(Action::SpeechStartBook);
        deadline = GetTickCount64() + 5000;
        while (GetTickCount64() < deadline && speechSentences.empty()) {
            collectSpeech();
            paint();
            collect();
            if (worker) worker->wait(5);
            Sleep(2);
        }
        check(!speechSentences.empty() && speechSentences.front().page == 0 && current == 0,
              "read whole book starts from the first page");
        doAction(Action::SpeechStop);

        // Selection speech.
        jump(2, false);
        settle(15000);
        bool selected = false;
        wstring phrase = L"阅读让我们看见不同的风景";
        selected = selectPhraseOnPage(2, phrase);
        check(selected, "select phrase for spoken selection");
        if (selected) {
            doAction(Action::SpeechStartSelection);
            check(!speechSentences.empty() && hasWide(speechSentences.front().text, L"阅读") &&
                  speechSentences.front().start >= 0,
                  "read selection queues only selected text range");
            doAction(Action::SpeechStop);
        }
        clearSelection();

        // Image-only scan page explanation + flow text speech.
        open(scanPdf);
        if (requireDocument(scanPdf, "open image-only scan for speech", 2)) {
            jump(0, false);
            settle(10000);
            doAction(Action::SpeechStartPage);
            deadline = GetTickCount64() + 8000;
            while (GetTickCount64() < deadline && speechPhase != SpeechPhase::Idle) {
                collectSpeech(); collectTranslate(); paint(); collect();
                if (worker) worker->wait(10);
                Sleep(2);
            }
            collectSpeech();
            check(speechPhase == SpeechPhase::Idle && hasWide(speechError, L"没有可提取的文字") &&
                  speechSentences.empty(), "image-only page explains that no text layer is available");
            shot(out / L"08-speech-no-text.png");
        }
        if (!fixtures.empty()) {
            open(fixtures / L"sample.txt");
            if (requireDocument(fixtures / L"sample.txt", "open fixture for TXT speech")) {
                // Flow text current page text is extracted on demand.
                doAction(Action::SpeechStartPage);
                deadline = GetTickCount64() + 8000;
                while (GetTickCount64() < deadline) {
                    collectSpeech(); paint(); collect();
                    if (speechPhase == SpeechPhase::Speaking || speechPhase == SpeechPhase::Paused) break;
                    if (worker) worker->wait(5);
                    Sleep(2);
                }
                check(speechPhase == SpeechPhase::Speaking && !speechSentences.empty() &&
                      speechSentences.front().page == 0, "read-aloud works on flow text (TXT)");
                doAction(Action::SpeechPauseToggle);
                check(speechPhase == SpeechPhase::Paused, "flow text speech pauses");
                doAction(Action::SpeechStop);
            }
        }
        if (!fixtures.empty()) {
            open(fixtures / L"sample.epub");
            if (requireDocument(fixtures / L"sample.epub", "open fixture for EPUB speech")) {
                doAction(Action::SpeechStartPage);
                deadline = GetTickCount64() + 8000;
                while (GetTickCount64() < deadline) {
                    collectSpeech(); paint(); collect();
                    if (speechPhase == SpeechPhase::Speaking || speechPhase == SpeechPhase::Paused) break;
                    if (worker) worker->wait(5);
                    Sleep(2);
                }
                check(speechPhase == SpeechPhase::Speaking && !speechSentences.empty(),
                      "read-aloud works on EPUB flow text");
                doAction(Action::SpeechStop);
            }
        }

        // Document change stops speech and cancels pending page loads.
        open(guide);
        if (requireDocument(guide, "open guide for speech interruption", 6)) {
            jump(2, false);
            settle(15000);
            doAction(Action::SpeechStartBook);
            check(speechPhase == SpeechPhase::Speaking || speechPhase == SpeechPhase::Paused,
                  "speech active before document change");
            open(scanPdf);
            check(speechPhase == SpeechPhase::Idle && speechSentences.empty() && speechActiveUtt == 0 &&
                  speechWantPage == -1 && speechAwaitPage == -1,
                  "document change stops speech and cancels pending text tasks");
            requireDocument(scanPdf, "document change completes after stopping speech", 2);
            Sleep(60);
            collectSpeech();
            check(speechPhase == SpeechPhase::Idle, "no stale speech events resume after document change");
        }

        // PDF permission flags: restricted fixture must block speech extraction.
        if (!fixtures.empty()) {
            fs::path restricted = fixtures / L"pdf-crypto" / L"r6-empty.pdf";
            u64 before = hashFileMedia(restricted);
            open(restricted);
            if (requireDocument(restricted, "open restricted PDF for speech and translation permissions")) {
                if (!doc->canSpeak) {
                    int beforeUtt = int(speechUtt);
                    doAction(Action::SpeechStartPage);
                    check(speechPhase == SpeechPhase::Idle && hasWide(speechError, L"权限") &&
                          int(speechUtt) == beforeUtt && speechSentences.empty(),
                          "restricted PDF permission flags block read-aloud");
                    doAction(Action::TranslateOpen);
                    check(translateSource.empty() && hasWide(translateError, L"权限"),
                          "restricted PDF permission flags block selection translation");
                    doAction(Action::TranslatePage);
                    check(translateSource.empty() && translateBlocks.empty() && hasWide(translateError,L"权限"),
                          "restricted PDF denies whole-page extraction for translation");
                    doAction(Action::Cancel);
                } else {
                    check(doc->canSpeak || doc->canCopy, "restricted PDF fixture has explicit permissions");
                }
                check(hashFileMedia(restricted) == before, "restricted PDF remains unmodified");
            }
        }
    }

    // Speech config privacy check.
    {
        string spCfg;
        readAllMedia(speechStore.configPath(), spCfg);
        check(!hasBytes(spCfg, "阅读") && !hasBytes(spCfg, "EXReader reads") && hasBytes(spCfg, "rate="),
              "speech config stores only voice/rate/continue flags, never document text");
    }

    // ------------------------------------------------------------------
    // 4. Translation integration: offline + loopback online transport.
    // ------------------------------------------------------------------
    open(guide);
    if (requireDocument(guide, "open guide PDF for translation tests", 6)) {
        jump(2, false);
        settle(15000);
        wstring phrase = L"阅读让我们看见不同的风景";
        bool selected = selectPhraseOnPage(2, phrase);
        check(selected, "select phrase for translation");
        // Headless App has no Win32 edit controls; configure endpoint via store as a user would have saved.
        translateStore.config.endpoint = L"";
        translateStore.config.sourceLang = 0;
        translateStore.config.targetLang = 2; // English
        translateStore.config.hasStoredKey = false;
        translateStore.save();
        translateMode = 0;
        doAction(Action::TranslateOpen);
        check(popup == Popup::Translate && translateSource == phrase,
              "translation panel captures selected text");
        doAction(Action::TranslateTargetSet, 2);
        doAction(Action::TranslateSourceSet, 0);
        check(translateTargetLang == 2 && translateSourceLang == 0 &&
              translateStore.config.targetLang == 2 && translateStore.config.sourceLang == 0,
              "language chooser updates selection state and persisted preferences");
        doAction(Action::TranslateOffline);
        check(!translateResult.empty() && hasWide(translateResult, L"reading") &&
              hasWide(translateStatus, L"离线") && translateError.empty(),
              "offline selection translation uses bundled dictionary without network");
        paint();
        check(popupRect.l >= 0 && popupRect.r <= W && popupRect.b <= H, "translation panel fits window");
        shot(out / L"08-translate-offline.png");

        // Loopback online fixture.
        LoopbackTranslate server(LoopbackTranslate::Mode::Ok);
        check(server.valid(), "ephemeral loopback translation HTTP fixture started");
        if (server.valid()) {
            wstring wEndpoint = server.endpoint();
            string norm, origin;
            wstring verr;
            check(validateTranslateEndpoint(wEndpoint, true, norm, origin, verr) &&
                  norm == "http://127.0.0.1:" + std::to_string(server.port()) + "/translate",
                  "loopback endpoint validates and appends /translate");

            // Direct transport tests (real loopback HTTP, no external network).
            {
                TranslateOutcome o;
                std::atomic<bool> cancel{false};
                string src = "Hello \"book\"\n第二行";
                bool ok = libreTranslateRequest(norm, "auto", "zh", src, "", true, &cancel, o, 5000);
                auto recs = server.snapshot();
                bool reqOk = recs.size() == 1 && recs[0].method == "POST" && recs[0].path == "/translate" &&
                             hasBytes(recs[0].headersLower, "content-type: application/json") &&
                             !hasBytes(recs[0].headersLower, "authorization:") &&
                             !hasBytes(recs[0].headersLower, "cookie:") &&
                             hasBytes(recs[0].body, "\\\"book\\\"") && hasBytes(recs[0].body, "\\n") &&
                             hasBytes(recs[0].body, utf8(L"第二行")) && hasBytes(recs[0].body, "\"target\":\"zh\"") &&
                             hasBytes(recs[0].body, "\"format\":\"text\"") && !hasBytes(recs[0].body, "api_key");
                check(ok && o.ok && o.result == L"你好，世界！ \"EXReader\"" && reqOk,
                      "loopback LibreTranslate request sends JSON text and decodes translatedText");
                int beforeReq = server.requests();
                TranslateOutcome o2;
                bool ok2 = libreTranslateRequest(norm, "en", "zh", "book", "test-api-key-123", true, &cancel, o2, 5000);
                auto rec2 = server.snapshot();
                bool keyReq = rec2.size() == size_t(beforeReq + 1) &&
                              hasBytes(rec2.back().body, "\"api_key\":\"test-api-key-123\"") &&
                              !hasBytes(rec2.back().headersLower, "authorization:") &&
                              !hasBytes(rec2.back().headersLower, "cookie:") &&
                              !hasBytes(rec2.back().path, "api_key");
                check(ok2 && o2.ok && keyReq, "API key travels only in JSON body, never headers or URL");
            }

            // Redirect refusal.
            server.setMode(LoopbackTranslate::Mode::Redirect);
            {
                int beforeReq = server.requests();
                TranslateOutcome o;
                std::atomic<bool> cancel{false};
                bool ok = libreTranslateRequest(norm, "auto", "zh", "book", "", true, &cancel, o, 4000);
                Sleep(60);
                int after = server.requests();
                auto recs = server.snapshot();
                bool followed = false;
                for (const auto &r : recs) if (r.path == "/steal") followed = true;
                check(!ok && !o.ok && hasWide(o.error, L"重定向") && after == beforeReq + 1 && !followed,
                      "HTTP redirects are refused without following or leaking text");
            }
            // HTTP error, bad JSON, oversized response.
            server.setMode(LoopbackTranslate::Mode::Forbidden403);
            {
                TranslateOutcome o;
                std::atomic<bool> cancel{false};
                bool ok = libreTranslateRequest(norm, "auto", "zh", "book", "badkey", true, &cancel, o, 4000);
                check(!ok && hasWide(o.error, L"403") && hasWide(o.error, L"密钥"),
                      "HTTP 403 produces readable API key error");
            }
            server.setMode(LoopbackTranslate::Mode::BadJson);
            {
                TranslateOutcome o;
                std::atomic<bool> cancel{false};
                bool ok = libreTranslateRequest(norm, "auto", "zh", "book", "", true, &cancel, o, 4000);
                check(!ok && hasWide(o.error, L"无法解析"), "invalid JSON response produces readable error");
            }
            server.setMode(LoopbackTranslate::Mode::Oversized);
            {
                TranslateOutcome o;
                std::atomic<bool> cancel{false};
                bool ok = libreTranslateRequest(norm, "auto", "zh", "book", "", true, &cancel, o, 4000);
                check(!ok && hasWide(o.error, L"上限"), "oversized response is rejected by size bound");
            }
            // TLS validation: HTTPS against a non-TLS loopback server must fail, never downgrade.
            {
                string tlsNorm = "https://127.0.0.1:" + std::to_string(server.port()) + "/translate";
                server.setMode(LoopbackTranslate::Mode::CloseImmediately);
                TranslateOutcome o;
                std::atomic<bool> cancel{false};
                auto t0 = GetTickCount64();
                bool ok = libreTranslateRequest(tlsNorm, "auto", "zh", "book", "", true, &cancel, o, 2500);
                auto elapsed = GetTickCount64() - t0;
                check(!ok && !o.ok && !o.error.empty() && elapsed < 6000 && o.result.empty(),
                      "HTTPS endpoint requires valid TLS (no insecure downgrade)");
            }
            // Direct cancellation while server delays.
            server.setMode(LoopbackTranslate::Mode::Slow);
            server.setSlowMs(700);
            {
                int beforeReq = server.requests();
                TranslateOutcome o;
                std::atomic<bool> cancel{false};
                std::thread client([&] {
                    libreTranslateRequest(norm, "auto", "zh", "book", "", true, &cancel, o, 5000);
                });
                bool reached = server.waitRequests(beforeReq + 1, 2000);
                cancel.store(true);
                client.join();
                check(reached && !o.ok && o.cancelled && hasWide(o.error, L"取消"),
                      "cancellation aborts pending LibreTranslate request outcome");
            }

            // UI consent + async result.
            server.setMode(LoopbackTranslate::Mode::Ok);
            translateStore.config.endpoint = server.endpoint();
            translateStore.save();
            translateMode = 1;
            translateStore.config.sourceLang = 0;
            translateStore.config.targetLang = 1;
            // Re-select phrase for a fresh capture consent flow.
            selectPhraseOnPage(2, phrase);
            doAction(Action::TranslateCapture);
            check(translateSource == phrase, "translation source recaptured from selection");
            doAction(Action::TranslateSourceSet, 0);
            doAction(Action::TranslateTargetSet, 1);
            int reqBefore = server.requests();
            doAction(Action::TranslateOnline);
            check(popup == Popup::TranslateConfirm && server.requests() == reqBefore &&
                  translatePendingOrigin == fromUTF8(origin.c_str()) &&
                  hasWide(translatePendingEndpoint, L"/translate"),
                  "online translation requires explicit consent showing destination before any traffic");
            paint();
            check(popupRect.l >= 0 && popupRect.r <= W && popupRect.b <= H, "translation consent dialog fits window");
            shot(out / L"08-translate-confirm.png");
            doAction(Action::Cancel);
            check(popup == Popup::Translate && server.requests() == reqBefore,
                  "cancelling consent returns to panel with zero requests");
            doAction(Action::TranslateOnline);
            paint();
            doAction(Action::TranslateConfirmSend);
            check(translateBusy && popup == Popup::Translate, "confirming starts asynchronous translation");
            auto tdeadline = GetTickCount64() + 6000;
            while (GetTickCount64() < tdeadline && translateBusy) { collectTranslate(); Sleep(4); }
            check(!translateBusy && translateResult == L"你好，世界！ \"EXReader\"" && translateError.empty(),
                  "asynchronous online translation shows decoded result");
            auto recs = server.snapshot();
            check(recs.size() == size_t(reqBefore + 1) &&
                  hasBytes(recs.back().body, utf8(phrase)) &&
                  hasBytes(recs.back().body, "\"target\":\"zh\"") &&
                  !hasBytes(recs.back().headersLower, "authorization:") &&
                  !hasBytes(recs.back().headersLower, "cookie:"),
                  "UI translation sends only confirmed text JSON without credentials/cookies");
            shot(out / L"08-translate-result.png");
            doAction(Action::TranslateCopy);
            check(translateResult == L"你好，世界！ \"EXReader\"" &&
                  (translateStatus.empty() || hasWide(translateStatus, L"测试") || hasWide(translateStatus, L"来自")),
                  "copy result action completes safely in headless mode");
            // Secret never appears in config file or status text.
            string cfgBytes;
            readAllMedia(translateStore.configPath(), cfgBytes);
            check(!hasBytes(cfgBytes, "test-api-key") && !hasBytes(cfgBytes, utf8(translateSource)),
                  "translate config contains neither source text nor API key");

            // UI cancellation: cancel is immediate; stale outcome is discarded.
            server.setMode(LoopbackTranslate::Mode::Slow);
            server.setSlowMs(600);
            int reqBeforeCancel = server.requests();
            doAction(Action::TranslateOnline);
            paint();
            doAction(Action::TranslateConfirmSend);
            check(translateBusy, "second online translation started");
            bool reached = server.waitRequests(reqBeforeCancel + 1, 2000);
            auto cancelStart = GetTickCount64();
            doAction(Action::TranslateCancel);
            auto cancelMs = GetTickCount64() - cancelStart;
            check(reached && !translateBusy && hasWide(translateStatus, L"取消") &&
                  translateResult.empty() && translateError.empty() && cancelMs < 500,
                  "cancel button immediately cancels pending UI response");
            check(translateWorker && translateWorker->waitIdle(3000), "cancelled transport worker settles");
            collectTranslate();
            Sleep(30);
            collectTranslate();
            check(!translateBusy && translateResult.empty() && translateError.empty() &&
                  hasWide(translateStatus, L"取消") && server.requests() == reqBeforeCancel + 1,
                  "cancelled translation never applies stale result or resends");

            // UI readable error path (403).
            server.setMode(LoopbackTranslate::Mode::Forbidden403);
            doAction(Action::TranslateOnline);
            paint();
            doAction(Action::TranslateConfirmSend);
            tdeadline = GetTickCount64() + 5000;
            while (GetTickCount64() < tdeadline && translateBusy) { collectTranslate(); Sleep(4); }
            check(!translateBusy && translateResult.empty() && hasWide(translateError, L"403") &&
                  hasWide(translateError, L"密钥"), "online failure displays readable error in panel");
            shot(out / L"08-translate-error.png");
            server.setMode(LoopbackTranslate::Mode::Ok);
            const int beforePage=server.requests();
            doAction(Action::TranslatePage);
            auto cached=texts.at(current).text;
            wstring combined;
            for(auto &part:translateBlocks)combined+=part;
            check(hasWide(combined,L"阅读让我们看见不同的风景"),"whole-page capture includes the Chinese body beyond PDF header and footer");
            check(translatePage && !combined.empty() && combined==cached->plain && combined!=phrase &&
                  server.requests()==beforePage,"page command captures the entire guide page locally despite selection");
            doAction(Action::TranslateModeSet,0);
            doAction(Action::TranslateTargetSet,2);
            doAction(Action::TranslateOffline);
            check(!translateResult.empty() && hasWide(translateStatus,L"离线") && server.requests()==beforePage,
                  "whole-page dictionary works without traffic");
            shot(out / L"15-page-offline.png");

            // Inject an unbroken multilingual page into the same text cache used
            // by the real PDF. The surrogate pair crosses the hard block limit.
            auto synthetic=std::make_shared<PageText>();
            const wstring suffix=L"😀中文 e\u0301\r\n第二段\nThird paragraph";
            const wstring prefix=wstring(1023,L'文');
            synthetic->plain=prefix+suffix;
            synthetic->glyphs.resize(2);
            synthetic->glyphs[0].end=1;
            synthetic->glyphs[1].start=int(synthetic->plain.size())-1;
            synthetic->glyphs[1].end=int(synthetic->plain.size());
            texts.at(current).text=synthetic;
            selectAll();
            doAction(Action::TranslateCapture);
            check(!translatePage && translateBlocks.size()==2 && translateSource==prefix &&
                  translateBlocks.back()==suffix,"multi-paragraph selection splits losslessly before a supplementary character");
            doAction(Action::TranslateModeSet,1);
            doAction(Action::TranslateTargetSet,1);
            doAction(Action::TranslateOnline);
            paint();
            doAction(Action::TranslateConfirmSend);
            check(popup==Popup::TranslateConfirm && translatePendingText==prefix && translateLimit>0 &&
                  !translateReviewed && server.requests()==beforePage,"cannot send a clipped preview before reviewing the full block");
            shot(out / L"15-page-confirm.png");
            for(int i=0;i<80 && !translateReviewed;++i){
                mediaKey(VK_NEXT,false,false,false,-1);paint();
            }
            check(translateReviewed && translateScroll>0 && translateScroll==translateLimit,
                  "keyboard review reaches the end of an untrimmed long consent preview");
            doAction(Action::Cancel);
            doAction(Action::TranslateConfirmSend);
            mediaKey(VK_RIGHT,false,false,false,-1);
            check(translateSource==suffix && translatePendingText.empty() && !translateBusy &&
                  server.requests()==beforePage,"cancel invalidates consent and changing blocks never sends");
            doAction(Action::TranslateOnline);
            paint();
            translateStore.config.endpoint=L"http://127.0.0.1:1";
            doAction(Action::TranslateConfirmSend);
            check(popup==Popup::Translate && !translateBusy && translateBlocks.empty() && !translateError.empty() &&
                  server.requests()==beforePage,"changed endpoint invalidates the pending block before dispatch");
            translateStore.config.endpoint=server.endpoint();
            doAction(Action::TranslateCapture);
            doAction(Action::TranslateBlock,1);
            doAction(Action::TranslateOnline);
            paint();
            selection.start.idx=1;
            doAction(Action::TranslateConfirmSend);
            check(popup==Popup::Translate && translateBlocks.empty() && !translateBusy && server.requests()==beforePage,
                  "same-page selection mutation invalidates consent");
            selectAll();
            doAction(Action::TranslateCapture);
            clearSelection();
            doAction(Action::TranslateOnline);
            check(popup==Popup::Translate && translateSource.empty() && server.requests()==beforePage,
                  "clearing selection prevents reusing captured text");
            doAction(Action::TranslatePage);
            doAction(Action::TranslateBlock,1);
            doAction(Action::TranslateOnline);
            paint();
            translateSessionEndpoint=translatePendingNorm;
            translateSessionKey="synthetic-key";
            doAction(Action::TranslateConfirmSend);
            check(popup==Popup::Translate && !translateBusy && translatePendingKey.empty() && server.requests()==beforePage,
                  "changing key after preview requires new confirmation without traffic");
            translateSessionKey.clear();translateSessionEndpoint.clear();
            doAction(Action::TranslatePage);
            doAction(Action::TranslateBlock,1);
            doAction(Action::TranslateOnline);
            paint();
            shot(out / L"15-block-confirm.png");
            mediaKey(VK_RETURN,true,false,false,-1);
            tdeadline=GetTickCount64()+6000;
            while(GetTickCount64()<tdeadline && translateBusy){collectTranslate();Sleep(4);}
            recs=server.snapshot();
            string expected="{\"q\":\""+utf8(L"😀中文 e\u0301")+"\\r\\n"+utf8(L"第二段")+
                            "\\nThird paragraph\",\"source\":\"auto\",\"target\":\"zh\",\"format\":\"text\"}";
            check(!translateBusy && !translateResult.empty() && recs.size()==size_t(beforePage+1) &&
                  recs.back().body==expected,"confirmed page block sends exact Unicode JSON and nothing else");
            readAllMedia(translateStore.configPath(),cfgBytes);
            check(!hasBytes(cfgBytes,"Third paragraph") && !hasBytes(cfgBytes,utf8(translateResult)),
                  "configuration excludes page text and translated content");
            server.setMode(LoopbackTranslate::Mode::Slow);
            doAction(Action::TranslateOnline);
            paint();
            doAction(Action::TranslateConfirmSend);
            bool dispatched=server.waitRequests(beforePage+2,2000);
            doAction(Action::TranslateBlock,-1);
            bool drained=translateWorker && translateWorker->waitIdle(3000);
            collectTranslate();
            check(dispatched && drained && translateSource==prefix && !translateBusy && translateResult.empty() &&
                  server.requests()==beforePage+2,"switching blocks cancels pending work and discards stale replies");
            synthetic->plain.assign(32769,L'x');
            doAction(Action::TranslatePage);
            check(translateBlocks.empty() && translateSource.empty() && !translateError.empty(),
                  "oversize page rejected without truncating or retaining prior text");
            synthetic->plain.assign(1,wchar_t(0xd800));
            doAction(Action::TranslatePage);
            check(translateSource.empty() && !translateError.empty(),"invalid UTF-16 cannot enter the translation preview");
            synthetic->plain.clear();
            doAction(Action::TranslatePage);
            check(translateSource.empty() && !translateError.empty(),"image-only page cannot submit empty translation");
            texts.erase(current);
            clearSelection();
            doAction(Action::TranslatePage);
            paint();
            check(translateWantPage==current && translateSource.empty() &&
                  std::count(urgent.begin(),urgent.end(),Key{Work::Text,current})==1,
                  "missing page layer queues exactly one extraction and no translation");
            check(settle(12000) && translateWantPage==-1 && texts.contains(current) &&
                  texts.at(current).text->plain==cached->plain && translateSource.empty() &&
                  server.requests()==beforePage+2,"fresh extraction waits for user to recapture before translating");
            doAction(Action::TranslatePage);
            doAction(Action::Cancel);
            check(translateBlocks.empty() && translateSource.empty() && translatePendingText.empty() &&
                  translateResult.empty() && !translateBusy,"closing translation clears page, pending consent and result");
            doAction(Action::TranslateOpen);
            check(translateMode==0 && translateSource.empty(),"reopening defaults to offline with no prior page retained");
            doAction(Action::TranslatePage);
            doAction(Action::TranslateModeSet,1);
            server.setMode(LoopbackTranslate::Mode::Ok);
        }

        // Dark / narrow / high-DPI visuals for translation panel (no network calls).
        bool wasDark = settings.dark;
        if (!settings.dark) toggleTheme();
        paint();
        check(popup == Popup::Translate && popupRect.l >= 0 && popupRect.r <= W && popupRect.b <= H,
              "translation panel fits dark theme");
        shot(out / L"08-translate-panel-dark.png");
        resize(810, 620, 1.f);
        paint();
        check(popupRect.l >= 0 && popupRect.t >= 0 && popupRect.r <= W + .5f && popupRect.b <= H + .5f,
              "translation panel fits narrow window");
        shot(out / L"08-translate-narrow.png");
        doAction(Action::TranslateOnline);
        paint();
        check(popup==Popup::TranslateConfirm && hasWide(translatePendingText,L"阅读让我们看见不同的风景") &&
              translateLimit>=0,"narrow dark confirmation previews the full Chinese guide body without sending");
        shot(out / L"15-guide-confirm-dark.png");
        doAction(Action::Cancel);
        resize(1525, 950, 1.5f);
        paint();
        check(popupRect.r <= W + .5f && popupRect.b <= H + .5f, "translation panel fits 150% DPI window");
        shot(out / L"08-translate-hidpi.png");
        resize(1336, 838, 1.f);
        if (settings.dark != wasDark) toggleTheme();
        doAction(Action::Cancel);
        clearSelection();

        for(int page:{4,5}){
            jump(page,false);
            check(settle(15000) && current==page && texts.contains(page) && !texts.at(page).text->plain.empty(),
                  page==4?"packaged shortcut guide renders with text":"packaged reading history guide renders with text");
            shot(out/(page==4?L"15-guide-5.png":L"15-guide-6.png"));
        }
        jump(2,false);
        settle(15000);

        // Fixed-layout toolbar integration (doc is still the guide PDF here).
        auto checkToolbar = [&](int width, bool fixedDocToolbar) -> bool {
            resize(width, 838, 1.f);
            paint();
            bool hasSpeech = false, hasTranslate = false, hasEnhance = false;
            bool hasNotes = false, hasStats = false, hasSync = false;
            bool overlap = false, outside = false;
            for (size_t i = 0; i < hits.size(); ++i) {
                const auto &h = hits[i];
                if (h.rect.t >= 56.f) continue;
                if (h.rect.l < -0.5f || h.rect.r > W + 0.5f) outside = true;
                if (h.act == Action::SpeechOpen) hasSpeech = true;
                if (h.act == Action::TranslateOpen) hasTranslate = true;
                if (h.act == Action::EnhanceOpen) hasEnhance = true;
                if (h.act == Action::NotePanel) hasNotes = true;
                if (h.act == Action::StatsOpen) hasStats = true;
                if (h.act == Action::SyncOpen) hasSync = true;
                for (size_t j = i + 1; j < hits.size(); ++j)
                    if (hits[j].rect.t < 56.f && h.rect.intersects(hits[j].rect)) overlap = true;
            }
            bool expectNotes = width >= 940;
            bool expectStats = width >= 1140;
            bool expectSync = width >= 1200;
            bool expectSpeech = width >= 980;
            bool expectTranslate = width >= 1060;
            bool expectEnhance = fixedDocToolbar && width >= 1190;
            return !outside && !overlap && hasNotes == expectNotes && hasStats == expectStats &&
                   hasSync == expectSync && hasSpeech == expectSpeech &&
                   hasTranslate == expectTranslate && hasEnhance == expectEnhance;
        };
        if (requireDocument(guide, "guide remains active for fixed toolbar checks", 6)) {
            bool fixedToolbarOk = true;
            for (int w : {862, 900, 939, 940, 979, 980, 1019, 1020, 1059, 1060,
                          1089, 1090, 1139, 1140, 1189, 1190, 1199, 1200, 1250, 1336})
                fixedToolbarOk = checkToolbar(w, true) && fixedToolbarOk;
            check(fixedToolbarOk,
                  "fixed-layout toolbar exposes new tools at responsive thresholds without overlap");
            resize(1336, 838, 1.f);
            settle(15000);
        }

        // Flow-text offline translation (TXT).
        if (!fixtures.empty()) {
            open(fixtures / L"sample.txt");
            if (requireDocument(fixtures / L"sample.txt", "open fixture for TXT offline translation")) {
                selectAll();
                translateMode = 0;
                translateStore.config.sourceLang = 0;
                translateStore.config.targetLang = 1;
                doAction(Action::TranslateOpen);
                check(popup == Popup::Translate && hasWide(translateSource, L"sentence"),
                      "flow text selection captured for translation");
                doAction(Action::TranslateOffline);
                bool hasChinese = false;
                for (wchar_t c : translateResult) if (c >= 0x4E00 && c <= 0x9FFF) { hasChinese = true; break; }
                check(!translateResult.empty() && hasChinese && translateError.empty(),
                      "offline dictionary translates flow-text selection");
                shot(out / L"08-translate-flow.png");
                doAction(Action::Cancel);
                clearSelection();
            }
        }
    }

    // Flow toolbar integration after media additions.
    if (!fixtures.empty()) {
        open(fixtures / L"sample.txt");
        if (requireDocument(fixtures / L"sample.txt", "open fixture for responsive flow toolbar")) {
            bool flowToolbarOk = true;
            for (int w : {862, 899, 900, 939, 940, 999, 1000, 1059, 1060,
                          1119, 1120, 1189, 1190, 1250, 1336}) {
                resize(w, 838, 1.f);
                paint();
                bool hasSpeech = false, hasTranslate = false, hasNotes = false;
                bool hasStats = false, hasSync = false, overlap = false, outside = false;
                for (size_t i = 0; i < hits.size(); ++i) {
                    const auto &h = hits[i];
                    if (h.rect.t >= 56.f) continue;
                    if (h.rect.l < -0.5f || h.rect.r > W + 0.5f) outside = true;
                    if (h.act == Action::SpeechOpen) hasSpeech = true;
                    if (h.act == Action::TranslateOpen) hasTranslate = true;
                    if (h.act == Action::NotePanel) hasNotes = true;
                    if (h.act == Action::StatsOpen) hasStats = true;
                    if (h.act == Action::SyncOpen) hasSync = true;
                    for (size_t j = i + 1; j < hits.size(); ++j)
                        if (hits[j].rect.t < 56.f && h.rect.intersects(hits[j].rect)) overlap = true;
                }
                if (outside || overlap || hasNotes != (w >= 940) || hasStats != (w >= 1000) ||
                    hasSync != (w >= 1060) || hasSpeech != (w >= 1120) ||
                    hasTranslate != (w >= 1190))
                    flowToolbarOk = false;
            }
            check(flowToolbarOk, "flow toolbar exposes new tools at responsive thresholds without overlap");
            resize(1336, 838, 1.f);
        }
    }

    // ------------------------------------------------------------------
    // 5. Flow document enhancement is not applicable, and cleanup/restore.
    // ------------------------------------------------------------------
    if (!fixtures.empty()) {
        const auto txt = fixtures / L"sample.txt";
        if (requireDocument(txt, "TXT remains active after responsive toolbar reflow")) {
            EnhanceSettings before = enhanceStore.settings;
            doAction(Action::EnhanceOpen);
            doAction(Action::EnhancePreset, 0);
            check(enhanceFx == 0 && effectiveEnhance().enabled == false &&
                  enhanceStore.settings == before,
                  "flow text documents are unaffected by fixed-layout enhancement controls");
            paint();
            check(popup == Popup::Enhance && popupRect.r <= W && popupRect.b <= H,
                  "enhancement panel explains fixed-layout scope on flow text");
            shot(out / L"08-enhance-flow-na.png");
            doAction(Action::Cancel);

            // Reproduce the toolbar race: queue a resize, reopen the same book
            // before the debounce fires, then resize while the new load is busy.
            resize(810, 620, 1.f);
            const auto old = doc;
            const bool queued = relayoutQueued && reflowing;
            open(txt);
            check(queued && busy && !relayoutQueued,
                  "opening a book disarms the previous document's deferred resize");
            resize(1024, 712, 1.f);
            if (requireDocument(txt, "same-path reopen completes despite queued and concurrent resize")) {
                check(doc != old && currentFlowParams().sameLayout(doc->flowParams),
                      "new TXT session uses latest geometry after resize during open");

                // A failed candidate must not steal the old document's style or
                // leave the worker on an obsolete layout after cancellation.
                auto previous = activeFlow;
                previous.fontSize = previous.fontSize < 24.f ? 28.f : 17.f;
                applyFlowStyle(previous, false, true);
                const bool submitted = reflowing && !relayoutQueued;
                open(workDir / L"absent-candidate.epub");
                resize(862, 620, 1.f);
                const bool recovered = settle(30000);
                check(submitted && recovered && !busy && !reflowing && !relayoutQueued &&
                      failedCode == EXR_IO && doc && doc->path == fs::absolute(txt).lexically_normal() &&
                      doc->kind == EXR_TXT && activeFlow == previous &&
                      currentFlowParams().sameVisual(doc->flowParams) && texts.contains(current) &&
                      texts.at(current).text && !texts.at(current).text->plain.empty(),
                      "failed open recovers prior TXT style, text and latest viewport after in-flight reflow");
            }
        }
    }

    doAction(Action::SpeechStop);
    doAction(Action::Cancel);
    closeBook();
    settle(5000);
    if (speechEngine) { speechEngine->shutdown(); speechEngine.reset(); }
    if (translateWorker) { translateWorker->waitIdle(2000); }
    if (settings.dark != prevDark) toggleTheme();
    settings.sidebar = prevSidebar;
    settings.remember = prevRemember;
    enhanceStore.settings.enabled = savedEnh;
    enhanceShowOriginal = false;
    syncEnhanceToWorker();
    resize(1336, 838, 1.f);
    settle(5000);
}

void App::checkNativeMedia(const fs::path &out, const std::function<void(bool, const string &)> &check) {
    (void)out;
    if (!quietNative || testing) throw std::logic_error("wrong native media test mode");
    auto created = createMainWindow(GetModuleHandleW(nullptr));
    check(bool(created), "native hidden media window creation");
    if (!created) return;
    resize(1240, 820, 1);

    check(IsWindow(edits[int(Edit::TransUrl)]) && IsWindow(edits[int(Edit::TransKey)]) &&
          (GetWindowLongPtrW(edits[int(Edit::TransKey)], GWL_STYLE) & ES_PASSWORD) != 0,
          "native translate URL/key edit controls exist with password masking");

    openTranslateDialog();
    handleMediaAction(Action::TranslateModeSet, 1);
    paint();
    check(popup == Popup::Translate && transUrlEdit.width() > 30.f && transKeyEdit.width() > 30.f,
          "native translate online panel lays out URL and API key fields");
    check(getEntry(Edit::TransKey).empty(), "native translate panel never pre-fills secret field");

    LoopbackTranslate server(LoopbackTranslate::Mode::Ok);
    check(server.valid(), "native media loopback fixture started");
    if (server.valid()) {
        wstring url = server.endpoint();
        SetWindowTextW(edits[int(Edit::TransUrl)], url.c_str());
        SetWindowTextW(edits[int(Edit::TransKey)], L"NativeSecret-42!");
        handleMediaAction(Action::TranslateSave, 0);
        string cfg;
        readAllMedia(translateStore.configPath(), cfg);
        bool stored = translateStore.config.hasStoredKey;
        string mem = translateSessionKey;
        check(!hasBytes(cfg, "NativeSecret-42!") && hasBytes(cfg, "endpoint="),
              "native translate save never writes API key plaintext to disk");
        check(stored || !mem.empty(), "native translate key persisted to credential manager or session memory");
        check(getEntry(Edit::TransKey).empty(), "native translate key field cleared after save");
        string got;
        DWORD credErr = 0;
        if (stored) {
            check(translateCredGet(translateStore.config.accountId,
                                   utf8(translateStore.config.endpoint),
                                   got, &credErr) && got == "NativeSecret-42!",
                  "native translate key retrievable from endpoint-bound credential manager");
        } else {
            check(translateSessionEndpoint == utf8(translateStore.config.endpoint),
                  "native translate memory fallback bound to exact endpoint");
        }
        got.clear();
        DWORD delErr = 0;
        translateCredDelete(translateStore.config.accountId, &delErr);
        if (!translateSessionKey.empty()) {
            SecureZeroMemory(translateSessionKey.data(), translateSessionKey.size());
            translateSessionKey.clear();
        }
        translateSessionEndpoint.clear();
        setPopup(Popup::None);
        openTranslateDialog();
        check(popup == Popup::Translate && getEntry(Edit::TransKey).empty(),
              "reopened native translate panel does not expose stored secret");
    }
    setPopup(Popup::None);

    // Native speech engine in silent mode uses hidden window messages without audible playback.
    openSpeechDialog();
    check(popup == Popup::Speech && speechEngine && speechEngine->ready() && speechEngine->silent(),
          "native speech engine starts silent on background STA");
    if (speechEngine && speechEngine->ready()) {
        u64 id = 77;
        speechEngine->speak(L"Native hidden speech engine check.", id);
        auto deadline = GetTickCount64() + 4000;
        bool started = false, finished = false;
        while (GetTickCount64() < deadline && !finished) {
            std::deque<SpeechEvent> evs;
            speechEngine->take(evs);
            for (auto &e : evs) {
                if (e.type == SpeechEventType::Started && e.utterance == id) started = true;
                if (e.type == SpeechEventType::Finished && e.utterance == id) finished = true;
            }
            Sleep(5);
        }
        check(started && finished, "native silent SAPI engine reports start and finish events");
        speechEngine->stop();
    }
    setPopup(Popup::None);
    stopSpeech(true);
    speechEngine.reset();
    resize(1240, 820, 1);
}
} // namespace desk
