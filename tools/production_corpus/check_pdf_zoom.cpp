// SPDX-License-Identifier: MIT
// Windows C++17. Compare two DLLs with the same documents open across zoom changes.
// Input is a list of public corpus IDs and page counts. Never print extracted text.
#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <exr/pdf.h>
#include <algorithm>
#include <climits>
#include <cmath>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <memory>
#include <set>
#include <stdexcept>
#include <string>
#include <string_view>
#include <type_traits>
#include <vector>

namespace fs = std::filesystem;

static void require(bool ok, const char *reason) {
    if (!ok) throw std::runtime_error(reason);
}

static std::vector<char> read_file(const fs::path &path) {
    std::ifstream file(path, std::ios::binary | std::ios::ate);
    auto size = file.tellg();
    require(size > 0 && size <= 512 * 1024 * 1024, "missing or oversized input");
    std::vector<char> bytes(static_cast<size_t>(size));
    file.seekg(0);
    require(bool(file.read(bytes.data(), size)), "incomplete input");
    return bytes;
}

struct Engine {
    std::unique_ptr<std::remove_pointer_t<HMODULE>, decltype(&FreeLibrary)> module;
    template<class T> T load(const char *name) const {
        require(bool(module), "could not load engine DLL");
        FARPROC address = GetProcAddress(module.get(), name);
        require(address != nullptr, name);
        T fn;
        static_assert(sizeof(fn) == sizeof(address));
        std::memcpy(&fn, &address, sizeof(fn));
        return fn;
    }
#define BIND(name) decltype(&exr_##name) name = load<decltype(&exr_##name)>("exr_" #name)
    BIND(abi_version);
    BIND(font_create);
    BIND(font_free);
    BIND(fixed_open_memory);
    BIND(fixed_free);
    BIND(fixed_pages);
    BIND(fixed_render);
    BIND(fixed_render_ex);
    BIND(bitmap_free);
    BIND(fixed_load_text);
    BIND(fixed_text_string);
    BIND(fixed_text_regions);
    BIND(fixed_text_find);
    BIND(fixed_text_hit);
    BIND(fixed_text_free);
#undef BIND
    std::unique_ptr<exr_font, decltype(font_free)> font{nullptr, font_free};

    Engine(const fs::path &path, const std::vector<char> &fallback)
        : module(LoadLibraryExW(fs::absolute(path).c_str(), nullptr,
                  LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32), FreeLibrary) {
        require(abi_version() == EXR_ABI_VERSION, "DLL ABI mismatch");
        exr_font_input data{fallback.data(), fallback.size(), 0};
        exr_font *ptr = nullptr;
        require(font_create(&data, 1, &ptr, nullptr) == EXR_OK, "fallback font");
        font.reset(ptr);
    }
};

// Independent integer-area reference for a rotated, single-image page.
// The argument is the packed one-bit stream decoded by MuPDF. The SDK
// uses row prefixes, this check enumerates every overlapping source bit.
static void check_fax(const exr_bitmap &dst, const fs::path &reference) {
    const auto data = read_file(reference);
    constexpr unsigned sw = 9904, sh = 14060, stride = sw / 8;
    constexpr unsigned w = 1280, h = 902;
    require(data.size() == stride * sh, "fax reference length");
    require(dst.pixels && dst.channels == 4 && dst.width == w && dst.height == h &&
            dst.stride >= 4*w, "fax geometry");
    size_t ink = 0;
    for (unsigned y = 0; y < h; ++y) {
        const auto *row = dst.pixels + y*dst.stride;
        unsigned x0 = y*sw, x1 = x0 + sw;
        for (unsigned x = 0; x < w; ++x) {
            unsigned y0 = (w-1-x)*sh, y1 = y0 + sh;
            uint64_t white = 0;
            for (unsigned sy = y0/w; sy*w < y1; ++sy) {
                unsigned dy = std::min(y1,(sy+1)*w) - std::max(y0,sy*w);
                for (unsigned sx = x0/h; sx*h < x1; ++sx) {
                    auto bits = static_cast<unsigned char>(data[sy*stride+sx/8]);
                    if (bits & (128u >> (sx%8)))
                        white += dy*(std::min(x1,(sx+1)*h) - std::max(x0,sx*h));
                }
            }
            unsigned gray = static_cast<unsigned>((white*255+sw*sh/2)/(sw*sh));
            auto p = row + x*4;
            require(p[0] == gray && p[1] == gray && p[2] == gray && p[3] == 255,
                    "fax reference pixel");
            ink += gray < 128;
        }
    }
    require(ink > 0, "blank fax page");
}

