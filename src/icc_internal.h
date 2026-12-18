/* SPDX-License-Identifier: MIT */
#ifndef EXR_ICC_INTERNAL_H
#define EXR_ICC_INTERNAL_H
#include "graphics_internal.h"
typedef struct exr_icc exr_icc;
/* An unusable profile returns OK/NULL for PDF Alternate fallback. */
exr_status exr_icc_open(const void *data,size_t size,unsigned channels,unsigned intents,const exr_control *control,exr_icc **out,exr_error *error);
exr_status exr_icc_default_cmyk(const exr_control *control,exr_icc **out,exr_error *error);
exr_status exr_icc_default_cmyk_forward(const exr_control *control,exr_icc **out,exr_error *error);
void exr_device_cmyk_rgb(exr_icc *profile,const double values[4],double rgb[3],unsigned intent);
void exr_device_cmyk_from_rgb(exr_icc *profile,const double rgb[3],double values[4]);
exr_status exr_icc_deferred_status(const exr_icc *profile,exr_error *error);
#ifdef EXR_ENABLE_ICC
exr_icc *exr_icc_retain(exr_icc *profile);
int exr_icc_rgb8_levels(const exr_icc *p,unsigned intent,uint16_t levels[3][256]);
#endif
void exr_icc_free(exr_icc *profile);
exr_status exr_icc_rgb(exr_icc *profile,const double *values,double rgb[3],exr_error *error);
exr_status exr_icc_rgb_intent(exr_icc *profile,const double *values,double rgb[3],unsigned intent,exr_error *error);
exr_status exr_icc_rgb_intent_control(exr_icc *profile,const double *values,double rgb[3],unsigned intent,
  const exr_control *control,exr_error *error);
/* Samples are writable, packed component values; output is packed RGB. */
exr_status exr_icc_rgb_batch(exr_icc *profile,double *samples,size_t count,double *rgb,unsigned intent,
  const exr_control *control,exr_error *error);
/* Exact 8-bit rounded RGB output for display images; returns 1 when handled, 0 to fall back. */
int exr_icc_display_batch_u8(exr_icc *profile,const double *samples,size_t count,unsigned char *rgb_u8,
  unsigned intent,const exr_control *control,exr_error *error,exr_status *out_status);
int exr_icc_rgb8_batch_u8(exr_icc *profile,const unsigned char *raw_rgb,size_t count,unsigned char *rgb_u8,
  unsigned intent,const exr_control *control,exr_error *error,exr_status *out_status);
size_t exr_icc_memory(const exr_icc *profile);
size_t exr_icc_cost(const exr_icc *profile);
#endif
