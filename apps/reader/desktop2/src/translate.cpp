// SPDX-License-Identifier: MIT
#include "translate.h"
#include "sync.h"
#include <winhttp.h>
#include <algorithm>
#include <cctype>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <map>
#include <sstream>
#include <unordered_map>

namespace desk {
namespace {
constexpr size_t maxTranslateResponseBytes = 1024u * 1024u;

wstring trimW(const wstring &s) {
    size_t a = 0, b = s.size();
    while (a < b && (s[a] == L' ' || s[a] == L'\t' || s[a] == L'\r' || s[a] == L'\n')) ++a;
    while (b > a && (s[b - 1] == L' ' || s[b - 1] == L'\t' || s[b - 1] == L'\r' || s[b - 1] == L'\n')) --b;
    return s.substr(a, b - a);
}

string trimA(const string &s) {
    size_t a = 0, b = s.size();
    while (a < b && (s[a] == ' ' || s[a] == '\t' || s[a] == '\r' || s[a] == '\n')) ++a;
    while (b > a && (s[b - 1] == ' ' || s[b - 1] == '\t' || s[b - 1] == '\r' || s[b - 1] == '\n')) --b;
    return s.substr(a, b - a);
}

void secureWipe(string &s) {
    if (!s.empty()) SecureZeroMemory(s.data(), s.size());
    s.clear();
}

wchar_t lowerAscii(wchar_t c) {
    return (c >= L'A' && c <= L'Z') ? wchar_t(c - L'A' + L'a') : c;
}
bool asciiAlnum(wchar_t c) {
    return (c >= L'a' && c <= L'z') || (c >= L'A' && c <= L'Z') || (c >= L'0' && c <= L'9');
}
bool hasCjk(const wstring &s) {
    for (wchar_t c : s) if (c >= 0x2E80 && c <= 0x9FFF) return true;
    return false;
}
bool hasAsciiAlpha(const wstring &s) {
    for (wchar_t c : s) if ((c >= L'a' && c <= L'z') || (c >= L'A' && c <= L'Z')) return true;
    return false;
}

struct ParsedEndpoint {
    bool secure = true;
    string host;
    unsigned port = 443;
    string path;
    string origin;
    string normalized;
};

bool parseEndpoint(const string &raw, bool allowLoopbackHttp, ParsedEndpoint &out, wstring &err) {
    out = ParsedEndpoint{};
    err.clear();
    if (raw.empty() || raw.size() > 2048) { err = L"请输入有效的 LibreTranslate 端点 URL。"; return false; }
    for (unsigned char c : raw) {
        if (c <= 32 || c >= 127) {
            err = L"端点 URL 只能包含可打印 ASCII 字符，不能含空白或控制字符。";
            return false;
        }
    }
    if (raw.find('?') != string::npos || raw.find('#') != string::npos || raw.find('\\') != string::npos) {
        err = L"端点 URL 不能包含查询参数（?）、锚点（#）或反斜杠。";
        return false;
    }
    bool https = raw.compare(0, 8, "https://") == 0;
    bool http = raw.compare(0, 7, "http://") == 0;
    if (!https && !http) {
        err = L"端点地址必须以 https:// 开头（本机 localhost/127.0.0.1 自托管可使用 http://）。";
        return false;
    }
    out.secure = https;
    size_t schemeEnd = https ? 8 : 7;
    size_t slash = raw.find('/', schemeEnd);
    string authority = slash == string::npos ? raw.substr(schemeEnd) : raw.substr(schemeEnd, slash - schemeEnd);
    string path = slash == string::npos ? "/" : raw.substr(slash);
    if (authority.empty() || authority.find('@') != string::npos) {
        err = L"端点 URL 不允许内嵌用户名或密码，请使用独立的 API 密钥输入框。";
        return false;
    }
    string portStr;
    if (authority.front() == '[') {
        size_t close = authority.find(']');
        if (close == string::npos || close == 1) { err = L"IPv6 地址格式无效。"; return false; }
        out.host = authority.substr(1, close - 1);
        for (char c : out.host) {
            bool ok = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F') ||
                      c == ':' || c == '.';
            if (!ok) { err = L"IPv6 地址格式无效。"; return false; }
        }
        if (close + 1 < authority.size()) {
            if (authority[close + 1] != ':') { err = L"URL 主机或端口格式无效。"; return false; }
            portStr = authority.substr(close + 2);
        }
    } else {
        size_t colon = authority.find(':');
        if (colon != string::npos) {
            if (authority.find(':', colon + 1) != string::npos) { err = L"URL 端口格式无效。"; return false; }
            out.host = authority.substr(0, colon);
            portStr = authority.substr(colon + 1);
        } else out.host = authority;
        if (out.host.empty()) { err = L"URL 主机名不能为空。"; return false; }
        for (char &c : out.host) {
            unsigned char u = static_cast<unsigned char>(c);
            if (!(std::isalnum(u) || c == '-' || c == '.')) { err = L"URL 主机名包含无效字符。"; return false; }
            c = char(std::tolower(u));
        }
    }
    if (out.host.empty()) { err = L"URL 主机名不能为空。"; return false; }
    out.port = out.secure ? 443 : 80;
    if (!portStr.empty()) {
        unsigned p = 0;
        for (char c : portStr) {
            if (c < '0' || c > '9') { err = L"端口格式无效。"; return false; }
            p = p * 10 + unsigned(c - '0');
            if (p > 65535) break;
        }
        if (p == 0 || p > 65535) { err = L"端口超出范围（1–65535）。"; return false; }
        out.port = p;
    }
    if (!out.secure) {
        if (!allowLoopbackHttp || !isLoopbackHost(out.host)) {
            err = L"只有本机回环地址（localhost / 127.0.0.1 / ::1）的自托管服务允许使用 HTTP，其他地址必须使用 HTTPS。";
            return false;
        }
    }
    if (path.find("..") != string::npos) { err = L"端点 URL 路径不安全。"; return false; }
    while (path.size() > 1 && path.back() == '/') path.pop_back();
    if (path == "/") path = "/translate";
    else if (path.size() >= 10 && path.compare(path.size() - 10, 10, "/translate") == 0) {
        // Keep the explicit /translate path.
    } else path += "/translate";
    if (path.size() > 512) { err = L"端点 URL 路径过长。"; return false; }
    out.path = path;
    string hostOut = out.host.find(':') != string::npos ? "[" + out.host + "]" : out.host;
    out.origin = string(out.secure ? "https://" : "http://") + hostOut;
    bool defaultPort = (out.secure && out.port == 443) || (!out.secure && out.port == 80);
    if (!defaultPort) out.origin += ":" + std::to_string(out.port);
    out.normalized = out.origin + out.path;
    return true;
}

// ---------- Minimal bounded JSON parser ----------
struct JVal {
    enum Type { Null, Bool, Num, Str, Arr, Obj } type = Null;
    string str;
    vector<JVal> arr;
    std::map<string, JVal> obj;
};

void appendUtf8(string &out, unsigned cp) {
    if (cp <= 0x7F) out.push_back(char(cp));
    else if (cp <= 0x7FF) {
        out.push_back(char(0xC0 | (cp >> 6)));
        out.push_back(char(0x80 | (cp & 0x3F)));
    } else if (cp <= 0xFFFF) {
        out.push_back(char(0xE0 | (cp >> 12)));
        out.push_back(char(0x80 | ((cp >> 6) & 0x3F)));
        out.push_back(char(0x80 | (cp & 0x3F)));
    } else {
        out.push_back(char(0xF0 | (cp >> 18)));
        out.push_back(char(0x80 | ((cp >> 12) & 0x3F)));
        out.push_back(char(0x80 | ((cp >> 6) & 0x3F)));
        out.push_back(char(0x80 | (cp & 0x3F)));
    }
}

class JsonParser {
    const string &s;
    size_t pos = 0;
    int depth = 0;
    bool bad = false;
    void ws() {
        while (pos < s.size() && (s[pos] == ' ' || s[pos] == '\t' || s[pos] == '\r' || s[pos] == '\n')) ++pos;
    }
    bool hex4(unsigned &out) {
        if (pos + 4 > s.size()) return false;
        out = 0;
        for (int i = 0; i < 4; ++i) {
            char c = s[pos++];
            out <<= 4;
            if (c >= '0' && c <= '9') out |= unsigned(c - '0');
            else if (c >= 'a' && c <= 'f') out |= unsigned(c - 'a' + 10);
            else if (c >= 'A' && c <= 'F') out |= unsigned(c - 'A' + 10);
            else return false;
        }
        return true;
    }
    bool str(string &out) {
        if (pos >= s.size() || s[pos] != '"') return false;
        ++pos;
        out.clear();
        while (pos < s.size()) {
            unsigned char c = static_cast<unsigned char>(s[pos++]);
            if (c == '"') return true;
            if (c < 0x20) return false;
            if (c == '\\') {
                if (pos >= s.size()) return false;
                char e = s[pos++];
                switch (e) {
                case '"': out.push_back('"'); break;
                case '\\': out.push_back('\\'); break;
                case '/': out.push_back('/'); break;
                case 'b': out.push_back('\b'); break;
                case 'f': out.push_back('\f'); break;
                case 'n': out.push_back('\n'); break;
                case 'r': out.push_back('\r'); break;
                case 't': out.push_back('\t'); break;
                case 'u': {
                    unsigned cp = 0, low = 0;
                    if (!hex4(cp)) return false;
                    if (cp >= 0xD800 && cp <= 0xDBFF) {
                        if (pos + 2 > s.size() || s[pos] != '\\' || s[pos + 1] != 'u') return false;
                        pos += 2;
                        if (!hex4(low) || low < 0xDC00 || low > 0xDFFF) return false;
                        cp = 0x10000 + ((cp - 0xD800) << 10) + (low - 0xDC00);
                    } else if (cp >= 0xDC00 && cp <= 0xDFFF) return false;
                    appendUtf8(out, cp);
                    break;
                }
                default: return false;
                }
            } else {
                out.push_back(char(c));
            }
            if (out.size() > maxTranslateResponseBytes) return false;
        }
        return false;
    }
    bool num() {
        if (pos < s.size() && s[pos] == '-') ++pos;
        if (pos >= s.size() || !std::isdigit(static_cast<unsigned char>(s[pos]))) return false;
        while (pos < s.size() && std::isdigit(static_cast<unsigned char>(s[pos]))) ++pos;
        if (pos < s.size() && s[pos] == '.') {
            ++pos;
            if (pos >= s.size() || !std::isdigit(static_cast<unsigned char>(s[pos]))) return false;
            while (pos < s.size() && std::isdigit(static_cast<unsigned char>(s[pos]))) ++pos;
        }
        if (pos < s.size() && (s[pos] == 'e' || s[pos] == 'E')) {
            ++pos;
            if (pos < s.size() && (s[pos] == '+' || s[pos] == '-')) ++pos;
            if (pos >= s.size() || !std::isdigit(static_cast<unsigned char>(s[pos]))) return false;
            while (pos < s.size() && std::isdigit(static_cast<unsigned char>(s[pos]))) ++pos;
        }
        return true;
    }
    bool value(JVal &out) {
        if (++depth > 16) return false;
        ws();
        if (pos >= s.size()) return false;
        char c = s[pos];
        bool ok = false;
        if (c == '"') {
            out.type = JVal::Str;
            ok = str(out.str);
        } else if (c == '{') {
            out.type = JVal::Obj;
            ++pos;
            ws();
            ok = true;
            if (pos < s.size() && s[pos] == '}') { ++pos; }
            else {
                for (;;) {
                    ws();
                    string key;
                    if (!str(key)) { ok = false; break; }
                    ws();
                    if (pos >= s.size() || s[pos] != ':') { ok = false; break; }
                    ++pos;
                    JVal v;
                    if (!value(v)) { ok = false; break; }
                    if (out.obj.size() > 256 && !out.obj.contains(key)) { ok = false; break; }
                    out.obj[std::move(key)] = std::move(v);
                    ws();
                    if (pos < s.size() && s[pos] == ',') { ++pos; continue; }
                    if (pos < s.size() && s[pos] == '}') { ++pos; break; }
                    ok = false;
                    break;
                }
            }
        } else if (c == '[') {
            out.type = JVal::Arr;
            ++pos;
            ws();
            ok = true;
            if (pos < s.size() && s[pos] == ']') { ++pos; }
            else {
                for (;;) {
                    JVal v;
                    if (!value(v)) { ok = false; break; }
                    if (out.arr.size() >= 4096) { ok = false; break; }
                    out.arr.push_back(std::move(v));
                    ws();
                    if (pos < s.size() && s[pos] == ',') { ++pos; continue; }
                    if (pos < s.size() && s[pos] == ']') { ++pos; break; }
                    ok = false;
                    break;
                }
            }
        } else if (c == 't' && s.compare(pos, 4, "true") == 0) {
            out.type = JVal::Bool; pos += 4; ok = true;
        } else if (c == 'f' && s.compare(pos, 5, "false") == 0) {
            out.type = JVal::Bool; pos += 5; ok = true;
        } else if (c == 'n' && s.compare(pos, 4, "null") == 0) {
            out.type = JVal::Null; pos += 4; ok = true;
        } else if (c == '-' || std::isdigit(static_cast<unsigned char>(c))) {
            out.type = JVal::Num; ok = num();
        }
        --depth;
        return ok;
    }
public:
    explicit JsonParser(const string &input) : s(input) {}
    bool parse(JVal &out) {
        if (!value(out)) return false;
        ws();
        return pos == s.size();
    }
};

string translateJsonEscape(const string &in) {
    string out;
    out.reserve(in.size() + 16);
    for (unsigned char c : in) {
        switch (c) {
        case '"': out += "\\\""; break;
        case '\\': out += "\\\\"; break;
        case '\b': out += "\\b"; break;
        case '\f': out += "\\f"; break;
        case '\n': out += "\\n"; break;
        case '\r': out += "\\r"; break;
        case '\t': out += "\\t"; break;
        default:
            if (c < 0x20) {
                char buf[8];
                std::snprintf(buf, sizeof(buf), "\\u%04x", unsigned(c));
                out += buf;
            } else out.push_back(char(c));
        }
    }
    return out;
}

wstring httpErrorForWinHttp(DWORD err) {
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
        return L"翻译服务器响应超时。";
    case ERROR_WINHTTP_NAME_NOT_RESOLVED:
        return L"无法解析翻译服务器域名。";
    case ERROR_WINHTTP_CANNOT_CONNECT:
    case ERROR_WINHTTP_CONNECTION_ERROR:
        return L"无法连接到翻译服务器。";
    default:
        return L"翻译网络请求失败（错误码 " + std::to_wstring(err) + L"）。";
    }
}

struct WinHttpHandle {
    HINTERNET h = nullptr;
    ~WinHttpHandle() { if (h) WinHttpCloseHandle(h); }
};

string readHeaderUtf8(HINTERNET req, DWORD query) {
    DWORD bytes = 0;
    WinHttpQueryHeaders(req, query, nullptr, nullptr, &bytes, nullptr);
    if (GetLastError() == ERROR_WINHTTP_HEADER_NOT_FOUND) return {};
    if (bytes == 0 || bytes > 16384 || GetLastError() != ERROR_INSUFFICIENT_BUFFER) return {};
    vector<wchar_t> buf(bytes / sizeof(wchar_t) + 1, L'\0');
    if (!WinHttpQueryHeaders(req, query, nullptr, buf.data(), &bytes, nullptr)) return {};
    return utf8(wstring(buf.data()));
}

wstring primarySense(const wstring &s) {
    size_t cut = s.find_first_of(L"；;");
    return trimW(cut == wstring::npos ? s : s.substr(0, cut));
}

void writeAtomicCfg(const fs::path &dest, const string &text) {
    std::error_code ec;
    fs::create_directories(dest.parent_path(), ec);
    auto tmp = dest;
    tmp += L".tmp";
    {
        std::ofstream out(tmp, std::ios::binary | std::ios::trunc);
        if (!out) return;
        out.write(text.data(), std::streamsize(text.size()));
        out.flush();
        if (!out) return;
    }
    MoveFileExW(tmp.c_str(), dest.c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH);
}
} // namespace

