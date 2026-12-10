/* SPDX-License-Identifier: MIT */
#include <exreader.h>
#include <errno.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

typedef struct {
  exr_font *font;
  exr_fixed_document *fixed;
  exr_publication *publication;
  exr_session *session;
  const exr_part *parts;
  size_t part_count;
} reader;

typedef struct {
  const exr_document *doc;
  const exr_layout *layout;
  const exr_page *pages;
  size_t count;
} section;

typedef enum { INFO, TEXT, RENDER, SEARCH } operation;

static int number(const char *text, size_t *out) {
  char *end;
  if (*text < '0' || *text > '9')
    return 0;
  errno = 0;
  unsigned long long value = strtoull(text, &end, 10);
  if (errno || *end || value != (size_t)value)
    return 0;
  *out = (size_t)value;
  return 1;
}

static exr_status fail(exr_error *error, exr_status status, const char *message) {
  error->code = status;
  snprintf(error->message, sizeof(error->message), "%s", message);
  return status;
}

static exr_status open_reader(reader *book, const char *format, const char *path,
                              const char *font, exr_error *error) {
  if (strcmp(format, "pdf") && strcmp(format, "epub"))
    return fail(error, EXR_ARGUMENT, "Expected PDF or EPUB");
  exr_status status = exr_font_open(font, &book->font, error);
  if (status != EXR_OK)
    return status;
  if (!strcmp(format, "pdf")) {
    exr_fixed_open_options options = {0};
    options.struct_size = sizeof(options);
    options.fallback_font = book->font;
    book->part_count = 1;
    return exr_fixed_open(path, &options, &book->fixed, error);
  }
  status = exr_publication_open(path, &book->publication, error);
  if (status == EXR_OK) {
    book->parts = exr_publication_parts(book->publication, &book->part_count);
    status = exr_session_create(book->publication, book->font, NULL, 1, &book->session, error);
  }
  return status;
}

static exr_status load_section(reader *book, size_t part, section *current, exr_error *error) {
  if (book->fixed) {
    exr_fixed_pages(book->fixed, &current->count);
    return EXR_OK;
  }
  if (!book->parts[part].in_reading_order)
    return EXR_OK;
  exr_status status = exr_session_get(book->session, part, &current->doc, &current->layout, error);
  if (status == EXR_OK)
    current->pages = exr_layout_pages(current->layout, &current->count);
  return status;
}

static const char *reflow_text(section current, size_t page, size_t *size) {
  size_t extent = 0;
  const char *text = exr_document_text(current.doc, &extent);
  size_t start = current.pages[page].start, end = current.pages[page].end;
  *size = 0;
  if (!text || start > end || end > extent)
    return "";
  *size = end - start;
  return text + start;
}

static exr_status write_text(reader *book, section current, size_t page, exr_error *error) {
  exr_fixed_text *snapshot = NULL;
  exr_status status = EXR_OK;
  size_t size = 0;
  const char *text;
  if (book->fixed) {
    status = exr_fixed_load_text(book->fixed, page, NULL, &snapshot, error);
    if (status != EXR_OK)
      return status;
    text = exr_fixed_text_string(snapshot, &size);
  } else {
    text = reflow_text(current, page, &size);
  }
  if (size && fwrite(text, 1, size, stdout) != size)
    status = fail(error, EXR_IO, "Could not write page text");
  exr_fixed_text_free(snapshot);
  return status;
}

static exr_status write_png(reader *book, section current, size_t page, double scale,
                            const char *path, exr_error *error) {
  exr_bitmap bitmap = {0};
  exr_status status = book->fixed ? exr_fixed_render_ex(book->fixed, page, scale, NULL, &bitmap, error)
    : exr_render_page_color(current.layout, book->font, page, &bitmap, error);
  if (status == EXR_OK)
    status = exr_bitmap_write_png(&bitmap, path, error);
  exr_bitmap_free(&bitmap);
  return status;
}

