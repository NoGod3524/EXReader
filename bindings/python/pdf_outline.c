/* SPDX-License-Identifier: MIT */
/* Private wheel helper. It links the existing PDF parser without adding
   symbols to the SDK's shared library. */
#include "pdf_crypto.h"
#include "pdf_internal.h"

#ifdef _WIN32
#define OUTLINE_API __declspec(dllexport)
#else
#define OUTLINE_API __attribute__((visibility("default")))
#endif

typedef int (*outline_sink)(const char *title, size_t level, size_t page);

typedef struct {
  exr_pdf_file *file;
  exr_pdf_page_info *pages;
  size_t page_count, items, title_bytes, name_work;
  unsigned char *seen;
  outline_sink sink;
  exr_status status;
  exr_error *error;
} outline;

static uint32_t resolve(outline *reader, uint32_t id) {
  uint32_t value = EXR_PDF_NONE;
  if (reader->status == EXR_OK)
    reader->status = exr_pdf_resolve(reader->file, id, &value, reader->error);
  return value;
}

static uint32_t property(outline *reader, uint32_t id, const char *name) {
  return resolve(reader, exr_pdf_get(reader->file, id, name));
}

static uint32_t array_first(outline *reader, uint32_t id) {
  const exr_pdf_value *value = exr_pdf_value_at(reader->file, id);
  return value && value->kind == EXR_PDF_ARRAY ? value->first : EXR_PDF_NONE;
}

static uint32_t sibling(outline *reader, uint32_t id) {
  const exr_pdf_value *value = exr_pdf_value_at(reader->file, id);
  return value ? value->next : EXR_PDF_NONE;
}

static uint32_t find_named(outline *reader, uint32_t tree, const unsigned char *name,
                           size_t size, unsigned depth) {
  uint32_t id;
  if (tree == EXR_PDF_NONE || reader->status != EXR_OK)
    return EXR_PDF_NONE;
  if (depth == 32 || ++reader->name_work > 1048576) {
    reader->status = exr_fail(reader->error, EXR_LIMIT, "PDF destination tree work limit exceeded");
    return EXR_PDF_NONE;
  }
  id = array_first(reader, property(reader, tree, "Names"));
  while (id != EXR_PDF_NONE && reader->status == EXR_OK) {
    uint32_t value = sibling(reader, id);
    size_t bytes = 0;
    const unsigned char *key = exr_pdf_bytes(reader->file, resolve(reader, id), &bytes);
    if (++reader->name_work > 1048576) {
      reader->status = exr_fail(reader->error, EXR_LIMIT, "PDF destination tree work limit exceeded");
      return EXR_PDF_NONE;
    }
    if (key && size == bytes && !memcmp(key, name, size))
      return resolve(reader, value);
    id = sibling(reader, value);
  }
  id = array_first(reader, property(reader, tree, "Kids"));
  while (id != EXR_PDF_NONE && reader->status == EXR_OK) {
    uint32_t found = find_named(reader, resolve(reader, id), name, size, depth + 1);
    if (found != EXR_PDF_NONE)
      return found;
    id = sibling(reader, id);
  }
  return EXR_PDF_NONE;
}

static uint32_t named_destination(outline *reader, uint32_t id, exr_pdf_kind kind) {
  uint32_t root = exr_pdf_root(reader->file);
  unsigned char name[4097];
  size_t size = 0;
  const unsigned char *bytes = exr_pdf_bytes(reader->file, id, &size);
  if (!bytes || size >= sizeof(name))
    return EXR_PDF_NONE;
  memcpy(name, bytes, size);
  name[size] = 0;
  if (kind == EXR_PDF_NAME && !memchr(name, 0, size))
    return property(reader, property(reader, root, "Dests"), (const char *)name);
  return find_named(reader, property(reader, property(reader, root, "Names"), "Dests"),
                    name, size, 0);
}

