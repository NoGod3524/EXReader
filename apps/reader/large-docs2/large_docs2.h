/* SPDX-License-Identifier: MIT */
#ifndef EXR2_LARGE_DOCS_H
#define EXR2_LARGE_DOCS_H
#include <exr/library.h>
#ifdef __cplusplus
extern "C" {
#endif

#define EXR2_LARGE_MAX_BYTES (128u * 1024u * 1024u)
typedef struct exr2_large_document exr2_large_document;
typedef struct {
    int64_t id;
    int created;
    uint64_t bytes;
    char sha256[65];
} exr2_large_result;

/* A completed, immutable, app-private ordinary file, UTF-8 absolute path.
   Serialize imports and book mutations. The PDF SDK commit is non-cancellable. */
exr_status exr2_large_import(exr_library *library, exr_format format, const char *path,
                             const char *title, const exr_control *control,
                             exr2_large_result *out, exr_error *error);

/* Use the format from the SDK book. Options are NULL or current SDK size.
   Single serial owner. Other database connections' commits invalidate readers. */
exr_status exr2_large_open(exr_library *library, int64_t book, exr_format format,
                           const exr_fixed_open_options *options,
                           exr2_large_document **out, exr_error *error);
void exr2_large_close(exr2_large_document *doc);
/* Borrowed until close. Never fixed_free. Check permits before text/search,
   annotations, export etc. Use exr_fixed_page_count/page_at for sparse access. */
exr_fixed_document *exr2_large_handle(exr2_large_document *doc);
int exr2_large_permits(const exr2_large_document *doc, uint32_t pdf_flags);
uint64_t exr2_large_pdf_bytes_read(const exr2_large_document *doc);
exr_status exr2_large_text(exr2_large_document *doc, size_t page, const exr_control *control,
                           exr_fixed_text **out, exr_error *error);
/* Exact viewport for this scale. Render returns owned white-backed RGBA,
   limited to 4096 per dimension and 8 MP. Free with exr_bitmap_free. */
exr_status exr2_large_viewport(exr2_large_document *doc, size_t page, double scale,
                               const exr_control *control, exr_viewport *out, exr_error *error);
exr_status exr2_large_render(exr2_large_document *doc, size_t page, double scale,
                             const exr_control *control, exr_bitmap *out, exr_error *error);
#ifdef __cplusplus
}
#endif
#endif
