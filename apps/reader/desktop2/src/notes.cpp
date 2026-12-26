// SPDX-License-Identifier: MIT
#include "notes.h"
#include <objbase.h>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cwctype>
#include <sstream>

namespace desk {

std::atomic<u64> AnnotationStore::tempSeq{1};

namespace {
constexpr NotePaletteEntry kColors[] = {
    {NoteColor::Yellow, L"琥珀黄", "yellow", 0xf6d25bu, 0.36f, 0xe8b93au, 0.30f, 0xc99614u, "#F6D25B"},
    {NoteColor::Green,  L"青柠绿", "green",  0x7fd18bu, 0.34f, 0x5cb86au, 0.28f, 0x2e8c41u, "#7FD18B"},
    {NoteColor::Blue,   L"天空蓝", "blue",   0x79b8f7u, 0.34f, 0x4f92d9u, 0.30f, 0x2a6fb8u, "#79B8F7"},
    {NoteColor::Pink,   L"珊瑚粉", "pink",   0xf59ab3u, 0.36f, 0xd66d8cu, 0.30f, 0xb84768u, "#F59AB3"},
    {NoteColor::Purple, L"薰衣草", "purple", 0xc3a0f5u, 0.34f, 0x9b74d6u, 0.30f, 0x734ab0u, "#C3A0F5"},
};

bool atomicWriteUtf8(const fs::path &dest, const string &content, u64 seq, wstring *errOut) {
    try {
        if (dest.has_parent_path()) fs::create_directories(dest.parent_path());
        auto temp = dest.parent_path() /
            (dest.stem().wstring() + L"-" + to_wstring(GetCurrentProcessId()) +
             L"-" + to_wstring(seq) + L".tmp");
        {
            std::ofstream s(temp, std::ios::binary | std::ios::trunc);
            if (!s) {
                if (errOut) *errOut = L"无法创建临时文件，请检查写入权限。";
                return false;
            }
            if (!content.empty()) s.write(content.data(), std::streamsize(content.size()));
            s.flush();
            s.close();
            if (!s) {
                DeleteFileW(temp.c_str());
                if (errOut) *errOut = L"写入文件失败，请检查磁盘空间。";
                return false;
            }
        }
        if (!MoveFileExW(temp.c_str(), dest.c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) {
            DeleteFileW(temp.c_str());
            if (errOut) *errOut = L"保存目标文件失败，请确认文件未被其他程序占用。";
            return false;
        }
        return true;
    } catch (...) {
        if (errOut) *errOut = L"写入文件时发生异常。";
        return false;
    }
}

void appendUtf8CodePoint(string &out, uint32_t cp) {
    if (cp <= 0x7fu) {
        out.push_back(char(cp));
    } else if (cp <= 0x7ffu) {
        out.push_back(char(0xc0u | (cp >> 6)));
        out.push_back(char(0x80u | (cp & 0x3fu)));
    } else if (cp <= 0xffffu) {
        out.push_back(char(0xe0u | (cp >> 12)));
        out.push_back(char(0x80u | ((cp >> 6) & 0x3fu)));
        out.push_back(char(0x80u | (cp & 0x3fu)));
    } else if (cp <= 0x10ffffu) {
        out.push_back(char(0xf0u | (cp >> 18)));
        out.push_back(char(0x80u | ((cp >> 12) & 0x3fu)));
        out.push_back(char(0x80u | ((cp >> 6) & 0x3fu)));
        out.push_back(char(0x80u | (cp & 0x3fu)));
    }
}

class JsonParser {
    const string &src;
    size_t pos = 0;
    string err;
    static constexpr int maxDepth = 32;

    void skipWs() {
        while (pos < src.size()) {
            char c = src[pos];
            if (c == ' ' || c == '\t' || c == '\r' || c == '\n') ++pos;
            else break;
        }
    }
    bool fail(const string &msg) {
        if (err.empty()) err = msg;
        return false;
    }
    bool parseHex4(uint32_t &out) {
        if (pos + 4 > src.size()) return fail("truncated unicode escape");
        uint32_t v = 0;
        for (int i = 0; i < 4; ++i) {
            char c = src[pos++];
            v <<= 4;
            if (c >= '0' && c <= '9') v |= uint32_t(c - '0');
            else if (c >= 'a' && c <= 'f') v |= uint32_t(c - 'a' + 10);
            else if (c >= 'A' && c <= 'F') v |= uint32_t(c - 'A' + 10);
            else return fail("invalid hex escape");
        }
        out = v;
        return true;
    }
    bool parseString(string &out) {
        if (pos >= src.size() || src[pos] != '"') return fail("expected string");
        ++pos;
        out.clear();
        while (pos < src.size()) {
            unsigned char c = static_cast<unsigned char>(src[pos++]);
            if (c == '"') return true;
            if (c < 0x20u) return fail("unescaped control character in string");
            if (c == '\\') {
                if (pos >= src.size()) return fail("truncated escape");
                char e = src[pos++];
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
                    uint32_t cp = 0;
                    if (!parseHex4(cp)) return false;
                    if (cp >= 0xd800u && cp <= 0xdbffu) {
                        if (pos + 2 > src.size() || src[pos] != '\\' || src[pos + 1] != 'u')
                            return fail("unpaired high surrogate");
                        pos += 2;
                        uint32_t low = 0;
                        if (!parseHex4(low) || low < 0xdc00u || low > 0xdfffu)
                            return fail("invalid low surrogate");
                        cp = 0x10000u + (((cp - 0xd800u) << 10) | (low - 0xdc00u));
                    } else if (cp >= 0xdc00u && cp <= 0xdfffu) {
                        return fail("unexpected low surrogate");
                    }
                    appendUtf8CodePoint(out, cp);
                    break;
                }
                default: return fail("invalid escape sequence");
                }
            } else {
                out.push_back(char(c));
            }
        }
        return fail("unterminated string");
    }
    bool parseNumber(double &out) {
        size_t start = pos;
        if (pos < src.size() && src[pos] == '-') ++pos;
        if (pos >= src.size()) return fail("invalid number");
        if (src[pos] == '0') ++pos;
        else if (src[pos] >= '1' && src[pos] <= '9') {
            while (pos < src.size() && src[pos] >= '0' && src[pos] <= '9') ++pos;
        } else return fail("invalid number");
        if (pos < src.size() && src[pos] == '.') {
            ++pos;
            if (pos >= src.size() || src[pos] < '0' || src[pos] > '9') return fail("invalid fraction");
            while (pos < src.size() && src[pos] >= '0' && src[pos] <= '9') ++pos;
        }
        if (pos < src.size() && (src[pos] == 'e' || src[pos] == 'E')) {
            ++pos;
            if (pos < src.size() && (src[pos] == '+' || src[pos] == '-')) ++pos;
            if (pos >= src.size() || src[pos] < '0' || src[pos] > '9') return fail("invalid exponent");
            while (pos < src.size() && src[pos] >= '0' && src[pos] <= '9') ++pos;
        }
        string token = src.substr(start, pos - start);
        char *endPtr = nullptr;
        out = std::strtod(token.c_str(), &endPtr);
        if (endPtr != token.c_str() + token.size() || !std::isfinite(out))
            return fail("number out of range");
        return true;
    }
    bool parseValue(JsonVal &val, int depth) {
        if (depth > maxDepth) return fail("nesting too deep");
        skipWs();
        if (pos >= src.size()) return fail("unexpected end of JSON");
        char c = src[pos];
        if (c == 'n') {
            if (src.compare(pos, 4, "null") != 0) return fail("invalid literal");
            pos += 4; val.type = JsonVal::Type::Null; return true;
        }
        if (c == 't') {
            if (src.compare(pos, 4, "true") != 0) return fail("invalid literal");
            pos += 4; val.type = JsonVal::Type::Bool; val.b = true; return true;
        }
        if (c == 'f') {
            if (src.compare(pos, 5, "false") != 0) return fail("invalid literal");
            pos += 5; val.type = JsonVal::Type::Bool; val.b = false; return true;
        }
        if (c == '"') {
            val.type = JsonVal::Type::String;
            return parseString(val.str);
        }
        if (c == '-' || (c >= '0' && c <= '9')) {
            val.type = JsonVal::Type::Number;
            return parseNumber(val.num);
        }
        if (c == '[') {
            ++pos;
            val.type = JsonVal::Type::Array;
            skipWs();
            if (pos < src.size() && src[pos] == ']') { ++pos; return true; }
            while (true) {
                JsonVal elem;
                if (!parseValue(elem, depth + 1)) return false;
                val.arr.push_back(std::move(elem));
                skipWs();
                if (pos >= src.size()) return fail("unterminated array");
                if (src[pos] == ']') { ++pos; return true; }
                if (src[pos] != ',') return fail("expected comma in array");
                ++pos;
            }
        }
        if (c == '{') {
            ++pos;
            val.type = JsonVal::Type::Object;
            skipWs();
            if (pos < src.size() && src[pos] == '}') { ++pos; return true; }
            while (true) {
                skipWs();
                string key;
                if (!parseString(key)) return false;
                skipWs();
                if (pos >= src.size() || src[pos] != ':') return fail("expected colon in object");
                ++pos;
                JsonVal elem;
                if (!parseValue(elem, depth + 1)) return false;
                val.obj.emplace_back(std::move(key), std::move(elem));
                skipWs();
                if (pos >= src.size()) return fail("unterminated object");
                if (src[pos] == '}') { ++pos; return true; }
                if (src[pos] != ',') return fail("expected comma in object");
                ++pos;
            }
        }
        return fail("unexpected character in JSON");
    }
public:
    explicit JsonParser(const string &s) : src(s) {}
    bool run(JsonVal &out, string *errOut) {
        if (src.size() >= 3 && uchar(src[0]) == 0xef && uchar(src[1]) == 0xbb && uchar(src[2]) == 0xbf)
            pos = 3;
        if (!parseValue(out, 0)) {
            if (errOut) *errOut = err;
            return false;
        }
        skipWs();
        if (pos != src.size()) {
            fail("trailing content after JSON root");
            if (errOut) *errOut = err;
            return false;
        }
        return true;
    }
};

string normalizeNewlines(const wstring &raw) {
    string s = utf8(raw);
    string out;
    out.reserve(s.size());
    for (size_t i = 0; i < s.size(); ++i) {
        if (s[i] == '\r') {
            out.push_back('\n');
            if (i + 1 < s.size() && s[i + 1] == '\n') ++i;
        } else {
            out.push_back(s[i]);
        }
    }
    return out;
}

string formatBlockquote(const wstring &text) {
    string norm = normalizeNewlines(text);
    if (norm.empty()) return "";
    string out = "> ";
    for (size_t i = 0; i < norm.size(); ++i) {
        char c = norm[i];
        if (c == '\n') out += "\n> ";
        else out.push_back(c);
    }
    return out;
}

string chapterOfPage(const Book &book, int page) {
    string best;
    int bestPage = -1;
    for (const auto &c : book.chapters) {
        if (c.page >= 0 && c.page <= page && c.page >= bestPage) {
            bestPage = c.page;
            best = utf8(c.title);
        }
    }
    return best;
}

wstring clampLen(wstring s, size_t limit) {
    if (s.size() <= limit) return s;
    if (limit > 0 && IS_HIGH_SURROGATE(s[limit - 1])) --limit;
    s.resize(limit);
    return s;
}

string serializeAnnotation(const Annotation &a, bool redactQuote, bool includeBookMeta) {
    std::ostringstream os;
    os << "    {\n";
    os << "      \"id\": " << jsonEscape(a.id) << ",\n";
    os << "      \"revision\": " << a.revision << ",\n";
    os << "      \"createdAt\": " << a.createdAt << ",\n";
    os << "      \"updatedAt\": " << a.updatedAt << ",\n";
    if (includeBookMeta) {
        os << "      \"bookKey\": " << jsonEscape(a.bookKey) << ",\n";
        if (!a.legacyKey) os << "      \"exactKey\": true,\n";
        os << "      \"fileName\": " << jsonEscape(a.fileName) << ",\n";
        os << "      \"docTitle\": " << jsonEscape(a.docTitle) << ",\n";
        os << "      \"docSize\": " << a.docSize << ",\n";
    }
    const auto &ci = noteColorInfo(a.color);
    os << "      \"kind\": " << jsonEscape(string(a.kind == NoteKind::PageNote ? "page_note" : "highlight")) << ",\n";
    os << "      \"color\": " << jsonEscape(string(ci.slug)) << ",\n";
    os << "      \"colorHex\": " << jsonEscape(string(ci.hex)) << ",\n";
    os << "      \"isFlow\": " << (a.isFlow ? "true" : "false") << ",\n";
    os << "      \"page\": " << a.page << ",\n";
    os << "      \"endPage\": " << a.endPage << ",\n";
    os << "      \"pageLabel\": " << jsonEscape(a.pageLabel) << ",\n";
    os << "      \"chapter\": " << jsonEscape(a.chapter) << ",\n";
    os << "      \"part\": " << a.part << ",\n";
    os << "      \"byteStart\": " << a.byteStart << ",\n";
    os << "      \"byteEnd\": " << a.byteEnd << ",\n";
    os << "      \"charStart\": " << a.charStart << ",\n";
    os << "      \"charEnd\": " << a.charEnd << ",\n";
    bool hideQuote = redactQuote || a.quoteRedacted;
    os << "      \"quoteRedacted\": " << (hideQuote ? "true" : "false") << ",\n";
    os << "      \"quote\": " << jsonEscape(hideQuote ? wstring{} : a.quote) << ",\n";
    os << "      \"prefix\": " << jsonEscape(hideQuote ? wstring{} : a.prefix) << ",\n";
    os << "      \"suffix\": " << jsonEscape(hideQuote ? wstring{} : a.suffix) << ",\n";
    os << "      \"note\": " << jsonEscape(a.note) << ",\n";
    os << "      \"spans\": [";
    for (size_t i = 0; i < a.spans.size(); ++i) {
        const auto &sp = a.spans[i];
        if (i > 0) os << ", ";
        os << "{\"page\": " << sp.page;
        if (sp.part >= 0) {
            os << ", \"part\": " << sp.part
               << ", \"byteStart\": " << sp.byteStart
               << ", \"byteEnd\": " << sp.byteEnd;
        }
        os << ", \"charStart\": " << sp.charStart
           << ", \"charEnd\": " << sp.charEnd << ", \"rects\": [";
        for (size_t r = 0; r < sp.rects.size(); ++r) {
            const auto &rc = sp.rects[r];
            if (r > 0) os << ", ";
            char buf[160];
            std::snprintf(buf, sizeof(buf), "[%.3f, %.3f, %.3f, %.3f]",
                          double(rc.l), double(rc.t), double(rc.r), double(rc.b));
            os << buf;
        }
        os << "]}";
    }
    os << "]\n";
    os << "    }";
    return os.str();
}

// Keeps existing indices in `into` stable; the higher revision wins for a shared ID.
void mergeNotes(vector<Annotation> &into, vector<Annotation> extra) {
    std::map<wstring, size_t> byId;
    for (size_t i = 0; i < into.size(); ++i) byId.emplace(into[i].id, i);
    for (auto &a : extra) {
        auto [it, fresh] = byId.try_emplace(a.id, into.size());
        if (fresh) into.push_back(std::move(a));
        else if (a.revision > into[it->second].revision) into[it->second] = std::move(a);
    }
}

} // namespace