bool validateTranslateEndpoint(const wstring &rawUrl, bool allowLoopbackHttp,
                               string &normalizedUtf8, string &originUtf8, wstring &errorOut) {
    normalizedUtf8.clear();
    originUtf8.clear();
    errorOut.clear();
    string s = utf8(trimW(rawUrl));
    if (s.empty() || !isValidUtf8Strict(s)) {
        errorOut = L"请输入有效的 LibreTranslate 兼容端点 URL。";
        return false;
    }
    ParsedEndpoint pe;
    if (!parseEndpoint(s, allowLoopbackHttp, pe, errorOut)) return false;
    normalizedUtf8 = pe.normalized;
    originUtf8 = pe.origin;
    return true;
}

bool OfflineDictionary::load(const fs::path &file) {
    entries.clear();
    loadError.clear();
    std::ifstream in(file, std::ios::binary);
    if (!in) {
        loadError = L"未找到离线词典文件（assets/translate-offline.tsv）。";
        return false;
    }
    string line;
    size_t lineCount = 0;
    while (std::getline(in, line)) {
        if (++lineCount > 20000) break;
        if (!line.empty() && line.back() == '\r') line.pop_back();
        if (line.empty() || line[0] == '#') continue;
        auto tab = line.find('\t');
        if (tab == string::npos) continue;
        auto enPart = line.substr(0, tab);
        auto zhPart = line.substr(tab + 1);
        wstring en = trimW(fromUTF8(enPart.c_str()));
        wstring zh = trimW(fromUTF8(zhPart.c_str()));
        if (en.empty() || zh.empty() || entries.size() >= 8000) continue;
        Entry e;
        e.en = en;
        e.zh = zh;
        e.zhPrimary = primarySense(zh);
        e.enPrimary = primarySense(en);
        if (e.zhPrimary.empty()) e.zhPrimary = zh;
        if (e.enPrimary.empty()) e.enPrimary = en;
        entries.push_back(std::move(e));
    }
    if (entries.empty()) {
        loadError = L"离线词典文件为空或格式无效。";
        return false;
    }
    return true;
}

