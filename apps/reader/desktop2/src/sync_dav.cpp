// SPDX-License-Identifier: MIT
#include "sync.h"
#include <winhttp.h>
#include <xmllite.h>
#include <shlwapi.h>
#include <wrl/client.h>
#include <algorithm>
#include <cctype>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <set>

namespace desk {
namespace {
using Microsoft::WRL::ComPtr;

constexpr size_t maxDavXmlBytes = 4u * 1024u * 1024u;
constexpr size_t maxDavEntries = 2000;

struct WinHttpHandle {
    HINTERNET h = nullptr;
    ~WinHttpHandle() { if (h) WinHttpCloseHandle(h); }
};

struct ParsedUrl {
    bool secure = true;
    string host;
    unsigned port = 443;
    string path; // always starts and ends with '/'
};

int davHex(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

bool parseNormalizedUrl(const string &raw, bool allowLoopbackHttp, ParsedUrl &out, wstring &err) {
    out = ParsedUrl{};
    if (raw.compare(0, 8, "https://") == 0) { out.secure = true; out.port = 443; }
    else if (allowLoopbackHttp && raw.compare(0, 7, "http://") == 0) { out.secure = false; out.port = 80; }
    else { err = L"WebDAV 连接必须使用 HTTPS。"; return false; }

    size_t start = out.secure ? 8 : 7;
    size_t slash = raw.find('/', start);
    if (slash == string::npos) { err = L"WebDAV URL 缺少目录路径。"; return false; }
    string authority = raw.substr(start, slash - start);
    out.path = raw.substr(slash);
    if (authority.empty() || authority.find('@') != string::npos) {
        err = L"WebDAV URL 不允许包含认证信息。";
        return false;
    }
    string portStr;
    if (authority.front() == '[') {
        size_t close = authority.find(']');
        if (close == string::npos) { err = L"IPv6 地址无效。"; return false; }
        out.host = authority.substr(1, close - 1);
        if (close + 1 < authority.size() && authority[close + 1] == ':') portStr = authority.substr(close + 2);
    } else {
        size_t colon = authority.find(':');
        out.host = authority.substr(0, colon);
        if (colon != string::npos) portStr = authority.substr(colon + 1);
    }
    for (char &c : out.host) c = char(std::tolower(static_cast<unsigned char>(c)));
    if (!out.secure && !isLoopbackHost(out.host)) {
        err = L"仅本机回环测试地址允许 HTTP。";
        return false;
    }
    if (!portStr.empty()) {
        unsigned p = 0;
        for (char c : portStr) {
            if (c < '0' || c > '9') { err = L"端口格式无效。"; return false; }
            p = p * 10 + unsigned(c - '0');
        }
        if (p == 0 || p > 65535) { err = L"端口超出范围。"; return false; }
        out.port = p;
    }
    return true;
}

string base64Encode(const string &in) {
    static constexpr char kTab[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    string out;
    out.reserve(((in.size() + 2) / 3) * 4);
    size_t i = 0;
    while (i + 2 < in.size()) {
        uint32_t v = (uint32_t(static_cast<unsigned char>(in[i])) << 16) |
                     (uint32_t(static_cast<unsigned char>(in[i + 1])) << 8) |
                     uint32_t(static_cast<unsigned char>(in[i + 2]));
        out.push_back(kTab[(v >> 18) & 63]);
        out.push_back(kTab[(v >> 12) & 63]);
        out.push_back(kTab[(v >> 6) & 63]);
        out.push_back(kTab[v & 63]);
        i += 3;
    }
    if (i < in.size()) {
        uint32_t v = uint32_t(static_cast<unsigned char>(in[i])) << 16;
        if (i + 1 < in.size()) v |= uint32_t(static_cast<unsigned char>(in[i + 1])) << 8;
        out.push_back(kTab[(v >> 18) & 63]);
        out.push_back(kTab[(v >> 12) & 63]);
        out.push_back((i + 1 < in.size()) ? kTab[(v >> 6) & 63] : '=');
        out.push_back('=');
    }
    return out;
}

string readHeaderUtf8(HINTERNET req, DWORD query) {
    DWORD bytes = 0;
    WinHttpQueryHeaders(req, query, nullptr, nullptr, &bytes, nullptr);
    if (GetLastError() == ERROR_WINHTTP_HEADER_NOT_FOUND) return {};
    if (bytes == 0 || bytes > 16384 || GetLastError() != ERROR_INSUFFICIENT_BUFFER) return {};
    vector<wchar_t> buf(bytes / sizeof(wchar_t) + 1, L'\0');
    if (!WinHttpQueryHeaders(req, query, nullptr, buf.data(), &bytes, nullptr)) return {};
    return utf8(wstring(buf.data()));
}

wstring davErrorForWinHttp(DWORD err) {
    switch (err) {
    case ERROR_WINHTTP_SECURE_FAILURE:
    case ERROR_WINHTTP_SECURE_CERT_DATE_INVALID:
    case ERROR_WINHTTP_SECURE_CERT_CN_INVALID:
    case ERROR_WINHTTP_SECURE_INVALID_CA:
    case ERROR_WINHTTP_SECURE_CERT_REV_FAILED:
    case ERROR_WINHTTP_SECURE_CERT_REVOKED:
    case ERROR_WINHTTP_SECURE_CHANNEL_ERROR:
        return L"TLS 证书或安全连接校验失败，已拒绝连接。";
    case ERROR_WINHTTP_TIMEOUT:
        return L"连接 WebDAV 服务器超时。";
    case ERROR_WINHTTP_NAME_NOT_RESOLVED:
        return L"无法解析 WebDAV 服务器域名。";
    case ERROR_WINHTTP_CANNOT_CONNECT:
    case ERROR_WINHTTP_CONNECTION_ERROR:
        return L"无法连接到 WebDAV 服务器。";
    default:
        return L"WebDAV 网络请求失败（错误码 " + to_wstring(err) + L"）。";
    }
}

struct HttpResp {
    int status = 0;
    string body;
};

bool davRequest(const DavOptions &opt, const char *method, const string &relPath,
                const string &body, const wchar_t *contentType, const wchar_t *extraHeaders,
                size_t maxRespBytes, HttpResp &resp, wstring &errorOut) {
    resp = HttpResp{};
    errorOut.clear();
    if (opt.cancel && opt.cancel->load()) {
        errorOut = L"操作已取消。";
        return false;
    }
    ParsedUrl base;
    if (!parseNormalizedUrl(opt.rootUrl, opt.allowLoopbackHttp, base, errorOut)) return false;

    string targetPath = base.path + relPath;
    if (targetPath.size() > 4096 || targetPath.find("..") != string::npos ||
        targetPath.find('\\') != string::npos || targetPath.find('?') != string::npos ||
        targetPath.find('#') != string::npos) {
        errorOut = L"WebDAV 请求路径不安全。";
        return false;
    }

    WinHttpHandle session, conn, req;
    session.h = WinHttpOpen(L"EXReader-Desktop/2.0", WINHTTP_ACCESS_TYPE_NO_PROXY,
                            WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS, 0);
    if (!session.h) {
        errorOut = davErrorForWinHttp(GetLastError());
        return false;
    }
    int timeout = int(clamp<unsigned>(opt.timeoutMs ? opt.timeoutMs : 15000u, 1000u, 60000u));
    WinHttpSetTimeouts(session.h, timeout, timeout, timeout, timeout);

    wstring hostW = fromUTF8(base.host.c_str());
    wstring pathW = fromUTF8(targetPath.c_str());
    wstring verbW = fromUTF8(method);
    conn.h = WinHttpConnect(session.h, hostW.c_str(), INTERNET_PORT(base.port), 0);
    if (!conn.h) {
        errorOut = davErrorForWinHttp(GetLastError());
        return false;
    }
    DWORD reqFlags = WINHTTP_FLAG_ESCAPE_DISABLE | (base.secure ? WINHTTP_FLAG_SECURE : 0);
    req.h = WinHttpOpenRequest(conn.h, verbW.c_str(), pathW.c_str(), nullptr,
                               WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES, reqFlags);
    if (!req.h) {
        errorOut = davErrorForWinHttp(GetLastError());
        return false;
    }
    // Never follow redirects, never store cookies, never auto-authenticate.
    DWORD disable = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
    if (!WinHttpSetOption(req.h, WINHTTP_OPTION_DISABLE_FEATURE, &disable, sizeof(disable))) {
        errorOut = L"无法配置安全的 WebDAV 请求选项。";
        return false;
    }

    wstring headers = L"Accept-Encoding: identity\r\n";
    if (contentType && *contentType) {
        headers += L"Content-Type: ";
        headers += contentType;
        headers += L"\r\n";
    }
    if (extraHeaders && *extraHeaders) headers += extraHeaders;

    string authHeader;
    if (!opt.username.empty() || !opt.password.empty()) {
        string combined = opt.username + ":" + opt.password;
        string b64 = base64Encode(combined);
        syncWipeString(combined);
        authHeader = "Basic " + b64;
        syncWipeString(b64);
        headers += L"Authorization: " + fromUTF8(authHeader.c_str()) + L"\r\n";
    }

    auto wipeHeaders = [&]() {
        syncWipeString(authHeader);
        syncWipeWString(headers);
    };

    BOOL sent = WinHttpSendRequest(req.h, headers.c_str(), DWORD(-1L),
                                   body.empty() ? WINHTTP_NO_REQUEST_DATA : const_cast<char *>(body.data()),
                                   DWORD(body.size()), DWORD(body.size()), 0);
    wipeHeaders();
    if (!sent) {
        errorOut = davErrorForWinHttp(GetLastError());
        return false;
    }
    if (!WinHttpReceiveResponse(req.h, nullptr)) {
        errorOut = davErrorForWinHttp(GetLastError());
        return false;
    }

    DWORD code = 0, codeLen = sizeof(code);
    if (!WinHttpQueryHeaders(req.h, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                             nullptr, &code, &codeLen, nullptr)) {
        errorOut = L"WebDAV 响应缺少 HTTP 状态码。";
        return false;
    }
    resp.status = int(code);

    // Explicitly refuse ALL redirects (prevents HTTPS->HTTP downgrade and credential leakage).
    if (resp.status == 301 || resp.status == 302 || resp.status == 303 ||
        resp.status == 307 || resp.status == 308) {
        errorOut = L"服务器返回重定向（HTTP " + to_wstring(resp.status) + L"），出于安全原因已拒绝跟随。";
        return false;
    }
    if (resp.status == 401 || resp.status == 403) {
        errorOut = L"WebDAV 身份验证失败（HTTP " + to_wstring(resp.status) + L"），请检查用户名和密码。";
        return false;
    }

    string lenStr = readHeaderUtf8(req.h, WINHTTP_QUERY_CONTENT_LENGTH);
    if (!lenStr.empty()) {
        uint64_t declared = 0;
        for (char c : lenStr) {
            if (c < '0' || c > '9') break;
            declared = declared * 10 + uint64_t(c - '0');
            if (declared > maxRespBytes) {
                errorOut = L"WebDAV 响应超出安全大小上限。";
                return false;
            }
        }
    }

    auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(timeout);
    char buf[65536];
    for (;;) {
        if (opt.cancel && opt.cancel->load()) {
            errorOut = L"操作已取消。";
            return false;
        }
        auto left = std::chrono::duration_cast<std::chrono::milliseconds>(
            deadline - std::chrono::steady_clock::now()).count();
        if (left <= 0) {
            errorOut = L"读取 WebDAV 响应超时。";
            return false;
        }
        DWORD waitMs = DWORD(min<int64_t>(left, 60000));
        WinHttpSetOption(req.h, WINHTTP_OPTION_RECEIVE_TIMEOUT, &waitMs, sizeof(waitMs));
        DWORD got = 0;
        if (!WinHttpReadData(req.h, buf, sizeof(buf), &got)) {
            errorOut = davErrorForWinHttp(GetLastError());
            return false;
        }
        if (got == 0) break;
        if (got > maxRespBytes - resp.body.size()) {
            errorOut = L"WebDAV 响应体超出安全大小上限。";
            return false;
        }
        resp.body.append(buf, got);
    }
    return true;
}

// Decode percent-escaped bytes for safe path comparison only (rejects encoded separators/controls).
// This keeps href matching tolerant of servers that re-encode (or change hex case) paths while
// still refusing traversal or cross-origin tricks.
bool decodeDavPathForMatch(const string &raw, string &out) {
    out.clear();
    out.reserve(raw.size());
    for (size_t i = 0; i < raw.size(); ++i) {
        unsigned char c = static_cast<unsigned char>(raw[i]);
        if (c < 32 || c == 127) return false;
        if (raw[i] == '%' && i + 2 < raw.size() && davHex(raw[i + 1]) >= 0 && davHex(raw[i + 2]) >= 0) {
            unsigned char ch = static_cast<unsigned char>(davHex(raw[i + 1]) * 16 + davHex(raw[i + 2]));
            if (ch == '/' || ch == '\\' || ch < 32 || ch == 127) return false;
            out.push_back(char(ch));
            i += 2;
        } else if (raw[i] == '%') {
            return false;
        } else {
            out.push_back(raw[i]);
        }
    }
    return true;
}

struct XmlNode {
    string name;
    string ns;
    string text;
    vector<XmlNode> children;
};

bool parseDavXml(const string &bytes, XmlNode &rootOut, wstring &errorOut) {
    rootOut = XmlNode{};
    if (bytes.empty() || bytes.size() > maxDavXmlBytes) {
        errorOut = L"WebDAV XML 响应为空或超出上限。";
        return false;
    }
    IStream *rawStream = SHCreateMemStream(reinterpret_cast<const BYTE *>(bytes.data()), UINT(bytes.size()));
    if (!rawStream) {
        errorOut = L"无法创建 XML 解析流。";
        return false;
    }
    ComPtr<IStream> stream;
    stream.Attach(rawStream);
    ComPtr<IXmlReader> reader;
    if (FAILED(CreateXmlReader(__uuidof(IXmlReader), reinterpret_cast<void **>(reader.GetAddressOf()), nullptr))) {
        errorOut = L"无法创建安全 XML 解析器。";
        return false;
    }
    // Strictly prohibit DTDs to prevent XXE / billion laughs attacks.
    if (FAILED(reader->SetProperty(XmlReaderProperty_DtdProcessing, DtdProcessing_Prohibit)) ||
        FAILED(reader->SetInput(stream.Get()))) {
        errorOut = L"无法配置安全 XML 解析器。";
        return false;
    }
    XmlNode doc;
    vector<XmlNode *> stack{&doc};
    size_t responses = 0;
    size_t totalElems = 0;
    XmlNodeType type{};
    HRESULT hr = S_OK;
    while ((hr = reader->Read(&type)) == S_OK) {
        if (type == XmlNodeType_Element) {
            const wchar_t *nameW = L"", *nsW = L"";
            if (FAILED(reader->GetLocalName(&nameW, nullptr)) || FAILED(reader->GetNamespaceUri(&nsW, nullptr))) {
                errorOut = L"WebDAV XML 元素名无效。";
                return false;
            }
            string name = utf8(wstring(nameW ? nameW : L""));
            string ns = utf8(wstring(nsW ? nsW : L""));
            if (name.size() > 128 || ns.size() > 1024 || stack.size() > 32 || ++totalElems > maxDavEntries * 32) {
                errorOut = L"WebDAV XML 结构超出安全限制。";
                return false;
            }
            if (stack.size() == 2 && ns == "DAV:" && name == "response") {
                if (++responses > maxDavEntries + 1) {
                    errorOut = L"WebDAV 目录项超出安全上限。";
                    return false;
                }
            }
            bool empty = reader->IsEmptyElement() != FALSE;
            stack.back()->children.push_back(XmlNode{std::move(name), std::move(ns), {}, {}});
            if (!empty) stack.push_back(&stack.back()->children.back());
        } else if (type == XmlNodeType_EndElement) {
            if (stack.size() <= 1) {
                errorOut = L"WebDAV XML 闭合标签不匹配。";
                return false;
            }
            stack.pop_back();
        } else if (type == XmlNodeType_Text || type == XmlNodeType_CDATA || type == XmlNodeType_Whitespace) {
            const wchar_t *valW = L"";
            if (FAILED(reader->GetValue(&valW, nullptr))) {
                errorOut = L"WebDAV XML 文本读取失败。";
                return false;
            }
            string val = utf8(wstring(valW ? valW : L""));
            if (val.size() > 65536 - stack.back()->text.size()) {
                errorOut = L"WebDAV XML 文本节点超出上限。";
                return false;
            }
            stack.back()->text += val;
        } else if (type == XmlNodeType_DocumentType) {
            errorOut = L"WebDAV XML 包含被禁止的 DTD 声明。";
            return false;
        }
    }
    if (FAILED(hr) || stack.size() != 1 || doc.children.size() != 1) {
        errorOut = L"WebDAV XML 格式损坏。";
        return false;
    }
    rootOut = std::move(doc.children[0]);
    return true;
}

const XmlNode *davChild(const XmlNode &n, const char *name) {
    for (const auto &c : n.children) {
        if (c.ns == "DAV:" && c.name == name) return &c;
    }
    return nullptr;
}

string trimAscii(const string &s) {
    size_t a = s.find_first_not_of(" \t\r\n");
    if (a == string::npos) return {};
    return s.substr(a, s.find_last_not_of(" \t\r\n") - a + 1);
}

bool davMkcol(const DavOptions &opt, const string &relFolder, wstring &errorOut) {
    HttpResp r;
    if (!davRequest(opt, "MKCOL", relFolder, {}, nullptr, nullptr, 65536, r, errorOut)) return false;
    if (r.status == 201 || r.status == 204 || r.status == 405 || r.status == 200) return true;
    errorOut = L"创建 WebDAV 同步目录失败（HTTP " + to_wstring(r.status) + L"）。";
    return false;
}

bool davEnsureLayout(const DavOptions &opt, const string &deviceId, wstring &errorOut) {
    if (!davMkcol(opt, "exreader-sync-v2/", errorOut)) return false;
    if (!davMkcol(opt, "exreader-sync-v2/devices/", errorOut)) return false;
    if (!deviceId.empty()) {
        if (!isValidDeviceId(deviceId)) {
            errorOut = L"非法设备 ID。";
            return false;
        }
        if (!davMkcol(opt, "exreader-sync-v2/devices/" + deviceId + "/", errorOut)) return false;
    }
    return true;
}

} // namespace

bool syncDavTest(const DavOptions &opt, wstring &errorOut, int *httpStatusOut) {
    if (httpStatusOut) *httpStatusOut = 0;
    errorOut.clear();
    static const char propfind[] =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<d:propfind xmlns:d=\"DAV:\"><d:prop><d:resourcetype/></d:prop></d:propfind>";
    HttpResp r;
    if (!davRequest(opt, "PROPFIND", "", propfind, L"application/xml; charset=utf-8",
                    L"Depth: 0\r\n", maxDavXmlBytes, r, errorOut)) {
        if (httpStatusOut) *httpStatusOut = r.status;
        return false;
    }
    if (httpStatusOut) *httpStatusOut = r.status;
    if (r.status != 207) {
        errorOut = L"服务器未正确响应 WebDAV PROPFIND（HTTP " + to_wstring(r.status) + L"）。";
        return false;
    }
    XmlNode root;
    if (!parseDavXml(r.body, root, errorOut)) return false;
    if (root.ns != "DAV:" || root.name != "multistatus") {
        errorOut = L"WebDAV 响应不是有效的 multistatus 文档。";
        return false;
    }
    return true;
}

bool syncDavListDevices(const DavOptions &opt, vector<string> &deviceIds, int &skippedOut, wstring &errorOut) {
    deviceIds.clear();
    skippedOut = 0;
    errorOut.clear();
    ParsedUrl base;
    if (!parseNormalizedUrl(opt.rootUrl, opt.allowLoopbackHttp, base, errorOut)) return false;

    static const char propfind[] =
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
        "<d:propfind xmlns:d=\"DAV:\"><d:prop><d:resourcetype/></d:prop></d:propfind>";
    HttpResp r;
    if (!davRequest(opt, "PROPFIND", "exreader-sync-v2/devices/", propfind,
                    L"application/xml; charset=utf-8", L"Depth: 1\r\n",
                    maxDavXmlBytes, r, errorOut)) {
        return false;
    }
    if (r.status == 404) return true; // Fresh remote directory.
    if (r.status != 207) {
        errorOut = L"读取 WebDAV 设备列表失败（HTTP " + to_wstring(r.status) + L"）。";
        return false;
    }
    XmlNode root;
    if (!parseDavXml(r.body, root, errorOut)) return false;
    if (root.ns != "DAV:" || root.name != "multistatus") {
        errorOut = L"WebDAV 设备列表 XML 无效。";
        return false;
    }

    string basePathDecoded;
    if (!decodeDavPathForMatch(base.path, basePathDecoded)) {
        errorOut = L"WebDAV 目录路径包含不安全的编码字符。";
        return false;
    }
    string expectedPrefix = basePathDecoded + "exreader-sync-v2/devices/";
    std::set<string> seen;
    for (const auto &node : root.children) {
        if (node.ns != "DAV:" || node.name != "response") continue;
        const auto *hrefNode = davChild(node, "href");
        if (!hrefNode) { ++skippedOut; continue; }
        string href = trimAscii(hrefNode->text);
        // Reject absolute URLs to other origins or schemes.
        if (href.find("://") != string::npos) {
            ParsedUrl u;
            wstring dummy;
            if (!parseNormalizedUrl(href, opt.allowLoopbackHttp, u, dummy) ||
                u.secure != base.secure || u.host != base.host || u.port != base.port) {
                ++skippedOut;
                continue;
            }
            href = u.path;
        }
        if (href.empty() || href.front() != '/' || href.find("..") != string::npos ||
            href.find('\\') != string::npos) {
            ++skippedOut;
            continue;
        }
        string hrefDecoded;
        if (!decodeDavPathForMatch(href, hrefDecoded) ||
            hrefDecoded.find("..") != string::npos || hrefDecoded.find('\\') != string::npos) {
            ++skippedOut;
            continue;
        }
        if (hrefDecoded == expectedPrefix || hrefDecoded + "/" == expectedPrefix) continue;
        if (hrefDecoded.compare(0, expectedPrefix.size(), expectedPrefix) != 0) {
            ++skippedOut;
            continue;
        }
        string rel = hrefDecoded.substr(expectedPrefix.size());
        if (!rel.empty() && rel.back() == '/') rel.pop_back();
        if (rel.empty() || rel.find('/') != string::npos) {
            ++skippedOut;
            continue;
        }
        if (!isValidDeviceId(rel)) {
            ++skippedOut;
            continue;
        }
        if (seen.insert(rel).second) {
            deviceIds.push_back(std::move(rel));
            if (deviceIds.size() >= maxSyncDevices) break;
        }
    }
    std::sort(deviceIds.begin(), deviceIds.end());
    return true;
}

bool syncDavReadSnapshot(const DavOptions &opt, const string &deviceId, string &outJson, wstring &errorOut) {
    outJson.clear();
    errorOut.clear();
    if (!isValidDeviceId(deviceId)) {
        errorOut = L"非法远端设备 ID。";
        return false;
    }
    HttpResp r;
    if (!davRequest(opt, "GET", "exreader-sync-v2/devices/" + deviceId + "/snapshot.json",
                    {}, nullptr, nullptr, maxSyncSnapshotBytes, r, errorOut)) {
        return false;
    }
    if (r.status != 200) {
        errorOut = L"下载远端快照失败（HTTP " + to_wstring(r.status) + L"）。";
        return false;
    }
    outJson = std::move(r.body);
    return true;
}

bool syncDavWriteSnapshot(const DavOptions &opt, const string &deviceId, const string &json, wstring &errorOut) {
    errorOut.clear();
    if (!isValidDeviceId(deviceId)) {
        errorOut = L"非法本机设备 ID。";
        return false;
    }
    if (json.size() > maxSyncSnapshotBytes) {
        errorOut = L"本机同步快照超出安全大小上限。";
        return false;
    }
    if (!davEnsureLayout(opt, deviceId, errorOut)) return false;
    HttpResp r;
    if (!davRequest(opt, "PUT", "exreader-sync-v2/devices/" + deviceId + "/snapshot.json",
                    json, L"application/json; charset=utf-8", nullptr, 65536, r, errorOut)) {
        return false;
    }
    if (r.status != 200 && r.status != 201 && r.status != 204) {
        errorOut = L"上传本机同步快照失败（HTTP " + to_wstring(r.status) + L"）。";
        return false;
    }
    return true;
}

} // namespace desk