const NotePaletteEntry &noteColorInfo(NoteColor c) {
    int idx = int(c);
    if (idx < 0 || idx >= int(std::size(kColors))) return kColors[0];
    return kColors[idx];
}

NoteColor noteColorFromSlug(const string &slug) {
    for (const auto &e : kColors) {
        if (slug == e.slug) return e.id;
    }
    return NoteColor::Yellow;
}

wstring generateNoteId() {
    GUID g{};
    if (SUCCEEDED(CoCreateGuid(&g))) {
        wchar_t buf[64];
        std::swprintf(buf, 64, L"%08lx-%04x-%04x-%02x%02x-%02x%02x%02x%02x%02x%02x",
                      g.Data1, g.Data2, g.Data3,
                      g.Data4[0], g.Data4[1], g.Data4[2], g.Data4[3],
                      g.Data4[4], g.Data4[5], g.Data4[6], g.Data4[7]);
        return buf;
    }
    static std::atomic<u64> fallbackSeq{1};
    wchar_t buf[64];
    std::swprintf(buf, 64, L"note-%llu-%lu-%llu",
                  (unsigned long long)nowEpochMs(),
                  (unsigned long)GetCurrentProcessId(),
                  (unsigned long long)fallbackSeq.fetch_add(1));
    return buf;
}

