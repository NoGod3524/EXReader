// SPDX-License-Identifier: MIT
#include "opds_desktop.h"
#include "notes.h"
#include <exr/opds.h>
#include <shlwapi.h>
#include <xmllite.h>
#include <wrl/client.h>
#include <charconv>
#include <string_view>

namespace desk::opds {
namespace {
constexpr size_t maxUrl = 4096, maxRows = 1000, maxNodes = 48000;
string lower(string s) {
    for (char &c : s) if (c >= 'A' && c <= 'Z') c += 'a' - 'A';
    return s;
}
bool safeReference(const string &s, bool templated = false) {
    if (s.empty() || s.size() > maxUrl) return false;
    for (size_t i = 0; i < s.size(); ++i) {
        unsigned char c = s[i];
        if (c <= 32 || c >= 127 || c == '\\' || c == '#' || c == '"' || c == '<' || c == '>' ||
            (!templated && (c == '{' || c == '}'))) return false;
        if (c == '%') {
            if (i + 2 >= s.size()) return false;
            unsigned value = 0;
            const char *p = s.data() + i + 1;
            auto res = std::from_chars(p, p + 2, value, 16);
            if (res.ec != std::errc{} || res.ptr != p + 2 || value < 32 || value == 127 || value == '\\')
                return false;
            i += 2;
        }
    }
    return true;
}
string escape(const string &s) {
    string out;
    constexpr char hex[] = "0123456789ABCDEF";
    for (unsigned char c : s) {
        if ((c >= '0' && c <= '9') || (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') ||
            c == '-' || c == '_' || c == '.' || c == '~') out += char(c);
        else { out += '%'; out += hex[c >> 4]; out += hex[c & 15]; }
    }
    return out;
}
string expand(string tpl, const string &terms) {
    if (terms.empty() || terms.size() > 768 || !safeReference(tpl, true)) return {};
    for (const string key : {"{searchTerms}", "{query}", "{?query}", "{?query,page}", "{?searchTerms}"}) {
        auto pos = tpl.find(key);
        if (pos == string::npos) continue;
        string prefix = key == "{?searchTerms}" ? "?searchTerms=" : key[1] == '?' ? "?query=" : "";
        tpl.replace(pos, key.size(), prefix + escape(terms));
        return safeReference(tpl) ? tpl : string{};
    }
    return {};
}
} // namespace

std::optional<Endpoint> Policy::parse(const string &url) const {
    if (!safeReference(url)) return {};
    Endpoint out;
    out.secure = !testPort;
    const size_t start = testPort ? 7 : 8;
    if (lower(url.substr(0, start)) != (testPort ? "http://" : "https://")) return {};
    size_t split = url.find_first_of("/?", start);
    string auth = lower(url.substr(start, split - start));
    size_t colon = auth.find(':');
    out.host = auth.substr(0, colon);
    if (out.host.empty() || out.host.size() > 253 || out.host.front() == '.' || out.host.back() == '.' ||
        out.host.find("..") != string::npos ||
        out.host.find_first_not_of("abcdefghijklmnopqrstuvwxyz0123456789.-") != string::npos) return {};
    if (colon != string::npos) {
        auto end = auth.data() + auth.size();
        auto port = std::from_chars(auth.data() + colon + 1, end, out.port);
        if (port.ec != std::errc{} || port.ptr != end || !out.port || out.port > 65535) return {};
    }
    if (testPort && auth != "127.0.0.1:" + std::to_string(testPort)) return {};
    out.target = split == string::npos ? "/" : url.substr(split);
    if (out.target[0] == '?') out.target.insert(0, "/");
    if (out.target.starts_with("//")) return {};
    return out;
}
string Policy::resolve(const string &base, const string &href) const {
    auto a = parse(base);
    if (!a || !safeReference(href)) return {};
    char *raw = nullptr;
    if (exr_opds_resolve_url(base.c_str(), href.c_str(), &raw, nullptr) != EXR_OK) return {};
    std::unique_ptr<char, decltype(&exr_free)> keep(raw, exr_free);
    string url(raw);
    auto b = parse(url);
    return b && a->same(*b) ? url : string{};
}
string queryUrl(const Policy &policy, const Page &page, const string &terms) {
    string url = policy.resolve(page.searchBase, expand(page.search, terms));
    return policy.resolve(page.url, url);
}

namespace {
struct Invalid {};
void require(bool ok) { if (!ok) throw Invalid{}; }
wstring label(wstring s) {
    require(s.size() <= 4096);
    for (auto &c : s)
        if (c < 32 || c == 127 || (c >= 0x202a && c <= 0x202e) || (c >= 0x2066 && c <= 0x2069)) c = L' ';
    if (s.size() > 256) {
        s.resize(256);
        if (IS_HIGH_SURROGATE(s.back())) s.pop_back();
    }
    auto start = s.find_first_not_of(L" ");
    return start == wstring::npos ? wstring{} : s.substr(start, s.find_last_not_of(L" ") - start + 1);
}
struct Builder {
    const Policy &policy;
    Page &page;
    size_t linkCount = 0;
    void push(Entry row) {
        require(!row.title.empty() && page.rows.size() < maxRows);
        page.rows.push_back(std::move(row));
    }
    void link(Entry *entry, const string &base, const string &href, string type, const string &rel,
              bool restricted, bool navigation = false) {
        require(++linkCount <= 4096 && !href.empty() && href.size() <= maxUrl);
        type = lower(type.substr(0, type.find(';')));
        bool feed = type == "application/opds+json" || type == "application/atom+xml";
        if (!entry && rel == "search" && !restricted && (feed || type.empty())) {
            if (!policy.resolve(page.url, policy.resolve(base, expand(href, "q"))).empty()) {
                page.search = href;
                page.searchBase = base;
            }
            return;
        }
        if (restricted) return;
        auto url = policy.resolve(base, href);
        if (url.empty()) return;
        if (!entry) {
            if (rel == "next" && (feed || type.empty())) page.next = url;
            return;
        }
        if (rel == "http://opds-spec.org/acquisition" || rel == "http://opds-spec.org/acquisition/open-access") {
            Kind kind = type == "application/epub+zip" ? Kind::Epub :
                        type == "application/pdf" ? Kind::Pdf :
                        type == "application/vnd.comicbook+zip" || type == "application/x-cbz" ? Kind::Cbz :
                        Kind::Blocked;
            if (kind == Kind::Blocked || (entry->kind != Kind::Feed && kind >= entry->kind)) return;
            entry->kind = kind;
        } else if (entry->kind == Kind::Blocked && ((navigation && (feed || type.empty())) ||
                   (feed && (rel.empty() || rel == "alternate" || rel == "subsection" ||
                             rel.starts_with("http://opds-spec.org/sort/"))))) {
            entry->kind = Kind::Feed;
        } else return;
        entry->url = std::move(url);
    }
};
using J = JsonVal;
using T = J::Type;
void strict(const J &j) {
    require(j.obj.size() <= 128 && j.arr.size() <= 4096);
    std::set<std::string_view> keys;
    for (const auto &[key, val] : j.obj) {
        require(key.size() <= 256 && keys.insert(key).second);
        strict(val);
    }
    for (auto &v : j.arr) strict(v);
}
const J &member(const J &j, const char *key) {
    static const J none;
    auto ptr = j.get(key);
    return ptr ? *ptr : none;
}
wstring localized(const J &v) {
    if (v.type == T::String) return label(v.asWString());
    if (v.type == T::Object) {
        for (auto key : {"zh-CN","zh","en"}) if (auto p = v.get(key)) return label(p->asWString());
        for (auto &[key, value] : v.obj) if (value.type == T::String) return label(value.asWString());
    }
    return {};
}
wstring author(const J &v) {
    if (v.type != T::Array) return v.type == T::Object ? localized(member(v,"name")) : localized(v);
    wstring result;
    for (auto &item : v.arr) {
        if (item.type == T::Array || result.size() >= 256) break;
        wstring name = author(item);
        if (!name.empty()) result += (result.empty() ? L"" : L"、") + name;
    }
    return label(result);
}
bool restricted(const J &v) {
    for (const char *key : {"price","indirectAcquisition","encrypted","drm","protection","availability","holds","copies"})
        if (v.get(key)) return true;
    return false;
}
void jsonLinks(Builder &b, const J &object, Entry *entry, bool navigation = false) {
    auto handle = [&](const J &l) {
        require(l.type == T::Object);
        const J &r = member(l,"rel");
        string rel = r.asString();
        if (r.type == T::Array) {
            if (r.arr.size() != 1 && !navigation) return;
            if (!r.arr.empty()) rel = r.arr.front().asString();
        } else if (l.get("rel") && r.type != T::String) return;
        auto &props = member(l,"properties");
        bool blocked = restricted(l) || restricted(props) || (l.get("properties") && props.type != T::Object) ||
                       restricted(member(object,"metadata"));
        b.link(entry, b.page.url, member(l,"href").asString(), member(l,"type").asString(), rel, blocked, navigation);
    };
    if (navigation) handle(object);
    else if (auto links = object.get("links")) {
        require(links->type == T::Array && links->arr.size() <= 128);
        for (auto &l : links->arr) handle(l);
    }
}
void jsonGroup(Builder &b, const J &group) {
    for (auto key : {"navigation", "publications"}) if (auto items = group.get(key)) {
        require(items->type == T::Array && items->arr.size() <= maxRows);
        bool nav = key[0] == 'n';
        for (const auto &item : items->arr) {
            const J &meta = nav ? item : member(item,"metadata");
            Entry row;
            row.title = localized(member(meta,"title"));
            row.author = author(member(meta,"author"));
            jsonLinks(b, item, &row, nav);
            b.push(std::move(row));
        }
    }
}
void jsonFeed(Builder &b, const string &body) {
    // Bound allocations before the shared depth-limited JSON parser builds its DOM.
    size_t n = 0;
    bool in = false;
    for (size_t i=0; i<body.size(); ++i) {
        char c = body[i];
        if (in && c == '\\') { ++i; continue; }
        if (c == '"') in = !in;
        if (!in && (c == ',' || c == '[' || c == '{' || c == ':')) require(++n <= maxNodes);
    }
    J root;
    require(parseJson(body, root));
    strict(root);
    b.page.title = localized(member(member(root, "metadata"), "title"));
    require(root.get("navigation") || root.get("publications") || root.get("groups") || root.get("links"));
    jsonLinks(b, root, nullptr);
    jsonGroup(b, root);
    if (auto groups = root.get("groups")) {
        require(groups->type == T::Array && groups->arr.size() <= 128);
        for (auto &group : groups->arr) jsonGroup(b, group);
    }
}

void atomFeed(Builder &b, const string &body) {
    using Microsoft::WRL::ComPtr;
    ComPtr<IStream> stream;
    stream.Attach(SHCreateMemStream(reinterpret_cast<const BYTE *>(body.data()), UINT(body.size())));
    ComPtr<IXmlReader> r;
    require(stream && SUCCEEDED(CreateXmlReader(__uuidof(IXmlReader), reinterpret_cast<void **>(r.GetAddressOf()), nullptr)));
    require(SUCCEEDED(r->SetProperty(XmlReaderProperty_DtdProcessing, DtdProcessing_Prohibit)) &&
            SUCCEEDED(r->SetProperty(XmlReaderProperty_MaxElementDepth, 32)) &&
            SUCCEEDED(r->SetInput(stream.Get())));
    auto value = [&]() {
        const wchar_t *p = nullptr;
        UINT n = 0;
        require(SUCCEEDED(r->GetValue(&p, &n)) && n <= 65536);
        return n ? wstring(p, n) : wstring{};
    };
    auto attr = [&](const wchar_t *name, const wchar_t *ns = nullptr) {
        HRESULT h = r->MoveToAttributeByName(name, ns);
        require(SUCCEEDED(h));
        if (h != S_OK) return string{};
        auto s = value();
        require(r->MoveToElement() == S_OK && s.size() <= maxUrl);
        return utf8(s);
    };
    struct Frame { wstring tag, text; string base, href, type, rel; bool blocked = false; };
    vector<Frame> stack;
    Entry row;
    auto close = [&] {
        require(!stack.empty());
        size_t depth = stack.size();
        Frame &f = stack.back();
        bool entry = depth >= 2 && stack[1].tag == L"entry";
        if (depth == 2 && f.tag == L"title") b.page.title = label(f.text);
        if (depth == 3 && entry && f.tag == L"title") row.title = label(f.text);
        if (depth == 4 && entry && stack[2].tag == L"author" && f.tag == L"name" && row.author.size() < 256) {
            auto name = label(f.text);
            if (!name.empty()) row.author = label(row.author + (row.author.empty() ? L"" : L"、") + name);
        }
        if (f.tag == L"link" && (depth == 2 || (entry && depth == 3)))
            b.link(entry ? &row : nullptr, f.base, f.href, f.type, f.rel, f.blocked);
        if (entry && depth == 2) { b.push(std::move(row)); row = {}; }
        stack.pop_back();
    };
    XmlNodeType node;
    HRESULT hr;
    size_t n = 0;
    while ((hr = r->Read(&node)) == S_OK) {
        require(++n <= maxNodes);
        if (node == XmlNodeType_Element) {
            const wchar_t *name = nullptr, *ns = nullptr;
            UINT count = 0;
            require(stack.size() < 32 && SUCCEEDED(r->GetAttributeCount(&count)) && count <= 64 &&
                    SUCCEEDED(r->GetLocalName(&name, nullptr)) && SUCCEEDED(r->GetNamespaceUri(&ns, nullptr)));
            Frame f;
            if (ns && std::wstring_view(ns) == L"http://www.w3.org/2005/Atom") f.tag = name;
            if (stack.empty()) require(f.tag == L"feed");
            else if (stack.back().tag == L"link") stack.back().blocked = true; // nested price/indirect/DRM
            f.base = stack.empty() ? b.page.url : stack.back().base;
            auto base = attr(L"base", L"http://www.w3.org/XML/1998/namespace");
            if (!base.empty()) f.base = b.policy.resolve(f.base, base);
            if (f.tag == L"link") {
                f.href = attr(L"href"); f.type = attr(L"type"); f.rel = attr(L"rel");
                f.blocked = !attr(L"price").empty() || !attr(L"drm").empty();
            }
            stack.push_back(std::move(f));
            if (r->IsEmptyElement()) close();
        } else if (node == XmlNodeType_EndElement) close();
        else if ((node == XmlNodeType_Text || node == XmlNodeType_CDATA) && !stack.empty()) {
            // Read only text nodes under feed/entry titles, including inline XHTML.
            size_t depth = stack.size() >= 2 && stack[1].tag == L"entry" ? 3 : 2;
            if (stack.size() >= depth && stack[depth-1].tag == L"title") {
                auto &text = stack[depth-1].text;
                text += value();
                require(text.size() <= 4096);
            } else if (stack.back().tag == L"name") {
                stack.back().text += value();
                require(stack.back().text.size() <= 4096);
            }
        }
    }
    require(hr == S_FALSE && stack.empty());
}
} // namespace

bool parseFeed(const Policy &policy, const string &url, const string &body, Page &out, wstring &error) {
    out = {};
    error.clear();
    try {
        require(policy.parse(url).has_value() && body.size() <= maxFeed && !body.empty() &&
                body.find('\0') == string::npos &&
                MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, body.data(), int(body.size()), nullptr, 0) > 0);
        Page page;
        page.url = url;
        Builder b{policy, page};
        auto p = body.find_first_not_of(" \t\r\n", body.starts_with("\xef\xbb\xbf") ? 3 : 0);
        require(p != string::npos);
        if (body[p] == '{') jsonFeed(b, body);
        else if (body[p] == '<') atomFeed(b, body);
        else throw Invalid{};
        require(!page.title.empty());
        out = std::move(page);
        return true;
    } catch (...) {
        error = L"无法解析目录，请使用 UTF-8 编码的 OPDS 1 或 2 书源，并检查目录大小。";
        return false;
    }
}
} // namespace desk::opds
