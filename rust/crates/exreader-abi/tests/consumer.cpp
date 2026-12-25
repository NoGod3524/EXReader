// SPDX-License-Identifier: MIT
// Independent C++ consumer of the public C headers and DLL import library.
#include <exreader.h>
#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <iterator>
#include <string>
#include <vector>

static exr_error error{};
static unsigned checks;
#define REQUIRE(expr) do { ++checks; if (!(expr)) { \
    std::fprintf(stderr, "consumer.cpp:%d failed %s (%d, %s)\n", \
                 __LINE__, #expr, error.code, error.message); std::exit(1); } } while (0)
#define SUCCESS(expr) REQUIRE((expr) == EXR_OK)

static std::string read_file(const std::string &path) {
    std::ifstream in(path, std::ios::binary);
    REQUIRE(in.good());
    return {std::istreambuf_iterator<char>(in), std::istreambuf_iterator<char>()};
}

static void cfi_vectors(const char *path) {
    std::ifstream lines(path);
    std::string line;
    unsigned valid = 0, invalid = 0;
    while (std::getline(lines, line)) {
        if (line.empty() || line.front() == '#') continue;
        auto separator = line.find('\t');
        REQUIRE(separator != std::string::npos);
        auto text = line.substr(separator + 1);
        int expected = std::stoi(line.substr(0, separator));
        exr_cfi_diagnostic diag{};
        exr_cfi *parsed = nullptr;
        auto code = exr_cfi_parse(text.c_str(), &parsed, &diag, &error);
        if (diag.code != expected) std::fprintf(stderr, "CFI %s expected %d, got %d\n", text.c_str(), expected, diag.code);
        REQUIRE(diag.code == expected && diag.byte <= text.size());
        if (expected) {
            ++invalid;
            REQUIRE(code == EXR_FORMAT && !parsed);
            continue;
        }
        ++valid;
        SUCCESS(code);
        char *encoded = nullptr, *a = nullptr, *b = nullptr;
        SUCCESS(exr_cfi_serialize(parsed, &encoded, &error));
        SUCCESS(exr_cfi_endpoints(parsed, &a, &b, &error));
        bool range = exr_cfi_is_range(parsed) != 0;
        exr_cfi_free(parsed);
        REQUIRE(encoded == (text.find("epubcfi(") == 0 ? text : "epubcfi(" + text + ")"));
        if (!range) REQUIRE(!std::strcmp(encoded, a) && !std::strcmp(a, b));
        for (const char *s : {a, b}) {
            SUCCESS(exr_cfi_parse(s, &parsed, nullptr, &error));
            REQUIRE(!exr_cfi_is_range(parsed));
            exr_cfi_free(parsed);
        }
        exr_free(encoded); exr_free(a); exr_free(b);
    }
    REQUIRE(valid > 10 && invalid > 10);
    exr_cfi *bad = nullptr;
    exr_cfi_diagnostic diag{};
    REQUIRE(exr_cfi_parse("/4[\xff]", &bad, &diag, &error) == EXR_ENCODING);
    REQUIRE(!bad && diag.code == EXR_CFI_ENCODING && diag.byte == 3);
    std::printf("CFI syntax vectors: %u valid, %u invalid\n", valid, invalid);
}

static void mapping(exr_document *doc) {
    exr_cfi_point p{}, q{};
    SUCCESS(exr_document_cfi_point_at(doc, 0, 0, nullptr, &p, &error));
    SUCCESS(exr_document_cfi_point_at(doc, 0, 1, nullptr, &q, &error));
    size_t offset = 0;
    SUCCESS(exr_document_cfi_point_offset(doc, 0, &q, nullptr, &offset, &error));
    REQUIRE(offset == 1);
    for (bool quoted : {false, true}) {
        char *full = nullptr, *local = nullptr;
        if (quoted) {
            SUCCESS(exr_document_cfi_create_quoted(doc, 0, &p, 1, nullptr, &full, &error));
            SUCCESS(exr_document_cfi_path_create_quoted(doc, 0, &p, 1, nullptr, &local, &error));
        } else {
            SUCCESS(exr_document_cfi_create(doc, 0, &p, nullptr, &full, &error));
            SUCCESS(exr_document_cfi_path_create(doc, 0, &p, nullptr, &local, &error));
        }
        REQUIRE(std::strstr(full, local) && std::strchr(full, '!'));
        exr_cfi_point round{};
        size_t chapter = SIZE_MAX;
        SUCCESS(exr_document_cfi_resolve(doc, full, nullptr, &chapter, &round, &error));
        REQUIRE(chapter == 0 && round.node == p.node && round.offset == p.offset);
        SUCCESS(exr_document_cfi_path_resolve(doc, 0, local, nullptr, &round, &error));
        REQUIRE(round.node == p.node && round.offset == p.offset);
        exr_free(local); exr_free(full);
    }
    exr_cfi_range range{0, 0, p, q}, round{};
    char *encoded = nullptr;
    SUCCESS(exr_document_cfi_range_create(doc, &range, nullptr, &encoded, &error));
    SUCCESS(exr_document_cfi_range_resolve(doc, encoded, nullptr, &round, &error));
    REQUIRE(round.start.node == p.node && round.start.offset == p.offset);
    REQUIRE(round.end.node == q.node && round.end.offset == q.offset);
    exr_free(encoded);
}

static void documents(const std::string &fixtures) {
    REQUIRE(!std::strcmp(exr_version(), EXR_SDK_VERSION) && exr_abi_version() == EXR_ABI_VERSION);
    exr_document *doc = nullptr;
    const auto book = fixtures + "/navigation-epub3.epub";
    auto bytes = read_file(book);
    SUCCESS(exr_epub_validate(book.c_str(), &error));
    SUCCESS(exr_epub_validate_memory(bytes.data(), bytes.size(), &error));
    SUCCESS(exr_document_open_memory(EXR_EPUB, bytes.data(), bytes.size(), &doc, &error));
    REQUIRE(exr_document_format(doc) == EXR_EPUB && exr_document_memory_size(doc) > 0);
    REQUIRE(!std::strcmp(exr_document_title(doc), "Navigation fixture"));
    REQUIRE(exr_document_page_progression(doc) == EXR_DIRECTION_LTR);
    const char *text = exr_document_text(doc, nullptr);
    size_t begin = SIZE_MAX, end = SIZE_MAX, count = 0;
    SUCCESS(exr_document_find(doc, "A", 0, &begin, &end, &error));
    REQUIRE(begin == 0 && end == 1 && text[0] == 'A');
    auto blocks = exr_document_blocks(doc, &count);
    REQUIRE(count >= 2 && blocks[0].start == 0 && blocks[0].end == 1);
    auto resources = exr_document_resources(doc, &count);
    REQUIRE(count == 5 && !std::strcmp(resources[0].id, "a"));
    size_t resource = SIZE_MAX, node = SIZE_MAX;
    SUCCESS(exr_document_resolve(doc, 0, "a.xhtml#start", &resource, &node, &error));
    auto nodes = exr_document_nodes(doc, &count);
    REQUIRE(resource == 0 && node < count);
    REQUIRE(!std::strcmp(exr_node_attribute(nodes + node, "id"), "start"));
    void *data = nullptr;
    size_t n = 0;
    SUCCESS(exr_document_resource(doc, resource, &data, &n, &error));
    REQUIRE(std::string(static_cast<char *>(data), n).find(">A</p>") != std::string::npos);
    exr_free(data);
    REQUIRE(!exr_document_media(doc, &count) && !count);
    mapping(doc);
    REQUIRE(exr_document_nodes(doc, nullptr) == nodes && exr_document_text(doc, nullptr) == text);
    exr_navigation *nav = nullptr;
    SUCCESS(exr_document_navigation(doc, &nav, &count, &error));
    exr_document_free(doc);
    REQUIRE(count > 0 && nav[0].label && *nav[0].label && nav[0].href && *nav[0].href);
    exr_navigation_free(nav, count);
    exr_metadata_entry change{"http://purl.org/dc/terms/title", "New title"};
    SUCCESS(exr_epub_metadata_write(bytes.data(), bytes.size(), &change, 1, nullptr, nullptr, &data, &n, &error));
    SUCCESS(exr_document_open_memory(EXR_EPUB, data, n, &doc, &error));
    exr_free(data);
    REQUIRE(!std::strcmp(exr_document_title(doc), "New title"));
    exr_document_free(doc);
    const char html[] = "<html><body><p id='place'>Hello</p></body></html>";
    SUCCESS(exr_document_open_memory(EXR_HTML, html, sizeof(html)-1, &doc, &error));
    exr_location location{};
    SUCCESS(exr_document_locate(doc, "place", &location, &error));
    REQUIRE(location.state == EXR_LINK_FOUND && location.offset == 0);
    exr_document_free(doc);
    const char xmp[] = R"(<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Example</dc:title></rdf:Description></rdf:RDF>)";
    exr_metadata_entry *entries = nullptr;
    SUCCESS(exr_metadata_read_xmp(xmp, sizeof(xmp)-1, nullptr, &entries, &count, &error));
    REQUIRE(count == 1 && !std::strcmp(entries[0].value, "Example"));
    exr_metadata_free(entries, count);
}


struct Reader {
    std::string data = "  first\r\n  second  ";
    size_t chunk = 2;
    size_t reads = 0;
    static size_t read(void *ctx, uint64_t at, void *dst, size_t size) {
        auto &r = *static_cast<Reader *>(ctx);
        ++r.reads;
        REQUIRE(at + size <= r.data.size());
        auto n = std::min(size, r.chunk);
        std::memcpy(dst, r.data.data() + at, n);
        return n;
    }
};
static void stream() {
    Reader r;
    exr_source source{r.data.size(), Reader::read, nullptr, &r, {}};
    uint64_t start = 0, end = 0;
    SUCCESS(exr_txt_find_source(&source, "st\nsec", 0, &start, &end, &error));
    REQUIRE(start == 3 && end == 9 && r.reads > 6);
    exr_anchor quote{};
    SUCCESS(exr_txt_anchor_create_source(&source, 6, 12, &quote, &error));
    REQUIRE(!std::strcmp(quote.exact, "second"));
    r.data.insert(0, "head\n");
    source.size = r.data.size();
    exr_anchor_match match{};
    SUCCESS(exr_txt_anchor_resolve_source(&source, &quote, &match, &error));
    REQUIRE(match.state == EXR_ANCHOR_FOUND && match.start == 11 && match.end == 17);
    exr_document *doc = nullptr;
    SUCCESS(exr_document_open_memory(EXR_TXT, r.data.data(), r.data.size(), &doc, &error));
    SUCCESS(exr_anchor_resolve_ex(doc, &quote, nullptr, &match, &error));
    REQUIRE(match.state == EXR_ANCHOR_FOUND && match.start == 11);
    exr_document_free(doc);
    exr_anchor_free(&quote);
    r.chunk = 0;
    REQUIRE(exr_txt_find_source(&source, "st", 0, &start, &end, &error) == EXR_IO);
    REQUIRE(start == UINT64_MAX && end == UINT64_MAX);
}

struct Provider {
    unsigned calls = 0, releases = 0, draws = 0;
    exr_metadata_entry property{"example:key", "retained"};
    exr_page_annotation annotation{};
    static exr_status draw(void *, size_t, const double *, const exr_draw_sink *,
                           const exr_control *, exr_error *) { return EXR_UNSUPPORTED; }
    static exr_status extended(void *ctx, size_t page, const double *m, const exr_draw_sink_ex *sink,
                               const exr_control *, exr_error *err) {
        ++static_cast<Provider *>(ctx)->draws;
        REQUIRE(page == 0 && sink->struct_size >= sizeof(*sink));
        if (!sink->base.path) return EXR_OK;
        exr_path_segment path[5]{};
        path[0].verb = EXR_PATH_MOVE;
        path[1].verb = path[2].verb = path[3].verb = EXR_PATH_LINE;
        path[4].verb = EXR_PATH_CLOSE;
        path[1].points[0] = {4, 0};
        path[2].points[0] = {4, 4};
        path[3].points[0] = {0, 4};
        auto style = exr_draw_style_defaults();
        style.fill = 0x4080ffff;
        return sink->base.path(sink->base.context, path, 5, m, &style, err);
    }
    static exr_status load(void *ctx, size_t page, const exr_control *c, exr_fixed_text **out, exr_error *err) {
        ++static_cast<Provider *>(ctx)->calls;
        if (page == 1) return exr_fixed_text_create(nullptr, 0, nullptr, 0, c, out, err);
        if (page == 3) return EXR_IO;
        exr_text_region region{0, 2, {0, 0, 3, 0, 3, 2, 0, 2}, 0};
        return exr_fixed_text_create(page ? "CD" : "AB", 2, &region, 1, c, out, err);
    }
    static exr_status metadata(void *ctx, const exr_control *, const exr_metadata_entry **out,
                               size_t *n, exr_error *) {
        *n = 1; *out = &static_cast<Provider *>(ctx)->property; return EXR_OK;
    }
    static exr_status annotations(void *ctx, size_t, const exr_control *, const exr_page_annotation **out,
                                  size_t *n, exr_error *) {
        *n = 1; *out = &static_cast<Provider *>(ctx)->annotation; return EXR_OK;
    }
    static void release(void *ctx) { ++static_cast<Provider *>(ctx)->releases; }
};

static void fixed() {
    Provider p;
    exr_fixed_page pages[4]{};
    for (auto &page : pages) page.geometry = {{0, 0, 8, 4}, 1, 0, 1};
    exr_fixed_input in{sizeof(in), "C++ provider", pages, 4, Provider::draw, &p, Provider::release,
                       Provider::load, Provider::metadata, Provider::annotations, Provider::extended};
    exr_fixed_document *doc = nullptr;
    SUCCESS(exr_fixed_create(&in, &doc, &error));
    REQUIRE(exr_fixed_page_count(doc) == 4 && !p.calls);
    const exr_fixed_page *first = nullptr;
    SUCCESS(exr_fixed_page_at(doc, 0, nullptr, &first, &error));
    REQUIRE(!std::strcmp(first->id, "page-1"));
    exr_search_match result{};
    SUCCESS(exr_document_search(doc, 0, "BC", nullptr, &result, &error));
    REQUIRE(result.start == 1 && result.end == 3 && result.start_page == 0 && result.end_page == 2);
    REQUIRE(p.calls == 3);
    REQUIRE(exr_document_search(doc, 0, "absent", nullptr, &result, &error) == EXR_IO);
    REQUIRE(result.start == SIZE_MAX && result.end_page == SIZE_MAX);
    exr_fixed_text *snapshot = nullptr;
    REQUIRE(exr_fixed_page_text(doc, 1, nullptr, &snapshot, &error) == EXR_NO_TEXT_LAYER && !snapshot);
    SUCCESS(exr_fixed_page_text(doc, 0, nullptr, &snapshot, &error));
    exr_text_region region{}, *words = nullptr;
    uint32_t scalar = 0;
    SUCCESS(exr_fixed_character_at(doc, 0, 1, 1, nullptr, &region, &scalar, &error));
    REQUIRE(scalar == 'A' && region.end == 2 && region.quad[2] == 3);
    size_t n = 0;
    SUCCESS(exr_fixed_text_words(snapshot, &words, &n, &error));
    REQUIRE(n == 1 && words[0].end == 2);
    exr_free(words);
    exr_reading_item *order = nullptr;
    SUCCESS(exr_fixed_text_reading_order(snapshot, 0, &order, &n, &error));
    REQUIRE(n == 1 && order[0].word == 0 && order[0].line == 0);
    exr_free(order);
    exr_fixed_text_free(snapshot);
    exr_draw_sink_ex sink{};
    sink.struct_size = sizeof(sink);
    SUCCESS(exr_fixed_draw_ex(doc, 0, nullptr, &sink, nullptr, &error));
    REQUIRE(p.draws == 1);
    exr_bitmap all{}, tile{};
    SUCCESS(exr_fixed_render_ex(doc, 0, 1, nullptr, &all, &error));
    REQUIRE(all.width == 8 && all.height == 4 && all.channels == 4);
    REQUIRE(all.pixels[0] == 64 && all.pixels[1] == 128 && all.pixels[7 * 4] == 255);
    SUCCESS(exr_fixed_render_tile(doc, 0, 1, 3, 1, 3, 2, nullptr, &tile, &error));
    REQUIRE(tile.width == 3 && tile.height == 2);
    for (size_t row = 0; row < 2; ++row)
        REQUIRE(!std::memcmp(tile.pixels + row * tile.stride, all.pixels + (row + 1) * all.stride + 12, 12));
    SUCCESS(exr_bitmap_write_png(&tile, "tile.png", &error));
    SUCCESS(exr_bitmap_write_bmp(&tile, "tile.bmp", &error));
    REQUIRE(read_file("tile.png").substr(0, 8) == "\x89PNG\r\n\x1a\n");
    REQUIRE(read_file("tile.bmp").substr(0, 2) == "BM");
    exr_bitmap_free(&all); exr_bitmap_free(&tile);
    exr_fixed_render_options opts{};
    opts.work_budget = 1;
    REQUIRE(exr_fixed_render_ex(doc, 0, 1, &opts, &tile, &error) == EXR_LIMIT && !tile.pixels);
    exr_metadata_entry *metadata = nullptr;
    SUCCESS(exr_fixed_load_metadata(doc, nullptr, &metadata, &n, &error));
    REQUIRE(n == 1);
    p.annotation.kind = "highlight";
    p.annotation.properties = &p.property;
    p.annotation.property_count = 1;
    exr_page_annotation *notes = nullptr;
    SUCCESS(exr_fixed_load_annotations(doc, 0, nullptr, &notes, &n, &error));
    REQUIRE(n == 1);
    p.property.value = "changed";
    exr_fixed_free(doc);
    REQUIRE(p.releases == 1 && !std::strcmp(metadata[0].value, "retained"));
    REQUIRE(!std::strcmp(notes[0].properties[0].value, "retained"));
    exr_metadata_free(metadata, 1); exr_page_annotations_free(notes, n);
}

int main(int argc, char **argv) {
    REQUIRE(argc == 3);
    cfi_vectors(argv[2]);
    documents(argv[1]);
    stream();
    fixed();
    std::printf("%u independent SDK checks passed\n", checks);
}
