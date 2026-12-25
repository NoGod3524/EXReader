// SPDX-License-Identifier: MIT
#include "opds_desktop.h"
#include <exr/formats.h>
#include <winhttp.h>
#include <wincrypt.h>
#include <sddl.h>
#include <objbase.h>
#include <charconv>
#include <string_view>

namespace desk::opds {
namespace {
template<typename S> void clearSecret(S &s) {
    if (!s.empty()) SecureZeroMemory(s.data(), s.size() * sizeof(s.front()));
    s.clear();
}
struct Auth {
    string raw;
    wstring encoded, header;
    ~Auth() { clearSecret(raw); clearSecret(encoded); clearSecret(header); }
    bool init(const Login &l) {
        if (l.user.empty() && l.password.empty()) return true;
        if (l.user.empty() || l.password.empty() || l.user.size() > 1024 || l.password.size() > 1024 ||
            l.user.find(':') != string::npos) return false;
        raw.reserve(l.user.size() + l.password.size() + 1);
        raw.append(l.user).append(":").append(l.password);
        DWORD n = DWORD(4 * ((raw.size() + 2) / 3) + 1);
        encoded.resize(n);
        if (!CryptBinaryToStringW(reinterpret_cast<const BYTE *>(raw.data()), DWORD(raw.size()),
                                  CRYPT_STRING_BASE64 | CRYPT_STRING_NOCRLF, encoded.data(), &n)) return false;
        encoded.resize(n);
        header.reserve(encoded.size() + 32);
        header.assign(L"Authorization: Basic ").append(encoded).append(L"\r\n");
        clearSecret(raw);
        return true;
    }
    bool reflected(const Page &page, const Login &login) const {
        if (encoded.empty()) return false;
        wstring secret = fromUTF8(login.password.c_str());
        auto exposes = [&](const wstring &v) {
            if (v.find(encoded) != wstring::npos || secret.empty()) return true;
            // A short password embedded in a longer word is not a credential token.
            auto word = [](wchar_t c) { return (c >= L'a' && c <= L'z') || (c >= L'A' && c <= L'Z') ||
                                              (c >= L'0' && c <= L'9') || c == L'_'; };
            for (size_t pos = v.find(secret); pos != wstring::npos; pos = v.find(secret, pos+1)) {
                size_t end = pos + secret.size();
                if (secret.size() >= 6 || ((!pos || !word(v[pos-1])) && (end == v.size() || !word(v[end]))))
                    return true;
            }
            return false;
        };
        bool leak = exposes(page.title);
        for (const auto &row : page.rows) if (exposes(row.title) || exposes(row.author)) { leak = true; break; }
        clearSecret(secret);
        return leak;
    }
};
struct Http {
    HINTERNET h = nullptr;
    ~Http() { if (h) WinHttpCloseHandle(h); }
};
wstring networkError() {
    switch (GetLastError()) {
    case ERROR_WINHTTP_TIMEOUT: return L"连接超时，请稍后重试。";
    case ERROR_WINHTTP_SECURE_FAILURE: return L"无法验证书源证书，连接已停止。";
    case ERROR_WINHTTP_NAME_NOT_RESOLVED: return L"找不到书源，请检查服务器地址。";
    default: return L"连接中断，请检查网络或书源设置。";
    }
}
string header(HINTERNET request, DWORD field) {
    wchar_t buf[512]{};
    DWORD size = sizeof(buf);
    if (!WinHttpQueryHeaders(request, field, nullptr, buf, &size, nullptr)) {
        if (GetLastError() == ERROR_WINHTTP_HEADER_NOT_FOUND) return {};
        return "invalid";
    }
    return utf8(wstring(buf, size / sizeof(wchar_t)));
}
bool matches(Kind kind, string mime) {
    mime = mime.substr(0, mime.find(';'));
    for (char &c : mime) if (c >= 'A' && c <= 'Z') c += 32;
    // Only exact acquisition link MIME types produce these kinds. Even then,
    // validation of magic bytes and SDK parsing is mandatory before publication.
    if (mime == "application/octet-stream")
        return kind == Kind::Epub || kind == Kind::Pdf || kind == Kind::Cbz;
    switch (kind) {
    case Kind::Feed: return mime.empty() || mime == "application/atom+xml" || mime == "application/opds+json" ||
        mime == "application/json" || mime == "application/xml" || mime == "text/xml";
    case Kind::Epub: return mime == "application/epub+zip";
    case Kind::Pdf: return mime == "application/pdf";
    case Kind::Cbz: return mime == "application/vnd.comicbook+zip" || mime == "application/x-cbz";
    default: return false;
    }
}
struct Limit {
    const std::atomic<bool> &cancel;
    u64 end;
    bool done() const { return cancel.load() || GetTickCount64() >= end; }
};
bool validBook(Kind kind, const char *p, size_t n, Limit &limit) {
    std::string_view data(p,n);
    if (kind == Kind::Pdf ? !data.starts_with("%PDF-") : !data.starts_with("PK\x03\x04")) return false;
    exr_error error{};
    if (kind == Kind::Epub) {
        if (data.find("META-INF/encryption.xml") != data.npos) return false;
        return exr_epub_validate_memory(p, n, &error) == EXR_OK;
    }
    exr_fixed_open_options options{};
    options.struct_size = sizeof(options);
    exr_pdf_security_info sec{};
    sec.struct_size = sizeof(sec);
    options.pdf_security = &sec;
    options.control.context = &limit;
    options.control.cancelled = [](void *ctx) -> int { return static_cast<Limit *>(ctx)->done(); };
    exr_fixed_document *doc = nullptr;
    auto status = exr_fixed_open_memory(kind == Kind::Pdf ? EXR_PDF : EXR_CBZ, p, n, &options, &doc, &error);
    std::unique_ptr<exr_fixed_document, decltype(&exr_fixed_free)> keep(doc, exr_fixed_free);
    return status == EXR_OK && doc && !sec.encrypted && exr_fixed_page_count(doc) > 0 && exr_fixed_page_count(doc) <= 200000;
}
bool plainDirectory(const fs::path &folder) {
    auto a = GetFileAttributesW(folder.c_str());
    return a != INVALID_FILE_ATTRIBUTES && (a & FILE_ATTRIBUTE_DIRECTORY) && !(a & FILE_ATTRIBUTE_REPARSE_POINT);
}
} // namespace

Login::~Login() { clearSecret(password); clearSecret(user); clearSecret(root); }

class Download {
    HANDLE file = INVALID_HANDLE_VALUE;
    fs::path dest;
    bool committed = false;
    size_t size = 0;
public:
    ~Download() {
        if (file == INVALID_HANDLE_VALUE) return;
        if (!committed) {
            FILE_DISPOSITION_INFO del{TRUE};
            SetFileInformationByHandle(file, FileDispositionInfo, &del, sizeof(del));
        }
        CloseHandle(file);
    }
    bool begin(const fs::path &data, Kind kind) {
        if (!data.is_absolute() || data.native().starts_with(L"\\\\") ||
            GetDriveTypeW(data.root_path().c_str()) == DRIVE_REMOTE) return false;
        if (!CreateDirectoryW(data.c_str(), nullptr) && GetLastError() != ERROR_ALREADY_EXISTS) return false;
        if (!plainDirectory(data)) return false;
        fs::path dir = data / L"books";
        if (!CreateDirectoryW(dir.c_str(), nullptr) && GetLastError() != ERROR_ALREADY_EXISTS) return false;
        if (!plainDirectory(dir)) return false;
        GUID id{};
        wchar_t stem[48]{};
        if (FAILED(CoCreateGuid(&id)) || !StringFromGUID2(id, stem, 48)) return false;
        dest = dir / (wstring(L"opds-") + stem + (kind == Kind::Epub ? L".epub" : kind == Kind::Pdf ? L".pdf" : L".cbz"));
        PSECURITY_DESCRIPTOR acl = nullptr;
        // Owner rights only, no inherited access from a shared portable folder.
        if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(L"D:P(A;;FA;;;OW)", SDDL_REVISION_1, &acl, nullptr)) return false;
        SECURITY_ATTRIBUTES sa{sizeof(sa), acl, FALSE};
        fs::path part = dest;
        part += L".part";
        file = CreateFileW(part.c_str(), GENERIC_READ | GENERIC_WRITE | DELETE, 0, &sa,
                           CREATE_NEW, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, nullptr);
        LocalFree(acl);
        return file != INVALID_HANDLE_VALUE;
    }
    bool write(const char *p, DWORD n) {
        DWORD wrote = 0;
        if (!WriteFile(file, p, n, &wrote, nullptr) || wrote != n) return false;
        size += n;
        return true;
    }
    bool validate(Kind kind, Limit &limit) {
        if (!size || !FlushFileBuffers(file)) return false;
        HANDLE map = CreateFileMappingW(file, nullptr, PAGE_READONLY, 0, 0, nullptr);
        if (!map) return false;
        auto bytes = static_cast<const char *>(MapViewOfFile(map, FILE_MAP_READ, 0, 0, size));
        CloseHandle(map);
        if (!bytes) return false;
        bool valid = validBook(kind, bytes, size, limit);
        UnmapViewOfFile(bytes);
        return valid;
    }
    bool commit(fs::path &path) {
        if (committed || !plainDirectory(dest.parent_path()) || !plainDirectory(dest.parent_path().parent_path())) return false;
        size_t bytes = dest.native().size() * sizeof(wchar_t);
        vector<BYTE> mem(sizeof(FILE_RENAME_INFO) + bytes);
        auto info = reinterpret_cast<FILE_RENAME_INFO *>(mem.data());
        info->ReplaceIfExists = FALSE;
        info->FileNameLength = DWORD(bytes);
        memcpy(info->FileName, dest.c_str(), bytes);
        if (!SetFileInformationByHandle(file, FileRenameInfo, info, DWORD(mem.size()))) return false;
        committed = true;
        CloseHandle(file);
        file = INVALID_HANDLE_VALUE;
        path = dest;
        return true;
    }
};