u64 nowEpochMs() {
    using namespace std::chrono;
    return u64(duration_cast<milliseconds>(system_clock::now().time_since_epoch()).count());
}

wstring formatLocalTime(u64 epochMs) {
    if (!epochMs) return {};
    std::time_t tt = std::time_t(epochMs / 1000ull);
    std::tm tm{};
    if (localtime_s(&tm, &tt) != 0) return {};
    wchar_t buf[64];
    std::swprintf(buf, 64, L"%04d-%02d-%02d %02d:%02d",
                  tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday,
                  tm.tm_hour, tm.tm_min);
    return buf;
}

wstring sanitizeFileStem(const wstring &raw) {
    wstring out;
    out.reserve(raw.size());
    for (wchar_t ch : raw) {
        if (ch < 32 || ch == L'<' || ch == L'>' || ch == L':' || ch == L'"' ||
            ch == L'/' || ch == L'\\' || ch == L'|' || ch == L'?' || ch == L'*') {
            out.push_back(L'_');
        } else {
            out.push_back(ch);
        }
    }
    while (!out.empty() && (out.back() == L' ' || out.back() == L'.')) out.pop_back();
    if (out.empty()) out = L"EXReader";
    if (out.size() > 80) out.resize(80);
    return out;
}

wstring escapeMarkdownInline(const wstring &s) {
    wstring out;
    out.reserve(s.size());
    for (wchar_t ch : s) {
        if (ch == L'\\' || ch == L'*' || ch == L'_' || ch == L'[' || ch == L']' ||
            ch == L'`' || ch == L'<' || ch == L'>' || ch == L'#') {
            out.push_back(L'\\');
        }
        out.push_back(ch);
    }
    return out;
}

