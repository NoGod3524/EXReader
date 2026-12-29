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
#include <cctype>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <map>
#include <mutex>
#include <sstream>
#include <thread>

namespace desk {
namespace {

bool readAllBytes(const fs::path &p, string &out) {
    std::ifstream in(p, std::ios::binary);
    if (!in) return false;
    out.assign(std::istreambuf_iterator<char>(in), std::istreambuf_iterator<char>());
    return true;
}

bool writeAllBytes(const fs::path &p, const string &data) {
    std::error_code ec;
    if (p.has_parent_path()) fs::create_directories(p.parent_path(), ec);
    std::ofstream out(p, std::ios::binary | std::ios::trunc);
    if (!out) return false;
    out.write(data.data(), std::streamsize(data.size()));
    out.close();
    return bool(out);
}

string xmlEscape(const string &s) {
    string o;
    for (char c : s) {
        if (c == '&') o += "&amp;";
        else if (c == '<') o += "&lt;";
        else if (c == '>') o += "&gt;";
        else if (c == '"') o += "&quot;";
        else o.push_back(c);
    }
    return o;
}

// Ephemeral loopback-only WebDAV server in pure C++ (WinSock2, 127.0.0.1:0).
class LoopbackWebDav {
public:
    enum class FaultMode { Normal, RedirectExternal, Server500, DropConnection, OversizedGet, DtdXml, EvilHrefXml, EncodedHrefXml };
private:
    WSADATA wsa{};
    bool wsaOk = false;
    SOCKET listenSock = INVALID_SOCKET;
    int portNum = 0;
    std::thread serverThread;
    std::atomic<bool> stopFlag{false};
    std::mutex mu;
    std::map<string, string> files;   // path -> bytes
    std::set<string> dirs;            // path ending in '/'
    string expectedAuth;              // e.g. "Basic ..."
    FaultMode mode = FaultMode::Normal;
    int requestCount = 0;
    string lastAuthSeen;

    static string b64(const string &in) {
        static constexpr char k[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        string o;
        size_t i = 0;
        while (i + 2 < in.size()) {
            uint32_t v = (uint32_t(uchar(in[i])) << 16) | (uint32_t(uchar(in[i + 1])) << 8) | uint32_t(uchar(in[i + 2]));
            o.push_back(k[(v >> 18) & 63]); o.push_back(k[(v >> 12) & 63]);
            o.push_back(k[(v >> 6) & 63]); o.push_back(k[v & 63]);
            i += 3;
        }
        if (i < in.size()) {
            uint32_t v = uint32_t(uchar(in[i])) << 16;
            if (i + 1 < in.size()) v |= uint32_t(uchar(in[i + 1])) << 8;
            o.push_back(k[(v >> 18) & 63]); o.push_back(k[(v >> 12) & 63]);
            o.push_back(i + 1 < in.size() ? k[(v >> 6) & 63] : '='); o.push_back('=');
        }
        return o;
    }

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
          << "Content-Length: " << body.size() << "\r\n"
          << "Connection: close\r\n";
        if (!ct.empty()) o << "Content-Type: " << ct << "\r\n";
        o << extra << "\r\n" << body;
        return o.str();
    }

