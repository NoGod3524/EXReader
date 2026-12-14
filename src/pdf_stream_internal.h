/* SPDX-License-Identifier: MIT */
#ifndef EXR_PDF_STREAM_INTERNAL_H
#define EXR_PDF_STREAM_INTERNAL_H
#include "pdf_crypto.h"

/* The standalone object parser only needs these two borrowed operations.
   Windows contain syntax, never a borrowed pointer into an evictable chunk. */
typedef struct exr_pdf_ranges exr_pdf_ranges;
struct exr_pdf_ranges {
  size_t size;
  exr_status (*window)(exr_pdf_ranges *,size_t,exr_buffer *,const exr_control *,exr_error *);
  exr_status (*read)(exr_pdf_ranges *,size_t,void *,size_t,const exr_control *,exr_error *);
};
exr_status exr_pdf_prefix_dict(const void *data,size_t size,exr_pdf_file **out,size_t *end,exr_error *error);
size_t exr_pdf_range_xref(const unsigned char *window,size_t length,size_t at,size_t prefix,size_t *base);
exr_status exr_pdf_open_ranges(exr_pdf_ranges *ranges,size_t offset,int first_only,
  const void *password,size_t password_size,const exr_pdf_crypt *saved,
  const exr_control *control,exr_pdf_file **out,exr_error *error);
exr_status exr_pdf_object_by_number(exr_pdf_file *file,uint32_t number,uint32_t *id,exr_error *error);

typedef struct exr_pdf_source exr_pdf_source;
void exr_pdf_source_free(exr_pdf_source *source);
exr_status exr_pdf_source_bytes(exr_pdf_source *source,const exr_control *control,
  unsigned char **data,size_t *size,exr_error *error);
exr_status exr_pdf_source_reader(exr_pdf_source *source,int first_only,
  const void *password,size_t password_size,const exr_pdf_crypt *saved,const exr_control *control,
  exr_pdf_file **out,size_t *count,exr_error *error);
/* When nonzero, only the first-page cross-reference section is loaded. */
uint32_t exr_pdf_first_object(const exr_pdf_source *source);
size_t exr_pdf_first_index(const exr_pdf_source *source);
exr_status exr_pdf_open_paged(exr_pdf_source *source,const exr_fixed_open_options *options,
  exr_fixed_document **out,exr_error *error);
#endif