string jsonEscape(const string &utf8Str) {
    string out;
    out.reserve(utf8Str.size() + 2);
    out.push_back('"');
    for (unsigned char c : utf8Str) {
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
                char buf[8];
                std::snprintf(buf, sizeof(buf), "\\u%04x", unsigned(c));
                out += buf;
            } else {
                out.push_back(char(c));
            }
            break;
        }
    }
    out.push_back('"');
    return out;
}

string jsonEscape(const wstring &w) {
    return jsonEscape(utf8(w));
}

bool Annotation::touchesPage(int p) const {
    if (p < 0) return false;
    if (kind == NoteKind::PageNote) return page == p;
    if (page == p || (endPage >= page && p >= page && p <= endPage)) return true;
    for (const auto &sp : spans) {
        if (sp.page == p) return true;
    }
    return false;
}

vector<AnnotationSpan> Annotation::flowSpans() const {
    vector<AnnotationSpan> out;
    if (!isFlow) return out;
    for (const auto &sp : spans) {
        if (sp.part >= 0) out.push_back(sp);
    }
    if (out.empty() && part >= 0) {
        AnnotationSpan single;
        single.page = page;
        single.part = part;
        single.byteStart = byteStart;
        single.byteEnd = byteEnd;
        out.push_back(single);
    }
    return out;
}

const JsonVal *JsonVal::get(const string &key) const {
    if (type != Type::Object) return nullptr;
    for (const auto &[k, v] : obj) {
        if (k == key) return &v;
    }
    return nullptr;
}
string JsonVal::asString(const string &def) const { return type == Type::String ? str : def; }
wstring JsonVal::asWString(const wstring &def) const { return type == Type::String ? fromUTF8(str.data(), str.size()) : def; }
double JsonVal::asDouble(double def) const { return type == Type::Number ? num : def; }
int64_t JsonVal::asInt64(int64_t def) const { return type == Type::Number ? int64_t(num) : def; }
uint64_t JsonVal::asUInt64(uint64_t def) const { return type == Type::Number && num >= 0 ? uint64_t(num) : def; }
bool JsonVal::asBool(bool def) const { return type == Type::Bool ? b : def; }

bool parseJson(const string &input, JsonVal &out, string *error) {
    out = {};
    JsonParser p(input);
    return p.run(out, error);
}

wstring AnnotationStore::bookKeyFor(const fs::path &path) {
    if (path.empty()) return {};
    return pathKey(absolutePath(path).wstring());
}

void AnnotationStore::load() {
    items.clear();
    undoStack.clear();
    dirty = false;
    tooLarge = false;
    loadState = readStore(storePath(), items);
    vector<Annotation> pending;
    parkedState = readStore(parkedPath(), pending);
    parked = !pending.empty();
    if (parked) {
        mergeNotes(items, std::move(pending));
        dirty = true;
    }
}