struct Image {
    const Engine &engine;
    exr_bitmap bitmap{};
    explicit Image(const Engine &api) : engine(api) {}
    Image(const Image &) = delete;
    ~Image() { engine.bitmap_free(&bitmap); }
    void compare(const Image &other) const {
        auto &a = bitmap;
        auto &b = other.bitmap;
        require(a.width && a.height && a.width == b.width && a.height == b.height &&
                a.channels == 4 && b.channels == 4 && a.pixels && b.pixels, "bitmap geometry");
        const size_t bytes = size_t(a.width) * 4;
        require(a.stride >= bytes && b.stride >= bytes, "bitmap stride");
        for (size_t y = 0; y < a.height; ++y)
            require(std::memcmp(a.pixels + y*a.stride, b.pixels + y*b.stride, bytes) == 0,
                    "RGBA bytes differ");
    }
};

struct Document {
    const Engine &api;
    std::unique_ptr<exr_fixed_document, decltype(api.fixed_free)> doc;
    const exr_fixed_page *pages;

    Document(const Engine &engine, const std::vector<char> &data, size_t expected)
        : api(engine), doc(nullptr, engine.fixed_free) {
        exr_fixed_open_options options{};
        options.struct_size = sizeof(options);
        options.fallback_font = api.font.get();
        exr_fixed_document *ptr = nullptr;
        require(api.fixed_open_memory(EXR_PDF, data.data(), data.size(), &options, &ptr, nullptr)
                == EXR_OK, "open document");
        doc.reset(ptr);
        size_t count = 0;
        pages = api.fixed_pages(doc.get(), &count);
        require(pages && count == expected, "page count");
    }

    bool render(size_t index, unsigned width, Image &out, std::string *limited = nullptr,
                bool fax = false) const {
        auto &g = pages[index].geometry;
        unsigned axis = g.rotation % 180 ? 1 : 0;
        double scale = width / ((g.bounds[axis+2] - g.bounds[axis]) * g.unit_scale);
        require(std::isfinite(scale) && scale > 0, "invalid scale");
        exr_error error{};
        auto status = api.fixed_render(doc.get(), index, scale, nullptr, &out.bitmap, &error);
        // Only the baseline may retry with a larger, finite raster budget.
        // The candidate must render at the SDK defaults on its first attempt.
        if (limited && status == EXR_LIMIT && !out.bitmap.pixels) {
            if (!limited->empty()) *limited += ',';
            *limited += std::to_string(index + 1) + ':' + std::to_string(width);
            if (fax && std::string_view(error.message) == "PDF image exceeds display or source limits") {
                *limited += ":scan";
                return false;
            }
            require(std::string_view(error.message) == "Vector raster work budget exceeded",
                    "unexpected baseline limit");
            exr_fixed_render_options opt{};
            opt.channels = 4;
            opt.background = 0xffffffff;
            opt.work_budget = size_t(2) * 1024 * 1024 * 1024;
            status = api.fixed_render_ex(doc.get(), index, scale, &opt, &out.bitmap, &error);
        }
        if (status != EXR_OK)
            throw std::runtime_error(std::string(limited ? "baseline: " : "candidate: ") + error.message);
        require(std::abs(double(out.bitmap.width) - width) <= 1, "wrong rendered width");
        return true;
    }

