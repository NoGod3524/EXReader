// SPDX-License-Identifier: MIT
#include "large_docs2.h"
#include <exr/text.h>
#include <chrono>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <string>
#ifdef _WIN32
#include <windows.h>
#include <psapi.h>
#else
#include <sys/resource.h>
#endif

namespace fs = std::filesystem;
static exr_error error{};
#define CHECK(cond) do { if (!(cond)) { std::cerr << __LINE__ << " failed: " #cond \
    << " SDK " << int(error.code) << " " << error.message << '\n'; return 1; } } while (0)

static uint64_t peak_kib() {
#ifdef _WIN32
    PROCESS_MEMORY_COUNTERS m{};
    if (!GetProcessMemoryInfo(GetCurrentProcess(), &m, sizeof(m))) return 0;
    return m.PeakWorkingSetSize / 1024;
#else
    rusage m{};
    if (getrusage(RUSAGE_SELF, &m)) return 0;
#ifdef __APPLE__
    return m.ru_maxrss / 1024;
#else
    return m.ru_maxrss;
#endif
#endif
}

int main(int argc, char **argv) {
    CHECK(argc == 4 || argc == 5);
    const auto folder = fs::absolute(argv[1]);
    bool pdf = std::string(argv[2]) == "pdf", boundary = argc == 5;
    auto format = pdf ? EXR_PDF : EXR_CBZ;
    auto path = (folder / (pdf ? "panels.pdf" : "panels.cbz")).string();
    auto base = (folder / argv[2]).string();
    bool reading = std::string(argv[3]) == "read";
    int64_t suffix = std::chrono::steady_clock::now().time_since_epoch().count();
    if (reading) CHECK(std::ifstream(base + ".id") >> suffix);
    auto db = base + std::to_string(suffix) + ".db";
    const size_t pages = boundary ? 42 : 12;
    std::cout << "SDK " << exr_version() << " " << argv[2] << " pages=" << pages << std::endl;
    CHECK(std::string(exr_version()) == "3.42.0");
    exr_library *library = nullptr;
    CHECK(exr_library_open(db.c_str(), &library, &error) == EXR_OK);
    exr_control stop{[](void *) { return 1; }, nullptr, nullptr};
    if (!reading) {
        exr2_large_result result{};
        auto import = [&](const std::string &file, const exr_control *control = nullptr) {
            return exr2_large_import(library, format, file.c_str(), "Panels", control, &result, &error);
        };
        CHECK(import(path, &stop) == EXR_CANCELLED);
        unsigned polls = 0;
        exr_control mid{[](void *p) -> int { return ++*static_cast<unsigned *>(p) == 4; }, nullptr, &polls};
        CHECK(import(path, &mid) == EXR_CANCELLED && polls == 4 && !result.id);
        CHECK(import(folder.string()) == EXR_IO);
        auto bad = base + ".bad";
        std::ofstream(bad, std::ios::binary).close();
        CHECK(import(bad) == EXR_FORMAT);
        fs::resize_file(bad, EXR2_LARGE_MAX_BYTES + 1);
        CHECK(import(bad) == EXR_LIMIT);
        {
            std::ifstream in(path, std::ios::binary);
            char buf[8192];
            in.read(buf, sizeof(buf));
            std::ofstream(bad, std::ios::binary).write(buf, sizeof(buf));
        }
        CHECK(import(bad) != EXR_OK);
        CHECK(!result.id && !result.created && !result.bytes && !result.sha256[0]);
        CHECK(import(path) == EXR_OK);
        CHECK(result.created && result.id > 0 && result.bytes == fs::file_size(path));
        CHECK(result.bytes > 32u * 1024 * 1024 && (!boundary || result.bytes == EXR2_LARGE_MAX_BYTES));
        const char *expected = pdf
            ? (boundary ? "6f3ade24e4a739b815dd05815d23df753b2144a1220ab036bc70ed85d437a9f0"
                        : "32ebc7cd4fe0cbeea1fc1105057276b45c96ffcf586343bf3df8b69c2f4b7713")
            : (boundary ? "2cd91782fc5400920a18fa4d6931e582b3f5306746dbec15a593dad7383ea105"
                        : "d13e90eaafacfea005fbc5aef91fcba9f883565697288cb011610f555b95f488");
        CHECK(std::string(result.sha256) == expected);
        int64_t book = result.id;
        std::cout << "bytes=" << result.bytes << " sha256=" << result.sha256 << std::endl;
        CHECK(import(path) == EXR_OK && !result.created && result.id == book);
        std::cout << "import_peak_KiB=" << peak_kib() << std::endl;
        exr_library_close(library);
        CHECK(std::ofstream(base + ".id") << suffix);
        return 0;
    }
    exr_book *books = nullptr;
    size_t n = 0;
    CHECK(exr_library_books(library, nullptr, &books, &n, &error) == EXR_OK);
    CHECK(n == 1 && books[0].format == format && std::string(books[0].title) == "Panels");
    int64_t book = books[0].id;
    exr_books_free(books, n);

    exr2_large_document *doc = nullptr;
    exr_fixed_open_options opts{};
    opts.struct_size = sizeof(opts);
    opts.control = stop;
    CHECK(exr2_large_open(library, book, format, &opts, &doc, &error) == EXR_CANCELLED && !doc);
    CHECK(exr2_large_open(library, book, pdf ? EXR_CBZ : EXR_PDF, nullptr, &doc, &error) != EXR_OK && !doc);
    opts.control = {};
    if (pdf) CHECK(exr_font_open(TEST_FONT, &opts.fallback_font, &error) == EXR_OK);
    CHECK(exr2_large_open(library, book, format, &opts, &doc, &error) == EXR_OK);
    if (pdf) exr_font_free(opts.fallback_font);
    CHECK(exr_fixed_page_count(exr2_large_handle(doc)) == pages);
    CHECK(exr2_large_permits(doc, EXR_PDF_PERMIT_COPY));
    std::cout << "open_peak_KiB=" << peak_kib() << std::endl;
    exr_library_close(library); // Both reader types must retain the source.
    if (pdf) {
        auto read = exr2_large_pdf_bytes_read(doc);
        std::cout << "pdf_open_read=" << read << std::endl;
        CHECK(read && read < 2 * 1024 * 1024);
    }
    exr_bitmap image{};
    CHECK(exr2_large_render(doc, 0, 1, &stop, &image, &error) == EXR_CANCELLED);
    CHECK(exr2_large_render(doc, pages, 1, nullptr, &image, &error) != EXR_OK);
    CHECK(exr2_large_render(doc, 0, 10, nullptr, &image, &error) == EXR_LIMIT && !image.pixels);
    for (size_t index : {size_t(0), pages - 1}) {
        exr_viewport viewport{};
        double scale = pdf ? 0.5 : 0.25;
        CHECK(exr2_large_viewport(doc, index, scale, nullptr, &viewport, &error) == EXR_OK);
        CHECK(viewport.width == 256 && viewport.height == 256);
        CHECK(exr2_large_render(doc, index, scale, nullptr, &image, &error) == EXR_OK);
        CHECK(image.width == 256 && image.height == 256 && image.channels == 4 && image.pixels);
        auto p = image.pixels + 64 * image.stride;
        int left = p[64 * 4 + 1], right = p[192 * 4 + 1];
        std::cout << "page=" << index << " green=" << left << "," << right << std::endl;
        CHECK(std::abs(left - right) > 100 && p[64 * 4 + 3] == 255);
        exr_bitmap_free(&image);
        if (pdf) {
            exr_fixed_text *text = nullptr;
            CHECK(exr2_large_text(doc, index, nullptr, &text, &error) == EXR_OK && text);
            size_t start = 0, end = 0;
            CHECK(exr_fixed_text_find(text, "Panel", 5, 0, nullptr, &start, &end, &error) == EXR_OK);
            CHECK(start != SIZE_MAX && end - start == 5);
            exr_text_region *regions = nullptr;
            size_t count = 0;
            CHECK(exr_fixed_text_select(text, start, end, nullptr, &regions, &count, &error) == EXR_OK);
            CHECK(count && regions);
            exr_free(regions);
            exr_fixed_text_free(text);
        }
    }
    if (pdf) {
        auto read = exr2_large_pdf_bytes_read(doc);
        std::cout << "pdf_total_read=" << read << std::endl;
        CHECK(read < fs::file_size(path) / 2);
    }
    exr2_large_close(doc);
    exr2_large_close(nullptr);
    std::cout << "read_peak_KiB=" << peak_kib() << std::endl;
    CHECK(peak_kib() > 0);
    if (pdf && !boundary) {
        CHECK(exr_library_open(":memory:", &library, &error) == EXR_OK);
        exr2_large_result result{};
        auto status = exr2_large_import(library, EXR_PDF, RESTRICTED_PDF, nullptr, nullptr, &result, &error);
        if (exr_pdf_crypto_available()) {
            CHECK(status == EXR_OK);
            CHECK(exr2_large_open(library, result.id, EXR_PDF, nullptr, &doc, &error) == EXR_OK);
            CHECK(!exr2_large_permits(doc, EXR_PDF_PERMIT_COPY));
            CHECK(!exr2_large_permits(doc, EXR_PDF_PERMIT_ANNOTATE));
            exr_fixed_text *text = nullptr;
            CHECK(exr2_large_text(doc, 0, nullptr, &text, &error) == EXR_UNSUPPORTED && !text);
            exr2_large_close(doc);
            std::cout << "restricted PDF text denied\n";
        } else {
            CHECK(status != EXR_OK && !result.id);
            std::cout << "encrypted PDF rejected by SDK without crypto\n";
        }
        exr_library_close(library);
    }
}
