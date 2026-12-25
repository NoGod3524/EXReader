// SPDX-License-Identifier: MIT
#include "large_docs2.h"
#include <exr/text.h>
#include <chrono>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <string>
#include <vector>

namespace fs = std::filesystem;
using Clock = std::chrono::steady_clock;
#define CHECK(expr) do { if (!(expr)) { std::cerr << __LINE__ << ": " #expr " failed: " \
    << error.message << '\n'; return 1; } } while (0)

int main(int argc, char **argv) {
    exr_error error{};
    CHECK(argc == 4);
    const auto dir = fs::canonical(argv[1]);
    const std::string kind = argv[2];
    const bool pdf = kind == "pdf", boundary = std::string(argv[3]) == "boundary";
    const auto format = pdf ? EXR_PDF : EXR_CBZ;
    const auto path = (dir / ("panels." + kind)).string();
    const auto bytes = fs::file_size(path);
    const char *sha = pdf
        ? (boundary ? "6f3ade24e4a739b815dd05815d23df753b2144a1220ab036bc70ed85d437a9f0"
                    : "32ebc7cd4fe0cbeea1fc1105057276b45c96ffcf586343bf3df8b69c2f4b7713")
        : (boundary ? "2cd91782fc5400920a18fa4d6931e582b3f5306746dbec15a593dad7383ea105"
                    : "d13e90eaafacfea005fbc5aef91fcba9f883565697288cb011610f555b95f488");
    std::string suffix;
    CHECK(std::ifstream(dir / (kind + ".id")) >> suffix);
    auto db = (dir / (kind + suffix + ".db")).string();
    auto root = (dir / (kind + "-cache-" + std::to_string(Clock::now().time_since_epoch().count()))).string();
    CHECK(fs::create_directory(root));
    auto target = fs::path(root) / (std::string("exr2-") + sha + "." + kind);
    exr_library *library = nullptr;
    CHECK(exr_library_open(db.c_str(), &library, &error) == EXR_OK);
    exr_book *books = nullptr;
    size_t n = 0;
    CHECK(exr_library_books(library, nullptr, &books, &n, &error) == EXR_OK && n == 1);
    auto id = books[0].id;
    exr_books_free(books, n);
    exr_fixed_open_options opts{};
    opts.struct_size = sizeof(opts);
    if (pdf) CHECK(exr_font_open(TEST_FONT, &opts.fallback_font, &error) == EXR_OK);
    exr2_large_document *doc = nullptr;
    auto start = Clock::now();
    auto mark = [&](const char *label) {
        auto now = Clock::now();
        std::cout << kind << " bytes=" << bytes << " " << label << "_ms="
                  << std::chrono::duration<double, std::milli>(now-start).count() << std::endl;
        start = now;
    };
    auto open = [&](const char *where, bool hit) {
        auto status = exr2_large_open_cached(library, id, format, &opts, where, bytes, sha, &doc, &error);
        return status == EXR_OK && bool(exr2_large_cache_hit(doc)) == hit;
    };
    auto store = [&] {
        return exr2_large_cache_store(root.c_str(), format, path.c_str(), bytes, sha, nullptr, &error);
    };
    CHECK(store() == EXR_OK);
    mark("publish");
    for (bool hit : {false, true}) {
        CHECK(open(hit ? root.c_str() : nullptr, hit));
        mark(hit ? "cache_open_sha" : "sdk_open");
        size_t pages = exr_fixed_page_count(exr2_large_handle(doc));
        CHECK(pages == (boundary ? 42 : 12));
        for (size_t page : {size_t(0), pages - 1}) {
            exr_bitmap bitmap{};
            CHECK(exr2_large_render(doc, page, pdf ? 600./512 : 600./1024, nullptr, &bitmap, &error) == EXR_OK);
            CHECK(bitmap.width == 600 && bitmap.height == 600);
            auto row = bitmap.pixels + 100 * bitmap.stride;
            CHECK(std::abs(int(row[100*4+1]) - int(row[500*4+1])) > 100);
            exr_bitmap_free(&bitmap);
            mark(hit ? (page ? "cache_last" : "cache_first") : (page ? "sdk_last" : "sdk_first"));
        }
        if (pdf) CHECK(exr2_large_pdf_bytes_read(doc) > 0);
        exr2_large_close(doc);
        start = Clock::now();
    }
    CHECK(open(root.c_str(), true));
    mark("cache_reopen_sha");
    exr2_large_close(doc);
    exr2_large_cache_remove(root.c_str(), format, sha);
    CHECK(!fs::exists(target));
    CHECK(exr2_large_cache_restore(root.c_str(), format, library, id, bytes, sha, nullptr, &error) == EXR_OK);
    mark("sdk_restore_4MiB_sha");
    CHECK(open(root.c_str(), true));
    exr2_large_close(doc);
    if (!boundary) {
        // Stale length, same-size substitution, unsafe key, and disabled/missing cache.
        fs::resize_file(target, bytes - 1);
        CHECK(open(root.c_str(), false) && !fs::exists(target));
        exr2_large_close(doc);
        CHECK(store() == EXR_OK);
        CHECK(std::fstream(target, std::ios::binary | std::ios::in | std::ios::out).put('!'));
        CHECK(open(root.c_str(), false) && !fs::exists(target));
        exr2_large_close(doc);
        CHECK(open(root.c_str(), false));
        exr2_large_close(doc);
        CHECK(exr2_large_cache_store(root.c_str(), format, path.c_str(), bytes, "../other", nullptr, &error) != EXR_OK);
        exr_control stop{[](void *) { return 1; }, nullptr, nullptr};
        CHECK(exr2_large_cache_store(root.c_str(), format, path.c_str(), bytes, sha, &stop, &error) == EXR_CANCELLED);
        auto keep = fs::path(root) / "unrelated.pdf";
        CHECK(std::ofstream(keep) << "keep");
        std::error_code ec;
        fs::create_symlink(keep, target, ec);
        if (!ec) {
            CHECK(store() != EXR_OK);
            exr2_large_cache_remove(root.c_str(), format, sha);
            CHECK(fs::is_symlink(target) && fs::file_size(keep) == 4);
            fs::remove(target);
        }
        auto old = fs::path(root) / ("exr2-" + std::string(64, 'a') + ".cbz");
        auto other = fs::path(root) / ("exr2-" + std::string(64, 'b') + ".pdf");
        for (auto &item : {old, other}) {
            CHECK(std::ofstream(item) << "x");
            fs::resize_file(item, EXR2_LARGE_MAX_BYTES);
        }
        fs::last_write_time(old, fs::last_write_time(other) - std::chrono::seconds(10));
        CHECK(store() == EXR_OK && !fs::exists(old) && fs::exists(other) && fs::exists(keep));
        fs::resize_file(other, (256u << 20) - bytes);
        CHECK(store() == EXR_OK && fs::exists(other)); // Replacement counts only once.
        CHECK(std::fstream(target, std::ios::in | std::ios::out).put('!'));
        CHECK(store() == EXR_OK && open(root.c_str(), true));
        exr2_large_close(doc);
    }
    exr2_large_cache_remove(root.c_str(), format, sha);
    if (opts.fallback_font) exr_font_free(opts.fallback_font);
    exr_library_close(library);
    return 0;
}