    auto snapshot(size_t index) const {
        exr_fixed_text *ptr = nullptr;
        require(api.fixed_load_text(doc.get(), index, nullptr, &ptr, nullptr) == EXR_OK && ptr,
                "text load");
        return std::unique_ptr<exr_fixed_text, decltype(api.fixed_text_free)>(ptr, api.fixed_text_free);
    }

    std::string text(size_t index, const std::vector<std::string_view> &queries = {}) const {
        auto guard = snapshot(index);
        auto ptr = guard.get();
        size_t n = 0;
        const char *data = api.fixed_text_string(ptr, &n);
        require(data || !n, "invalid text");
        std::string result(data ? data : "", n);
        require(!n || (n <= INT_MAX && MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, data,
                static_cast<int>(n), nullptr, 0) > 0), "invalid UTF-8");
        if (!queries.empty()) {
            size_t count = 0;
            auto regions = api.fixed_text_regions(ptr, &count);
            require(regions && count, "missing text positions");
            for (std::string_view word : queries) {
                size_t start = 0, end = 0;
                require(api.fixed_text_find(ptr, word.data(), word.size(), 0, nullptr, &start, &end,
                                            nullptr) == EXR_OK && start != SIZE_MAX &&
                        end == start + word.size() && result.compare(start, word.size(), word) == 0,
                        "search result");
                auto r = std::find_if(regions, regions + count, [=](const exr_text_region &range) {
                    return range.start <= start && start < range.end;
                });
                require(r != regions + count, "query has no region");
                auto q = r->quad;
                double x = (q[0]+q[2]+q[4]+q[6])/4, y = (q[1]+q[3]+q[5]+q[7])/4;
                size_t hit = SIZE_MAX;
                require(api.fixed_text_hit(ptr, x, y, 0, 0, nullptr, &hit, nullptr) == EXR_OK &&
                        hit < count && regions[hit].start <= start && start < regions[hit].end,
                        "text hit mismatch");
            }
        }
        return result;
    }
};

// The API keeps the first provider region on a tie. Independently confirm
// that a different returned quad actually contains the query point.
static bool contains_point(const double *q, double x, double y) {
    bool left = false, right = false;
    for (int a = 0; a < 8; a += 2) {
        int b = (a+2)%8;
        double cross = (q[b]-q[a])*(y-q[a+1]) - (q[b+1]-q[a+1])*(x-q[a]);
        left |= cross > 1e-7;
        right |= cross < -1e-7;
    }
    return left != right;
}

// Probe the same source-space point in both engines on every selected page.
// A change to the text, span order or tested glyph centers is a failure.
struct HitAudit {
    size_t tested = 0, old_ties = 0, new_ties = 0, coincident = 0, same_label = 0;

