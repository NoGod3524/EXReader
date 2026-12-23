// SPDX-License-Identifier: MIT
// Windows C++17 whole-document PDF page-worker benchmark.
// Arguments are FONT and CORPUS, optionally --memory MODE in a fresh process.
// Input is one PDF identifier and page count per line. Validation compares
// each worker arrangement with serial rendering before the timed rounds.
#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <psapi.h>
#include <exr/pdf.h>
#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <exception>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <memory>
#include <set>
#include <stdexcept>
#include <string>
#include <string_view>
#include <thread>
#include <utility>
#include <vector>

namespace fs = std::filesystem;
using Clock = std::chrono::steady_clock;

constexpr unsigned kRenderWidth = 640;
constexpr size_t kMaxPages = 96;
constexpr size_t kMaxWorkers = 8;
constexpr size_t kMaxFontBytes = size_t{128} * 1024 * 1024;
constexpr size_t kMaxPdfBytes = size_t{512} * 1024 * 1024;
constexpr size_t kRefBudget = size_t{240} * 1024 * 1024;

struct Mode {
    const char *name;
    size_t workers;
    bool lead;
};

constexpr std::array<Mode, 7> kModes{{
    {"serial", 1, false},
    {"2", 2, false},
    {"4", 4, false},
    {"8", 8, false},
    {"lead2", 2, true},
    {"lead4", 4, true},
    {"lead8", 8, true},
}};

constexpr size_t kRounds = kModes.size() * 2;

struct Entry {
    std::string id;
    size_t pages;
};

struct Timing {
    double first_ms;
    double whole_ms;
};

static void require(bool ok, const char *reason) {
    if (!ok) throw std::runtime_error(reason);
}

static double elapsed_ms(Clock::time_point start, Clock::time_point end) {
    return std::chrono::duration<double, std::milli>(end - start).count();
}

static std::vector<char> read_file(const fs::path &path, size_t max_bytes) {
    std::ifstream file(path, std::ios::binary | std::ios::ate);
    require(bool(file), "missing input");
    const auto end = file.tellg();
    require(end > 0 && static_cast<uint64_t>(end) <= max_bytes, "invalid input size");
    std::vector<char> bytes(static_cast<size_t>(end));
    file.seekg(0);
    require(bool(file.read(bytes.data(), end)), "incomplete input");
    return bytes;
}

struct FontDeleter {
    void operator()(exr_font *p) const noexcept { exr_font_free(p); }
};
struct DocDeleter {
    void operator()(exr_fixed_document *p) const noexcept { exr_fixed_free(p); }
};
using Font = std::unique_ptr<exr_font, FontDeleter>;

static Font make_font(const std::vector<char> &bytes) {
    exr_font_input input{bytes.data(), bytes.size(), 0};
    exr_font *ptr = nullptr;
    exr_error error{};
    require(exr_font_create(&input, 1, &ptr, &error) == EXR_OK && ptr != nullptr, "fallback font");
    return Font(ptr);
}

struct Bitmap {
    exr_bitmap raw{};
    Bitmap() = default;
    Bitmap(const Bitmap &) = delete;
    Bitmap &operator=(const Bitmap &) = delete;
    Bitmap(Bitmap &&other) noexcept : raw(std::exchange(other.raw, exr_bitmap{})) {}
    Bitmap &operator=(Bitmap &&other) noexcept {
        if (this != &other) {
            exr_bitmap_free(&raw);
            raw = std::exchange(other.raw, exr_bitmap{});
        }
        return *this;
    }
    ~Bitmap() { exr_bitmap_free(&raw); }

    size_t row_bytes() const { return static_cast<size_t>(raw.width) * 4; }
    void require_rgba() const {
        require(raw.pixels != nullptr && raw.width > 0 && raw.height > 0 &&
                raw.channels == 4 && raw.stride >= row_bytes(), "bitmap geometry");
    }
};

static void account_ref(const Bitmap &b, size_t &used) {
    const size_t rb = b.raw.stride;
    require(b.raw.height <= kRefBudget / rb, "reference budget exceeded");
    const size_t bytes = rb * b.raw.height;
    require(bytes <= kRefBudget - used, "reference budget exceeded");
    used += bytes;
}

static void compare_bitmap(const Bitmap &a, const Bitmap &b) {
    a.require_rgba();
    b.require_rgba();
    require(a.raw.width == b.raw.width && a.raw.height == b.raw.height, "bitmap size mismatch");
    const size_t bytes = a.row_bytes();
    for (uint32_t y = 0; y < a.raw.height; ++y) {
        require(std::memcmp(a.raw.pixels + static_cast<size_t>(y) * a.raw.stride,
                            b.raw.pixels + static_cast<size_t>(y) * b.raw.stride,
                            bytes) == 0, "RGBA bytes differ");
    }
}