bool OfflineDictionary::translate(const wstring &text, const wstring &sourceCode,
                                  const wstring &targetCode, wstring &result, wstring &note,
                                  wstring &errorOut) const {
    result.clear();
    note.clear();
    errorOut.clear();
    if (entries.empty()) {
        errorOut = loadError.empty() ? L"离线词典尚未加载。" : loadError;
        return false;
    }
    if (sourceCode == targetCode && sourceCode != L"auto") {
        errorOut = L"源语言与目标语言相同。";
        return false;
    }
    if (targetCode != L"zh" && targetCode != L"en") {
        errorOut = L"离线词典仅支持简体中文与 English 互译；其他语言请切换到在线 LibreTranslate。";
        return false;
    }
    if (targetCode == L"zh" && sourceCode != L"auto" && sourceCode != L"en") {
        errorOut = L"离线词典仅支持从 English 翻译到简体中文。";
        return false;
    }
    if (targetCode == L"en" && sourceCode != L"auto" && sourceCode != L"zh") {
        errorOut = L"离线词典仅支持从简体中文翻译到 English。";
        return false;
    }
    const wstring trimmed = trimW(text);
    if (trimmed.empty()) { errorOut = L"没有可翻译的文字。"; return false; }

    size_t hits = 0, misses = 0;
    if (targetCode == L"zh") {
        if (sourceCode == L"auto" && !hasAsciiAlpha(trimmed) && hasCjk(trimmed)) {
            result = text;
            note = L"离线词典：文本已主要包含中文，未发现可翻译的英文词条。";
            return true;
        }
        // Exact dictionary lookup keeps all senses.
        wstring lowerTrim;
        lowerTrim.reserve(trimmed.size());
        for (wchar_t c : trimmed) lowerTrim.push_back(lowerAscii(c));
        for (const auto &e : entries) {
            wstring le;
            le.reserve(e.en.size());
            for (wchar_t c : e.en) le.push_back(lowerAscii(c));
            if (le == lowerTrim) {
                result = e.zh;
                note = L"离线词典（CC0 词库，未联网）：精确词条。";
                return true;
            }
        }
        struct Phrase { wstring key, value; };
        vector<Phrase> phrases;
        phrases.reserve(entries.size());
        for (const auto &e : entries) {
            wstring k;
            for (wchar_t c : e.en) k.push_back(lowerAscii(c));
            phrases.push_back({std::move(k), e.zhPrimary});
        }
        std::sort(phrases.begin(), phrases.end(), [](const Phrase &a, const Phrase &b) {
            return a.key.size() > b.key.size();
        });
        wstring lower = lowerTrim;
        result.clear();
        result.reserve(text.size() * 2);
        for (size_t i = 0; i < lower.size();) {
            if (asciiAlnum(lower[i]) && (i == 0 || !asciiAlnum(lower[i - 1]))) {
                bool matched = false;
                for (const auto &ph : phrases) {
                    if (ph.key.empty() || i + ph.key.size() > lower.size()) continue;
                    if (lower.compare(i, ph.key.size(), ph.key) != 0) continue;
                    size_t end = i + ph.key.size();
                    if (end < lower.size() && asciiAlnum(lower[end])) continue;
                    result += ph.value;
                    i = end;
                    ++hits;
                    matched = true;
                    break;
                }
                if (matched) continue;
                ++misses;
            }
            result.push_back(lower[i] == 0 ? L' ' : text[i]);
            ++i;
        }
    } else {
        struct Phrase { wstring key, value; };
        vector<Phrase> phrases;
        for (const auto &e : entries) {
            size_t start = 0;
            while (start <= e.zh.size()) {
                size_t cut = e.zh.find_first_of(L"；;", start);
                wstring part = trimW(cut == wstring::npos ? e.zh.substr(start) : e.zh.substr(start, cut - start));
                if (!part.empty()) phrases.push_back({part, e.enPrimary});
                if (cut == wstring::npos) break;
                start = cut + 1;
            }
        }
        std::sort(phrases.begin(), phrases.end(), [](const Phrase &a, const Phrase &b) {
            return a.key.size() > b.key.size();
        });
        result.clear();
        result.reserve(text.size() * 2);
        bool sawWord = false;
        for (size_t i = 0; i < text.size();) {
            bool matched = false;
            for (const auto &ph : phrases) {
                if (ph.key.empty() || i + ph.key.size() > text.size()) continue;
                if (text.compare(i, ph.key.size(), ph.key) != 0) continue;
                if (sawWord && !result.empty() && asciiAlnum(result.back())) result.push_back(L' ');
                result += ph.value;
                i += ph.key.size();
                ++hits;
                sawWord = true;
                matched = true;
                break;
            }
            if (matched) continue;
            wchar_t c = text[i];
            if (c >= 0x2E80 && c <= 0x9FFF) ++misses;
            if (asciiAlnum(c) && sawWord && !result.empty() && asciiAlnum(result.back())) result.push_back(L' ');
            result.push_back(c);
            if (asciiAlnum(c)) sawWord = true;
            ++i;
        }
    }
    if (result.empty()) result = text;
    note = L"离线词典（CC0 词库，未联网）：命中 " + std::to_wstring(hits) + L" 个词条";
    if (misses) note += L"，" + std::to_wstring(misses) + L" 处未收录已保留原文";
    note += L"。";
    return true;
}

