// SPDX-License-Identifier: MIT
// Public SDK consumer. Link against the Rust ABI library.
#include <exr/edit.h>
#include <cassert>
#include <cstring>
#include <cstdio>

int main(int argc, char **argv) {
    assert(argc == 2);
    exr_edit_doc *doc = nullptr;
    exr_edit_options options = exr_edit_defaults();
    assert(options.undo_depth == 100);
    assert(exr_edit_doc_create(nullptr, 0, nullptr, 0, nullptr, 0, &options, &doc) == EXR_OK);
    exr_edit_id id = 0;
    exr_edit_run run{};
    run.text = "Hello";
    run.text_size = 5;
    assert(exr_edit_insert_paragraph(doc, 0, &run, 1, nullptr, &id) == EXR_OK);
    const auto *first = exr_edit_block_at(doc, 0);
    assert(first == exr_edit_find_block(doc, id));
    const auto *text = first->runs[0].text;
    exr_edit_id copy = 0;
    assert(exr_edit_insert_paragraph(doc, 0, first->runs, 1, &first->props, &copy) == EXR_OK);
    assert(first == exr_edit_block_at(doc, 1));
    assert(text == first->runs[0].text);
    assert(exr_edit_set_run_text(doc, copy, 0, text, 5) == EXR_OK);
    assert(!std::strcmp(text, "Hello"));

    size_t count = 0;
    auto *sections = exr_edit_sections(doc, &count);
    assert(count == 1);
    auto section = sections[0].id;
    auto *tx = exr_edit_begin(doc);
    assert(tx);
    assert(exr_edit_set_header_footer_text(doc, section, 0, 0, "Chapter", 7) == EXR_OK);
    assert(exr_edit_set_header_footer_flags(doc, section, 1, 1) == EXR_OK);
    assert(exr_edit_commit(tx) == EXR_OK);
    void *bytes = nullptr;
    size_t size = 0;
    exr_error error{};
    assert(exr_edit_docx_write(doc, &bytes, &size, &error) == EXR_OK);
    assert(bytes && size > 0);
    exr_edit_doc_free(doc);
    auto *file = std::fopen(argv[1], "wb");
    assert(file);
    assert(std::fwrite(bytes, 1, size, file) == size);
    assert(std::fclose(file) == 0);
    exr_free(bytes);
    assert(exr_edit_docx_open(argv[1], nullptr, &doc, &error) == EXR_OK);
    section = exr_edit_sections(doc, &count)[0].id;
    unsigned a = 0, b = 0;
    assert(exr_edit_header_footer_flags(doc, section, &a, &b) == EXR_OK && a && b);
    char *header = nullptr;
    assert(exr_edit_header_footer_text(doc, section, 0, 0, &header, &size) == EXR_OK);
    exr_edit_doc_free(doc);
    assert(size == 7 && !std::strcmp(header, "Chapter"));
    exr_free(header);
    std::puts("edit C++ lifetime and file round-trip passed");
}
