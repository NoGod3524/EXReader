/* SPDX-License-Identifier: MIT */
/* Cache-key sensitivity test for M1g (#263/#269 opaque-texel guard,
   src/affine_image.c:552: p[3]!=255 || (q && q[3]!=255)).
   Includes src/affine_image.c white-box (same pattern as test_docx_edit_alloc.c)
   so we can verify both:
     1. Opaque source/mask texels take the axis_flat_row_paint fast path.
     2. Non-opaque source texels (p[3]!=255) and non-opaque mask texels
        (q && q[3]!=255) do NOT take the fast path and match the independent
        generic sampler byte for byte. */
#include "vector_internal.h"
#include "pixels_internal.h"
#include <fenv.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if defined(__SSE2__) || defined(_M_X64)
#include <emmintrin.h>
#endif

static size_t m1g_exr_pixel_calls;
static size_t m1g_memcpy_calls;

static inline void m1g_track_exr_pixel(exr_bitmap *bitmap,int x,int y,uint32_t color,unsigned coverage) {
  m1g_exr_pixel_calls++;
  exr_pixel(bitmap,x,y,color,coverage);
}
static void *m1g_track_memcpy(void *dst,const void *src,size_t n) {
  m1g_memcpy_calls++;
  return (memcpy)(dst,src,n);
}

#undef memcpy
#define exr_pixel m1g_track_exr_pixel
#define memcpy m1g_track_memcpy
#include "../src/affine_image.c"
#undef memcpy
#undef exr_pixel

static exr_error error;
static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"M1g FAIL line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)

enum { M1G_S = 128, M1G_N = 128 };
static unsigned char src_buf[M1G_S * M1G_S * 4];
static unsigned char mask_buf[M1G_S * M1G_S * 4];
static unsigned char fast_buf[M1G_N * M1G_N * 4];
static unsigned char ref_buf[M1G_N * M1G_N * 4];

static void fill_rgba(unsigned char *buf,unsigned count,unsigned char r,unsigned char g,unsigned char b,unsigned char a) {
  for(unsigned i=0;i<count;i++) {
    buf[4*i]=r; buf[4*i+1]=g; buf[4*i+2]=b; buf[4*i+3]=a;
  }
}

static void paint_block(unsigned char *buf,unsigned stride_px,unsigned x0,unsigned y0,unsigned x1,unsigned y1,
                        unsigned char r,unsigned char g,unsigned char b,unsigned char a) {
  for(unsigned y=y0;y<y1;y++) for(unsigned x=x0;x<x1;x++) {
    unsigned char *p=buf+((size_t)y*stride_px+x)*4;
    p[0]=r; p[1]=g; p[2]=b; p[3]=a;
  }
}

static void check_matches_ref(const char *label,const unsigned char *fast,const unsigned char *ref,unsigned n) {
  unsigned diffs=0,first=0;
  for(unsigned i=0;i<n*n;i++) {
    if(memcmp(fast+4*i,ref+4*i,4)) {
      if(!diffs) first=i;
      diffs++;
    }
  }
  if(diffs) {
    fprintf(stderr,"M1g FAIL %s: %u/%u px differ; first (x=%u,y=%u) fast=%u,%u,%u,%u ref=%u,%u,%u,%u\n",
            label,diffs,n*n,first%n,first/n,
            fast[4*first],fast[4*first+1],fast[4*first+2],fast[4*first+3],
            ref[4*first],ref[4*first+1],ref[4*first+2],ref[4*first+3]);
    exit(1);
  }
  checks++;
}