bool libreTranslateRequest(const string &normalizedEndpoint, const string &sourceCode,
                           const string &targetCode, const string &textUtf8,
                           const string &apiKey, bool allowLoopbackHttp,
                           std::atomic<bool> *cancel, TranslateOutcome &out,
                           unsigned timeoutMs) {
    out = TranslateOutcome{};
    auto isCancelled = [&]() { return cancel && cancel->load(std::memory_order_relaxed); };
    auto markCancelled = [&]() {
        out.ok = false;
        out.cancelled = true;
        out.error = L"翻译请求已取消。";
        return false;
    };
    if (isCancelled()) return markCancelled();
    ParsedEndpoint pe;
    wstring perr;
    if (!parseEndpoint(normalizedEndpoint, allowLoopbackHttp, pe, perr)) {
        out.error = perr;
        return false;
    }
    if (textUtf8.empty()) { out.error = L"没有可发送的文本。"; return false; }
    if (textUtf8.size() > 24000) { out.error = L"选中的文字过长（最多约 5000 字），请分段翻译。"; return false; }
    if (sourceCode.empty() || targetCode.empty()) { out.error = L"请选择源语言和目标语言。"; return false; }

    string body = "{\"q\":\"" + translateJsonEscape(textUtf8) + "\",\"source\":\"" + translateJsonEscape(sourceCode) +
                  "\",\"target\":\"" + translateJsonEscape(targetCode) + "\",\"format\":\"text\"";
    if (!apiKey.empty()) body += ",\"api_key\":\"" + translateJsonEscape(apiKey) + "\"";
    body += "}";
    if (body.size() > 128u * 1024u) {
        secureWipe(body);
        out.error = L"待翻译文本超出请求大小上限。";
        return false;
    }

    WinHttpHandle session, conn, req;
    session.h = WinHttpOpen(L"EXReader-Desktop/2.0", WINHTTP_ACCESS_TYPE_NO_PROXY,
                            WINHTTP_NO_PROXY_NAME, WINHTTP_NO_PROXY_BYPASS, 0);
    if (!session.h) {
        secureWipe(body);
        out.error = httpErrorForWinHttp(GetLastError());
        return false;
    }
    int slowTimeout = int(std::clamp<unsigned>(timeoutMs ? timeoutMs : 15000u, 2000u, 60000u));
    WinHttpSetTimeouts(session.h, std::min(5000, slowTimeout), std::min(8000, slowTimeout),
                       std::min(10000, slowTimeout), slowTimeout);
    wstring hostW = fromUTF8(pe.host.c_str());
    wstring pathW = fromUTF8(pe.path.c_str());
    conn.h = WinHttpConnect(session.h, hostW.c_str(), INTERNET_PORT(pe.port), 0);
    if (!conn.h) {
        secureWipe(body);
        if (isCancelled()) return markCancelled();
        out.error = httpErrorForWinHttp(GetLastError());
        return false;
    }
    DWORD reqFlags = WINHTTP_FLAG_ESCAPE_DISABLE | (pe.secure ? WINHTTP_FLAG_SECURE : 0);
    req.h = WinHttpOpenRequest(conn.h, L"POST", pathW.c_str(), nullptr,
                               WINHTTP_NO_REFERER, WINHTTP_DEFAULT_ACCEPT_TYPES, reqFlags);
    if (!req.h) {
        secureWipe(body);
        if (isCancelled()) return markCancelled();
        out.error = httpErrorForWinHttp(GetLastError());
        return false;
    }
    DWORD disable = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
    if (!WinHttpSetOption(req.h, WINHTTP_OPTION_DISABLE_FEATURE, &disable, sizeof(disable))) {
        secureWipe(body);
        out.error = L"无法配置安全的翻译请求选项。";
        return false;
    }
    // TLS validation always uses the Windows trust store and hostname checks;
    // no SECURITY_FLAG_IGNORE_* option is ever set.
    wstring headers = L"Content-Type: application/json; charset=utf-8\r\n"
                      L"Accept: application/json\r\n"
                      L"Accept-Encoding: identity\r\n";
    if (isCancelled()) { secureWipe(body); return markCancelled(); }
    BOOL sent = WinHttpSendRequest(req.h, headers.c_str(), DWORD(-1L), body.data(),
                                   DWORD(body.size()), DWORD(body.size()), 0);
    secureWipe(body);
    SecureZeroMemory(headers.data(), headers.size() * sizeof(wchar_t));
    headers.clear();
    if (!sent) {
        if (isCancelled()) return markCancelled();
        out.error = httpErrorForWinHttp(GetLastError());
        return false;
    }
    if (isCancelled()) return markCancelled();
    if (!WinHttpReceiveResponse(req.h, nullptr)) {
        if (isCancelled()) return markCancelled();
        out.error = httpErrorForWinHttp(GetLastError());
        return false;
    }
    DWORD status = 0, statusLen = sizeof(status);
    if (!WinHttpQueryHeaders(req.h, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                             nullptr, &status, &statusLen, nullptr)) {
        out.error = L"翻译服务器响应缺少 HTTP 状态码。";
        return false;
    }
    if (status == 301 || status == 302 || status == 303 || status == 307 || status == 308 ||
        (status >= 300 && status < 400)) {
        out.error = L"翻译服务器返回重定向（HTTP " + std::to_wstring(status) + L"），出于安全原因已拒绝跟随。";
        return false;
    }
    string lenStr = readHeaderUtf8(req.h, WINHTTP_QUERY_CONTENT_LENGTH);
    if (!lenStr.empty()) {
        uint64_t declared = 0;
        for (char c : lenStr) {
            if (c < '0' || c > '9') break;
            declared = declared * 10 + uint64_t(c - '0');
            if (declared > maxTranslateResponseBytes) {
                out.error = L"翻译服务器响应超出安全大小上限（1 MiB）。";
                return false;
            }
        }
    }
    string respBody;
    char buf[32768];
    for (;;) {
        if (isCancelled()) return markCancelled();
        DWORD got = 0;
        if (!WinHttpReadData(req.h, buf, sizeof(buf), &got)) {
            if (isCancelled()) return markCancelled();
            out.error = httpErrorForWinHttp(GetLastError());
            return false;
        }
        if (got == 0) break;
        if (got > maxTranslateResponseBytes - respBody.size()) {
            out.error = L"翻译服务器响应超出安全大小上限（1 MiB）。";
            return false;
        }
        respBody.append(buf, got);
    }
    if (isCancelled()) return markCancelled();
    if (status == 401 || status == 403) {
        out.error = L"翻译服务拒绝了请求（HTTP " + std::to_wstring(status) + L"），请检查 API 密钥或服务端配置。";
        return false;
    }
    if (status == 429) {
        out.error = L"翻译服务请求过于频繁（HTTP 429），请稍后再试。";
        return false;
    }
    if (status == 400) {
        out.error = L"翻译服务无法处理该请求（HTTP 400），请检查语言选择或文本长度。";
        return false;
    }
    if (status >= 500) {
        out.error = L"翻译服务器暂时不可用（HTTP " + std::to_wstring(status) + L"）。";
        return false;
    }
    if (status != 200) {
        out.error = L"翻译服务返回异常状态（HTTP " + std::to_wstring(status) + L"）。";
        return false;
    }
    JVal root;
    JsonParser parser(respBody);
    if (!parser.parse(root) || root.type != JVal::Obj) {
        out.error = L"翻译服务器返回了无法解析的响应。";
        return false;
    }
    auto it = root.obj.find("translatedText");
    if (it != root.obj.end() && it->second.type == JVal::Str) {
        out.result = fromUTF8(it->second.str.c_str());
        if (out.result.empty()) {
            out.error = L"翻译服务返回了空译文。";
            return false;
        }
        out.ok = true;
        return true;
    }
    auto errIt = root.obj.find("error");
    if (errIt != root.obj.end() && errIt->second.type == JVal::Str) {
        wstring detail = oneLine(fromUTF8(errIt->second.str.c_str()), 160);
        out.error = detail.empty() ? L"翻译服务返回了错误。" : L"翻译服务返回错误：" + detail;
    } else {
        out.error = L"翻译服务响应缺少 translatedText 字段。";
    }
    return false;
}

