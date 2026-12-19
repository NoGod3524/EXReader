/* SPDX-License-Identifier: MIT */
#ifndef EXR_PDF_FACE_INTERNAL_H
#define EXR_PDF_FACE_INTERNAL_H
#include "pdf_internal.h"
#include "font_outline_internal.h"
#include FT_CID_H
typedef struct exr_pdf_face exr_pdf_face;
typedef struct exr_pdf_shape_cache exr_pdf_shape_cache;
/* Invert a single validated OpenType ssty lookup. Supply a private 65536
   entry glyph-to-scalar map. Discard it on failure. Added entries have
   bit 31 set until the caller chooses how to use them. */
int exr_pdf_script_alternates(FT_Face face,uint32_t *reverse,exr_error *error);
/* Private keys above the Unicode range preserve two Latin letters. */
#define EXR_PDF_LETTER_PAIR 0x20000000u
void exr_pdf_reference_variants(FT_Face face,uint32_t *map);
/* Some CFF substitutes declare the slant only in the PostScript style
   suffix. Use the same evidence for both selection and synthesis. */
static inline unsigned exr_pdf_host_style(FT_Face face) {
  unsigned style=(face->style_flags&FT_STYLE_FLAG_BOLD ? EXR_GLYPH_BOLD : 0) |
                 (face->style_flags&FT_STYLE_FLAG_ITALIC ? EXR_GLYPH_ITALIC : 0);
  const char *name=FT_Get_Postscript_Name(face),*suffix=name ? strrchr(name,'-') : NULL;
  if(suffix) {
    if(strstr(suffix,"Italic") || strstr(suffix,"Oblique")) style|=EXR_GLYPH_ITALIC;
    if(strstr(suffix,"Bold")) style|=EXR_GLYPH_BOLD;
  }
  return style;
}
static inline int exr_pdf_symbol_font(const exr_pdf_font_info *info) {
  return !info->program && !info->composite && info->kind!=EXR_PDF_TYPE3 && info->base_name &&
    (!strcmp(info->base_name,"Symbol") || !strcmp(info->base_name,"ZapfDingbats"));
}
static inline int exr_pdf_scalable_face(FT_Face face) {
  return FT_IS_SCALABLE(face) && face->units_per_EM && face->num_glyphs>0 && face->num_glyphs<=1048576;
}
/* Embedded programs take precedence. A substitute uses its own character
   map, never the embedded font's CIDToGIDMap. Library and selected bytes
   must outlive this owned face. No system font lookup. */
exr_status exr_pdf_face_open(FT_Library library,const exr_pdf_font *font,const exr_font_input *fallback,
                              exr_pdf_face **out,const exr_control *control,exr_error *error);
int exr_pdf_face_matches(const exr_pdf_face *face,const exr_pdf_font *font,const exr_font_input *fallback);
exr_status exr_pdf_face_open_shared(FT_Library library,const exr_pdf_font *font,const exr_font_input *fallback,
                                     const exr_pdf_face *shared,exr_pdf_face **out,const exr_control *control,exr_error *error);
/* Page-local wrappers must all close before ending the page. The file
   owns a separate font library when storage is available. */
exr_status exr_pdf_face_open_page(FT_Library library,const exr_pdf_font *font,const exr_font_input *fallback,
                                  const exr_pdf_face *shared,exr_pdf_face **out,const exr_control *control,exr_error *error,void **storage);
exr_status exr_pdf_face_open_lazy(FT_Library *library,const exr_pdf_font *font,const exr_font_input *fallback,
                                  const exr_pdf_face *shared,exr_pdf_face **out,const exr_control *control,exr_error *error,void **storage);
FT_Face exr_pdf_font_inspected_face(const exr_pdf_font *font,FT_Library library);
void *exr_pdf_book_face_prepare(void **storage,const exr_pdf_font_info *info,unsigned *slot);
void exr_pdf_book_face_finish(void **storage,unsigned slot);
void exr_pdf_end_book_faces(void **slot);
void exr_pdf_book_faces_free(void *opaque);
void exr_pdf_face_close(exr_pdf_face *face);
size_t exr_pdf_face_memory(const exr_pdf_face *face);
int exr_pdf_substitute_fractional(const exr_pdf_face *face,const exr_pdf_character *ch);
exr_status exr_pdf_face_glyph(exr_pdf_face *face,const exr_pdf_character *character,uint32_t *glyph,exr_error *error);
/* A successful mask borrows the glyph slot until the next face operation.
   Unsupported sizes/transforms leave channels zero for the outline path. */
exr_status exr_pdf_face_mask(exr_pdf_face *face,const exr_pdf_character *character,const double matrix[6],
                              exr_bitmap *mask,int *x,int *y,exr_raster_work *work,
                              const exr_control *control,exr_error *error);
/* The caller owns *cache (or reuses a file-level slot) and frees it with free().
   Call exr_pdf_shape_cache_begin_page() once per top-level page before use.
   Cached bitmaps are borrowed until the next call. */
void exr_pdf_shape_cache_begin_page(exr_pdf_shape_cache *cache);
exr_status exr_pdf_face_mask_cached(exr_pdf_face *face,const exr_pdf_character *character,const double matrix[6],
                              exr_bitmap *mask,int *x,int *y,exr_raster_work *work,
                              const exr_control *control,exr_error *error,exr_pdf_shape_cache **cache);
/* Optional direct-span callback: returns 1 to paint directly into *ctx, 0 to fall back,
   or -1 on error (written to *out_status). */
typedef struct {
  void *context;
  int (*begin)(void *context,int x,int y,unsigned w,unsigned h,
               unsigned char **base,size_t *stride,const unsigned char **coverage,
               int *curve_opaque,void **bitmap,int *dx,int *dy,exr_status *out_status);
  void (*pixel)(void *bitmap,int x,int y,unsigned alpha);
  uint32_t color;
} exr_pdf_glyph_direct;
exr_status exr_pdf_face_mask_direct(exr_pdf_face *face,const exr_pdf_character *character,const double matrix[6],
                              exr_bitmap *mask,int *x,int *y,int *painted,exr_raster_work *work,
                              const exr_control *control,exr_error *error,exr_pdf_shape_cache **cache,
                              const exr_pdf_glyph_direct *direct);
exr_status exr_pdf_face_outline(exr_pdf_face *face,const exr_pdf_character *character,
                                 exr_vector_segment **out,size_t *count,exr_raster_work *work,
                                 const exr_control *control,exr_error *error);
#endif