bool Result::publish(fs::path &path) {
    if (!pending || !error.empty() || !pending->commit(path)) {
        error = L"无法保存到本地书库，请检查权限和磁盘空间。";
        return false;
    }
    pending.reset();
    return true;
}

Result fetch(const Policy &policy, const Login &login, const Entry &entry, const fs::path &data,
             const std::atomic<bool> &cancel) {
    auto failed = [](wstring message) { Result r; r.error = std::move(message); return r; };
    try {
        auto root = policy.parse(login.root), endpoint = policy.parse(entry.url);
        if (!root || !endpoint || !root->same(*endpoint) || entry.kind == Kind::Blocked)
            return failed(L"仅支持同一 HTTPS 书源，请检查协议、地址和端口。");
        bool feed = entry.kind == Kind::Feed;
        Limit limit{cancel, GetTickCount64() + (feed ? 30000 : 180000)};
        auto stopped = [&] { return failed(cancel ? L"已取消。" : L"读取超时，请重试。"); };
        if (limit.done()) return stopped();
        Auth auth;
        if (!auth.init(login)) return failed(L"请同时填写用户名和密码，或都留空。");
        Http session, connection, request;
        session.h = WinHttpOpen(L"EXReader-Desktop/2.0", WINHTTP_ACCESS_TYPE_NO_PROXY, nullptr, nullptr, 0);
        if (!session.h || !WinHttpSetTimeouts(session.h, 5000, 5000, 5000, 5000)) return failed(networkError());
        connection.h = WinHttpConnect(session.h, fromUTF8(endpoint->host.c_str()).c_str(), INTERNET_PORT(endpoint->port), 0);
        if (!connection.h) return failed(networkError());
        request.h = WinHttpOpenRequest(connection.h, L"GET", fromUTF8(endpoint->target.c_str()).c_str(), nullptr,
                                       nullptr, nullptr, (endpoint->secure ? WINHTTP_FLAG_SECURE : 0) | WINHTTP_FLAG_ESCAPE_DISABLE);
        if (!request.h) return failed(networkError());
        DWORD disable = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        if (!WinHttpSetOption(request.h, WINHTTP_OPTION_DISABLE_FEATURE, &disable, sizeof(disable)))
            return failed(L"无法启用安全连接设置。");
        const wchar_t *accept = feed ? L"Accept: application/opds+json, application/atom+xml, application/json, application/xml\r\n"
                                     : L"Accept: application/epub+zip, application/pdf, application/vnd.comicbook+zip, application/x-cbz\r\n";
        if (!WinHttpAddRequestHeaders(request.h, accept, DWORD(-1), WINHTTP_ADDREQ_FLAG_ADD) ||
            !WinHttpAddRequestHeaders(request.h, L"Accept-Encoding: identity\r\n", DWORD(-1), WINHTTP_ADDREQ_FLAG_ADD))
            return failed(networkError());
        if (limit.done()) return stopped();
        if (!WinHttpSendRequest(request.h, auth.header.empty() ? nullptr : auth.header.c_str(), DWORD(auth.header.size()),
                                nullptr, 0, 0, 0)) return failed(networkError());
        clearSecret(auth.header);
        if (limit.done()) return stopped();
        if (!WinHttpReceiveResponse(request.h, nullptr)) return failed(networkError());
        DWORD status = 0, len = sizeof(status);
        if (!WinHttpQueryHeaders(request.h, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                                 nullptr, &status, &len, nullptr)) return failed(networkError());
        if (status == 401 || status == 403) return failed(L"未获授权，请检查用户名、密码和访问权限。");
        if (status >= 300 && status < 400) return failed(L"已阻止重定向，请直接填写最终 HTTPS 地址。");
        if (status != 200) return failed(L"书源请求失败（HTTP " + to_wstring(status) + L"）。");
        auto coding = header(request.h, WINHTTP_QUERY_CONTENT_ENCODING);
        if ((!coding.empty() && coding != "identity") || !matches(entry.kind, header(request.h, WINHTTP_QUERY_CONTENT_TYPE)))
            return failed(L"响应类型与目录不符，已拒绝接收。");
        size_t expected = 0, received = 0, cap = feed ? maxFeed : maxBook;
        auto length = header(request.h, WINHTTP_QUERY_CONTENT_LENGTH);
        if (!length.empty()) {
            auto end = length.data() + length.size();
            auto num = std::from_chars(length.data(), end, expected);
            if (num.ec != std::errc{} || num.ptr != end || !expected || expected > cap)
                return failed(L"响应长度无效或超出限制（目录 2 MiB，图书 96 MiB）。");
        }
        Result result;
        result.entry = entry;
        if (!feed) {
            result.pending = make_shared<Download>();
            if (!result.pending->begin(data, entry.kind)) return failed(L"无法创建本地图书文件，请检查 data 目录写入权限。");
        }
        string body;
        for (;;) {
            if (limit.done()) return stopped();
            char buf[32768];
            DWORD n = 0;
            if (!WinHttpReadData(request.h, buf, sizeof(buf), &n)) return failed(networkError());
            if (!n) break;
            received += n;
            if (received > cap || (expected && received > expected)) return failed(L"响应超出大小限制。");
            if (feed) body.append(buf, n);
            else if (!result.pending->write(buf, n)) return failed(L"写入失败，请检查磁盘空间。");
        }
        if (limit.done()) return stopped();
        if (!received || (expected && received != expected)) return failed(L"传输不完整，请重新获取。");
        if (feed) {
            if (!parseFeed(policy, entry.url, body, result.page, result.error)) return result;
            if (auth.reflected(result.page, login)) return failed(L"目录含敏感信息，已停止显示。");
        } else if (!result.pending->validate(entry.kind, limit)) {
            return failed(L"文件受保护、已损坏或格式不符，未加入书库。");
        }
        if (limit.done()) return stopped();
        return result;
    } catch (...) {
        return failed(L"无法读取书源，请检查系统资源。");
    }
}

Worker::~Worker() {
    cancel();
    if (thread.joinable()) thread.join();
}
void Worker::start(HWND hwnd, shared_ptr<const Login> login, Entry entry, fs::path data, Policy policy) {
    if (busy() || !login) return;
    stopped = false;
    ready = false;
    thread = std::thread([this, hwnd, login = std::move(login), entry = std::move(entry), data = std::move(data), policy] {
        HRESULT hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
        result = fetch(policy, *login, entry, data, stopped);
        if (SUCCEEDED(hr)) CoUninitialize();
        ready = true;
        if (hwnd) PostMessageW(hwnd, readyMessage, 0, 0);
    });
}
bool Worker::take(Result &out) {
    if (!busy() || !ready) return false;
    thread.join();
    if (stopped) { result = {}; result.error = L"已取消。"; }
    out = std::move(result);
    ready = false;
    return true;
}
} // namespace desk::opds