TranslationWorker::TranslationWorker(HWND notify) : window(notify), thread(&TranslationWorker::run, this) {}

TranslationWorker::~TranslationWorker() {
    {
        std::lock_guard hold(gate);
        stopping = true;
        cancelFlag.store(true);
    }
    cv.notify_all();
    if (thread.joinable()) thread.join();
}

u64 TranslationWorker::start(const string &endpoint, const string &source, const string &target,
                             const string &textUtf8, const string &apiKey, bool allowLoopbackHttp) {
    std::lock_guard hold(gate);
    if (stopping || busyFlag.load() || pending) return 0;
    Job j;
    j.generation = ++genSeq;
    j.endpoint = endpoint;
    j.source = source;
    j.target = target;
    j.text = textUtf8;
    j.apiKey = apiKey;
    j.allowLoopbackHttp = allowLoopbackHttp;
    pending = std::move(j);
    cancelFlag.store(false);
    busyFlag.store(true);
    cv.notify_all();
    return genSeq;
}

void TranslationWorker::run() {
    std::unique_lock lock(gate);
    for (;;) {
        cv.wait(lock, [&] { return stopping || pending.has_value(); });
        if (stopping) {
            if (pending) {
                secureWipe(pending->apiKey);
                secureWipe(pending->text);
                pending.reset();
            }
            busyFlag.store(false);
            break;
        }
        if (!pending) continue;
        Job job = std::move(*pending);
        pending.reset();
        lock.unlock();
        TranslateOutcome outcome;
        libreTranslateRequest(job.endpoint, job.source, job.target, job.text, job.apiKey,
                              job.allowLoopbackHttp, &cancelFlag, outcome);
        secureWipe(job.apiKey);
        secureWipe(job.text);
        {
            std::lock_guard hold2(gate);
            results.push_back({job.generation, std::move(outcome)});
            busyFlag.store(false);
        }
        cv.notify_all();
        if (window) PostMessageW(window, TranslateNotifyMessage, 0, 0);
        lock.lock();
    }
}