struct Document {
    std::unique_ptr<exr_fixed_document, DocDeleter> doc;
    const exr_fixed_page *pages = nullptr;

    Document(exr_font *font, const std::vector<char> &data, size_t expected) {
        exr_fixed_open_options options{};
        options.struct_size = sizeof(options);
        options.fallback_font = font;
        exr_fixed_document *ptr = nullptr;
        exr_error error{};
        require(exr_fixed_open_memory(EXR_PDF, data.data(), data.size(), &options, &ptr, &error)
                == EXR_OK && ptr != nullptr, "open document");
        doc.reset(ptr);
        size_t count = 0;
        pages = exr_fixed_pages(doc.get(), &count);
        require(pages != nullptr && count == expected, "page count mismatch");
    }

    Bitmap render(size_t index) const {
        const auto &g = pages[index].geometry;
        const unsigned axis = g.rotation % 180 ? 1 : 0;
        const double span = (g.bounds[axis + 2] - g.bounds[axis]) * g.unit_scale;
        require(std::isfinite(span) && span > 0.0, "invalid geometry");
        const double scale = static_cast<double>(kRenderWidth) / span;
        require(std::isfinite(scale) && scale > 0.0, "invalid scale");
        Bitmap out;
        exr_error error{};
        require(exr_fixed_render(doc.get(), index, scale, nullptr, &out.raw, &error) == EXR_OK,
                "render page");
        out.require_rgba();
        return out;
    }
};

// Only the input bytes are shared. Each worker opens its own document
// and has a dedicated font. The caller always owns the first page.
static Timing run_round(const Mode &mode, const std::vector<char> &pdf, size_t pages,
                        const std::vector<Font> &fonts, std::vector<Bitmap> *reference = nullptr) {
    const size_t workers = std::min(mode.workers, pages);
    const auto start = Clock::now();
    double first_ms = 0;
    std::atomic<size_t> next{1};
    std::atomic<bool> stop{false};
    std::array<std::exception_ptr, kMaxWorkers> errors{};
    std::array<std::thread, kMaxWorkers - 1> threads;
    std::array<size_t, kMaxWorkers> counts{};
    size_t retained = 0;
    auto render = [&](const Document &doc, size_t worker, size_t p) {
        Bitmap bmp = doc.render(p);
        if (p == 0) first_ms = elapsed_ms(start, Clock::now());
        if (reference) {
            if (mode.workers == 1) {
                account_ref(bmp, retained);
                (*reference)[p] = std::move(bmp);
            } else {
                // Only one serial copy stays resident during validation.
                compare_bitmap((*reference)[p], bmp);
            }
        }
        ++counts[worker];
    };
    auto drain = [&](const Document &doc, size_t worker) {
        while (!stop.load(std::memory_order_relaxed)) {
            const auto p = next.fetch_add(1, std::memory_order_relaxed);
            if (p >= pages) break;
            render(doc, worker, p);
        }
    };
    auto launch = [&]() {
        for (size_t i = 1; i < workers; ++i) {
            threads[i - 1] = std::thread([&, i]() {
                try {
                    Document doc(fonts[i].get(), pdf, pages);
                    drain(doc, i);
                } catch (...) {
                    stop.store(true, std::memory_order_relaxed);
                    errors[i] = std::current_exception();
                }
            });
        }
    };
    try {
        if (!mode.lead) launch();
        Document doc(fonts[0].get(), pdf, pages);
        render(doc, 0, 0);
        if (mode.lead) launch();
        drain(doc, 0);
    } catch (...) {
        stop.store(true, std::memory_order_relaxed);
        errors[0] = std::current_exception();
    }
    // A constructor may have thrown after only some threads were started.
    for (auto &thread : threads) if (thread.joinable()) thread.join();
    const auto end = Clock::now();
    size_t total = 0;
    for (size_t i = 0; i < workers; ++i) {
        if (errors[i]) std::rethrow_exception(errors[i]);
        total += counts[i];
    }
    require(total == pages, "incomplete page count");
    return {first_ms, elapsed_ms(start, end)};
}