static void run_pair(exr_vector_texture *color,exr_vector_texture *mask,
                     size_t *out_pixel_calls,size_t *out_memcpy_calls) {
  unsigned char white[4]={255,255,255,255};
  exr_vector_texture unit={0},child={0};
  double mat[6]={M1G_N,0,0,M1G_N,0,0};
  exr_bitmap dst={M1G_N,M1G_N,M1G_N*4,fast_buf,4};
  exr_bitmap ref={M1G_N,M1G_N,M1G_N*4,ref_buf,4};
  unit.bitmap=(exr_bitmap){1,1,4,white,4};
  child=unit; child.mask=&unit; child.mask_mode=2;
  fill_rgba(fast_buf,M1G_N*M1G_N,40,100,160,255);
  memcpy(ref_buf,fast_buf,sizeof(ref_buf));

  /* Fast-path candidate. */
  if(mask) { color->mask=mask; color->mask_mode=1; mask->mask=NULL; }
  else { color->mask=NULL; }
  m1g_exr_pixel_calls=0; m1g_memcpy_calls=0;
  OK(exr_vector_texture_paint(&dst,color,mat,1,NULL,NULL,NULL,&error));
  *out_pixel_calls=m1g_exr_pixel_calls;
  *out_memcpy_calls=m1g_memcpy_calls;

  /* Independent generic sampler forced via an identity nested opacity mask. */
  if(mask) { mask->mask=&unit; mask->mask_mode=2; }
  else { color->mask=&child; color->mask_mode=2; }
  OK(exr_vector_texture_paint(&ref,color,mat,1,NULL,NULL,NULL,&error));
  if(mask) mask->mask=NULL;
  else color->mask=NULL;
}

/* 1. Opaque source texels (p[3]==255) must take the uniform-span fast path. */
static void test_M1g_opaque_takes_fast_path(void) {
  exr_vector_texture color={0},mask={0};
  size_t px_calls=0,mc_calls=0;
  color.bitmap=(exr_bitmap){M1G_S,M1G_S,M1G_S*4,src_buf,4};
  color.interpolate=1;
  mask.bitmap=(exr_bitmap){M1G_S,M1G_S,M1G_S*4,mask_buf,4};
  mask.interpolate=0;

  /* 1a: Unmasked fully opaque 128x128 image -> axis_fill32 takes 1 memcpy per row
     (packing the 4-byte constant) vs 128 per row on axis_row_paint_full. */
  fill_rgba(src_buf,M1G_S*M1G_S,196,83,41,255);
  run_pair(&color,NULL,&px_calls,&mc_calls);
  check_matches_ref("opaque-unmasked",fast_buf,ref_buf,M1G_N);
  CHECK(fast_buf[0]==196 && fast_buf[1]==83 && fast_buf[2]==41 && fast_buf[3]==255);
#if defined(__SSE2__) || defined(_M_X64)
  CHECK(px_calls==0);
  if(mc_calls!=M1G_N) {
    fprintf(stderr,"M1g FAIL opaque-unmasked fast path not taken: memcpy_calls=%zu want %u (slow path=%u)\n",
            mc_calls,(unsigned)M1G_N,(unsigned)(M1G_N*M1G_N));
    exit(1);
  }
  checks++;
#endif

  /* 1b: Opaque color + opaque uniform gray mask (q={128,128,128,255}) ->
     axis_flat_blend_run calls exr_pixel once per constant-destination row (128)
     instead of once per pixel (16384) on the slow path. */
  fill_rgba(mask_buf,M1G_S*M1G_S,128,128,128,255);
  run_pair(&color,&mask,&px_calls,&mc_calls);
  check_matches_ref("opaque-masked",fast_buf,ref_buf,M1G_N);
#if defined(__SSE2__) || defined(_M_X64)
  if(px_calls!=M1G_N) {
    fprintf(stderr,"M1g FAIL opaque-masked fast path not taken: exr_pixel_calls=%zu want %u (slow path=%u)\n",
            px_calls,(unsigned)M1G_N,(unsigned)(M1G_N*M1G_N));
    exit(1);
  }
  checks++;
#endif
}

/* 2. Non-opaque source texels (p[3]!=255) inside a flat-footprint image must
   NOT take the opaque fast path (dropping p[3] would paint alpha 255). */