void TranslationWorker::take(std::deque<TranslateWorkerResult> &out) {
    std::lock_guard hold(gate);
    while (!results.empty()) { out.push_back(std::move(results.front())); results.pop_front(); }
}

bool TranslationWorker::waitIdle(unsigned timeoutMs) {
    std::unique_lock lock(gate);
    return cv.wait_for(lock, std::chrono::milliseconds(timeoutMs),
                       [&] { return !busyFlag.load() && !pending.has_value(); });
}

void TranslateStore::load() {
    config = TranslateConfig{};
    std::ifstream in(configPath(), std::ios::binary);
    if (in) {
        string line;
        while (std::getline(in, line)) {
            if (!line.empty() && line.back() == '\r') line.pop_back();
            auto eq = line.find('=');
            if (eq == string::npos) continue;
            string key = trimA(line.substr(0, eq));
            string val = line.substr(eq + 1);
            if (key == "endpoint") config.endpoint = fromUTF8(val.c_str());
            else if (key == "source") config.sourceLang = std::clamp(atoi(val.c_str()), 0, translateLanguageCount - 1);
            else if (key == "target") config.targetLang = std::clamp(atoi(val.c_str()), 1, translateLanguageCount - 1);
            else if (key == "account") config.accountId = trimA(val);
            else if (key == "has_key") config.hasStoredKey = val == "1" || val == "true";
        }
    }
    if (config.targetLang == 0) config.targetLang = 1;
    if (config.accountId.empty() || !isValidUuidLower(config.accountId)) config.accountId = randomUuidLower();
}

