/* SPDX-License-Identifier: MIT */
#include "engine.h"
#include "pdf_internal.h"
#include "pdf_crypto.h"

#define OUTLINE_LIMIT 4096
#define OUTLINE_DEPTH 32

typedef struct {
    exr_pdf_file *file;
    uint32_t root;
    const exr_pdf_page_info *pages;
    size_t page_count, visits;
    uint32_t seen[OUTLINE_LIMIT];
    const exr_control *control;
    IrOutline *out;
} PdfOutline;

static uint32_t resolve(exr_pdf_file *file, uint32_t id)
{
    return id != EXR_PDF_NONE && exr_pdf_resolve(file, id, &id, NULL) == EXR_OK ? id : EXR_PDF_NONE;
}

static uint32_t get(exr_pdf_file *file, uint32_t node, const char *key)
{
    return node == EXR_PDF_NONE ? EXR_PDF_NONE : exr_pdf_get(file, node, key);
}

static uint32_t next(exr_pdf_file *file, uint32_t id)
{
    const exr_pdf_value *value = exr_pdf_value_at(file, id);
    return value ? value->next : EXR_PDF_NONE;
}

static uint32_t first(exr_pdf_file *file, uint32_t id)
{
    const exr_pdf_value *value = exr_pdf_value_at(file, id);
    return value && value->kind == EXR_PDF_ARRAY ? value->first : EXR_PDF_NONE;
}

static uint32_t named_tree(exr_pdf_file *file, uint32_t node, const unsigned char *name,
                           size_t length, unsigned depth, unsigned *budget)
{
    if (node == EXR_PDF_NONE || depth >= OUTLINE_DEPTH || !*budget) return EXR_PDF_NONE;
    --*budget;
    uint32_t names = resolve(file, get(file, node, "Names"));
    for (uint32_t key = first(file, names); key != EXR_PDF_NONE;) {
        uint32_t entry = next(file, key);
        if (entry == EXR_PDF_NONE || !*budget) break;
        --*budget;
        size_t size = 0;
        const unsigned char *bytes = exr_pdf_bytes(file, key, &size);
        if (bytes && size == length && !memcmp(bytes, name, length)) return entry;
        key = next(file, entry);
    }
    uint32_t children = resolve(file, get(file, node, "Kids"));
    for (uint32_t child = first(file, children); child != EXR_PDF_NONE && *budget; child = next(file, child)) {
        uint32_t found = named_tree(file, resolve(file, child), name, length, depth + 1, budget);
        if (found != EXR_PDF_NONE) return found;
    }
    return EXR_PDF_NONE;
}

static size_t destination(PdfOutline *outline, uint32_t entry)
{
    exr_pdf_file *file = outline->file;
    uint32_t dest = resolve(file, get(file, entry, "Dest"));
    if (dest == EXR_PDF_NONE) {
        uint32_t action = resolve(file, get(file, entry, "A"));
        if (!exr_pdf_name_is(file, resolve(file, get(file, action, "S")), "GoTo")) return SIZE_MAX;
        dest = resolve(file, get(file, action, "D"));
    }
    const exr_pdf_value *value = exr_pdf_value_at(file, dest);
    if (value && (value->kind == EXR_PDF_NAME || value->kind == EXR_PDF_STRING)) {
        size_t length;
        const unsigned char *bytes = exr_pdf_bytes(file, dest, &length);
        if (!bytes || !length || length > 1024) return SIZE_MAX;
        /* Resolution can grow the parser's byte arena. Keep a local copy. */
        unsigned char name[1025] = {0};
        memcpy(name, bytes, length);
        dest = EXR_PDF_NONE;
        if (!memchr(name, 0, length)) {
            uint32_t legacy = resolve(file, get(file, outline->root, "Dests"));
            dest = get(file, legacy, (const char *)name);
        }
        if (dest == EXR_PDF_NONE) {
            uint32_t names = resolve(file, get(file, outline->root, "Names"));
            unsigned budget = OUTLINE_LIMIT;
            dest = named_tree(file, resolve(file, get(file, names, "Dests")), name, length, 0, &budget);
        }
        dest = resolve(file, dest);
        value = exr_pdf_value_at(file, dest);
        if (value && value->kind == EXR_PDF_DICT) dest = resolve(file, get(file, dest, "D"));
    }
    uint32_t page = resolve(file, first(file, dest));
    for (size_t i = 0; page != EXR_PDF_NONE && i < outline->page_count; ++i)
        if (outline->pages[i].object == page) return i;
    return SIZE_MAX;
}

static exr_status walk(PdfOutline *outline, uint32_t current, unsigned level)
{
    exr_pdf_file *file = outline->file;
    while (current != EXR_PDF_NONE && level <= OUTLINE_DEPTH && outline->visits < OUTLINE_LIMIT) {
        if (exr_control_cancel(outline->control, NULL) != EXR_OK) return EXR_CANCELLED;
        current = resolve(file, current);
        const exr_pdf_value *value = exr_pdf_value_at(file, current);
        if (!value || value->kind != EXR_PDF_DICT) break;
        for (size_t i = 0; i < outline->visits; ++i)
            if (outline->seen[i] == current) return EXR_OK;
        outline->seen[outline->visits++] = current;
        char *title = NULL;
        exr_pdf_metadata_string(file, get(file, current, "Title"), &title, NULL);
        exr_status status = EXR_OK;
        if (title && *title)
            status = ir_outline_add(outline->out, title, strlen(title), level, destination(outline, current));
        free(title);
        if (status != EXR_OK) return status;
        status = walk(outline, get(file, current, "First"), level + 1);
        if (status != EXR_OK) return status;
        current = get(file, current, "Next");
    }
    return EXR_OK;
}

/* The public fixed-page ABI has no bookmark getter. Read the optional catalog
   lazily through the same EXReader PDF parser and keep the adapter app-private. */
exr_status ir_pdf_outline(const char *path, const exr_control *control, IrOutline *out)
{
    exr_mapping mapping = {0};
    exr_pdf_file *file = NULL;
    exr_pdf_page_info *pages = NULL;
    size_t count = 0;
    exr_status status = exr_map_file(path, &mapping, NULL);
    if (status == EXR_OK)
        status = exr_pdf_open_password(mapping.address, mapping.size, EXR_STREAM_MAX, NULL, 0, NULL,
            control, &file, NULL);
    if (status == EXR_OK) {
        exr_pdf_control(file, control);
        uint32_t root = resolve(file, exr_pdf_root(file));
        uint32_t tree = resolve(file, get(file, root, "Outlines"));
        if (tree != EXR_PDF_NONE) {
            status = exr_pdf_pages(file, &pages, &count, NULL);
            if (status == EXR_OK) {
                PdfOutline outline = {0};
                outline.file = file;
                outline.root = root;
                outline.pages = pages;
                outline.page_count = count;
                outline.control = control;
                outline.out = out;
                status = walk(&outline, get(file, tree, "First"), 1);
            }
        }
    }
    free(pages);
    exr_pdf_close(file);
    exr_unmap(&mapping);
    if (status != EXR_OK) ir_outline_free(out);
    return status;
}