static void test_M1g_non_opaque_color_skips_fast_path(void) {
  exr_vector_texture color={0};
  size_t px_calls=0,mc_calls=0;
  color.bitmap=(exr_bitmap){M1G_S,M1G_S,M1G_S*4,src_buf,4};
  color.interpolate=1;

  /* Background is opaque so all 4 has_flat_footprints() probes (25,51,76,102)
     pass; the uniform 16x16 block at [4,20)x[4,20) has p[3]=128. */
  fill_rgba(src_buf,M1G_S*M1G_S,196,83,41,255);
  paint_block(src_buf,M1G_S,4,4,20,20,196,83,41,128);
  run_pair(&color,NULL,&px_calls,&mc_calls);
  check_matches_ref("non-opaque-color-128",fast_buf,ref_buf,M1G_N);
  /* Interior pixel (10,10) must be blended with alpha 128 over (40,100,160,255):
     (40*127 + 196*128 + 127)/255 = 118, (100*127 + 83*128 + 127)/255 = 91,
     (160*127 + 41*128 + 127)/255 = 100. */
  {
    const unsigned char *p=fast_buf+((size_t)10*M1G_N+10)*4;
    CHECK(p[0]==118 && p[1]==91 && p[2]==100 && p[3]==255);
  }
#if defined(__SSE2__) || defined(_M_X64)
  /* Translucent block must fall back to axis_row_paint_full -> exr_pixel, while
     the surrounding opaque rows still take the fast path. */
  CHECK(px_calls>=12*12);
  CHECK(mc_calls<M1G_N*M1G_N/4);
#endif
}

/* 3. Non-opaque mask texels (q && q[3]!=255) with opaque color must NOT take
   the opaque fast path (dropping q[3] would apply q[0]=255 instead of 128). */
static void test_M1g_non_opaque_mask_skips_fast_path(void) {
  exr_vector_texture color={0},mask={0};
  size_t px_calls=0,mc_calls=0;
  color.bitmap=(exr_bitmap){M1G_S,M1G_S,M1G_S*4,src_buf,4};
  color.interpolate=1;
  mask.bitmap=(exr_bitmap){M1G_S,M1G_S,M1G_S*4,mask_buf,4};
  mask.interpolate=0;

  fill_rgba(src_buf,M1G_S*M1G_S,196,83,41,255);
  fill_rgba(mask_buf,M1G_S*M1G_S,255,255,255,255);
  paint_block(mask_buf,M1G_S,4,4,20,20,255,255,255,128);
  run_pair(&color,&mask,&px_calls,&mc_calls);
  check_matches_ref("non-opaque-mask-128",fast_buf,ref_buf,M1G_N);
  {
    const unsigned char *p=fast_buf+((size_t)10*M1G_N+10)*4;
    CHECK(p[0]==118 && p[1]==91 && p[2]==100 && p[3]==255);
  }
#if defined(__SSE2__) || defined(_M_X64)
  CHECK(px_calls>=12*12);
#endif
}

/* 4. Fully transparent source block (p[3]==0) must leave destination untouched. */
static void test_M1g_transparent_color_skips_fast_path(void) {
  exr_vector_texture color={0};
  size_t px_calls=0,mc_calls=0;
  color.bitmap=(exr_bitmap){M1G_S,M1G_S,M1G_S*4,src_buf,4};
  color.interpolate=1;

  fill_rgba(src_buf,M1G_S*M1G_S,196,83,41,255);
  paint_block(src_buf,M1G_S,4,4,20,20,255,0,0,0);
  run_pair(&color,NULL,&px_calls,&mc_calls);
  check_matches_ref("transparent-color-0",fast_buf,ref_buf,M1G_N);
  {
    const unsigned char *p=fast_buf+((size_t)10*M1G_N+10)*4;
    CHECK(p[0]==40 && p[1]==100 && p[2]==160 && p[3]==255);
  }
}

int main(void) {
  test_M1g_opaque_takes_fast_path();
  test_M1g_non_opaque_color_skips_fast_path();
  test_M1g_non_opaque_mask_skips_fast_path();
  test_M1g_transparent_color_skips_fast_path();
  printf("M1g opaque-texel guard: %u checks passed\n",checks);
  return 0;
}