    void handleClient(SOCKET cs) {
        DWORD tv = 3000;
        setsockopt(cs, SOL_SOCKET, SO_RCVTIMEO, reinterpret_cast<const char *>(&tv), sizeof(tv));
        string req;
        char buf[8192];
        size_t headerEnd = string::npos;
        while (headerEnd == string::npos && req.size() < 65536) {
            int n = recv(cs, buf, sizeof(buf), 0);
            if (n <= 0) return;
            req.append(buf, size_t(n));
            headerEnd = req.find("\r\n\r\n");
        }
        if (headerEnd == string::npos) return;
        string headerBlock = req.substr(0, headerEnd);
        string body = req.substr(headerEnd + 4);

        size_t eol = headerBlock.find("\r\n");
        string reqLine = (eol == string::npos) ? headerBlock : headerBlock.substr(0, eol);
        size_t sp1 = reqLine.find(' ');
        size_t sp2 = (sp1 == string::npos) ? string::npos : reqLine.find(' ', sp1 + 1);
        if (sp1 == string::npos || sp2 == string::npos) return;
        string method = reqLine.substr(0, sp1);
        string path = reqLine.substr(sp1 + 1, sp2 - sp1 - 1);

        size_t contentLen = 0;
        string depth = "0";
        string auth;
        size_t pos = (eol == string::npos) ? headerBlock.size() : eol + 2;
        while (pos < headerBlock.size()) {
            size_t next = headerBlock.find("\r\n", pos);
            string line = headerBlock.substr(pos, (next == string::npos ? headerBlock.size() : next) - pos);
            pos = (next == string::npos) ? headerBlock.size() : next + 2;
            size_t colon = line.find(':');
            if (colon == string::npos) continue;
            string k = line.substr(0, colon);
            for (char &c : k) c = char(std::tolower(uchar(c)));
            string v = line.substr(colon + 1);
            size_t va = v.find_first_not_of(" \t");
            v = (va == string::npos) ? "" : v.substr(va);
            if (k == "content-length") contentLen = size_t(std::strtoull(v.c_str(), nullptr, 10));
            else if (k == "depth") depth = v;
            else if (k == "authorization") auth = v;
        }
        if (contentLen > 10u * 1024u * 1024u) {
            sendAll(cs, httpResp(413, "Payload Too Large", "text/plain", "too large"));
            return;
        }
        while (body.size() < contentLen) {
            int n = recv(cs, buf, sizeof(buf), 0);
            if (n <= 0) return;
            body.append(buf, size_t(n));
        }
        if (body.size() > contentLen) body.resize(contentLen);

        FaultMode curMode;
        string expAuth;
        {
            std::lock_guard<std::mutex> lock(mu);
            ++requestCount;
            lastAuthSeen = auth;
            curMode = mode;
            expAuth = expectedAuth;
        }
        if (curMode == FaultMode::DropConnection) return;
        if (curMode == FaultMode::RedirectExternal) {
            sendAll(cs, httpResp(302, "Found", "text/plain", "",
                                 "Location: https://evil.example.invalid/steal/\r\n"));
            return;
        }
        if (curMode == FaultMode::Server500) {
            sendAll(cs, httpResp(500, "Internal Server Error", "text/plain", "boom"));
            return;
        }
        if (!expAuth.empty() && auth != expAuth) {
            sendAll(cs, httpResp(401, "Unauthorized", "text/plain", "auth required",
                                 "WWW-Authenticate: Basic realm=\"EXReaderTest\"\r\n"));
            return;
        }

        if (method == "MKCOL") {
            string norm = path;
            if (!norm.empty() && norm.back() != '/') norm.push_back('/');
            std::lock_guard<std::mutex> lock(mu);
            if (dirs.contains(norm)) sendAll(cs, httpResp(405, "Method Not Allowed", "", ""));
            else { dirs.insert(norm); sendAll(cs, httpResp(201, "Created", "", "")); }
            return;
        }
        if (method == "PUT") {
            std::lock_guard<std::mutex> lock(mu);
            files[path] = body;
            sendAll(cs, httpResp(201, "Created", "", ""));
            return;
        }
        if (method == "GET") {
            if (curMode == FaultMode::OversizedGet) {
                string huge(maxSyncSnapshotBytes + 1024, 'x');
                sendAll(cs, httpResp(200, "OK", "application/json", huge));
                return;
            }
            string data;
            bool found = false;
            {
                std::lock_guard<std::mutex> lock(mu);
                if (auto it = files.find(path); it != files.end()) { data = it->second; found = true; }
            }
            if (!found) sendAll(cs, httpResp(404, "Not Found", "text/plain", "missing"));
            else sendAll(cs, httpResp(200, "OK", "application/json; charset=utf-8", data));
            return;
        }
        if (method == "PROPFIND") {
            if (curMode == FaultMode::DtdXml) {
                string evil = "<?xml version=\"1.0\"?><!DOCTYPE foo [<!ENTITY x \"boom\">]>"
                              "<d:multistatus xmlns:d=\"DAV:\"></d:multistatus>";
                sendAll(cs, httpResp(207, "Multi-Status", "application/xml; charset=utf-8", evil));
                return;
            }
            if (curMode == FaultMode::EvilHrefXml) {
                std::ostringstream x;
                x << "<?xml version=\"1.0\"?><d:multistatus xmlns:d=\"DAV:\">"
                  << "<d:response><d:href>" << xmlEscape(path) << "</d:href>"
                  << "<d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>"
                  << "<d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
                  << "<d:response><d:href>../../escape/</d:href>"
                  << "<d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>"
                  << "<d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
                  << "<d:response><d:href>https://evil.example.invalid/dav/exreader-sync-v2/devices/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/</d:href>"
                  << "<d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>"
                  << "<d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
                  << "<d:response><d:href>" << xmlEscape(path + "CON/") << "</d:href>"
                  << "<d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>"
                  << "<d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
                  << "</d:multistatus>";
                sendAll(cs, httpResp(207, "Multi-Status", "application/xml; charset=utf-8", x.str()));
                return;
            }
            string norm = path;
            if (!norm.empty() && norm.back() != '/') norm.push_back('/');
            std::lock_guard<std::mutex> lock(mu);
            if (!dirs.contains(norm)) {
                sendAll(cs, httpResp(404, "Not Found", "text/plain", "missing"));
                return;
            }
            auto hrefFor = [&](const string &d) -> string {
                // Re-encode the first path segment with a lowercase percent escape and an
                // encoded unreserved character to simulate real servers that normalize hrefs.
                if (curMode == FaultMode::EncodedHrefXml && d.size() > 3 &&
                    d[0] == '/' && d[1] == 'd' && d[2] == 'a' && d[3] == 'v') {
                    return "/d%61" + d.substr(3);
                }
                return d;
            };
            std::ostringstream x;
            x << "<?xml version=\"1.0\" encoding=\"utf-8\"?><d:multistatus xmlns:d=\"DAV:\">"
              << "<d:response><d:href>" << xmlEscape(hrefFor(norm)) << "</d:href>"
              << "<d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>"
              << "<d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>";
            if (depth != "0") {
                for (const auto &d : dirs) {
                    if (d == norm || d.compare(0, norm.size(), norm) != 0) continue;
                    string rel = d.substr(norm.size());
                    if (rel.empty() || rel.find('/') != rel.size() - 1) continue;
                    x << "<d:response><d:href>" << xmlEscape(hrefFor(d)) << "</d:href>"
                      << "<d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>"
                      << "<d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>";
                }
                if (curMode == FaultMode::EncodedHrefXml) {
                    // Percent-encoded ".." segment must still be rejected as traversal.
                    x << "<d:response><d:href>" << xmlEscape(hrefFor(norm) + "%2e%2e/") << "</d:href>"
                      << "<d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>"
                      << "<d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>";
                }
            }
            x << "</d:multistatus>";
            sendAll(cs, httpResp(207, "Multi-Status", "application/xml; charset=utf-8", x.str()));
            return;
        }
        sendAll(cs, httpResp(405, "Method Not Allowed", "", ""));
    }

public:
    LoopbackWebDav(const string &user, const string &pass, const string &rootPath = "/dav/exr/") {
        wsaOk = (WSAStartup(MAKEWORD(2, 2), &wsa) == 0);
        if (!wsaOk) return;
        expectedAuth = "Basic " + b64(user + ":" + pass);
        dirs.insert("/");
        dirs.insert("/dav/");
        dirs.insert(rootPath);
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
        serverThread = std::thread([this]() {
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
    ~LoopbackWebDav() {
        stopFlag.store(true);
        if (listenSock != INVALID_SOCKET) {
            closesocket(listenSock);
            listenSock = INVALID_SOCKET;
        }
        if (serverThread.joinable()) serverThread.join();
        if (wsaOk) WSACleanup();
    }
    bool valid() const { return listenSock != INVALID_SOCKET && portNum > 0; }
    int port() const { return portNum; }
    wstring rootUrl() const { return fromUTF8(("http://127.0.0.1:" + std::to_string(portNum) + "/dav/exr/").c_str()); }
    void setMode(FaultMode m) { std::lock_guard<std::mutex> lock(mu); mode = m; }
    void seedFile(const string &path, const string &data) {
        std::lock_guard<std::mutex> lock(mu);
        files[path] = data;
    }
    void seedDir(const string &path) {
        std::lock_guard<std::mutex> lock(mu);
        dirs.insert(path);
    }
    size_t fileCount() { std::lock_guard<std::mutex> lock(mu); return files.size(); }
    string fileData(const string &path) {
        std::lock_guard<std::mutex> lock(mu);
        auto it = files.find(path);
        return it == files.end() ? string{} : it->second;
    }
    int requests() { std::lock_guard<std::mutex> lock(mu); return requestCount; }
};

} // namespace

void App::checkSync(const fs::path &out, const fs::path &fixtures, std::ostream &log,
                    const std::function<void(bool, const string &)> &check) {
    if (!testing) throw std::logic_error("sync checks require headless mode");
    log << "--- Milestone 7: WebDAV, NAS/Folder & Cross-Device Sync ---" << std::endl;

    auto syncRoot = out / L"sync-qa";
    std::error_code ec;
    fs::remove_all(syncRoot, ec);
    fs::create_directories(syncRoot, ec);

    // Prepare two completely separate document roots with identical content at different paths/names.
    auto rootA = syncRoot / L"machine-a-books";
    auto rootB = syncRoot / L"machine-b-library";
    auto nasDir = syncRoot / L"nas-share";
    auto profADir = syncRoot / L"profile-a";
    auto profBDir = syncRoot / L"profile-b";
    fs::create_directories(rootA, ec);
    fs::create_directories(rootB, ec);
    fs::create_directories(nasDir, ec);
    fs::create_directories(profADir, ec);
    fs::create_directories(profBDir, ec);

    fs::path srcPdf = guide;
    fs::path srcEpub = fixtures / L"sample.epub";
    if (!fs::exists(srcPdf, ec)) srcPdf = fixtures / L"sample.txt";
    fs::path bookAPdf = rootA / L"中文原书.pdf";
    fs::path bookBPdf = rootB / L"renamed-guide-copy.pdf";
    fs::copy_file(srcPdf, bookAPdf, fs::copy_options::overwrite_existing, ec);
    fs::copy_file(srcPdf, bookBPdf, fs::copy_options::overwrite_existing, ec);

    bool hasEpub = fs::exists(srcEpub, ec);
    fs::path bookAEpub = rootA / L"小说甲.epub";
    fs::path bookBEpub = rootB / L"novel-beta.epub";
    if (hasEpub) {
        fs::copy_file(srcEpub, bookAEpub, fs::copy_options::overwrite_existing, ec);
        fs::copy_file(srcEpub, bookBEpub, fs::copy_options::overwrite_existing, ec);
    }

    // 1. Portable SHA-256 content IDs
    {
        string idA, idB, idOther;
        check(computeFileSha256(bookAPdf, idA) && computeFileSha256(bookBPdf, idB) &&
              isValidBookId(idA) && idA == idB,
              "sync portable SHA-256 book ID matches across different paths and filenames");
        if (hasEpub) {
            check(computeFileSha256(bookAEpub, idOther) && idOther != idA,
                  "sync portable SHA-256 book ID distinguishes different book content");
        }
        SyncStore cacheStore(profADir);
        cacheStore.ensureIdentity();
        bool c1 = false, c2 = false;
        string r1 = cacheStore.resolveBookId(bookAPdf, &c1);
        string r2 = cacheStore.resolveBookId(bookAPdf, &c2);
        check(r1 == idA && c1 && r2 == idA && !c2,
              "sync local ID cache hits on unchanged size/mtime");
    }

    // 2. URL validation & security
    {
        string norm;
        wstring err;
        check(validateWebDavUrl(L"https://nas.example.com/dav/EXReader", false, norm, err) &&
              norm == "https://nas.example.com/dav/EXReader/",
              "sync URL validator accepts HTTPS subfolder and normalizes trailing slash");
        check(!validateWebDavUrl(L"http://nas.example.com/dav/", false, norm, err),
              "sync URL validator rejects non-loopback HTTP");
        check(!validateWebDavUrl(L"http://127.0.0.1:8080/dav/", false, norm, err) &&
              validateWebDavUrl(L"http://127.0.0.1:8080/dav/", true, norm, err),
              "sync URL validator allows HTTP strictly for loopback test server");
        check(!validateWebDavUrl(L"https://user:pass@nas.example.com/dav/", true, norm, err),
              "sync URL validator rejects embedded userinfo credentials");
        check(!validateWebDavUrl(L"https://nas.example.com/dav/?token=abc", true, norm, err) &&
              !validateWebDavUrl(L"https://nas.example.com/dav/#frag", true, norm, err),
              "sync URL validator rejects query strings and fragments");
        check(!validateWebDavUrl(L"https://nas.example.com/dav/../secret/", true, norm, err) &&
              !validateWebDavUrl(L"https://nas.example.com/dav/%252f/", true, norm, err) &&
              !validateWebDavUrl(L"https://nas.example.com/dav//double/", true, norm, err),
              "sync URL validator rejects traversal, double encoding, and empty segments");
        check(redactUrlForDisplay(L"https://alice:hunter2@nas.example.com/dav/") ==
              "https://***@nas.example.com/dav/",
              "sync URL redaction masks embedded credentials");
    }

    // 3. Windows Credential Manager bound round-trip & honest SKIP when unavailable
    {
        string testAcct = randomUuidLower();
        const string ep1 = "https://nas.example.com/dav/EXReader/";
        const string ep2 = "https://nas.example.com:8443/dav/EXReader/";
        const string ep3 = "https://other.example.com/dav/EXReader/";
        const string ep4 = "https://nas.example.com/dav/Other/";
        const string secretPass = "ExrTest!Secret#2026_中文";
        string pOut;
        DWORD cerr = 0;
        CredStatus putSt = syncCredPutBound(testAcct, ep1, "alice", secretPass, &cerr);
        if (putSt == CredStatus::Ok) {
            check(syncCredGetBound(testAcct, ep1, "alice", pOut) == CredStatus::Ok && pOut == secretPass,
                  "sync Credential Manager stores and retrieves endpoint-bound UTF-8 credentials");
            check(syncCredGetBound(testAcct, ep2, "alice", pOut) == CredStatus::Mismatch && pOut.empty() &&
                  syncCredGetBound(testAcct, ep3, "alice", pOut) == CredStatus::Mismatch && pOut.empty() &&
                  syncCredGetBound(testAcct, ep4, "alice", pOut) == CredStatus::Mismatch && pOut.empty() &&
                  syncCredGetBound(testAcct, ep1, "bob", pOut) == CredStatus::Mismatch && pOut.empty(),
                  "sync Credential Manager refuses credential reuse on changed port, host, path, or username");
            check(syncCredPutBound(testAcct, ep1, "bob", "rotated-pw") == CredStatus::Ok &&
                  syncCredGetBound(testAcct, ep1, "bob", pOut) == CredStatus::Ok && pOut == "rotated-pw",
                  "sync Credential Manager replaces credentials atomically");
            DWORD delErr = 0;
            check(syncCredDelete(testAcct, &delErr) &&
                  syncCredGetBound(testAcct, ep1, "bob", pOut) == CredStatus::NotFound,
                  "sync Credential Manager deletes credentials completely on disconnect");
        } else if (putSt == CredStatus::Unavailable) {
            log << "SKIP sync Credential Manager unavailable in sandboxed session (Win32 error "
                << cerr << ")" << std::endl;
        } else {
            check(false, "sync Credential Manager put failed unexpectedly (Win32 error " +
                  std::to_string(cerr) + ")");
        }
        syncWipeString(pOut);
    }

    // 3b. Honest disconnect status formatting (no false success when CredDelete fails)
    {
        wstring okMsg = formatDisconnectMessage(true, 0);
        wstring failMsg = formatDisconnectMessage(false, ERROR_ACCESS_DENIED);
        check(okMsg.find(L"清除凭据") != wstring::npos &&
              failMsg.find(L"未能删除") != wstring::npos &&
              failMsg.find(to_wstring(ERROR_ACCESS_DENIED)) != wstring::npos,
              "sync disconnect message reports Credential Manager deletion failures honestly");
        SyncStore memOnly(syncRoot / L"disconnect-memory-only");
        memOnly.load();
        memOnly.ensureIdentity();
        memOnly.config.enabled = true;
        memOnly.config.backend = SyncBackend::WebDAV;
        memOnly.config.webdavUrl = L"https://saved.example.com/dav/";
        memOnly.config.username = L"alice";
        memOnly.config.hasStoredCredential = false;
        string oldAccount = memOnly.config.accountId;
        auto dr = memOnly.disconnectAndForget();
        check(dr.credDeleted && dr.message.find(L"未能删除") == wstring::npos &&
              dr.message.find(L"内存凭据") != wstring::npos &&
              !memOnly.config.enabled && memOnly.config.accountId != oldAccount,
              "sync memory-only disconnect never falsely reports a Credential Manager deletion failure");
    }

    // 3c. In-memory session password binding & no config clobber on failed test
    {
        syncDraftBackend = SyncBackend::WebDAV;
        sync.config.backend = SyncBackend::WebDAV;
        sync.config.webdavUrl = L"https://saved.example.com/dav/";
        sync.config.username = L"alice";
        sync.config.hasStoredCredential = false;
        syncSessionEndpoint = "https://saved.example.com/dav/";
        syncSessionUser = "alice";
        syncSessionPass = "MemOnly!TestPass";

        string outPass;
        bool memOnly = false;
        wstring err;
        // Same exact endpoint + user succeeds with memory-only secret
        check(gatherSyncCredentials("https://saved.example.com/dav/", "alice", outPass, false, memOnly, err) &&
              memOnly && outPass == "MemOnly!TestPass",
              "sync in-memory session password works for exact bound endpoint and username");
        syncWipeString(outPass);

        // Changed scheme, host, port, collection path, or username MUST refuse reuse
        check(!gatherSyncCredentials("http://saved.example.com/dav/", "alice", outPass, false, memOnly, err) &&
              outPass.empty(),
              "sync refuses reusing saved password when URL scheme changes");
        check(!gatherSyncCredentials("https://evil.example.com/dav/", "alice", outPass, false, memOnly, err) &&
              outPass.empty(),
              "sync refuses reusing saved password when URL host changes");
        check(!gatherSyncCredentials("https://saved.example.com:8443/dav/", "alice", outPass, false, memOnly, err) &&
              outPass.empty(),
              "sync refuses reusing saved password when URL port changes");
        check(!gatherSyncCredentials("https://saved.example.com/other/", "alice", outPass, false, memOnly, err) &&
              outPass.empty(),
              "sync refuses reusing saved password when collection path changes");
        check(!gatherSyncCredentials("https://saved.example.com/dav/", "bob", outPass, false, memOnly, err) &&
              outPass.empty(),
              "sync refuses reusing saved password when username changes");

        clearSyncSessionSecret();
        check(syncSessionPass.empty() && syncSessionEndpoint.empty() && syncSessionUser.empty(),
              "sync clearSyncSessionSecret wipes in-memory credential fields");

        // Saved-credential path (hasStoredCredential): a changed URL/user must be refused
        // before any Credential Manager lookup or network request, including via "test".
        sync.config.hasStoredCredential = true;
        check(!gatherSyncCredentials("http://saved.example.com/dav/", "alice", outPass, false, memOnly, err) &&
              outPass.empty() && err.find(L"已变更") != wstring::npos,
              "sync refuses saved credential for changed scheme even via test");
        check(!gatherSyncCredentials("https://other.example.com/dav/", "alice", outPass, false, memOnly, err) &&
              outPass.empty() && err.find(L"已变更") != wstring::npos,
              "sync refuses saved credential for changed host even via test");
        check(!gatherSyncCredentials("https://saved.example.com:8443/dav/", "alice", outPass, false, memOnly, err) &&
              outPass.empty() && err.find(L"已变更") != wstring::npos,
              "sync refuses saved credential for changed port even via test");
        check(!gatherSyncCredentials("https://saved.example.com/other/", "alice", outPass, false, memOnly, err) &&
              outPass.empty() && err.find(L"已变更") != wstring::npos,
              "sync refuses saved credential for changed collection even via test");
        check(!gatherSyncCredentials("https://saved.example.com/dav/", "bob", outPass, false, memOnly, err) &&
              outPass.empty() && err.find(L"已变更") != wstring::npos,
              "sync refuses saved credential for changed username even via test");
        check(!gatherSyncCredentials("https://saved.example.com/dav/", "alice", outPass, true, memOnly, err) &&
              outPass.empty(),
              "sync saved credential lookup for exact endpoint fails closed when WinCred is unavailable or empty");
        sync.config.hasStoredCredential = false;
    }

    // 4. Isolated NAS/Folder two-profile integration test (different roots, notes, cross-chapter,
    //    restricted quote non-leakage, metadata/series/tags, conflicts, tombstones, idempotency, history off)
    {
        string pdfId, epubId;
        computeFileSha256(bookAPdf, pdfId);
        if (hasEpub) computeFileSha256(bookAEpub, epubId);

        SyncStore storeA(profADir), storeB(profBDir);
        storeA.load(); storeB.load();
        storeA.config.enabled = true;
        storeA.config.backend = SyncBackend::Folder;
        storeA.config.folderPath = nasDir.wstring();
        storeB.config.enabled = true;
        storeB.config.backend = SyncBackend::Folder;
        storeB.config.folderPath = nasDir.wstring();

        // Build Profile A local input
        SyncLocalInput inA;
        inA.includeHistory = true;
        inA.bookIdToLocalPath[pdfId] = bookAPdf;
        inA.snapshot.schema = syncSchemaVersion;
        inA.snapshot.deviceId = storeA.config.deviceId;
        inA.snapshot.updatedAt = 10000;

        auto &bA = inA.snapshot.books[pdfId];
        bA.bookId = pdfId;
        bA.reading.valid = true;
        bA.reading.isFlow = false;
        bA.reading.page = 3;
        bA.reading.pages = 6;
        bA.reading.rotation = 1;
        bA.reading.zoom = 2;
        bA.reading.updatedAt = 10000;
        bA.reading.deviceId = storeA.config.deviceId;
        bA.reading.fixedMarks[2] = {2, false, 10000, storeA.config.deviceId};
        bA.reading.fixedMarks[4] = {4, false, 10000, storeA.config.deviceId};

        bA.meta.valid = true;
        bA.meta.title = L"跨设备测试书名";
        bA.meta.author = L"Yinuo Xu";
        bA.meta.series = L"EXReader 丛书";
        bA.meta.seriesIndex = 2;
        bA.meta.tags = {L"同步", L"技术", L"中文"};
        bA.meta.favorite = true;
        bA.meta.metaEdited = true;
        bA.meta.updatedAt = 10000;
        bA.meta.deviceId = storeA.config.deviceId;

        // Cross-chapter note
        SyncNote nCross;
        nCross.id = "note-cross-001";
        nCross.revision = 1;
        nCross.createdAt = 10000;
        nCross.updatedAt = 10000;
        nCross.deviceId = storeA.config.deviceId;
        nCross.isFlow = true;
        nCross.color = NoteColor::Blue;
        nCross.part = 0;
        nCross.byteStart = 12;
        nCross.byteEnd = 48;
        nCross.quote = L"第一章结尾……第二章开头";
        nCross.note = L"跨章节批注 αβγ 😊";
        nCross.spans = {
            {0, 0, 12, 30, 12, 30, {{10, 20, 100, 40}}},
            {1, 1, 0, 18, 0, 18, {{10, 20, 90, 40}}}
        };
        bA.notes[nCross.id] = nCross;

        // Restricted-quote note (must NOT leak quote/prefix/suffix to remote snapshot!)
        SyncNote nRestrict;
        nRestrict.id = "note-restrict-002";
        nRestrict.revision = 1;
        nRestrict.createdAt = 10000;
        nRestrict.updatedAt = 10000;
        nRestrict.deviceId = storeA.config.deviceId;
        nRestrict.quoteRedacted = true;
        nRestrict.quote = L"SECRET_RESTRICTED_QUOTE_TEXT";
        nRestrict.prefix = L"SECRET_PREFIX";
        nRestrict.suffix = L"SECRET_SUFFIX";
        nRestrict.note = L"用户自己的读后感（允许同步）";
        bA.notes[nRestrict.id] = nRestrict;

        if (hasEpub) {
            inA.bookIdToLocalPath[epubId] = bookAEpub;
            auto &eA = inA.snapshot.books[epubId];
            eA.bookId = epubId;
            eA.reading.valid = true;
            eA.reading.isFlow = true;
            eA.reading.flowPart = 1;
            eA.reading.flowOffset = 256;
            eA.reading.updatedAt = 10000;
            eA.reading.deviceId = storeA.config.deviceId;
            eA.reading.flowMarks["1:256"] = {1, 256, L"流式书签", false, 10000, storeA.config.deviceId};
        }

        // Push from Profile A
        auto resA1 = storeA.runSync(storeA.config, inA, "", "", false);
        check(resA1.report.ok && resA1.report.remoteDevices == 0,
              "sync NAS Profile A initial snapshot push succeeds");
        storeA.baseline = resA1.merged;
        storeA.seq = resA1.nextSeq;
        storeA.saveConfig();
        storeA.saveState();

        // Inspect remote snapshot: MUST NOT leak local paths, filenames, or restricted quotes!
        string remoteRawA;
        fs::path snapAPath = nasDir / L"exreader-sync-v2" / L"devices" /
                             fromUTF8(storeA.config.deviceId.c_str()) / L"snapshot.json";
        check(readAllBytes(snapAPath, remoteRawA), "sync NAS snapshot.json created on disk");
        check(remoteRawA.find("SECRET_RESTRICTED_QUOTE_TEXT") == string::npos &&
              remoteRawA.find("SECRET_PREFIX") == string::npos &&
              remoteRawA.find("SECRET_SUFFIX") == string::npos,
              "sync remote snapshot strips restricted PDF quotes, prefixes, and suffixes");
        check(remoteRawA.find("machine-a-books") == string::npos &&
              remoteRawA.find(utf8(L"中文原书.pdf")) == string::npos &&
              remoteRawA.find(utf8(rootA.wstring())) == string::npos,
              "sync remote snapshot contains zero local file paths or filenames");

        // Pull on Profile B (different root & filename)
        SyncLocalInput inB;
        inB.includeHistory = true;
        inB.bookIdToLocalPath[pdfId] = bookBPdf;
        if (hasEpub) inB.bookIdToLocalPath[epubId] = bookBEpub;
        inB.snapshot.schema = syncSchemaVersion;
        inB.snapshot.deviceId = storeB.config.deviceId;
        inB.snapshot.updatedAt = 10001;

        auto resB1 = storeB.runSync(storeB.config, inB, "", "", false);
        check(resB1.report.ok && resB1.report.remoteDevices == 1,
              "sync NAS Profile B pulls Profile A snapshot using portable book ID");
        const auto &bOnB = resB1.merged.books.at(pdfId);
        check(bOnB.reading.page == 3 && bOnB.reading.rotation == 1 &&
              bOnB.reading.fixedMarks.contains(2) && !bOnB.reading.fixedMarks.at(2).deleted &&
              bOnB.reading.fixedMarks.contains(4),
              "sync transfers fixed reading position, rotation, and bookmarks");
        check(bOnB.meta.title == L"跨设备测试书名" && bOnB.meta.author == L"Yinuo Xu" &&
              bOnB.meta.series == L"EXReader 丛书" && bOnB.meta.seriesIndex == 2 &&
              bOnB.meta.tags.size() == 3 && bOnB.meta.favorite,
              "sync transfers library metadata, series, tags, and favorite");
        check(bOnB.notes.contains("note-cross-001") &&
              bOnB.notes.at("note-cross-001").spans.size() == 2 &&
              bOnB.notes.at("note-cross-001").note == L"跨章节批注 αβγ 😊",
              "sync transfers cross-chapter multi-span Unicode notes");
        check(bOnB.notes.contains("note-restrict-002") &&
              bOnB.notes.at("note-restrict-002").quote.empty() &&
              bOnB.notes.at("note-restrict-002").quoteRedacted,
              "sync preserves quote redaction flag on receiving profile");
        if (hasEpub) {
            const auto &eOnB = resB1.merged.books.at(epubId);
            check(eOnB.reading.isFlow && eOnB.reading.flowPart == 1 &&
                  eOnB.reading.flowOffset == 256 && eOnB.reading.flowMarks.contains("1:256"),
                  "sync transfers flow reading position offsets and flow bookmarks");
        }
        storeB.baseline = resB1.merged;
        storeB.conflicts = resB1.newConflicts;
        storeB.seq = resB1.nextSeq;
        storeB.saveConfig();
        storeB.saveState();

        // Reload Profile B from disk (reopen simulation)
        SyncStore storeBReopen(profBDir);
        storeBReopen.load();
        check(storeBReopen.baseline.books.contains(pdfId) &&
              storeBReopen.config.deviceId == storeB.config.deviceId &&
              storeBReopen.baseline.books.at(pdfId).notes.size() == 2,
              "sync profile state reloads cleanly after reopen");

        // Concurrent edit conflict on note-cross-001 between A and B
        auto inA2 = inA;
        inA2.snapshot.books[pdfId].notes["note-cross-001"].note = L"A 设备并发修改";
        inA2.snapshot.books[pdfId].notes["note-cross-001"].updatedAt = 20000;
        inA2.snapshot.books[pdfId].notes["note-cross-001"].revision = 2;
        inA2.snapshot.books[pdfId].notes["note-cross-001"].deviceId = storeA.config.deviceId;
        auto resA2 = storeA.runSync(storeA.config, inA2, "", "", false);
        storeA.baseline = resA2.merged;
        storeA.conflicts = resA2.newConflicts;
        storeA.seq = resA2.nextSeq;

        auto inB2 = inB;
        inB2.snapshot.books[pdfId] = storeBReopen.baseline.books[pdfId];
        inB2.snapshot.books[pdfId].notes["note-cross-001"].note = L"B 设备较新并发修改";
        inB2.snapshot.books[pdfId].notes["note-cross-001"].updatedAt = 20500;
        inB2.snapshot.books[pdfId].notes["note-cross-001"].revision = 2;
        inB2.snapshot.books[pdfId].notes["note-cross-001"].deviceId = storeBReopen.config.deviceId;
        auto resB2 = storeBReopen.runSync(storeBReopen.config, inB2, "", "", false);
        storeBReopen.baseline = resB2.merged;
        storeBReopen.conflicts = resB2.newConflicts;
        storeBReopen.seq = resB2.nextSeq;

        // Sync A again so both converge
        auto inA3 = inA2;
        inA3.snapshot = storeA.baseline;
        auto resA3 = storeA.runSync(storeA.config, inA3, "", "", false);
        check(resA3.report.ok && resB2.report.ok &&
              resA3.merged.books.at(pdfId).notes.at("note-cross-001").note == L"B 设备较新并发修改" &&
              resB2.merged.books.at(pdfId).notes.at("note-cross-001").note == L"B 设备较新并发修改" &&
              !resA3.newConflicts.empty() && !resB2.newConflicts.empty() &&
              resA3.newConflicts.front().loserText == L"A 设备并发修改",
              "sync concurrent note conflict converges deterministically and preserves loser text");

        // Idempotency: repeat sync does not duplicate conflicts or notes
        size_t conflictBefore = resA3.newConflicts.size();
        storeA.baseline = resA3.merged;
        storeA.conflicts = resA3.newConflicts;
        storeA.seq = resA3.nextSeq;
        auto resAIdem = storeA.runSync(storeA.config, inA3, "", "", false);
        check(resAIdem.report.ok && resAIdem.newConflicts.size() == conflictBefore &&
              resAIdem.merged.books.at(pdfId).notes.size() == 2,
              "sync repeated execution is idempotent with no duplicate notes or conflicts");

        // Delete tombstone prevents resurrection
        auto inADel = inA3;
        inADel.snapshot = storeA.baseline;
        auto &delNote = inADel.snapshot.books[pdfId].notes["note-restrict-002"];
        delNote.deleted = true;
        delNote.note.clear();
        delNote.updatedAt = 30000;
        delNote.revision = 5;
        delNote.deviceId = storeA.config.deviceId;
        auto resADel = storeA.runSync(storeA.config, inADel, "", "", false);
        storeA.baseline = resADel.merged;
        storeA.seq = resADel.nextSeq;

        auto inBDel = inB2;
        inBDel.snapshot = storeBReopen.baseline;
        auto resBDel = storeBReopen.runSync(storeBReopen.config, inBDel, "", "", false);
        check(resBDel.report.ok &&
              resBDel.merged.books.at(pdfId).notes.at("note-restrict-002").deleted,
              "sync delete tombstone propagates and prevents note resurrection");

        // History disabled: remember=false must not push reading positions
        SyncLocalInput inNoHist;
        inNoHist.includeHistory = false;
        inNoHist.bookIdToLocalPath[pdfId] = bookAPdf;
        inNoHist.snapshot.schema = syncSchemaVersion;
        inNoHist.snapshot.deviceId = storeA.config.deviceId;
        inNoHist.snapshot.books[pdfId].bookId = pdfId;
        inNoHist.snapshot.books[pdfId].reading.valid = true;
        inNoHist.snapshot.books[pdfId].reading.page = 5;
        string noHistJson = serializeSyncSnapshot(inNoHist.snapshot, false);
        check(noHistJson.find("\"reading\"") == string::npos,
              "sync respects disabled reading history by omitting reading progress and bookmarks");

        // Adversarial / malformed / oversized remote devices must be safely skipped
        fs::path devDir = nasDir / L"exreader-sync-v2" / L"devices";
        writeAllBytes(devDir / L"11111111111111111111111111111111" / L"snapshot.json", "{corrupt json");
        writeAllBytes(devDir / L"22222222222222222222222222222222" / L"snapshot.json",
                      "{\"schema\":99,\"deviceId\":\"22222222222222222222222222222222\",\"books\":{}}");
        // Oversized (> 8 MiB)
        string huge(maxSyncSnapshotBytes + 2048, 'A');
        writeAllBytes(devDir / L"33333333333333333333333333333333" / L"snapshot.json", huge);
        // Spoofed deviceId mismatch
        writeAllBytes(devDir / L"44444444444444444444444444444444" / L"snapshot.json",
                      "{\"schema\":2,\"deviceId\":\"55555555555555555555555555555555\",\"books\":{}}");
        // Adversarial directory name
        fs::create_directories(devDir / L"bad name with spaces", ec);

        auto resAdv = storeA.runSync(storeA.config, inADel, "", "", false);
        check(resAdv.report.ok && resAdv.report.remoteSkipped >= 5 &&
              resAdv.merged.books.at(pdfId).notes.at("note-cross-001").note == L"B 设备较新并发修改",
              "sync skips corrupt, wrong-schema, oversized, spoofed, and adversarial remote folders safely");

        // Disconnect clears config & state while leaving local files untouched
        storeA.disconnectAndForget();
        check(!storeA.config.enabled && storeA.config.backend == SyncBackend::None &&
              storeA.config.folderPath.empty() && storeA.conflicts.empty() &&
              fs::exists(bookAPdf, ec),
              "sync disconnect forgets config and state while preserving local book files");
    }

    // 4b. A device that does not have a book locally must never tombstone notes for that book
    //     that it previously pulled from another device.
    if (hasEpub) {
        auto nas2 = syncRoot / L"nas-shared-catalog";
        auto profA3 = syncRoot / L"profile-remote-only-a";
        auto profB3 = syncRoot / L"profile-remote-only-b";
        fs::create_directories(nas2, ec);
        fs::create_directories(profA3, ec);
        fs::create_directories(profB3, ec);
        string epubId2;
        computeFileSha256(bookAEpub, epubId2);

        SyncStore a3(profA3), b3(profB3);
        a3.load();
        b3.load();
        a3.config.enabled = true;
        a3.config.backend = SyncBackend::Folder;
        a3.config.folderPath = nas2.wstring();
        b3.config.enabled = true;
        b3.config.backend = SyncBackend::Folder;
        b3.config.folderPath = nas2.wstring();

        SyncLocalInput aIn;
        aIn.includeHistory = true;
        aIn.bookIdToLocalPath[epubId2] = bookAEpub;
        aIn.snapshot.schema = syncSchemaVersion;
        aIn.snapshot.deviceId = a3.config.deviceId;
        aIn.snapshot.updatedAt = 1000;
        auto &ab = aIn.snapshot.books[epubId2];
        ab.bookId = epubId2;
        SyncNote shared;
        shared.id = "shared-only-on-a";
        shared.revision = 1;
        shared.createdAt = 1000;
        shared.updatedAt = 1000;
        shared.deviceId = a3.config.deviceId;
        shared.note = L"仅 A 设备拥有该书的批注";
        ab.notes[shared.id] = shared;
        auto aPush = a3.runSync(a3.config, aIn, "", "", false);
        a3.baseline = aPush.merged;
        a3.seq = aPush.nextSeq;
        check(aPush.report.ok, "sync remote-only-book setup pushes note from device A");

        // Device B only has a different local book (PDF); it does not own the EPUB.
        SyncLocalDraft draftB;
        draftB.includeHistory = true;
        draftB.deviceId = b3.config.deviceId;
        draftB.capturedAt = 2000;
        draftB.seq = b3.seq;
        draftB.libraryItems.push_back({1, bookBPdf, L"本地另一本书", L"", L"", 0, {}, false, false, 2000, 0});
        std::map<wstring, SyncIdCacheEntry> cacheUpdates;
        SyncLocalInput bInput1 = buildSyncInputFromDraft(draftB, b3.baseline, cacheUpdates);
        auto bPull = b3.runSync(b3.config, bInput1, "", "", false);
        check(bPull.report.ok && bPull.merged.books.contains(epubId2) &&
              bPull.merged.books.at(epubId2).notes.at("shared-only-on-a").note == shared.note,
              "sync bookless device pulls remote note into its merged baseline");
        b3.baseline = bPull.merged;
        b3.seq = bPull.nextSeq;
        b3.conflicts = bPull.newConflicts;

        // Second sync from B: the EPUB is still absent locally, so no tombstone may be generated.
        SyncLocalInput bInput2 = buildSyncInputFromDraft(draftB, b3.baseline, cacheUpdates);
        check(!bInput2.snapshot.books.contains(epubId2),
              "sync local snapshot omits books that are absent from this device");
        auto bPush = b3.runSync(b3.config, bInput2, "", "", false);
        check(bPush.report.ok &&
              bPush.merged.books.at(epubId2).notes.at("shared-only-on-a").deleted == false &&
              bPush.merged.books.at(epubId2).notes.at("shared-only-on-a").note == shared.note,
              "sync bookless device preserves remote notes without generating false tombstones");

        // Device A pulls B's snapshot: the shared note must still be intact.
        SyncLocalInput aIn2 = aIn;
        aIn2.snapshot = a3.baseline;
        auto aPull = a3.runSync(a3.config, aIn2, "", "", false);
        check(aPull.report.ok && aPull.merged.books.contains(epubId2) &&
              aPull.merged.books.at(epubId2).notes.contains("shared-only-on-a") &&
              !aPull.merged.books.at(epubId2).notes.at("shared-only-on-a").deleted,
              "sync remote note survives after a bookless device syncs twice");

        // Once the book IS present locally and its note is gone locally, a tombstone is still produced.
        SyncLocalDraft draftBWithBook = draftB;
        draftBWithBook.capturedAt = 3000;
        draftBWithBook.libraryItems.push_back({2, bookBEpub, L"小说", L"", L"", 0, {}, false, false, 3000, 0});
        SyncLocalInput bInput3 = buildSyncInputFromDraft(draftBWithBook, b3.baseline, cacheUpdates);
        check(bInput3.snapshot.books.contains(epubId2) &&
              bInput3.snapshot.books.at(epubId2).notes.contains("shared-only-on-a") &&
              bInput3.snapshot.books.at(epubId2).notes.at("shared-only-on-a").deleted,
              "sync device with the local book still generates a deletion tombstone for a removed note");
    }

    // 4c. Full-width and ASCII file names are separate books, and a note whose legacy path no
    //     longer leads to a file is neither attached to another book nor reported as deleted.
    {
        auto widthDir = syncRoot / L"width";
        const auto ascii = widthDir / L"A.txt", wide = widthDir / L"Ａ.txt";
        const auto nested = widthDir / L"书（一）" / L"C.txt";
        string asciiId, wideId, nestedId;
        check(writeAllBytes(ascii, "ascii body") && writeAllBytes(wide, "wide body") &&
              writeAllBytes(nested, "nested body") && computeFileSha256(ascii, asciiId) &&
              computeFileSha256(wide, wideId) && computeFileSha256(nested, nestedId),
              "sync full-width path fixtures created");

        SyncLocalDraft draft;
        draft.deviceId = string(32, 'c');
        draft.capturedAt = 5000;
        draft.libraryItems.push_back({1, ascii, L"A", L"", L"", 0, {}, false, false, 1, 0});
        draft.libraryItems.push_back({2, wide, L"Ａ", L"", L"", 0, {}, false, false, 1, 0});
        draft.libraryItems.push_back({3, nested, L"C", L"", L"", 0, {}, false, false, 1, 0});
        auto addNote = [&](const wchar_t *id, const wstring &key) {
            Annotation a;
            a.id = id;
            a.bookKey = key;
            draft.notes.push_back({a});
        };
        const wstring legacyKey = folded(AnnotationStore::bookKeyFor(nested));
        addNote(L"note-ascii", AnnotationStore::bookKeyFor(ascii));
        addNote(L"note-wide", AnnotationStore::bookKeyFor(wide));
        addNote(L"note-legacy", legacyKey);

        // Round-trip an entry in the earlier format, which names the wrong book for this path.
        const auto cacheDir = syncRoot / L"width-cache";
        writeAllBytes(cacheDir / L"sync_ids.json", "{" + jsonEscape(legacyKey) + ":{\"id\":" +
                      jsonEscape(wideId) + ",\"size\":1,\"stamp\":1}}");
        SyncStore cacheStore(cacheDir);
        cacheStore.load();
        check(cacheStore.idCache.contains(legacyKey) && cacheStore.idCache[legacyKey].legacy &&
              cacheStore.resolveBookId(fs::path(legacyKey)).empty() &&
              cacheStore.resolveBookId(ascii) == asciiId && cacheStore.resolveBookId(wide) == wideId &&
              cacheStore.saveIdCache(), "sync ID cache keeps full-width and ASCII paths apart");
        cacheStore.load();
        check(cacheStore.idCache[legacyKey].legacy &&
              !cacheStore.idCache[pathKey(ascii.wstring())].legacy &&
              cacheStore.idCache[pathKey(wide.wstring())].bookId == wideId,
              "sync ID cache reload keeps exact and legacy entries distinct");
        draft.idCacheSnapshot = cacheStore.idCache;

        SyncSnapshot baseline;
        baseline.books[nestedId].bookId = nestedId;
        for (const char *id : {"note-legacy", "note-removed"}) {
            SyncNote n;
            n.id = id;
            n.updatedAt = 1000;
            baseline.books[nestedId].notes[n.id] = n;
        }
        std::map<wstring, SyncIdCacheEntry> cacheUpdates;
        auto in = buildSyncInputFromDraft(draft, baseline, cacheUpdates);
        const auto &asciiNotes = in.snapshot.books[asciiId].notes;
        const auto &wideNotes = in.snapshot.books[wideId].notes;
        const auto &nestedNotes = in.snapshot.books[nestedId].notes;
        check(asciiId != wideId && asciiNotes.size() == 1 && asciiNotes.contains("note-ascii") &&
              wideNotes.size() == 1 && wideNotes.contains("note-wide"),
              "sync assigns notes to the exact full-width or ASCII file");
        check(!nestedNotes.contains("note-legacy") && nestedNotes.contains("note-removed") &&
              nestedNotes.at("note-removed").deleted,
              "sync never uploads a locally held legacy note as a deletion");
    }

    // 5. Real ephemeral C++ loopback WebDAV server integration tests
    {
        const string davUser = "exr-test-user";
        const string davPass = "Loopback!Pass#99";
        LoopbackWebDav server(davUser, davPass);
        check(server.valid(), "sync ephemeral loopback WebDAV server started");
        if (!server.valid()) return;

        auto davProfA = syncRoot / L"dav-prof-a";
        auto davProfB = syncRoot / L"dav-prof-b";
        fs::create_directories(davProfA, ec);
        fs::create_directories(davProfB, ec);
        string pdfId;
        computeFileSha256(bookAPdf, pdfId);

        SyncStore dA(davProfA), dB(davProfB);
        dA.load(); dB.load();
        dA.config.enabled = true; dA.config.backend = SyncBackend::WebDAV; dA.config.webdavUrl = server.rootUrl();
        dB.config.enabled = true; dB.config.backend = SyncBackend::WebDAV; dB.config.webdavUrl = server.rootUrl();

        // Test connection (valid auth)
        auto testOk = dA.runTest(dA.config, davUser, davPass, true);
        check(testOk.ok, "sync WebDAV test connection succeeds over loopback");

        // Bad auth (401) must fail cleanly without leaking password
        auto testBadAuth = dA.runTest(dA.config, davUser, "WRONG_SECRET_PW_XYZ", true);
        check(!testBadAuth.ok && testBadAuth.error.find(L"WRONG_SECRET_PW_XYZ") == wstring::npos &&
              testBadAuth.error.find(L"401") != wstring::npos,
              "sync WebDAV rejects 401 bad auth without echoing secret");

        // Redirect (302 external) must be refused
        server.setMode(LoopbackWebDav::FaultMode::RedirectExternal);
        auto testRedir = dA.runTest(dA.config, davUser, davPass, true);
        check(!testRedir.ok && testRedir.error.find(L"重定向") != wstring::npos,
              "sync WebDAV refuses external 302 redirect");

        // Server 500 error fails cleanly
        server.setMode(LoopbackWebDav::FaultMode::Server500);
        auto test500 = dA.runTest(dA.config, davUser, davPass, true);
        check(!test500.ok, "sync WebDAV fails cleanly on HTTP 500");

        // Dropped connection fails cleanly
        server.setMode(LoopbackWebDav::FaultMode::DropConnection);
        auto testDrop = dA.runTest(dA.config, davUser, davPass, true);
        check(!testDrop.ok, "sync WebDAV fails cleanly on dropped connection");

        // DTD XML injection must be rejected
        server.setMode(LoopbackWebDav::FaultMode::DtdXml);
        auto testDtd = dA.runTest(dA.config, davUser, davPass, true);
        check(!testDtd.ok, "sync WebDAV XML parser rejects DTD/XXE payload");

        // Evil PROPFIND hrefs must be skipped safely
        server.setMode(LoopbackWebDav::FaultMode::EvilHrefXml);
        vector<string> evilDevs;
        int evilSkipped = 0;
        wstring evilErr;
        DavOptions evilOpt;
        evilOpt.rootUrl = utf8(server.rootUrl());
        evilOpt.username = davUser;
        evilOpt.password = davPass;
        evilOpt.allowLoopbackHttp = true;
        check(syncDavListDevices(evilOpt, evilDevs, evilSkipped, evilErr) &&
              evilDevs.empty() && evilSkipped >= 3,
              "sync WebDAV skips traversal, cross-origin, and reserved-name PROPFIND hrefs");

        // Servers may re-encode hrefs (percent-escape unreserved chars / lowercase hex).
        {
            LoopbackWebDav encServer(davUser, davPass);
            const string encDeviceId = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
            encServer.seedDir("/dav/exr/exreader-sync-v2/devices/");
            encServer.seedDir("/dav/exr/exreader-sync-v2/devices/" + encDeviceId + "/");
            encServer.setMode(LoopbackWebDav::FaultMode::EncodedHrefXml);
            DavOptions encOpt;
            encOpt.rootUrl = utf8(encServer.rootUrl());
            encOpt.username = davUser;
            encOpt.password = davPass;
            encOpt.allowLoopbackHttp = true;
            vector<string> encDevs;
            int encSkipped = 0;
            wstring encErr;
            check(encServer.valid() && syncDavListDevices(encOpt, encDevs, encSkipped, encErr) &&
                  encDevs.size() == 1 && encDevs[0] == encDeviceId && encSkipped >= 1,
                  "sync WebDAV matches re-encoded PROPFIND hrefs while rejecting encoded traversal");
        }

        // Oversized GET must be bounded/rejected
        server.setMode(LoopbackWebDav::FaultMode::OversizedGet);
        string bigOut;
        wstring bigErr;
        check(!syncDavReadSnapshot(evilOpt, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", bigOut, bigErr) &&
              bigOut.empty(),
              "sync WebDAV rejects oversized snapshot response exceeding 8 MiB");

        // Full two-profile round-trip sync over loopback WebDAV
        server.setMode(LoopbackWebDav::FaultMode::Normal);
        SyncLocalInput inA;
        inA.includeHistory = true;
        inA.bookIdToLocalPath[pdfId] = bookAPdf;
        inA.snapshot.schema = syncSchemaVersion;
        inA.snapshot.deviceId = dA.config.deviceId;
        inA.snapshot.updatedAt = 50000;
        inA.snapshot.books[pdfId].bookId = pdfId;
        inA.snapshot.books[pdfId].reading.valid = true;
        inA.snapshot.books[pdfId].reading.page = 4;
        inA.snapshot.books[pdfId].reading.pages = 6;
        inA.snapshot.books[pdfId].reading.updatedAt = 50000;
        inA.snapshot.books[pdfId].reading.deviceId = dA.config.deviceId;
        SyncNote davNote;
        davNote.id = "dav-note-1";
        davNote.updatedAt = 50000;
        davNote.deviceId = dA.config.deviceId;
        davNote.note = L"WebDAV 跨设备笔记 🚀";
        davNote.color = NoteColor::Green;
        inA.snapshot.books[pdfId].notes[davNote.id] = davNote;

        auto rA = dA.runSync(dA.config, inA, davUser, davPass, true);
        check(rA.report.ok && server.fileCount() >= 1,
              "sync WebDAV Profile A uploads snapshot to loopback server");

        SyncLocalInput inB;
        inB.includeHistory = true;
        inB.bookIdToLocalPath[pdfId] = bookBPdf;
        inB.snapshot.schema = syncSchemaVersion;
        inB.snapshot.deviceId = dB.config.deviceId;
        inB.snapshot.updatedAt = 50001;
        auto rB = dB.runSync(dB.config, inB, davUser, davPass, true);
        check(rB.report.ok && rB.report.remoteDevices == 1 &&
              rB.merged.books.at(pdfId).reading.page == 4 &&
              rB.merged.books.at(pdfId).notes.at("dav-note-1").note == L"WebDAV 跨设备笔记 🚀",
              "sync WebDAV Profile B downloads and merges Profile A state across different paths");

        // Verify sync.json on disk contains ZERO plaintext passwords
        dA.saveConfig();
        string cfgJson;
        check(readAllBytes(davProfA / L"sync.json", cfgJson) &&
              cfgJson.find(davPass) == string::npos,
              "sync persistent sync.json contains zero plaintext passwords");

        // Disconnect clears config
        dA.disconnectAndForget();
        check(!dA.config.enabled && dA.config.webdavUrl.empty(),
              "sync WebDAV disconnect clears stored configuration");

        // Opt-in guarantee: fresh profile must NOT make any calls on load
        int reqBefore = server.requests();
        SyncStore optInCheck(syncRoot / L"fresh-optin");
        optInCheck.load();
        check(!optInCheck.config.enabled && server.requests() == reqBefore,
              "sync performs zero remote calls before explicit user opt-in");

        // In-memory session password works with loopback WebDAV without Credential Manager
        server.setMode(LoopbackWebDav::FaultMode::Normal);
        SyncStore memStore(syncRoot / L"dav-mem-only");
        memStore.load();
        memStore.config.enabled = true;
        memStore.config.backend = SyncBackend::WebDAV;
        memStore.config.webdavUrl = server.rootUrl();
        memStore.config.username = fromUTF8(davUser.c_str());
        memStore.config.hasStoredCredential = false;
        memStore.saveConfig();
        auto memTest = memStore.runTest(memStore.config, davUser, davPass, true);
        string memCfg;
        check(memTest.ok && readAllBytes(syncRoot / L"dav-mem-only" / L"sync.json", memCfg) &&
              memCfg.find(davPass) == string::npos,
              "sync WebDAV succeeds with in-memory session password and writes zero plaintext to disk");

        // Failed test with changed URL/user MUST NOT clobber saved sync.config
        server.setMode(LoopbackWebDav::FaultMode::Server500);
        SyncConfig savedBefore = memStore.config;
        SyncConfig badCandidate = savedBefore;
        badCandidate.webdavUrl = L"https://other.example.invalid/dav/";
        badCandidate.username = L"otheruser";
        auto failTest = memStore.runTest(badCandidate, "otheruser", "wrongpw", false);
        check(!failTest.ok && memStore.config.webdavUrl == savedBefore.webdavUrl &&
              memStore.config.username == savedBefore.username,
              "sync failed test does not clobber saved endpoint or username");
    }

    // 5b. Off-thread hashing via SyncWorker + concurrent local edits preserved during apply
    {
        auto asyncNas = syncRoot / L"async-nas";
        auto asyncState = syncRoot / L"async-state";
        fs::create_directories(asyncNas, ec);
        fs::create_directories(asyncState, ec);
        string pdfId;
        computeFileSha256(bookAPdf, pdfId);

        // Seed a remote device snapshot with older edits for our book
        SyncSnapshot remoteSnap;
        remoteSnap.schema = syncSchemaVersion;
        remoteSnap.deviceId = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        remoteSnap.updatedAt = 80000;
        auto &rb = remoteSnap.books[pdfId];
        rb.bookId = pdfId;
        rb.reading.valid = true;
        rb.reading.page = 1;
        rb.reading.pages = 6;
        rb.reading.updatedAt = 80000;
        rb.reading.deviceId = remoteSnap.deviceId;
        rb.meta.valid = true;
        rb.meta.title = L"远端旧标题";
        rb.meta.metaEdited = true;
        rb.meta.updatedAt = 80000;
        rb.meta.deviceId = remoteSnap.deviceId;
        SyncNote rn;
        rn.id = "conc-note-1";
        rn.revision = 2;
        rn.updatedAt = 90000;
        rn.deviceId = remoteSnap.deviceId;
        rn.note = L"远端修改不应覆盖本地并发修改";
        rn.color = NoteColor::Pink;
        rb.notes[rn.id] = rn;
        wstring wRemoteErr;
        syncFolderWriteSnapshot(asyncNas, remoteSnap.deviceId, serializeSyncSnapshot(remoteSnap, true), wRemoteErr);

        // Prepare local App state with book, note, and library metadata
        u64 libId = library.addOrFind(bookAPdf);
        library.updateMetadata(libId, L"初始标题", L"Author", L"Series", 1, L"tag1", false);
        Annotation localAnn;
        localAnn.id = L"conc-note-1";
        localAnn.revision = 1;
        localAnn.createdAt = 1000;
        localAnn.updatedAt = 1000;
        localAnn.bookKey = AnnotationStore::bookKeyFor(bookAPdf);
        localAnn.fileName = bookAPdf.filename().wstring();
        localAnn.note = L"初始笔记";
        localAnn.color = NoteColor::Yellow;
        notes.add(localAnn);
        Record rec;
        rec.path = bookAPdf;
        rec.page = 0;
        rec.pages = 6;
        settings.remember = true;
        settings.update(rec);

        sync.disconnectAndForget();
        sync.config.enabled = true;
        sync.config.backend = SyncBackend::Folder;
        sync.config.folderPath = asyncNas.wstring();

        // Capture lightweight draft (zero hashing on UI thread)
        auto draft = captureSyncLocalDraft();
        check(sync.idCache.find(pathKey(bookAPdf.wstring())) == sync.idCache.end(),
              "sync captureSyncLocalDraft does not hash books on UI thread");

        // Run real async SyncWorker off-thread
        SyncWorker bgWorker(nullptr, asyncState);
        u64 gen = bgWorker.startSyncDraft(sync.config, draft, sync.baseline, sync.conflicts, sync.seq, "", "", false);
        bool done = bgWorker.waitIdle(10000);
        std::deque<SyncProgress> progs;
        std::deque<SyncResult> results;
        bgWorker.take(progs, results);
        check(done && results.size() == 1 && results.front().generation == gen &&
              results.front().report.ok &&
              results.front().idCacheUpdates.contains(pathKey(bookAPdf.wstring())),
              "sync SyncWorker computes SHA-256 IDs off-thread and completes async sync");

        // Simulate concurrent local edits made WHILE the sync was in flight
        notes.updateNote(L"conc-note-1", L"同步期间本地并发编辑", NoteColor::Blue);
        library.updateMetadata(libId, L"同步期间本地新标题", L"Author", L"Series", 1, L"tag1", true);
        if (int ridx = settings.index(bookAPdf); ridx >= 0) settings.items[ridx].page = 5;

        if (!results.empty()) applySyncResult(results.front());
        auto *afterNote = notes.find(L"conc-note-1");
        auto *afterLib = library.find(libId);
        int afterRidx = settings.index(bookAPdf);
        check(afterNote && afterNote->note == L"同步期间本地并发编辑" && afterNote->color == NoteColor::Blue &&
              afterLib && afterLib->title == L"同步期间本地新标题" && afterLib->favorite &&
              afterRidx >= 0 && settings.items[afterRidx].page == 5,
              "sync applySyncResult preserves concurrent local note, metadata, and reading edits");

        // Clean up temporary test entries before screenshots
        notes.remove(L"conc-note-1", false);
        library.remove(libId);
        settings.items.clear();
        settings.remember = false;
    }

    // 6. Headless UI visual screenshots (light & dark, home & reader, WebDAV, error, disconnect)
    {
        closeBook();
        settings.dark = false;
        resize(1336, 838, 1);
        sync.ensureIdentity();
        sync.config.enabled = true;
        sync.config.backend = SyncBackend::Folder;
        sync.config.folderPath = L"\\\\NAS-HOME\\Books\\EXReader-Sync";
        sync.lastSyncAt = nowEpochMs();
        sync.lastSummary = L"同步完成：远端设备 2 台，书籍 12 本，合并批注 3，更新元数据 1";
        sync.lastError.clear();
        syncStatusText.clear();
        syncDraftBackend = SyncBackend::Folder;
        setPopup(Popup::Sync);
        shot(out / L"07-sync-home-folder.png");
        check(popup == Popup::Sync, "sync popup opens without a document from home");

        // WebDAV light mode screenshot
        syncDraftBackend = SyncBackend::WebDAV;
        sync.config.backend = SyncBackend::WebDAV;
        sync.config.webdavUrl = L"https://dav.example.com/EXReader/";
        sync.config.username = L"reader";
        sync.config.hasStoredCredential = true;
        shot(out / L"07-sync-webdav-light.png");
        resize(810, 520, 1);
        paint();
        check(syncUrlEdit.b < syncUserEdit.t && syncUserEdit.r < syncPassEdit.l &&
              syncPassEdit.t == syncUserEdit.t && syncPassEdit.r < popupRect.r &&
              popupRect.b <= H, "short WebDAV dialog separates URL, username and password");
        shot(out / L"07-sync-webdav-short.png");
        resize(1336, 838, 1);

        // Error state screenshot
        sync.lastError = L"服务器返回重定向（HTTP 302），出于安全原因已拒绝跟随。";
        syncStatusText = sync.lastError;
        shot(out / L"07-sync-error.png");

        // Disconnect confirm screenshot
        setPopup(Popup::SyncDisconnect);
        shot(out / L"07-sync-disconnect.png");

        // In-reader dark mode screenshot with conflict badge
        sync.lastError.clear();
        syncStatusText.clear();
        sync.conflicts.push_back({"sha256:" + string(64, 'a'), "n1", "note", 200, "dev2", 100, "dev1", NoteColor::Yellow, L"旧内容", nowEpochMs()});
        syncDraftBackend = SyncBackend::Folder;
        sync.config.backend = SyncBackend::Folder;
        open(guide);
        settle(15000);
        settings.dark = true;
        setPopup(Popup::Sync);
        shot(out / L"07-sync-result-dark.png");
        setPopup(Popup::None);
        settings.dark = false;
        sync.disconnectAndForget();
        closeBook();
    }
}

void App::checkNativeSync(const fs::path &out, const std::function<void(bool, const string &)> &check) {
    auto created = createMainWindow(GetModuleHandleW(nullptr));
    check(bool(created), "native hidden sync window creation");
    if (!created) return;
    resize(1240, 820, 1);

    check(IsWindow(edits[int(Edit::SyncPath)]) && IsWindow(edits[int(Edit::SyncUrl)]) &&
          IsWindow(edits[int(Edit::SyncUser)]) && IsWindow(edits[int(Edit::SyncPass)]) &&
          (GetWindowLongPtrW(edits[int(Edit::SyncPass)], GWL_STYLE) & ES_PASSWORD),
          "native sync Win32 edit controls exist with password masking");

    openSyncDialog();
    paint();
    // In quietNative mode child windows remain hidden (no focus stealing);
    // verify real EDIT HWNDs exist and popup laid out the active mode's fields.
    check(popup == Popup::Sync && syncPathEdit.width() > 30.f &&
          syncUrlEdit.width() == 0.f && !IsWindowVisible(edits[int(Edit::SyncUrl)]),
          "native sync folder mode lays out only folder edit control");

    handleSyncAction(Action::SyncModeSet, 1);
    paint();
    check(syncUrlEdit.width() > 30.f && syncUserEdit.width() > 30.f &&
          syncPassEdit.width() > 30.f && syncPathEdit.width() == 0.f &&
          !IsWindowVisible(edits[int(Edit::SyncPath)]),
          "native sync WebDAV mode lays out URL/user/pass controls and clears folder edit");

    // Failed test on changed URL/username MUST NOT clobber saved config
    sync.config.webdavUrl = L"https://saved.example.com/dav/";
    sync.config.username = L"alice";
    SetWindowTextW(edits[int(Edit::SyncUrl)], L"http://insecure.example.com/dav/");
    SetWindowTextW(edits[int(Edit::SyncUser)], L"bob");
    startSyncAction(true);
    check(sync.config.webdavUrl == L"https://saved.example.com/dav/" &&
          sync.config.username == L"alice" && !sync.lastError.empty(),
          "native sync failed test rejects insecure URL without clobbering saved config");

    // --- Loopback-only WebDAV real App/worker flow (hidden window, zero external traffic) ---
    {
        const string davUser = "exr-native-user";
        const string davPass = "Native!Loopback#7Q";
        const string wrongPass = "WRONG_SECRET_NEVER_ECHO_77";
        LoopbackWebDav server(davUser, davPass);
        check(server.valid(), "native sync loopback WebDAV fixture started");
        if (server.valid()) {
            std::error_code ec;
            const fs::path nativeState = out / L"native-sync-state";
            const fs::path cfgFile = nativeState / L"sync.json";
            string normRoot;
            wstring urlErr;
            const bool urlOk = validateWebDavUrl(server.rootUrl(), true, normRoot, urlErr);
            check(urlOk, "native sync loopback URL validates with test-only loopback HTTP");
            if (urlOk) {
                const wstring wRoot = fromUTF8(normRoot.c_str());
                const wstring wUser = fromUTF8(davUser.c_str());
                const wstring wPass = fromUTF8(davPass.c_str());
                const wstring wWrongPass = fromUTF8(wrongPass.c_str());
                const wstring wAltUrl = fromUTF8(
                    ("http://127.0.0.1:" + std::to_string(server.port()) + "/dav/other/").c_str());

                // A. With a saved credential on record, a changed collection URL or username
                //    must be refused BEFORE any network request and without touching config/disk.
                syncAllowLoopbackHttp = true;
                clearSyncSessionSecret();
                sync.config = SyncConfig{};
                sync.ensureIdentity();
                sync.config.backend = SyncBackend::WebDAV;
                sync.config.webdavUrl = wRoot;
                sync.config.username = wUser;
                sync.config.hasStoredCredential = true;
                syncDraftBackend = SyncBackend::WebDAV;
                const bool cfgExisted = fs::exists(cfgFile, ec);
                string cfgBefore;
                if (cfgExisted) readAllBytes(cfgFile, cfgBefore);
                int reqBefore = server.requests();
                SetWindowTextW(edits[int(Edit::SyncUrl)], wAltUrl.c_str());
                SetWindowTextW(edits[int(Edit::SyncUser)], wUser.c_str());
                SetWindowTextW(edits[int(Edit::SyncPass)], L"");
                sync.lastError.clear();
                syncStatusText.clear();
                startSyncAction(true);
                check(!sync.lastError.empty() && sync.lastError.find(L"已变更") != wstring::npos &&
                      server.requests() == reqBefore && !(syncWorker && syncWorker->isBusy()) &&
                      sync.config.webdavUrl == wRoot && sync.config.username == wUser &&
                      sync.config.hasStoredCredential,
                      "native sync test refuses saved credential for changed collection URL with zero network calls");
                bool diskSame = true;
                if (cfgExisted) {
                    string cfgNow;
                    diskSame = readAllBytes(cfgFile, cfgNow) && cfgNow == cfgBefore;
                } else {
                    diskSame = !fs::exists(cfgFile, ec);
                }
                check(diskSame, "native sync failed changed-URL test does not rewrite sync.json");

                SetWindowTextW(edits[int(Edit::SyncUrl)], wRoot.c_str());
                SetWindowTextW(edits[int(Edit::SyncUser)], L"someone-else");
                SetWindowTextW(edits[int(Edit::SyncPass)], L"");
                sync.lastError.clear();
                syncStatusText.clear();
                reqBefore = server.requests();
                startSyncAction(true);
                check(!sync.lastError.empty() && sync.lastError.find(L"已变更") != wstring::npos &&
                      server.requests() == reqBefore && sync.config.webdavUrl == wRoot &&
                      sync.config.username == wUser && sync.config.hasStoredCredential,
                      "native sync test refuses saved credential for changed username with zero network calls");

                // B. Typed password: test connection does not persist; sync now runs on the worker
                //    and uses Credential Manager or the endpoint-bound in-memory fallback.
                sync.config = SyncConfig{};
                sync.ensureIdentity();
                const string acctForTest = sync.config.accountId;
                sync.config.backend = SyncBackend::WebDAV;
                sync.config.webdavUrl = wRoot;
                sync.config.username = wUser;
                syncDraftBackend = SyncBackend::WebDAV;
                clearSyncSessionSecret();
                SetWindowTextW(edits[int(Edit::SyncUrl)], wRoot.c_str());
                SetWindowTextW(edits[int(Edit::SyncUser)], wUser.c_str());
                SetWindowTextW(edits[int(Edit::SyncPass)], wPass.c_str());
                sync.lastError.clear();
                syncStatusText.clear();
                reqBefore = server.requests();
                startSyncAction(true);
                const bool testIdle = syncWorker && syncWorker->waitIdle(10000);
                collectSync();
                check(testIdle && sync.lastError.empty() &&
                      syncStatusText.find(L"连接成功") != wstring::npos &&
                      server.requests() > reqBefore,
                      "native sync loopback test connection succeeds on worker thread");
                check(sync.config.webdavUrl == wRoot && sync.config.username == wUser &&
                      !sync.config.hasStoredCredential && syncSessionPass.empty() &&
                      getEntry(Edit::SyncPass) == wPass && !fs::exists(cfgFile, ec),
                      "native sync test connection does not save credentials or config for sync");
                {
                    string probePw;
                    DWORD probeErr = 0;
                    CredStatus pre = syncCredGetBound(acctForTest, normRoot, davUser, probePw, &probeErr);
                    check(pre != CredStatus::Ok && probePw.empty(),
                          "native sync test connection does not write typed password to Credential Manager");
                    syncWipeString(probePw);
                }

                sync.lastError.clear();
                syncStatusText.clear();
                startSyncAction(false);
                const bool syncIdle = syncWorker && syncWorker->waitIdle(15000);
                collectSync();
                check(syncIdle && sync.lastError.empty() &&
                      syncStatusText.find(L"同步完成") != wstring::npos &&
                      server.fileCount() >= 1 && getEntry(Edit::SyncPass).empty(),
                      "native sync now uploads snapshot over loopback and clears typed password");
                const bool credMgrStored = sync.config.hasStoredCredential;
                if (credMgrStored) {
                    string gotPw;
                    DWORD credErr = 0;
                    bool boundOk = syncCredGetBound(acctForTest, normRoot, davUser, gotPw, &credErr) ==
                                       CredStatus::Ok &&
                                   gotPw == davPass;
                    syncWipeString(gotPw);
                    check(boundOk && syncSessionPass.empty(),
                          "native sync stores endpoint-bound password in Windows Credential Manager");
                } else {
                    check(syncSessionPass == davPass && syncSessionEndpoint == normRoot &&
                          syncSessionUser == davUser,
                          "native sync uses endpoint-bound in-memory password when Credential Manager is unavailable");
                }
                string cfgText;
                check(readAllBytes(cfgFile, cfgText) && !cfgText.empty() &&
                      cfgText.find(davPass) == string::npos && cfgText.find(wrongPass) == string::npos,
                      "native sync sync.json contains zero plaintext passwords");

                // C. Blank password reuses saved/remembered credential ONLY for exact endpoint+user.
                reqBefore = server.requests();
                SetWindowTextW(edits[int(Edit::SyncPass)], L"");
                sync.lastError.clear();
                syncStatusText.clear();
                startSyncAction(true);
                const bool reuseIdle = syncWorker && syncWorker->waitIdle(10000);
                collectSync();
                check(reuseIdle && sync.lastError.empty() &&
                      syncStatusText.find(L"连接成功") != wstring::npos &&
                      server.requests() > reqBefore,
                      "native sync blank password reuses credential for the exact saved endpoint and username");

                string cfgBeforeRefusal;
                readAllBytes(cfgFile, cfgBeforeRefusal);
                reqBefore = server.requests();
                SetWindowTextW(edits[int(Edit::SyncUrl)], wAltUrl.c_str());
                SetWindowTextW(edits[int(Edit::SyncPass)], L"");
                sync.lastError.clear();
                syncStatusText.clear();
                startSyncAction(true);
                string cfgAfterRefusal;
                check(!sync.lastError.empty() && sync.lastError.find(L"已变更") != wstring::npos &&
                      server.requests() == reqBefore && !(syncWorker && syncWorker->isBusy()) &&
                      sync.config.webdavUrl == wRoot &&
                      readAllBytes(cfgFile, cfgAfterRefusal) && cfgAfterRefusal == cfgBeforeRefusal,
                      "native sync changed-URL test after sync is refused with zero requests and zero config changes");

                // D. Same endpoint with a wrong typed password: 401 without echoing or replacing saved secret.
                SetWindowTextW(edits[int(Edit::SyncUrl)], wRoot.c_str());
                SetWindowTextW(edits[int(Edit::SyncUser)], wUser.c_str());
                SetWindowTextW(edits[int(Edit::SyncPass)], wWrongPass.c_str());
                sync.lastError.clear();
                syncStatusText.clear();
                reqBefore = server.requests();
                startSyncAction(true);
                const bool wrongIdle = syncWorker && syncWorker->waitIdle(10000);
                collectSync();
                check(wrongIdle && !sync.lastError.empty() &&
                      sync.lastError.find(L"401") != wstring::npos &&
                      sync.lastError.find(wWrongPass) == wstring::npos &&
                      server.requests() > reqBefore && sync.config.webdavUrl == wRoot &&
                      (credMgrStored ? (sync.config.hasStoredCredential && syncSessionPass.empty())
                                     : (syncSessionPass == davPass)),
                      "native sync wrong typed password returns 401 without echoing or replacing saved secret");
                check(readAllBytes(cfgFile, cfgAfterRefusal) && cfgAfterRefusal == cfgBeforeRefusal,
                      "native sync failed password test leaves sync.json untouched");
                SetWindowTextW(edits[int(Edit::SyncPass)], L"");

                // E. Disconnect/forget clears config + memory credential, and is honest about deletion.
                handleSyncAction(Action::SyncDisconnectConfirm, 0);
                check(!sync.config.enabled && sync.config.backend == SyncBackend::None &&
                      sync.config.webdavUrl.empty() && syncSessionPass.empty() &&
                      syncSessionEndpoint.empty() && syncSessionUser.empty() &&
                      getEntry(Edit::SyncPath).empty() && getEntry(Edit::SyncUrl).empty() &&
                      getEntry(Edit::SyncUser).empty(),
                      "native sync disconnect forgets config and wipes in-memory credential");
                if (!credMgrStored) {
                    check(sync.lastError.empty() &&
                          syncStatusText.find(L"未能删除") == wstring::npos,
                          "native sync memory-only disconnect does not falsely report Credential Manager failure");
                } else {
                    string gotPw;
                    DWORD credErr = 0;
                    check(syncCredGetBound(acctForTest, normRoot, davUser, gotPw, &credErr) ==
                              CredStatus::NotFound,
                          "native sync disconnect deletes stored Credential Manager credential");
                    syncWipeString(gotPw);
                }
                string cfgAfterDisc;
                check(readAllBytes(cfgFile, cfgAfterDisc) &&
                      cfgAfterDisc.find(davPass) == string::npos &&
                      cfgAfterDisc.find(wrongPass) == string::npos,
                      "native sync disconnect leaves zero plaintext secrets on disk");

                DWORD cleanupErr = 0;
                syncCredDelete(acctForTest, &cleanupErr);
                sync.config = SyncConfig{};
                sync.ensureIdentity();
                syncAllowLoopbackHttp = false;
                clearSyncSessionSecret();
                SetWindowTextW(edits[int(Edit::SyncPath)], L"");
                SetWindowTextW(edits[int(Edit::SyncUrl)], L"");
                SetWindowTextW(edits[int(Edit::SyncUser)], L"");
                SetWindowTextW(edits[int(Edit::SyncPass)], L"");
                sync.lastError.clear();
                syncStatusText.clear();
                syncDraftBackend = SyncBackend::Folder;
            }
        }
    }

    SetWindowTextW(edits[int(Edit::SyncPass)], L"TempPass123");
    setPopup(Popup::None);
    check(getEntry(Edit::SyncPass).empty(),
          "native sync wipes password edit box when closing dialog");

    DestroyWindow(created);
}

} // namespace desk