bool TranslateStore::save() const {
    std::ostringstream out;
    out << "version=1\n";
    wstring ep = config.endpoint;
    for (auto &c : ep) if (c == L'\r' || c == L'\n') c = L' ';
    out << "endpoint=" << utf8(ep) << "\n";
    out << "source=" << std::clamp(config.sourceLang, 0, translateLanguageCount - 1) << "\n";
    out << "target=" << std::clamp(config.targetLang, 1, translateLanguageCount - 1) << "\n";
    out << "account=" << config.accountId << "\n";
    out << "has_key=" << (config.hasStoredKey ? 1 : 0) << "\n";
    writeAtomicCfg(configPath(), out.str());
    std::ifstream verify(configPath(), std::ios::binary);
    return bool(verify);
}

bool translateCredPut(const string &accountId, const string &normalizedEndpoint,
                      const string &key, DWORD *errOut) {
    if (accountId.empty() || normalizedEndpoint.empty() || key.empty()) return false;
    return syncCredPutBound(accountId, normalizedEndpoint, "translate", key, errOut) == CredStatus::Ok;
}
bool translateCredGet(const string &accountId, const string &normalizedEndpoint,
                      string &keyOut, DWORD *errOut) {
    keyOut.clear();
    if (accountId.empty() || normalizedEndpoint.empty()) return false;
    return syncCredGetBound(accountId, normalizedEndpoint, "translate", keyOut, errOut) == CredStatus::Ok;
}
bool translateCredDelete(const string &accountId, DWORD *errOut) {
    if (accountId.empty()) return false;
    return syncCredDelete(accountId, errOut);
}

wstring translateLanguageName(int index) {
    if (index < 0 || index >= translateLanguageCount) return L"未知";
    return translateLanguages[index].name;
}
string translateLanguageCode(int index) {
    if (index < 0 || index >= translateLanguageCount) return "auto";
    return translateLanguages[index].code;
}
} // namespace desk