static exr_status search_page(reader *book, section current, size_t local, size_t page,
                              const char *query, size_t length, size_t limit, size_t *found,
                              exr_error *error) {
  exr_fixed_text *snapshot = NULL;
  exr_status status;
  if (book->fixed) {
    status = exr_fixed_load_text(book->fixed, local, NULL, &snapshot, error);
  } else {
    size_t size = 0;
    const char *text = reflow_text(current, local, &size);
    if (!size)
      return EXR_OK;
    status = exr_fixed_text_create(text, size, NULL, 0, NULL, &snapshot, error);
  }
  size_t from = 0;
  while (status == EXR_OK && *found < limit) {
    size_t start, end;
    status = exr_fixed_text_find(snapshot, query, length, from, NULL, &start, &end, error);
    if (status != EXR_OK || start == SIZE_MAX)
      break;
    if (printf("%s{\"page\":%zu,\"start\":%zu,\"end\":%zu}",
               *found ? "," : "", page, start, end) < 0) {
      status = fail(error, EXR_IO, "Could not write search output");
      break;
    }
    (*found)++;
    from = end;
  }
  exr_fixed_text_free(snapshot);
  return status;
}

static exr_status run(reader *book, operation command, size_t index, double scale,
                      const char *argument, size_t length, exr_error *error) {
  size_t pages = 0, found = 0;
  if (command == SEARCH)
    putchar('[');
  for (size_t part = 0; part < book->part_count && (command != SEARCH || found < index); part++) {
    section current = {0};
    exr_status status = load_section(book, part, &current, error);
    if (status != EXR_OK)
      return status;
    if (current.count > SIZE_MAX - pages)
      return fail(error, EXR_LIMIT, "Document page count exceeds available index range");
    if ((command == TEXT || command == RENDER) && index - pages < current.count) {
      size_t page = index - pages;
      if (command == TEXT)
        return write_text(book, current, page, error);
      return write_png(book, current, page, scale, argument, error);
    }
    if (command == SEARCH) {
      for (size_t i = 0; i < current.count && found < index; i++) {
        status = search_page(book, current, i, pages + i, argument, length, index, &found, error);
        if (status != EXR_OK)
          return status;
      }
    }
    pages += current.count;
  }
  if (command == INFO)
    printf("%zu\n", pages);
  else if (command == SEARCH)
    puts("]");
  else
    return fail(error, EXR_ARGUMENT, "Page index out of range");
  return EXR_OK;
}

static int example_main(int argc, char **argv) {
  operation command;
  size_t index = 0, length = 0;
  double scale = 1;
  char *query = NULL;
  const char *argument = NULL;
  reader book = {0};
  exr_error error = {0};
#ifdef _WIN32
  if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0)
    return 2;
#endif
  if (argc == 5 && !strcmp(argv[1], "info")) {
    command = INFO;
  } else if (argc == 6 && !strcmp(argv[1], "text") && number(argv[5], &index)) {
    command = TEXT;
  } else if (argc == 8 && !strcmp(argv[1], "render") && number(argv[5], &index)) {
    char *end;
    scale = strtod(argv[6], &end) / 72.0;
    if (*end || !isfinite(scale) || scale <= 0)
      goto usage;
    command = RENDER;
    argument = argv[7];
  } else if (argc == 7 && !strcmp(argv[1], "search") && number(argv[5], &index) &&
             number(argv[6], &length) && length && length <= 1024 * 1024) {
    command = SEARCH;
    query = malloc(length);
    if (!query || fread(query, 1, length, stdin) != length) {
      free(query);
      fprintf(stderr, "Could not read search query\n");
      return 2;
    }
    argument = query;
  } else {
    goto usage;
  }
  exr_status status = open_reader(&book, argv[2], argv[3], argv[4], &error);
  if (status == EXR_OK)
    status = run(&book, command, index, scale, argument, length, &error);
  if (status == EXR_OK && fflush(stdout) != 0)
    status = fail(&error, EXR_IO, "Could not flush command output");
  if (status != EXR_OK)
    fprintf(stderr, "%s\n", error.message);
  free(query);
  exr_session_free(book.session);
  exr_publication_free(book.publication);
  exr_fixed_free(book.fixed);
  exr_font_free(book.font);
  return status == EXR_OK ? 0 : 1;
usage:
  fprintf(stderr, "Invalid EXReader bridge command\n");
  return 2;
}

#include "../../examples/entry.h"
