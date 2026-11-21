/* SPDX-License-Identifier: MIT */
#ifndef EXR_PRESENTATION_PDF_H
#define EXR_PRESENTATION_PDF_H
#include "document.h"
#ifdef __cplusplus
extern "C" {
#endif

/* Serialize an already opened presentation. The host checks its open-time
   compatibility result first. Shapes and glyph outlines stay vector; source
   text and image transparency are preserved. Unsupported drawing operations
   fail without an output. Free the returned PDF with exr_free(). */
EXR_API exr_status exr_presentation_write_pdf(exr_fixed_document *presentation,
  const exr_control *control,void **out,size_t *out_size,exr_error *error);

#ifdef __cplusplus
}
#endif
#endif