static size_t destination_page(outline *reader, uint32_t item) {
  uint32_t destination = property(reader, item, "Dest");
  const exr_pdf_value *value;
  if (destination == EXR_PDF_NONE) {
    uint32_t action = property(reader, item, "A");
    if (exr_pdf_name_is(reader->file, property(reader, action, "S"), "GoTo"))
      destination = property(reader, action, "D");
  }
  value = exr_pdf_value_at(reader->file, destination);
  if (value && (value->kind == EXR_PDF_NAME || value->kind == EXR_PDF_STRING))
    destination = named_destination(reader, destination, value->kind);
  value = exr_pdf_value_at(reader->file, destination);
  if (value && value->kind == EXR_PDF_DICT)
    destination = property(reader, destination, "D");
  uint32_t target = resolve(reader, array_first(reader, destination));
  if (target != EXR_PDF_NONE) {
    /* ponytail: scan the bounded page directory per bookmark. Index it if
       real documents spend significant time in destination resolution. */
    for (size_t i = 0; i < reader->page_count; i++)
      if (reader->pages[i].object == target)
        return i;
  }
  return SIZE_MAX;
}

static void visit(outline *reader, uint32_t item, size_t level) {
  while (item != EXR_PDF_NONE && reader->status == EXR_OK) {
    const exr_pdf_value *value = exr_pdf_value_at(reader->file, item);
    if (value && value->kind == EXR_PDF_NULL)
      return;
    if (level > 64 || ++reader->items > 10000 || item >= EXR_PDF_MAX_VALUES) {
      reader->status = exr_fail(reader->error, EXR_LIMIT, "PDF bookmark tree limit exceeded");
      return;
    }
    if (!value || value->kind != EXR_PDF_DICT || (reader->seen[item / 8] & (1u << (item % 8)))) {
      reader->status = exr_fail(reader->error, EXR_FORMAT, "Invalid or cyclic PDF bookmark tree");
      return;
    }
    reader->seen[item / 8] |= (unsigned char)(1u << (item % 8));
    char *title = NULL;
    reader->status = exr_pdf_metadata_string(reader->file, exr_pdf_get(reader->file, item, "Title"),
                                             &title, reader->error);
    if (reader->status == EXR_OK && title) {
      reader->title_bytes += strlen(title);
      size_t page = destination_page(reader, item);
      if (reader->title_bytes > 8 * 1024 * 1024)
        reader->status = exr_fail(reader->error, EXR_LIMIT, "PDF bookmark titles exceed 8 MiB");
      if (reader->status == EXR_OK && !reader->sink(title, level, page))
        reader->status = exr_fail(reader->error, EXR_CANCELLED, "PDF bookmark collection stopped");
    }
    free(title);
    if (reader->status == EXR_OK)
      visit(reader, property(reader, item, "First"), level + 1);
    item = property(reader, item, "Next");
  }
}

OUTLINE_API exr_status exreader_read_outline(const char *path, outline_sink sink, exr_error *error) {
  exr_mapping mapping = {0};
  outline reader = {0};
  reader.sink = sink;
  reader.error = error;
  reader.status = exr_map_file(path, &mapping, error);
  if (reader.status == EXR_OK)
    reader.status = exr_pdf_open_password(mapping.address, mapping.size, EXR_STREAM_MAX,
                                         NULL, 0, NULL, NULL, &reader.file, error);
  if (reader.status == EXR_OK) {
    uint32_t root = property(&reader, exr_pdf_root(reader.file), "Outlines");
    uint32_t first = property(&reader, root, "First");
    if (first != EXR_PDF_NONE && reader.status == EXR_OK) {
      reader.status = exr_pdf_pages(reader.file, &reader.pages, &reader.page_count, error);
      if (reader.status == EXR_OK) {
        reader.seen = calloc(EXR_PDF_MAX_VALUES / 8, 1);
        if (!reader.seen)
          reader.status = exr_fail(error, EXR_MEMORY, "PDF bookmark tracking allocation failed");
        else
          visit(&reader, first, 1);
      }
    }
  }
  free(reader.seen);
  free(reader.pages);
  exr_pdf_close(reader.file);
  exr_unmap(&mapping);
  return reader.status;
}