NotesLoad AnnotationStore::readStore(const fs::path &p, vector<Annotation> &out) {
    string content;
    {
        // Win32 error codes separate "no file yet" from "a file we may not read right now".
        HANDLE raw = CreateFileW(p.c_str(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_DELETE, nullptr,
                                 OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
        if (raw == INVALID_HANDLE_VALUE) {
            DWORD code = GetLastError();
            return code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND
                ? NotesLoad::Missing : NotesLoad::Unreadable;
        }
        auto close = [](HANDLE h) { CloseHandle(h); };
        std::unique_ptr<void, decltype(close)> file(raw, close);
        LARGE_INTEGER sz{};
        if (!GetFileSizeEx(raw, &sz)) return NotesLoad::Unreadable;
        if (sz.QuadPart <= 0 || u64(sz.QuadPart) > maxAnnotationFileBytes) return NotesLoad::Corrupt;
        content.resize(size_t(sz.QuadPart));
        for (size_t done = 0; done < content.size();) {
            DWORD got = 0;
            if (!ReadFile(raw, content.data() + done, DWORD(content.size() - done), &got, nullptr) || !got)
                return NotesLoad::Unreadable;
            done += got;
        }
    }
    JsonVal root;
    if (!parseJson(content, root) || root.type != JsonVal::Type::Object) return NotesLoad::Corrupt;
    const auto *arr = root.get("annotations");
    if (!arr || arr->type != JsonVal::Type::Array) return NotesLoad::Corrupt;
    std::set<wstring> seenIds;
    for (const auto &elem : arr->arr) {
        if (elem.type != JsonVal::Type::Object) continue;
        Annotation a;
        if (auto *v = elem.get("id")) a.id = v->asWString();
        if (a.id.empty() || seenIds.contains(a.id)) a.id = generateNoteId();
        seenIds.insert(a.id);

        if (auto *v = elem.get("revision")) a.revision = max<u64>(1, v->asUInt64(1));
        if (auto *v = elem.get("createdAt")) a.createdAt = v->asUInt64(0);
        if (auto *v = elem.get("updatedAt")) a.updatedAt = v->asUInt64(a.createdAt);
        if (auto *v = elem.get("bookKey")) a.bookKey = pathKey(v->asWString());
        if (a.bookKey.empty()) continue;
        if (auto *v = elem.get("fileName")) a.fileName = v->asWString();
        const auto *exact = elem.get("exactKey");
        a.legacyKey = !exact || !exact->asBool(false);
        if (a.legacyKey) a.bookKey = restorePathKey(a.bookKey, a.fileName);
        if (auto *v = elem.get("docTitle")) a.docTitle = v->asWString();
        if (auto *v = elem.get("docSize")) a.docSize = v->asUInt64(0);
        if (auto *v = elem.get("kind")) a.kind = (v->asString() == "page_note") ? NoteKind::PageNote : NoteKind::Highlight;
        if (auto *v = elem.get("color")) a.color = noteColorFromSlug(v->asString());
        if (auto *v = elem.get("isFlow")) a.isFlow = v->asBool(false);
        if (auto *v = elem.get("quoteRedacted")) a.quoteRedacted = v->asBool(false);
        if (auto *v = elem.get("page")) a.page = max(0, int(clamp<int64_t>(v->asInt64(0), 0, 200000)));
        if (auto *v = elem.get("endPage")) a.endPage = max(a.page, int(clamp<int64_t>(v->asInt64(a.page), 0, 200000)));
        else a.endPage = a.page;
        if (auto *v = elem.get("pageLabel")) a.pageLabel = clampLen(v->asWString(), 64);
        if (auto *v = elem.get("chapter")) a.chapter = clampLen(v->asWString(), 256);
        if (auto *v = elem.get("part")) a.part = int(clamp<int64_t>(v->asInt64(-1), -1, 100000));
        if (auto *v = elem.get("byteStart")) a.byteStart = size_t(v->asUInt64(0));
        if (auto *v = elem.get("byteEnd")) a.byteEnd = size_t(v->asUInt64(a.byteStart));
        if (a.byteEnd < a.byteStart) a.byteEnd = a.byteStart;
        if (auto *v = elem.get("charStart")) a.charStart = size_t(v->asUInt64(0));
        if (auto *v = elem.get("charEnd")) a.charEnd = size_t(v->asUInt64(a.charStart));
        if (a.charEnd < a.charStart) a.charEnd = a.charStart;
        if (auto *v = elem.get("quote")) a.quote = clampLen(v->asWString(), maxQuoteTextChars);
        if (auto *v = elem.get("prefix")) a.prefix = clampLen(v->asWString(), maxContextChars);
        if (auto *v = elem.get("suffix")) a.suffix = clampLen(v->asWString(), maxContextChars);
        if (auto *v = elem.get("note")) a.note = clampLen(v->asWString(), maxNoteTextChars);
        if (auto *spArr = elem.get("spans"); spArr && spArr->type == JsonVal::Type::Array) {
            for (const auto &spVal : spArr->arr) {
                if (spVal.type != JsonVal::Type::Object) continue;
                AnnotationSpan sp;
                if (auto *v = spVal.get("page")) sp.page = int(clamp<int64_t>(v->asInt64(0), 0, 200000));
                if (auto *v = spVal.get("part")) sp.part = int(clamp<int64_t>(v->asInt64(-1), -1, 100000));
                if (auto *v = spVal.get("byteStart")) sp.byteStart = size_t(v->asUInt64(0));
                if (auto *v = spVal.get("byteEnd")) sp.byteEnd = size_t(v->asUInt64(sp.byteStart));
                if (sp.byteEnd < sp.byteStart) sp.byteEnd = sp.byteStart;
                if (auto *v = spVal.get("charStart")) sp.charStart = max(0, int(clamp<int64_t>(v->asInt64(0), 0, 16777216)));
                if (auto *v = spVal.get("charEnd")) sp.charEnd = max(sp.charStart, int(clamp<int64_t>(v->asInt64(sp.charStart), 0, 16777216)));
                if (auto *rArr = spVal.get("rects"); rArr && rArr->type == JsonVal::Type::Array) {
                    for (const auto &rv : rArr->arr) {
                        if (rv.type == JsonVal::Type::Array && rv.arr.size() == 4) {
                            float l = float(rv.arr[0].asDouble()), t = float(rv.arr[1].asDouble());
                            float r = float(rv.arr[2].asDouble()), b = float(rv.arr[3].asDouble());
                            if (std::isfinite(l) && std::isfinite(t) && std::isfinite(r) && std::isfinite(b) && r > l && b > t)
                                sp.rects.push_back({l, t, r, b});
                        }
                    }
                }
                a.spans.push_back(std::move(sp));
            }
        }
        out.push_back(std::move(a));
    }
    return NotesLoad::Ready;
}

bool AnnotationStore::saveAsCopy(const fs::path &dest, bool *overLimit) const {
    std::ostringstream os;
    os << "{\n";
    os << "  \"format\": \"exreader-annotations-store\",\n";
    os << "  \"version\": 1,\n";
    os << "  \"savedAt\": " << nowEpochMs() << ",\n";
    os << "  \"annotations\": [\n";
    for (size_t i = 0; i < items.size(); ++i) {
        os << serializeAnnotation(items[i], false, true);
        if (i + 1 < items.size()) os << ",";
        os << "\n";
    }
    os << "  ]\n";
    os << "}\n";
    const string content = os.str();
    if (content.size() > maxAnnotationFileBytes) {
        if (overLimit) *overLimit = true;
        return false;
    }
    return atomicWriteUtf8(dest, content, tempSeq.fetch_add(1), nullptr);
}

bool AnnotationStore::save() {
    tooLarge = false;
    if (loadBlocked()) {
        vector<Annotation> stored;
        loadState = readStore(storePath(), stored);
        if (loadBlocked()) {
            if (dirty) parked = parkEdits();
            return false;
        }
        mergeNotes(items, std::move(stored));
        if (!dirty) return true;
    }
    if (!saveAsCopy(storePath(), &tooLarge)) return false;
    dirty = false;
    loadState = NotesLoad::Ready;
    // The parked edits are now in the main file. A failed delete is retried on the next save.
    if (parkedState == NotesLoad::Ready &&
        (DeleteFileW(parkedPath().c_str()) || GetLastError() == ERROR_FILE_NOT_FOUND)) {
        parkedState = NotesLoad::Missing;
        parked = false;
    }
    return true;
}

bool AnnotationStore::parkEdits() {
    if (notesLoadBlocked(parkedState)) {
        vector<Annotation> earlier;
        parkedState = readStore(parkedPath(), earlier);
        if (notesLoadBlocked(parkedState)) return false;
        mergeNotes(items, std::move(earlier));
    }
    if (!saveAsCopy(parkedPath())) return false;
    parkedState = NotesLoad::Ready;
    return true;
}

wstring AnnotationStore::blockedMessage() const {
    if (!loadBlocked()) return {};
    wstring s = loadState == NotesLoad::Unreadable
        ? L"批注文件被占用或无法读取，原文件未改动；解除占用后会自动恢复。"
        : L"批注文件已损坏，原文件未改动；请用备份恢复 annotations.json 后重启。";
    if (dirty) s += parked ? L"新批注已暂存。" : L"新批注未能暂存，请先导出。";
    return s;
}

vector<size_t> AnnotationStore::indicesForBook(const wstring &bookKey) const {
    vector<size_t> out;
    if (bookKey.empty()) return out;
    for (size_t i = 0; i < items.size(); ++i) {
        if (items[i].bookKey == bookKey) out.push_back(i);
    }
    std::stable_sort(out.begin(), out.end(), [&](size_t a, size_t b) {
        const auto &x = items[a], &y = items[b];
        if (x.isFlow && y.isFlow && x.part >= 0 && y.part >= 0) {
            if (x.part != y.part) return x.part < y.part;
            if (x.byteStart != y.byteStart) return x.byteStart < y.byteStart;
        }
        if (x.sortPage() != y.sortPage()) return x.sortPage() < y.sortPage();
        if (x.charStart != y.charStart) return x.charStart < y.charStart;
        return x.createdAt < y.createdAt;
    });
    return out;
}

vector<size_t> AnnotationStore::queryBook(const wstring &bookKey, const NoteFilter &filter) const {
    auto allIdx = indicesForBook(bookKey);
    wstring needle = folded(filter.search);
    if (needle.empty() && filter.colorFilter < 0) return allIdx;
    vector<size_t> out;
    for (size_t idx : allIdx) {
        const auto &a = items[idx];
        if (filter.colorFilter >= 0 && filter.colorFilter <= 4) {
            if (int(a.color) != filter.colorFilter) continue;
        } else if (filter.colorFilter == 5) {
            if (a.kind != NoteKind::PageNote) continue;
        }
        if (!needle.empty()) {
            bool hit = folded(a.quote).find(needle) != wstring::npos ||
                       folded(a.note).find(needle) != wstring::npos ||
                       folded(a.chapter).find(needle) != wstring::npos ||
                       folded(a.pageLabel).find(needle) != wstring::npos ||
                       to_wstring(a.page + 1).find(needle) != wstring::npos;
            if (!hit) continue;
        }
        out.push_back(idx);
    }
    return out;
}

int AnnotationStore::indexById(const wstring &id) const {
    if (id.empty()) return -1;
    for (size_t i = 0; i < items.size(); ++i) {
        if (items[i].id == id) return int(i);
    }
    return -1;
}

Annotation *AnnotationStore::find(const wstring &id) {
    int i = indexById(id);
    return i >= 0 ? &items[i] : nullptr;
}

const Annotation *AnnotationStore::find(const wstring &id) const {
    int i = indexById(id);
    return i >= 0 ? &items[i] : nullptr;
}

Annotation *AnnotationStore::add(Annotation ann) {
    if (indicesForBook(ann.bookKey).size() >= maxAnnotationsPerBook) return nullptr;
    if (ann.id.empty() || indexById(ann.id) >= 0) ann.id = generateNoteId();
    u64 now = nowEpochMs();
    if (!ann.createdAt) ann.createdAt = now;
    ann.updatedAt = now;
    ann.revision = max<u64>(1, ann.revision);
    ann.quote = clampLen(std::move(ann.quote), maxQuoteTextChars);
    ann.note = clampLen(std::move(ann.note), maxNoteTextChars);
    ann.prefix = clampLen(std::move(ann.prefix), maxContextChars);
    ann.suffix = clampLen(std::move(ann.suffix), maxContextChars);
    if (ann.endPage < ann.page) ann.endPage = ann.page;
    items.push_back(std::move(ann));
    dirty = true;
    return &items.back();
}

bool AnnotationStore::updateNote(const wstring &id, const wstring &noteText, NoteColor color) {
    auto *a = find(id);
    if (!a) return false;
    a->note = clampLen(noteText, maxNoteTextChars);
    a->color = color;
    a->updatedAt = nowEpochMs();
    ++a->revision;
    dirty = true;
    return true;
}

bool AnnotationStore::recolor(const wstring &id, NoteColor color) {
    auto *a = find(id);
    if (!a) return false;
    if (a->color == color) return true;
    a->color = color;
    a->updatedAt = nowEpochMs();
    ++a->revision;
    dirty = true;
    return true;
}

bool AnnotationStore::remove(const wstring &id, bool pushUndo) {
    int i = indexById(id);
    if (i < 0) return false;
    if (pushUndo) {
        undoStack.push_back(items[i]);
        if (undoStack.size() > maxUndoDeletes) undoStack.erase(undoStack.begin());
    }
    items.erase(items.begin() + i);
    dirty = true;
    return true;
}

wstring AnnotationStore::undoLastDelete() {
    if (undoStack.empty()) return {};
    Annotation a = std::move(undoStack.back());
    undoStack.pop_back();
    if (indexById(a.id) >= 0) a.id = generateNoteId();
    a.updatedAt = nowEpochMs();
    ++a.revision;
    wstring restoredId = a.id;
    items.push_back(std::move(a));
    dirty = true;
    return restoredId;
}

void AnnotationStore::adoptLegacyNotes(const fs::path &path, u64 docSize,
                                       const vector<std::pair<fs::path, u64>> &known) {
    const wstring key = bookKeyFor(path), oldKey = folded(key);
    if (!docSize || key == oldKey) return;
    const wstring name = pathKey(path.filename().wstring());
    auto lookAlike = [&](const wstring &other) { return other != key && folded(other) == oldKey; };
    auto sizeFits = [&](u64 size) { return !size || size == docSize; };
    vector<Annotation *> claims;
    for (auto &a : items) {
        if (pathKey(a.fileName) != name || !lookAlike(a.bookKey)) continue;
        if (!a.legacyKey) {
            if (sizeFits(a.docSize)) return; // another annotated file fits as well
        } else if (a.docSize == docSize) {
            claims.push_back(&a);
        }
    }
    if (claims.empty()) return;
    for (const auto &[other, size] : known) {
        if (sizeFits(size) && pathKey(other.filename().wstring()) == name && lookAlike(bookKeyFor(other))) return;
    }
    wstring checked;
    bool gone = false;
    for (auto *a : claims) {
        if (a->bookKey != checked) {
            checked = a->bookKey;
            gone = confirmedAbsent(checked);
        }
        if (!gone) continue;
        a->bookKey = key;
        a->legacyKey = false;
        dirty = true;
    }
}

void AnnotationStore::syncForBook(const wstring &bookKey, const Book &book) {
    for (auto &a : items) {
        if (a.bookKey != bookKey) continue;
        a.anchorInvalid = false;
        if (book.pages.empty()) { a.anchorInvalid = true; continue; }
        if (a.isFlow && !isFixed(book.kind)) {
            auto fsList = a.flowSpans();
            if (fsList.empty()) {
                a.anchorInvalid = true;
                continue;
            }
            bool anyInvalid = false;
            int minPage = std::numeric_limits<int>::max();
            int maxPage = -1;
            vector<AnnotationSpan> updatedSpans;
            updatedSpans.reserve(fsList.size());
            for (auto sp : fsList) {
                if (sp.part < 0 || (!book.partBytes.empty() && !book.partBytes.contains(sp.part))) {
                    anyInvalid = true;
                    break;
                }
                if (!book.partBytes.empty()) {
                    size_t pLen = book.partBytes.at(sp.part);
                    if (a.kind == NoteKind::Highlight && (sp.byteStart >= pLen || sp.byteEnd > pLen || sp.byteEnd <= sp.byteStart)) {
                        anyInvalid = true;
                        break;
                    }
                    if (a.kind == NoteKind::PageNote && sp.byteStart > pLen) {
                        anyInvalid = true;
                        break;
                    }
                }
                int firstInPart = -1, lastInPart = -1, startMatch = -1, endMatch = -1;
                for (int i = 0; i < book.total(); ++i) {
                    const auto &p = book.pages[i];
                    if (p.part != sp.part) continue;
                    if (firstInPart < 0) firstInPart = i;
                    lastInPart = i;
                    if (startMatch < 0 &&
                        ((sp.byteStart >= p.textStart && sp.byteStart < p.textEnd) ||
                         (sp.byteStart == p.textStart && p.textStart == p.textEnd))) {
                        startMatch = i;
                    }
                    if (a.kind == NoteKind::Highlight && sp.byteEnd > p.textStart && sp.byteStart < p.textEnd) {
                        endMatch = i;
                    }
                }
                if (firstInPart < 0) {
                    anyInvalid = true;
                    break;
                }
                int spStart = startMatch >= 0 ? startMatch : lastInPart;
                int spEnd = endMatch >= spStart ? endMatch : spStart;
                sp.page = spStart;
                minPage = min(minPage, spStart);
                maxPage = max(maxPage, spEnd);
                updatedSpans.push_back(sp);
            }
            if (anyInvalid || maxPage < 0) {
                a.anchorInvalid = true;
                continue;
            }
            a.page = minPage;
            a.endPage = maxPage;
            a.part = updatedSpans.front().part;
            a.byteStart = updatedSpans.front().byteStart;
            a.byteEnd = updatedSpans.front().byteEnd;
            if (a.spans.size() >= 1) {
                // Keep synced page indices on multi-span (or stored) flow spans.
                size_t k = 0;
                for (auto &dst : a.spans) {
                    if (dst.part >= 0 && k < updatedSpans.size()) dst.page = updatedSpans[k++].page;
                }
            }
            if (a.chapter.empty()) a.chapter = fromUTF8(chapterOfPage(book, a.page).c_str());
        } else {
            if (a.page < 0 || a.page >= book.total()) {
                a.anchorInvalid = true;
                continue;
            }
            if (a.endPage < a.page || a.endPage >= book.total()) a.endPage = a.page;
            a.pageLabel = book.pages[a.page].label;
            if (a.chapter.empty()) a.chapter = fromUTF8(chapterOfPage(book, a.page).c_str());
        }
    }
}

string AnnotationStore::exportMarkdown(const wstring &bookKey, const wstring &docTitle,
                                       const wstring &fileName, u64 docBytes, int totalPages,
                                       bool allowQuotes) const {
    auto list = queryBook(bookKey, {});
    std::ostringstream os;
    wstring heading = docTitle.empty() ? fs::path(fileName).filename().wstring() : docTitle;
    wstring safeFile = fs::path(fileName).filename().wstring();
    os << "# " << utf8(escapeMarkdownInline(heading)) << "\n\n";
    os << "- 文件：" << utf8(escapeMarkdownInline(safeFile)) << "\n";
    os << "- 页数：" << totalPages << " 页 · 大小：" << utf8(sizeString(docBytes)) << "\n";
    os << "- 批注数：" << list.size() << "\n";
    os << "- 导出时间：" << utf8(formatLocalTime(nowEpochMs())) << "\n\n";
    os << "---\n\n";
    if (list.empty()) {
        os << "（暂无批注）\n";
        return os.str();
    }
    for (size_t i = 0; i < list.size(); ++i) {
        const auto &a = items[list[i]];
        const auto &ci = noteColorInfo(a.color);
        wstring where = L"第 " + to_wstring(a.page + 1) + L" 页";
        if (!a.pageLabel.empty() && a.pageLabel != to_wstring(a.page + 1))
            where += L"（页标 " + a.pageLabel + L"）";
        if (a.endPage > a.page)
            where += L" - 第 " + to_wstring(a.endPage + 1) + L" 页";
        if (!a.chapter.empty())
            where += L" · " + escapeMarkdownInline(a.chapter);

        wstring tag = a.kind == NoteKind::PageNote ? L"页面笔记" : (wstring(ci.name) + L"高亮");
        os << "## " << (i + 1) << ". " << utf8(where) << " [" << utf8(tag) << "]\n\n";
        if (a.anchorInvalid) os << "_（原锚点位置当前不可用）_\n\n";
        if (a.kind == NoteKind::Highlight) {
            if (!allowQuotes || a.quoteRedacted) {
                os << "_（原文档限制复制，未导出原文摘录）_\n\n";
            } else if (!a.quote.empty()) {
                os << formatBlockquote(a.quote) << "\n\n";
            }
        }
        if (!a.note.empty()) {
            os << "**笔记：**\n\n";
            os << normalizeNewlines(a.note) << "\n\n";
        }
        if (a.createdAt) {
            os << "_创建于 " << utf8(formatLocalTime(a.createdAt));
            if (a.updatedAt > a.createdAt)
                os << " · 更新于 " << utf8(formatLocalTime(a.updatedAt));
            os << " · r" << a.revision << "_\n\n";
        }
    }
    return os.str();
}

string AnnotationStore::exportJson(const wstring &bookKey, const wstring &docTitle,
                                   const wstring &fileName, u64 docBytes, int totalPages,
                                   bool allowQuotes) const {
    auto list = queryBook(bookKey, {});
    std::ostringstream os;
    os << "{\n";
    os << "  \"format\": \"exreader-annotations\",\n";
    os << "  \"version\": 1,\n";
    os << "  \"exportedAt\": " << nowEpochMs() << ",\n";
    wstring safeFile = fs::path(fileName).filename().wstring();
    os << "  \"document\": {\n";
    os << "    \"title\": " << jsonEscape(docTitle) << ",\n";
    os << "    \"fileName\": " << jsonEscape(safeFile) << ",\n";
    os << "    \"bytes\": " << docBytes << ",\n";
    os << "    \"pages\": " << totalPages << "\n";
    os << "  },\n";
    os << "  \"annotations\": [\n";
    for (size_t i = 0; i < list.size(); ++i) {
        os << serializeAnnotation(items[list[i]], !allowQuotes, false);
        if (i + 1 < list.size()) os << ",";
        os << "\n";
    }
    os << "  ]\n";
    os << "}\n";
    return os.str();
}

bool AnnotationStore::writeExportFile(const fs::path &dest, const fs::path &sourceDocPath,
                                      const string &utf8Content, wstring &errorMsg) const {
    if (dest.empty()) {
        errorMsg = L"未选择导出路径。";
        return false;
    }
    std::error_code ec;
    auto absDest = absolutePath(dest, ec);
    if (!sourceDocPath.empty()) {
        auto absSrc = absolutePath(sourceDocPath, ec);
        if (CompareStringOrdinal(absDest.c_str(), -1, absSrc.c_str(), -1, TRUE) == CSTR_EQUAL) {
            errorMsg = L"不能覆盖原始文档，请另选导出文件名。";
            return false;
        }
    }
    return atomicWriteUtf8(absDest, utf8Content, tempSeq.fetch_add(1), &errorMsg);
}

size_t utf8ByteOffsetOfUtf16(const wstring &plain, size_t utf16Idx) {
    size_t n = min(utf16Idx, plain.size());
    if (n == 0) return 0;
    if (n < plain.size() && IS_LOW_SURROGATE(plain[n])) --n;
    return utf8(plain.substr(0, n)).size();
}

size_t utf16OffsetOfUtf8Byte(const wstring &plain, size_t utf8ByteIdx) {
    size_t bytes = 0;
    size_t i = 0;
    while (i < plain.size() && bytes < utf8ByteIdx) {
        wchar_t c = plain[i];
        if (IS_HIGH_SURROGATE(c) && i + 1 < plain.size() && IS_LOW_SURROGATE(plain[i + 1])) {
            bytes += 4;
            i += 2;
        } else if (c <= 0x7fu) {
            bytes += 1;
            ++i;
        } else if (c <= 0x7ffu) {
            bytes += 2;
            ++i;
        } else {
            bytes += 3;
            ++i;
        }
    }
    return i;
}

vector<Rect> mergeLineRects(const vector<Rect> &raw) {
    vector<Rect> out;
    for (const auto &r : raw) {
        if (r.width() <= 0 || r.height() <= 0) continue;
        if (!out.empty()) {
            auto &prev = out.back();
            float h = max(prev.height(), r.height());
            bool sameLine = fabsf(prev.cy() - r.cy()) < h * 0.48f;
            bool close = r.l <= prev.r + h * 0.7f && r.r >= prev.l - h * 0.35f;
            if (sameLine && close) {
                prev.l = min(prev.l, r.l);
                prev.t = min(prev.t, r.t);
                prev.r = max(prev.r, r.r);
                prev.b = max(prev.b, r.b);
                continue;
            }
        }
        out.push_back(r);
    }
    return out;
}

} // namespace desk