static std::vector<Entry> read_entries() {
    std::vector<Entry> entries;
    std::set<std::string> seen;
    std::string line;
    while (std::getline(std::cin, line)) {
        if (!line.empty() && line.back() == '\r') line.pop_back();
        const size_t sp = line.find(' ');
        require(sp != std::string::npos && sp > 0 && sp + 1 < line.size() &&
                line.find(' ', sp + 1) == std::string::npos, "invalid input row");
        std::string id = line.substr(0, sp);
        const std::string pstr = line.substr(sp + 1);
        require(id.size() <= 64 && id.find_first_not_of("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-")
                == std::string::npos && seen.insert(id).second, "invalid document id");
        require(pstr.find_first_not_of("0123456789") == std::string::npos &&
                pstr[0] != '0' && pstr.size() <= 2, "invalid page count");
        size_t pages = 0;
        for (char c : pstr) pages = pages * 10 + static_cast<size_t>(c - '0');
        require(pages >= 1 && pages <= kMaxPages, "page count out of range");
        entries.push_back({std::move(id), pages});
    }
    require(!std::cin.bad() && !entries.empty(), "empty or unreadable input");
    return entries;
}

int wmain(int argc, wchar_t *argv[]) {
    std::string cur_id = "-";
    const char *cur_mode = "-";
    size_t cur_round = 0;
    try {
        require(argc == 3 || (argc == 5 && std::wstring_view(argv[3]) == L"--memory"),
                "usage: check_page_workers FONT CORPUS [--memory MODE]");
        require(exr_abi_version() == EXR_ABI_VERSION, "ABI mismatch");
        const auto font_bytes = read_file(argv[1], kMaxFontBytes);
        std::vector<Font> fonts;
        fonts.reserve(kMaxWorkers);
        for (size_t i = 0; i < kMaxWorkers; ++i) fonts.push_back(make_font(font_bytes));
        const auto entries = read_entries();
        const fs::path corpus(argv[2]);

        // Reference bitmaps would dominate the high-water mark. Report memory
        // for one mode per process with the same fonts and no validation copies.
        if (argc == 5) {
            const Mode *selected = nullptr;
            const auto name = fs::path(argv[4]).string();
            for (const auto &m : kModes) if (name == m.name) selected = &m;
            require(selected, "invalid mode");
            cur_mode = selected->name;
            size_t pages = 0;
            for (const auto &entry : entries) {
                cur_id = entry.id;
                const auto pdf = read_file(corpus / (entry.id + ".pdf"), kMaxPdfBytes);
                run_round(*selected, pdf, entry.pages, fonts);
                pages += entry.pages;
            }
            PROCESS_MEMORY_COUNTERS stats{};
            require(GetProcessMemoryInfo(GetCurrentProcess(), &stats, sizeof(stats)) != 0, "process memory");
            std::cout << name << '\t' << entries.size() << '\t' << pages << '\t'
                      << stats.PeakWorkingSetSize << '\t' << stats.PeakPagefileUsage << std::endl;
            require(bool(std::cout), "output write");
            return 0;
        }
        std::cout << "id\tpages\tround\tposition\tmode\tfirst_ms\twhole_ms\n"
                  << std::fixed << std::setprecision(4);
        for (const auto &entry : entries) {
            cur_id = entry.id;
            cur_round = 0;
            cur_mode = "load";
            const auto pdf = read_file(corpus / (entry.id + ".pdf"), kMaxPdfBytes);
            {
                std::vector<Bitmap> ref(entry.pages);
                for (const auto &mode : kModes) {
                    cur_mode = mode.name;
                    run_round(mode, pdf, entry.pages, fonts, &ref);
                }
            }
            for (size_t r = 0; r < kRounds; ++r) {
                cur_round = r + 1;
                // Rotate the first mode, then reverse each order once.
                const size_t shift = r % kModes.size();
                const bool rev = r >= kModes.size();
                for (size_t pos = 0; pos < kModes.size(); ++pos) {
                    const size_t idx =
                        (shift + (rev ? (kModes.size() - 1 - pos) : pos)) % kModes.size();
                    cur_mode = kModes[idx].name;
                    const Timing t = run_round(kModes[idx], pdf, entry.pages, fonts);
                    std::cout << entry.id << '\t' << entry.pages << '\t' << (r + 1) << '\t'
                              << (pos + 1) << '\t' << kModes[idx].name << '\t'
                              << t.first_ms << '\t' << t.whole_ms << '\n';
                }
            }
            std::cout.flush();
            require(bool(std::cout), "output write");
        }
        return 0;
    } catch (const std::exception &e) {
        std::cerr << cur_id << " round " << cur_round << " mode " << cur_mode
                  << ' ' << e.what() << '\n';
        return 1;
    }
}
