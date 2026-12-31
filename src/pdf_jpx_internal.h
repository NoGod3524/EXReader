/* SPDX-License-Identifier: MIT */
#ifndef EXR_PDF_JPX_INTERNAL_H
#define EXR_PDF_JPX_INTERNAL_H
#include "exr/base.h"
struct exr_pdf_colorspace;
/* The JP2 container, rather than a resource name, supplied the colour space. */
exr_status exr_pdf_colorspace_jpx(unsigned components,struct exr_pdf_colorspace **out,exr_error *error);
typedef struct { unsigned mode; double matte[4]; } exr_pdf_jpx_alpha;
/* Read JP2 colour/precision defaults for omitted PDF dictionary entries.
   Unknown declarations return zero, never a guess from the channel count. */
exr_status exr_pdf_jpx_defaults(const void *data,size_t size,unsigned *components,unsigned *bits,
  const exr_control *control,exr_error *e);
/* Owned, row-padded MSB-first colour samples. With embedded opacity, the
   colours are straight and followed by width*height bytes of coverage.
   Failure always leaves samples NULL and sample_size zero. */
exr_status exr_pdf_jpx_decode(const void *data,size_t size,unsigned width,
  unsigned height,unsigned components,unsigned bits,int indexed,const exr_pdf_jpx_alpha *alpha,
  const exr_control *control,unsigned char **samples,size_t *sample_size,exr_error *e);
#endif