    void compare(const Document &before, const Document &after, size_t page, bool digits) {
        auto a = before.snapshot(page), b = after.snapshot(page);
        size_t ac = 0, bc = 0, an = 0, bn = 0;
        auto ar = before.api.fixed_text_regions(a.get(), &ac);
        auto br = after.api.fixed_text_regions(b.get(), &bc);
        auto at = before.api.fixed_text_string(a.get(), &an);
        auto bt = after.api.fixed_text_string(b.get(), &bn);
        require(ac == bc && (!ac || (ar && br)) && an == bn && (!an ||
                (at && bt && !std::memcmp(at, bt, an))), "different text or region count");
        for (size_t i = 0; i < ac; ++i) {
            require(ar[i].start == br[i].start && ar[i].end == br[i].end &&
                    ar[i].flags == br[i].flags && ar[i].start <= ar[i].end && ar[i].end <= an,
                    "different text spans");
            size_t bytes = ar[i].end - ar[i].start;
            if (ar[i].flags || bytes != (digits ? 1u : 3u)) continue;
            if (digits) {
                char c = at[ar[i].start];
                if (c < '0' || c > '9') continue;
            } else {
                wchar_t c = 0;
                if (MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, at+ar[i].start, 3, &c, 1) != 1 ||
                    !((c >= 0x3041 && c <= 0x30ff) || (c >= 0x3400 && c <= 0x4dbf) ||
                      (c >= 0x4e00 && c <= 0x9fff) || (c >= 0xac00 && c <= 0xd7a3))) continue;
            }
            auto center = [](const double *q) { return (q[0]+q[2]+q[4]+q[6])/4; };
            double x = center(ar[i].quad), y = center(ar[i].quad+1);
            require(std::abs(x-center(br[i].quad)) < 1e-6 && std::abs(y-center(br[i].quad+1)) < 1e-6,
                    "moved glyph center");
            size_t old_hit = SIZE_MAX, new_hit = SIZE_MAX;
            require(before.api.fixed_text_hit(a.get(), x, y, 0, 0, nullptr, &old_hit, nullptr) == EXR_OK &&
                    after.api.fixed_text_hit(b.get(), x, y, 0, 0, nullptr, &new_hit, nullptr) == EXR_OK,
                    "center hit failed");
            ++tested;
            if (old_hit != i) {
                require(old_hit < i && contains_point(ar[old_hit].quad, x, y), "baseline hit outside quad");
                ++old_ties;
            }
            if (new_hit != i) {
                require(new_hit < i && contains_point(br[new_hit].quad, x, y), "candidate hit outside quad");
                require(old_hit != i, "newly ambiguous glyph");
                ++new_ties;
                auto &hit = br[new_hit];
                coincident += std::equal(hit.quad, hit.quad+8, br[i].quad);
                same_label += hit.end-hit.start == bytes && !std::memcmp(bt+hit.start, bt+br[i].start, bytes);
            }
        }
    }
};

static std::string_view take_scalar(std::string_view &s) {
    size_t n = 1;
    while (n < s.size() && (static_cast<unsigned char>(s[n]) & 0xc0) == 0x80) ++n;
    auto scalar = s.substr(0, n);
    s.remove_prefix(n);
    return scalar;
}

static size_t verify_text(const std::string &id, size_t page, std::string_view old_text,
                          std::string_view new_text) {
    if (id == "rieti-0020" && page >= 26 && page <= 37) {
        require(new_text.find(u8"従属変s:") == std::string_view::npos &&
                new_text.find("10.0001832") == std::string_view::npos, "old substitutions");
        constexpr size_t expected[] = {141,164,133,156,212,268,118,139,186,234,159,248};
        size_t changes = 0;
        while (!old_text.empty() && !new_text.empty()) {
            auto a = take_scalar(old_text), b = take_scalar(new_text);
            if (a != b) {
                require(a.size() == 1 && a[0] >= ' ' && a[0] <= '~' && b != u8"\ufffd",
                        "unexpected replacement");
                ++changes;
            }
        }
        require(old_text.empty() && new_text.empty() && changes == expected[page-26],
                "Japanese table change count");
        return changes;
    }
    if (id == "acl24-0223" && page == 3) {
        size_t left = 0, right = 0;
        // The newly visible parentheses also change four inferred line breaks.
        require(std::count(new_text.begin(), new_text.end(), '\n') ==
                std::count(old_text.begin(), old_text.end(), '\n') + 4, "formula line breaks");
        while (!old_text.empty() || !new_text.empty()) {
            if (!old_text.empty() && old_text.front() == '\n') { old_text.remove_prefix(1); continue; }
            if (!new_text.empty() && new_text.front() == '\n') { new_text.remove_prefix(1); continue; }
            require(!old_text.empty() && !new_text.empty(), "formula length");
            char a = old_text.front(), b = new_text.front();
            if (a != b) {
                require(a == ' ' && (b == '(' || b == ')'), "formula substitution");
                b == '(' ? ++left : ++right;
            }
            old_text.remove_prefix(1);
            new_text.remove_prefix(1);
        }
        require(left == 7 && right == 7, "parenthesis count");
        return 14;
    }
    require(old_text == new_text, "unexpected text change");
    return 0;
}

int wmain(int argc, wchar_t *argv[]) {
    std::string id;
    size_t pages = 0, page = 0;
    unsigned width = 0;
    try {
        bool digits = argc > 1 && std::wstring_view(argv[1]) == L"--digits";
        bool probe = digits || (argc > 1 && std::wstring_view(argv[1]) == L"--hits");
        if (probe) { --argc; ++argv; }
        require(argc == 5 || argc == 6,
                "Usage: check_pdf_zoom [--hits|--digits] baseline.dll candidate.dll fallback.ttf corpus [reference.raw]");
        auto font = read_file(argv[3]);
        Engine first(argv[1], font), second(argv[2], font);
        require(first.module.get() != second.module.get(), "expected two DLLs");
        std::set<std::string> seen;
        while (std::cin >> id) {
            page = width = 0;
            require(bool(std::cin >> pages) && pages > 0 && pages <= 100000 &&
                    id.find_first_not_of("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_")
                    == std::string::npos && seen.insert(id).second, "invalid document row");
            auto data = read_file(fs::path(argv[4]) / (id + ".pdf"));
            Document before(first, data, pages), after(second, data, pages);
            if (probe) {
                HitAudit hits;
                for (page = 1; page <= pages; ++page) hits.compare(before, after, page-1, digits);
                std::cout << id << '\t' << pages << '\t' << hits.tested << '\t' << hits.old_ties
                          << '\t' << hits.new_ties << '\t' << hits.coincident
                          << '\t' << hits.same_label << '\n';
                continue;
            }
            std::set<size_t> selection{1, pages/2 + 1, pages};
            if (id == "rieti-0020")
                for (size_t p = 26; p <= 37; ++p) selection.insert(p);
            if (id == "acl24-0223") selection.insert(3);
            size_t changes = 0;
            std::string limited;
            for (size_t p : selection) {
                page = p;
                require(p <= pages, "page outside document");
                Image initial(first), candidate(second);
                width = 320;
                before.render(p-1, width, initial, &limited);
                after.render(p-1, width, candidate);
                initial.compare(candidate);
                for (unsigned w : {961u, 1280u, 320u}) {
                    width = w;
                    Image a(first), b(second);
                    bool fax = id == "rieti-0117" && p == 56 && w == 1280;
                    bool rendered = before.render(p-1, w, a, &limited, fax);
                    after.render(p-1, w, b);
                    if (rendered) a.compare(b);
                    if (fax) {
                        require(argc == 6, "missing independent fax reference");
                        check_fax(b.bitmap, argv[5]);
                    }
                    if (w == 320) initial.compare(b);
                }
                std::vector<std::string_view> queries;
                if (id == "rieti-0020" && p == 37)
                    queries = {u8"従属変数：", u8"資本装備率の対数", "[0.000183]", "2,715,256"};
                if (id == "ssaZh-0004" && p == 1)
                    queries = {u8"非美国公民", u8"社会保障", u8"国土安全部"};
                if (id == "ssaKo-0001" && p == 1)
                    queries = {u8"장애", u8"목차", u8"신청하나요"};
                auto old_text = before.text(p-1);
                auto new_text = after.text(p-1, queries);
                if (id.rfind("ssaZh-", 0) == 0 || id.rfind("ssaKo-", 0) == 0 ||
                    id.rfind("rieti-", 0) == 0)
                    require(new_text.find(u8"\ufffd") == std::string::npos, "CJK replacement character");
                changes += verify_text(id, p, old_text, new_text);
            }
            std::cout << id << '\t' << pages << '\t' << selection.size() << '\t' << changes
                      << '\t' << (limited.empty() ? "-" : limited) << '\n';
        }
        require(std::cin.eof() && !seen.empty(), "empty or unreadable input");
        return 0;
    } catch (const std::exception &e) {
        std::cerr << id << " page " << page << " width " << width << " " << e.what() << '\n';
        return 1;
    }
}
