/* SPDX-License-Identifier: MIT */
#include "pixels_internal.h"
#include "vector_internal.h"
#include "icc_internal.h"
#include "byte255_table.h"
#if defined(__SSE2__) || defined(_M_X64)
#include <emmintrin.h>
#if defined(__x86_64__) && (defined(__GNUC__) || defined(__clang__)) && !defined(__wasm__)
#include <immintrin.h>
#define EXR_OPAQUE_AVX2 1
#endif

static inline __m128i opaque_over(__m128i src,__m128i dst) {
  __m128i alpha=_mm_shufflelo_epi16(src,_MM_SHUFFLE(3,3,3,3));
  alpha=_mm_shufflehi_epi16(alpha,_MM_SHUFFLE(3,3,3,3));
  __m128i inv=_mm_sub_epi16(_mm_set1_epi16(255),alpha);
  __m128i mix=_mm_add_epi16(_mm_mullo_epi16(src,alpha),_mm_mullo_epi16(dst,inv));
  /* (v + 127) / 255 for the complete 0..65025 numerator range. */
  return _mm_mulhi_epu16(_mm_add_epi16(mix,_mm_set1_epi16(128)),_mm_set1_epi16(257));
}
/* The full block is visible. Verify the backdrop before the first
   store, then return the same transparent-pixel work refund as scalar. */
static int opaque_block(const unsigned char *p,unsigned char *q,size_t *skipped) {
  __m128i zero=_mm_setzero_si128(),all=_mm_set1_epi32(-1),empty=zero;
  __m128i alpha=_mm_set1_epi32(-16777216);
  for(int i=0;i<128;i+=16) all=_mm_and_si128(all,_mm_loadu_si128((const __m128i *)(q+i)));
  if((_mm_movemask_epi8(_mm_cmpeq_epi8(all,_mm_set1_epi8(-1)))&0x8888)!=0x8888) return 0;
  for(int i=0;i<128;i+=16) {
    __m128i s=_mm_loadu_si128((const __m128i *)(p+i));
    __m128i d=_mm_loadu_si128((const __m128i *)(q+i));
    empty=_mm_sub_epi32(empty,_mm_cmpeq_epi32(_mm_srli_epi32(s,24),zero));
    __m128i lo=opaque_over(_mm_unpacklo_epi8(s,zero),_mm_unpacklo_epi8(d,zero));
    __m128i hi=opaque_over(_mm_unpackhi_epi8(s,zero),_mm_unpackhi_epi8(d,zero));
    _mm_storeu_si128((__m128i *)(q+i),_mm_or_si128(_mm_packus_epi16(lo,hi),alpha));
  }
  empty=_mm_add_epi32(empty,_mm_srli_si128(empty,8));
  *skipped+=(unsigned)_mm_cvtsi128_si32(_mm_add_epi32(empty,_mm_srli_si128(empty,4)));
  return 1;
}
#ifdef EXR_OPAQUE_AVX2
/* Keep YMM arguments inside the realigned caller. At -O0 MinGW can
   spill an out-of-line vector argument to a 16-byte-aligned stack slot. */
__attribute__((target("avx2"),always_inline))
static inline __m256i opaque_over_avx2(__m256i src,__m256i dst) {
  __m256i alpha=_mm256_shufflelo_epi16(src,_MM_SHUFFLE(3,3,3,3));
  alpha=_mm256_shufflehi_epi16(alpha,_MM_SHUFFLE(3,3,3,3));
  __m256i inv=_mm256_sub_epi16(_mm256_set1_epi16(255),alpha);
  __m256i mix=_mm256_add_epi16(_mm256_mullo_epi16(src,alpha),_mm256_mullo_epi16(dst,inv));
  return _mm256_mulhi_epu16(_mm256_add_epi16(mix,_mm256_set1_epi16(128)),_mm256_set1_epi16(257));
}
__attribute__((target("avx2")))
static int opaque_block_avx2(const unsigned char *p,unsigned char *q,size_t *skipped) {
  __m256i zero=_mm256_setzero_si256(),all=_mm256_set1_epi8(-1),empty=zero;
  __m256i alpha=_mm256_set1_epi32(-16777216);
  for(int i=0;i<128;i+=32) all=_mm256_and_si256(all,_mm256_loadu_si256((const __m256i *)(q+i)));
  if(((uint32_t)_mm256_movemask_epi8(_mm256_cmpeq_epi8(all,_mm256_set1_epi8(-1)))&0x88888888u)!=0x88888888u) return 0;
  for(int i=0;i<128;i+=32) {
    __m256i s=_mm256_loadu_si256((const __m256i *)(p+i));
    __m256i d=_mm256_loadu_si256((const __m256i *)(q+i));
    empty=_mm256_sub_epi32(empty,_mm256_cmpeq_epi32(_mm256_srli_epi32(s,24),zero));
    __m256i lo=opaque_over_avx2(_mm256_unpacklo_epi8(s,zero),_mm256_unpacklo_epi8(d,zero));
    __m256i hi=opaque_over_avx2(_mm256_unpackhi_epi8(s,zero),_mm256_unpackhi_epi8(d,zero));
    _mm256_storeu_si256((__m256i *)(q+i),_mm256_or_si256(_mm256_packus_epi16(lo,hi),alpha));
  }
  __m128i e=_mm_add_epi32(_mm256_castsi256_si128(empty),_mm256_extracti128_si256(empty,1));
  e=_mm_add_epi32(e,_mm_srli_si128(e,8));
  *skipped+=(unsigned)_mm_cvtsi128_si32(_mm_add_epi32(e,_mm_srli_si128(e,4)));
  return 1;
}
static int opaque_block_best(const unsigned char *p,unsigned char *q,size_t *skipped) {
  if(__builtin_cpu_supports("avx2")) return opaque_block_avx2(p,q,skipped);
  return opaque_block(p,q,skipped);
}
#else
#define opaque_block_best opaque_block
#endif
#endif

uint32_t exr_gray_color(uint32_t color) {
  double linear[3],gray;unsigned k,r=(color>>24)&255,g=(color>>16)&255,b=(color>>8)&255,l;
  if(r==g && g==b) return color;
  for(k=0;k<3;k++) { double c=((color>>(24-8*k))&255)/255.;linear[k]=c<=.04045 ? c/12.92 : pow((c+.055)/1.055,2.4); }
  gray=.2126*linear[0]+.7152*linear[1]+.0722*linear[2];
  gray=gray<=.0031308 ? 12.92*gray : 1.055*pow(gray,1/2.4)-.055;
  l=(unsigned)fmax(0,fmin(255,floor(gray*255+.5)));
  return (l<<24)|(l<<16)|(l<<8)|(color&255);
}
static double lum(const double c[3]) { return .3*c[0]+.59*c[1]+.11*c[2]; }
static double low_channel(const double c[3]) {
  double v=c[0]<c[1] ? c[0] : c[1];return v<c[2] ? v : c[2];
}
static double high_channel(const double c[3]) {
  double v=c[0]>c[1] ? c[0] : c[1];return v>c[2] ? v : c[2];
}
static double saturation(const double c[3]) { return high_channel(c)-low_channel(c); }
static inline double soft_light_component(double b,double s) {
  return s<=.5 ? b-(1-2*s)*b*(1-b) :
    b+(2*s-1)*((b<=.25 ? ((16*b-12)*b+4)*b : sqrt(b))-b);
}
#if defined(__x86_64__) && (defined(__GNUC__) || defined(__clang__)) && !defined(__wasm__)
#define EXR_SOFTLIGHT_AVX2 1
#include <immintrin.h>
static int softlight_avx2_available(void) {
  /* GCC/Clang initialize the CPU feature mask before application code runs.
     Reading it directly avoids an unsynchronized lazy-cache data race. */
  return __builtin_cpu_supports("avx2")!=0;
}
__attribute__((target("avx2")))
static void softlight_pixel_avx2(unsigned char dst[4],const float q[5],double ag) {
  __m256d b=_mm256_set_pd(1.0,exr_byte255[dst[2]],exr_byte255[dst[1]],exr_byte255[dst[0]]);
  __m256d qv=_mm256_cvtps_pd(_mm_loadu_ps(q));
  __m256d one=_mm256_set1_pd(1.0),zero=_mm256_setzero_pd(),two=_mm256_set1_pd(2.0);
  __m256d agv=_mm256_set1_pd(ag);
  __m256d sraw=_mm256_div_pd(_mm256_sub_pd(qv,_mm256_mul_pd(_mm256_set1_pd(1.0-ag),b)),agv);
  __m256d s=_mm256_max_pd(zero,_mm256_min_pd(one,sraw));
  __m256d low=_mm256_sub_pd(b,_mm256_mul_pd(_mm256_mul_pd(_mm256_sub_pd(one,_mm256_mul_pd(two,s)),b),_mm256_sub_pd(one,b)));
  __m256d mask_s=_mm256_cmp_pd(s,_mm256_set1_pd(0.5),_CMP_LE_OQ);
  __m256d blend;
  if(_mm256_movemask_pd(mask_s)==0xF) blend=low;
  else {
    __m256d t1=_mm256_sub_pd(_mm256_mul_pd(_mm256_set1_pd(16.0),b),_mm256_set1_pd(12.0));
    __m256d t2=_mm256_add_pd(_mm256_mul_pd(t1,b),_mm256_set1_pd(4.0));
    __m256d cubic=_mm256_mul_pd(t2,b);
    __m256d inner=_mm256_blendv_pd(_mm256_sqrt_pd(b),cubic,_mm256_cmp_pd(b,_mm256_set1_pd(0.25),_CMP_LE_OQ));
    __m256d high=_mm256_add_pd(b,_mm256_mul_pd(_mm256_sub_pd(_mm256_mul_pd(two,s),one),_mm256_sub_pd(inner,b)));
    blend=_mm256_blendv_pd(high,low,mask_s);
  }
  __m256d outv=_mm256_add_pd(_mm256_mul_pd(_mm256_sub_pd(one,agv),b),_mm256_mul_pd(agv,blend));
  __m256d r=_mm256_add_pd(_mm256_mul_pd(outv,_mm256_set1_pd(255.0)),_mm256_set1_pd(0.5));
  r=_mm256_max_pd(zero,_mm256_min_pd(_mm256_set1_pd(255.0),r));
  __m128i iv=_mm256_cvttpd_epi32(r);
  iv=_mm_packs_epi32(iv,iv);
  iv=_mm_packus_epi16(iv,iv);
  uint32_t packed=(uint32_t)_mm_cvtsi128_si32(iv);
  memcpy(dst,&packed,4);dst[3]=255;
}
#endif
static void set_lum(double c[3],double l) {
  double d=l-lum(c),n,x;unsigned k;
  for(k=0;k<3;k++) c[k]+=d;
  n=low_channel(c);x=high_channel(c);
  if(n<0) for(k=0;k<3;k++) c[k]=l+(c[k]-l)*l/(l-n);
  if(x>1) for(k=0;k<3;k++) c[k]=l+(c[k]-l)*(1-l)/(x-l);
}
static void set_sat(double c[3],double s) {
  unsigned order[3]={0,1,2},i,j,t;
  for(i=0;i<2;i++) for(j=i+1;j<3;j++) if(c[order[i]]>c[order[j]]) { t=order[i];order[i]=order[j];order[j]=t; }
  if(c[order[2]]>c[order[0]]) {
    c[order[1]]=(c[order[1]]-c[order[0]])*s/(c[order[2]]-c[order[0]]);c[order[2]]=s;
  } else c[order[1]]=c[order[2]]=0;
  c[order[0]]=0;
}
static double component(double b,double s,exr_blend_mode mode) {
  switch(mode) {
  case EXR_BLEND_MULTIPLY:return b*s;
  case EXR_BLEND_SCREEN:return b+s-b*s;
  case EXR_BLEND_OVERLAY:return b<=.5 ? 2*b*s : 1-2*(1-b)*(1-s);
  case EXR_BLEND_DARKEN:return b<s ? b : s;
  case EXR_BLEND_LIGHTEN:return b>s ? b : s;
  case EXR_BLEND_COLOR_DODGE:return s==1 ? 1 : fmin(1,b/(1-s));
  case EXR_BLEND_COLOR_BURN:return s==0 ? 0 : 1-fmin(1,(1-b)/s);
  case EXR_BLEND_HARD_LIGHT:return s<=.5 ? 2*b*s : 1-2*(1-b)*(1-s);
  case EXR_BLEND_SOFT_LIGHT:return soft_light_component(b,s);
  case EXR_BLEND_DIFFERENCE:return fabs(b-s);
  case EXR_BLEND_EXCLUSION:return b+s-2*b*s;
  default:return s;
  }
}
static void blend_rgb(const double b[3],const double s[3],exr_blend_mode mode,double blend[3]) {
  unsigned k;
  if(mode>=EXR_BLEND_HUE) {
    /* Achromatic inputs have zero saturation. Hue and Saturation
       consequently both yield the backdrop luminance. */
    if((mode==EXR_BLEND_HUE || mode==EXR_BLEND_SATURATION) &&
       ((s[0]==s[1] && s[1]==s[2]) || (b[0]==b[1] && b[1]==b[2]))) {
      blend[0]=blend[1]=blend[2]=lum(b);return;
    }
    memcpy(blend,mode==EXR_BLEND_SATURATION || mode==EXR_BLEND_LUMINOSITY ? b : s,3*sizeof(*blend));
    if(mode==EXR_BLEND_HUE) set_sat(blend,saturation(b));
    if(mode==EXR_BLEND_SATURATION) set_sat(blend,saturation(s));
    set_lum(blend,mode==EXR_BLEND_LUMINOSITY ? lum(s) : lum(b));
  } else for(k=0;k<3;k++) blend[k]=component(b[k],s[k],mode);
}
/* A region-sized buffer is addressed with local coordinates; the origin maps a
   local coordinate back to the parent canvas when the backdrop is consulted. */
static size_t buffer_index(const exr_composite_state *state,size_t width,size_t x,size_t y) {
  (void)state;
  return (size_t)y*width + (size_t)x;
}
/* fmax(0,fmin(255,floor(fmax(0,fmin(1,v))*255+.5))) without libm calls.
   fmin(1,NaN) is 1; the clamped product plus .5 lies in [.5,255.5], where
   truncation is floor and the outer clamp is the identity. */
static inline double unit(double v) { return v<0 ? 0 : v<1 ? v : 1; }
static inline unsigned char unit_byte(double v) { return (unsigned char)(unit(v)*255+.5); }
static inline unsigned char clamp_round_u8(double v) {
  double r=v+.5;
  return r<=0 ? 0 : r<255 ? (unsigned char)r : 255;
}
static void read_rgba(const exr_bitmap *b,const exr_composite_state *state,size_t x,size_t y,double out[4]) {
  unsigned k;
  if(state && state->pixels) {
    const float *p=state->pixels+buffer_index(state,b->width,x,y)*5;
    if(p[4]>0) for(k=0;k<4;k++) out[k]=p[k];
    else if(state->isolated || state->backdrop_transparent) for(k=0;k<4;k++) out[k]=0;
    else read_rgba(&state->backdrop,state->backdrop_state,x+(size_t)state->origin_x,y+(size_t)state->origin_y,out);
  }
  else {
    const unsigned char *p=b->pixels+y*b->stride+x*b->channels;
    if(b->channels==1) { out[0]=out[1]=out[2]=exr_byte255[p[0]];out[3]=1;return; }
    if(p[3]==255 && (p[0]&p[1]&p[2])==255) {
      out[0]=out[1]=out[2]=out[3]=1;return;
    }
    out[3]=exr_byte255[p[3]];
    for(k=0;k<3;k++) out[k]=exr_byte255[p[k]]*out[3];
  }
}
/* The group's initial backdrop: transparent for isolated groups, otherwise the
   parent bitmap (or its precision state) captured when the group began. */
static void read_backdrop(const exr_composite_state *state,size_t x,size_t y,double out[4]) {
  unsigned k;
  if(state->isolated || state->backdrop_transparent) { for(k=0;k<4;k++) out[k]=0; return; }
  read_rgba(&state->backdrop,state->backdrop_state,x+(size_t)state->origin_x,y+(size_t)state->origin_y,out);
}
static void over_rgba(const double back[4],const double source[3],double alpha,exr_blend_mode mode,double out[4]) {
  double b[3],blend[3];unsigned k;
  out[3]=alpha+back[3]*(1-alpha);
  if(mode==EXR_BLEND_NORMAL) {
    for(k=0;k<3;k++) out[k]=(1-alpha)*back[k]+alpha*((1-back[3])*source[k]+back[3]*source[k]);
    return;
  }
  for(k=0;k<3;k++) b[k]=back[3]>0 ? back[k]/back[3] : 0;
  blend_rgb(b,source,mode,blend);
  for(k=0;k<3;k++) out[k]=(1-alpha)*back[k]+alpha*((1-back[3])*source[k]+back[3]*blend[k]);
}
static void write_rgba(exr_bitmap *b,exr_composite_state *state,size_t x,size_t y,const double out[4],double object_alpha,double shape) {
  unsigned char *p=b->pixels+y*b->stride+x*b->channels;unsigned k;double a=unit(out[3]);
  if(state && state->pixels) {
    float *q=state->pixels+buffer_index(state,b->width,x,y)*5;for(k=0;k<3;k++) q[k]=(float)(out[k]<0 ? 0 : out[k]<a ? out[k] : a);q[3]=(float)a;
    q[4]=(float)unit(object_alpha+(1-(state->knockout ? shape : object_alpha))*q[4]);
    if(state->shape) { float *f=state->shape+buffer_index(state,b->width,x,y);*f=(float)unit(shape+(1-shape)*(*f)); }
    if(object_alpha>0 || (shape>0 && state->shape)) {
      if(x<state->left) state->left=(uint32_t)x;
      if(y<state->top) state->top=(uint32_t)y;
      if(x>=state->right) state->right=(uint32_t)x+1;
      if(y>=state->bottom) state->bottom=(uint32_t)y+1;
    }
  }
  if(b->channels==1) p[0]=a>0 ? (unsigned char)fmax(0,fmin(255,floor((77*out[0]+150*out[1]+29*out[2])*255/(256*a)+.5))) : 0;
  else if(a==1) {
    for(k=0;k<3;k++) p[k]=clamp_round_u8(out[k]*255);
    p[3]=255;
  } else {
    for(k=0;k<3;k++) p[k]=a>0 ? clamp_round_u8(out[k]*255/a) : 0;
    p[3]=unit_byte(a);
  }
}
/* DeviceCMYK working buffers keep [C M Y K A object] floats per pixel with the
   four colour components premultiplied, using the same device model as page
   painting. Public canvases also maintain a live RGBA preview. */
static size_t cmyk_index(const exr_bitmap *b,size_t x,size_t y) { return (size_t)y*b->width+(size_t)x; }
void exr_cmyk_from_rgb(const double rgb[3],double cmyk[4]) {
  unsigned k;cmyk[3]=fmax(0,fmin(1,1-fmax(rgb[0],fmax(rgb[1],rgb[2]))));
  for(k=0;k<3;k++) cmyk[k]=fmax(0,fmin(1,1-rgb[k]-cmyk[3]));
}
static void read_cmyk(const exr_bitmap *b,const exr_composite_state *state,size_t x,size_t y,double out[5]);
static void read_cmyk_backdrop(const exr_composite_state *state,size_t x,size_t y,double out[5]) {
  unsigned k;
  if(state->isolated || state->backdrop_transparent) { memset(out,0,5*sizeof(*out));return; }
  if(state->backdrop_state && state->backdrop_state->cmyk_pixels) {
    read_cmyk(&state->backdrop,state->backdrop_state,x+(size_t)state->origin_x,y+(size_t)state->origin_y,out);return;
  }
  { double back[4],rgb[3],cmyk[4];
    read_rgba(&state->backdrop,state->backdrop_state,x+(size_t)state->origin_x,y+(size_t)state->origin_y,back);
    for(k=0;k<3;k++) rgb[k]=back[3]>0 ? back[k]/back[3] : 0;
    exr_device_cmyk_from_rgb(state->cmyk_profile,rgb,cmyk);for(k=0;k<4;k++) out[k]=cmyk[k]*back[3];out[4]=back[3];
  }
}
static void read_cmyk(const exr_bitmap *b,const exr_composite_state *state,size_t x,size_t y,double out[5]) {
  const float *p=state->cmyk_pixels+cmyk_index(b,x,y)*6;unsigned k;
  if(p[5]>0) { for(k=0;k<5;k++) out[k]=p[k]; }
  else read_cmyk_backdrop(state,x,y,out);
}
static void over_cmyk(const double back[5],const double source[4],double alpha,exr_blend_mode mode,double out[5]) {
  double b[4],blend[4];unsigned k;
  if(mode==EXR_BLEND_NORMAL) {
    out[4]=alpha+back[4]*(1-alpha);
    for(k=0;k<4;k++) out[k]=(1-alpha)*back[k]+alpha*((1-back[4])*source[k]+back[4]*(1-(1-source[k])));
    return;
  }
  for(k=0;k<4;k++) b[k]=back[4]>0 ? back[k]/back[4] : 0;
  /* ISO 32000-1 11.3.5: blend subtractive components in additive form.
     Nonseparable CMY uses the RGB formulas; K is selected independently. */
  if(mode>=EXR_BLEND_HUE) {
    double brgb[3],srgb[3],rgb[3];
    for(k=0;k<3;k++) { brgb[k]=1-b[k];srgb[k]=1-source[k]; }
    blend_rgb(brgb,srgb,mode,rgb);for(k=0;k<3;k++) blend[k]=1-rgb[k];
    blend[3]=mode==EXR_BLEND_LUMINOSITY ? source[3] : b[3];
  } else for(k=0;k<4;k++) blend[k]=1-component(1-b[k],1-source[k],mode);
  out[4]=alpha+back[4]*(1-alpha);
  for(k=0;k<4;k++) out[k]=(1-alpha)*back[k]+alpha*((1-back[4])*source[k]+back[4]*blend[k]);
}
static void write_cmyk(exr_bitmap *b,exr_composite_state *state,size_t x,size_t y,const double out[5],double object_alpha,double shape) {
  float *q=state->cmyk_pixels+cmyk_index(b,x,y)*6;unsigned char *p=b->pixels+y*b->stride+x*b->channels;
  double a=unit(out[4]),cmyk[4],rgb[3];unsigned k;
  for(k=0;k<5;k++) q[k]=(float)unit(out[k]);
  q[5]=(float)unit(object_alpha+(1-(state->knockout ? shape : object_alpha))*q[5]);
  if(state->shape) { float *f=state->shape+cmyk_index(b,x,y);*f=(float)unit(shape+(1-shape)*(*f)); }
  if(object_alpha>0 || (shape>0 && state->shape)) {
    if(x<state->left) state->left=(uint32_t)x;
    if(y<state->top) state->top=(uint32_t)y;
    if(x>=state->right) state->right=(uint32_t)x+1;
    if(y>=state->bottom) state->bottom=(uint32_t)y+1;
  }
  /* Private fixed renders read the ink plane directly until a group is
     committed to RGB. No observer can request the intermediate preview. */
  if(!state->pixels) return;
  for(k=0;k<4;k++) cmyk[k]=a>0 ? out[k]/a : 0;
  exr_device_cmyk_rgb(state->cmyk_profile,cmyk,rgb,1);
  float *v=state->pixels+cmyk_index(b,x,y)*5;
  for(k=0;k<3;k++) { v[k]=(float)(rgb[k]*a);p[k]=unit_byte(rgb[k]); }
  v[3]=(float)a;v[4]=q[5];p[3]=unit_byte(a);
}
/* A full-height rectangle on a fresh private ink plane leaves every
   row identical. The complete allocation and work charge are retained.
   Expand once before any general writer or child can use the plane. */
void exr_expand_ink_rows(const exr_bitmap *b,exr_composite_state *s) {
  if(!s || !s->repeated_ink_rows) return;
  size_t stride=(size_t)b->width*6;
  for(unsigned y=1;y<b->height;y++)
    memcpy(s->cmyk_pixels+y*stride,s->cmyk_pixels,stride*sizeof(float));
  s->repeated_ink_rows=0;
}
/* A flat ink source over an identical isolated backdrop can be blended
   once. The scalar radial sampler interpolates two identical 8-bit samples
   at variable positions. Its normalized colors can therefore differ by a
   few double ulps. Prove that the result stays in one float rounding bin
   before copying a premultiplied run. */
int exr_flat_ink_run(exr_bitmap *b,unsigned first,unsigned last,unsigned y,const unsigned char *ink,
                     double alpha,exr_blend_mode mode,exr_composite_state *state) {
  if(!state || !state->isolated || !state->cmyk_pixels || state->pixels || state->knockout ||
     state->shape || state->soft_mask || !(alpha>0) || last<=first ||
     (mode!=EXR_BLEND_NORMAL && mode!=EXR_BLEND_MULTIPLY && mode!=EXR_BLEND_SCREEN)) return 0;
  float *row=state->cmyk_pixels+cmyk_index(b,first,y)*6;
  for(unsigned i=1;i<last-first;i++) if(memcmp(row,row+6*i,6*sizeof(float))) return 0;
  double source[4],back[5],out[5];
  read_cmyk(b,state,first,y,back);
  for(unsigned k=0;k<4;k++) {
    if(!(back[k]>=0 && back[k]<=back[4] && back[4]<=1)) return 0;
    source[k]=ink[k]/255.;
  }
  over_cmyk(back,source,alpha,mode,out);
  /* Unit inputs, four weighted samples, and at most two products per
     blend channel have absolute error far below 1e-12. An all-zero
     source channel has no interpolation error. */
  for(unsigned k=0;k<4;k++) if(ink[k] && (float)unit(out[k]-1e-12)!=(float)unit(out[k]+1e-12)) return 0;
  write_cmyk(b,state,first,y,out,alpha,1);
  for(unsigned i=1;i<last-first;i++) memcpy(row+6*i,row,6*sizeof(float));
  if(state->right<last) state->right=last;
  return 1;
}
void exr_pixel_alpha_shape(const exr_composite_state *state,size_t x,size_t y,double alpha,double shape,
                           double constant,unsigned coverage,double *out_alpha,double *out_shape) {
  double mask=1;
  double clip=coverage<=255 ? exr_byte255[coverage] : coverage/255.;
  if(state && state->soft_mask) mask=x<state->soft_mask_width && y<state->soft_mask_height ?
    state->soft_mask[y*state->soft_mask_width+x]/255. : 0;
  *out_alpha=alpha*constant*mask*clip;
  *out_shape=shape*clip*(state && (state->alpha_flags&EXR_ALPHA_CONSTANT_SHAPE) ? constant*mask : 1);
}
void exr_pixel_object_cmyk(exr_bitmap *bitmap,int x,int y,const double source[4],double alpha,double shape,
                            exr_blend_mode mode,exr_composite_state *state) {
  double back[5],out[5];unsigned k;
  if(!shape || (!alpha && !(state && (state->knockout || state->shape)))) return;
  if(!state || !state->cmyk_pixels) {
    double rgb[3];uint32_t color=0;
    exr_device_cmyk_rgb(state ? state->cmyk_profile : NULL,source,rgb,1);
    for(k=0;k<3;k++) color|=(uint32_t)fmin(255,floor(rgb[k]*255+.5))<<(24-8*k);
    exr_pixel_object(bitmap,x,y,color,alpha,shape,mode,state);return;
  }
  if(state->knockout) {
    double base[5],painted[5],current[5];
    read_cmyk_backdrop(state,(size_t)x,(size_t)y,base);over_cmyk(base,source,alpha/shape,mode,painted);
    read_cmyk(bitmap,state,(size_t)x,(size_t)y,current);
    for(k=0;k<5;k++) out[k]=shape*painted[k]+(1-shape)*current[k];
  } else { read_cmyk(bitmap,state,(size_t)x,(size_t)y,back);over_cmyk(back,source,alpha,mode,out); }
  write_cmyk(bitmap,state,(size_t)x,(size_t)y,out,alpha,shape);
}
void exr_pixel_object(exr_bitmap *bitmap,int x,int y,uint32_t color,double alpha,double shape,
                       exr_blend_mode mode,exr_composite_state *state) {
  double back[4],source[3],out[4];unsigned k;
  if(!shape || (!alpha && !(state && (state->knockout || state->shape)))) return;
  if(state && state->gray) color=exr_gray_color(color);
  if(!state || (!state->pixels && !state->cmyk_pixels)) {
    color=(color&0xffffff00u)|unit_byte(alpha);exr_pixel_blend(bitmap,x,y,color,255,mode);return;
  }
  for(k=0;k<3;k++) source[k]=exr_byte255[(color>>(24-8*k))&255];
  if(state->cmyk_pixels) {
    double cmyk[4];exr_device_cmyk_from_rgb(state->cmyk_profile,source,cmyk);
    exr_pixel_object_cmyk(bitmap,x,y,cmyk,alpha,shape,mode,state);return;
  }
  if(!state->knockout && mode==EXR_BLEND_NORMAL && alpha==1 && shape==1 && !state->shape && bitmap->channels==4) {
    float *q=state->pixels+buffer_index(state,bitmap->width,(size_t)x,(size_t)y)*5;
    unsigned char *p=bitmap->pixels+(size_t)y*bitmap->stride+(size_t)x*4;
    for(k=0;k<3;k++) { q[k]=(float)source[k];p[k]=(unsigned char)(color>>(24-8*k)); }
    q[3]=q[4]=1.0f;p[3]=255;
    if((size_t)x<state->left) state->left=(uint32_t)x;
    if((size_t)y<state->top) state->top=(uint32_t)y;
    if((size_t)x>=state->right) state->right=(uint32_t)x+1;
    if((size_t)y>=state->bottom) state->bottom=(uint32_t)y+1;
    return;
  }
  if(state->pixels && !state->isolated && !state->backdrop_transparent && !state->backdrop_state &&
     !state->knockout && !state->shape && !state->gray && !state->cmyk_pixels && !state->soft_mask &&
     mode==EXR_BLEND_NORMAL && bitmap->channels==4 && (color&255)==255 &&
     alpha>0 && alpha<1 && shape==alpha) {
    float *q=state->pixels+buffer_index(state,bitmap->width,(size_t)x,(size_t)y)*5;
    unsigned char *p=bitmap->pixels+(size_t)y*bitmap->stride+(size_t)x*4;
    if(q[4]==0 && p[3]==255) {
      double aout=unit(alpha+1.0*(1-alpha));unsigned j;
      for(j=0;j<3;j++) {
        double back=exr_byte255[p[j]];
        double src=exr_byte255[(color>>(24-8*j))&255];
        double outv=(1-alpha)*back+alpha*src;
        q[j]=(float)(outv<0?0:outv<aout?outv:aout);
        p[j]=aout==1 ? clamp_round_u8(outv*255) : (aout>0 ? clamp_round_u8(outv*255/aout) : 0);
      }
      q[3]=(float)aout;q[4]=(float)unit(alpha);
      p[3]=aout==1 ? 255 : unit_byte(aout);
      if((size_t)x<state->left) state->left=(uint32_t)x;
      if((size_t)y<state->top) state->top=(uint32_t)y;
      if((size_t)x>=state->right) state->right=(uint32_t)x+1;
      if((size_t)y>=state->bottom) state->bottom=(uint32_t)y+1;
      return;
    }
  }
  if(state->knockout) {
    double base[4],painted[4],current[4];
    read_backdrop(state,(size_t)x,(size_t)y,base);over_rgba(base,source,alpha/shape,mode,painted);
    read_rgba(bitmap,state,(size_t)x,(size_t)y,current);
    for(k=0;k<4;k++) out[k]=shape*painted[k]+(1-shape)*current[k];
  } else { read_rgba(bitmap,state,(size_t)x,(size_t)y,back);over_rgba(back,source,alpha,mode,out); }
  write_rgba(bitmap,state,(size_t)x,(size_t)y,out,alpha,shape);
}
void exr_pixel_composite_cmyk(exr_bitmap *bitmap,int x,int y,const double cmyk[4],double alpha,unsigned coverage,
                              exr_blend_mode mode,exr_composite_state *state) {
  double source[4],object_alpha,shape;unsigned k;
  if(!state || !state->cmyk_pixels) {
    double rgb[3];uint32_t color=0;
    exr_device_cmyk_rgb(state ? state->cmyk_profile : NULL,cmyk,rgb,1);
    for(k=0;k<3;k++) color|=(uint32_t)fmin(255,floor(rgb[k]*255+.5))<<(24-8*k);
    color|=(uint32_t)fmin(255,floor(alpha*255+.5));exr_pixel_composite(bitmap,x,y,color,coverage,mode,state);return;
  }
  exr_pixel_alpha_shape(state,(size_t)x,(size_t)y,1,1,alpha,coverage,&object_alpha,&shape);
  for(k=0;k<4;k++) source[k]=unit(cmyk[k]);
  exr_pixel_object_cmyk(bitmap,x,y,source,object_alpha,shape,mode,state);
}
void exr_pixel_composite(exr_bitmap *bitmap,int x,int y,uint32_t color,unsigned coverage,exr_blend_mode mode,exr_composite_state *state) {
  double alpha,shape;
  if(!state || (!state->pixels && !state->cmyk_pixels)) {
    if(state && state->gray) color=exr_gray_color(color);
    if(state && state->soft_mask) {
      size_t mx=(size_t)x,my=(size_t)y;unsigned mask=mx<state->soft_mask_width && my<state->soft_mask_height ? state->soft_mask[my*state->soft_mask_width+mx] : 0;
      coverage=(coverage*mask+127)/255;
    }
    exr_pixel_blend(bitmap,x,y,color,coverage,mode);return;
  }
  exr_pixel_alpha_shape(state,(size_t)x,(size_t)y,1,1,exr_byte255[color&255],coverage,&alpha,&shape);
  exr_pixel_object(bitmap,x,y,color,alpha,shape,mode,state);
}
void exr_pixel_composite_span(exr_bitmap *bitmap,int x,int y,int count,uint32_t color,
  const unsigned char *coverage,exr_blend_mode mode,exr_composite_state *state) {
  if(count<=0) return;
  if(state && state->pixels && !state->isolated && !state->backdrop_transparent && !state->backdrop_state &&
     !state->knockout && !state->shape && !state->gray && !state->cmyk_pixels && !state->soft_mask &&
     mode==EXR_BLEND_NORMAL && bitmap->channels==4 && (color&255)==255) {
    double src[3];unsigned j;
    for(j=0;j<3;j++) src[j]=exr_byte255[(color>>(24-8*j))&255];
    for(int i=0;i<count;i++) {
      unsigned cov=coverage[i];if(!cov) continue;
      size_t px=(size_t)(x+i);
      float *q=state->pixels+((size_t)y*bitmap->width+px)*5;
      unsigned char *p=bitmap->pixels+(size_t)y*bitmap->stride+px*4;
      double alpha=exr_byte255[cov];
      if(q[4]!=0 || p[3]!=255 || cov==255) {
        exr_pixel_composite(bitmap,(int)px,y,color,cov,mode,state);
        continue;
      }
      double aout=unit(alpha+1.0*(1-alpha));
      int one=aout==1;
      for(j=0;j<3;j++) {
        double back=exr_byte255[p[j]];
        double outv=(1-alpha)*back+alpha*src[j];
        q[j]=(float)(outv<0?0:outv<aout?outv:aout);
        if(one) p[j]=clamp_round_u8(outv*255);
        else p[j]=aout>0?clamp_round_u8(outv*255/aout):0;
      }
      q[3]=(float)aout;q[4]=(float)unit(alpha);
      p[3]=one ? 255 : unit_byte(aout);
      if(px<state->left) state->left=(uint32_t)px;
      if((size_t)y<state->top) state->top=(uint32_t)y;
      if(px>=state->right) state->right=(uint32_t)px+1;
      if((size_t)y>=state->bottom) state->bottom=(uint32_t)y+1;
    }
    return;
  }
  for(int i=0;i<count;i++) if(coverage[i])
    exr_pixel_composite(bitmap,x+i,y,color,coverage[i],mode,state);
}
void exr_pixel_span_prepare(exr_pixel_span_prep *prep,exr_bitmap *bitmap,uint32_t color,
  exr_blend_mode mode,exr_composite_state *state) {
  prep->bitmap=bitmap;prep->state=state;prep->color=color;prep->fast=0;
  if(state && state->pixels && !state->isolated && !state->backdrop_transparent && !state->backdrop_state &&
     !state->knockout && !state->shape && !state->gray && !state->cmyk_pixels && !state->soft_mask &&
     mode==EXR_BLEND_NORMAL && bitmap->channels==4 && (color&255)==255) {
    prep->fast=1;
    for(unsigned j=0;j<3;j++) prep->src[j]=exr_byte255[(color>>(24-8*j))&255];
  }
}
static void span_emit_scalar(exr_pixel_span_prep *prep,int x,int y,int count,const unsigned char *coverage) {
  exr_bitmap *bitmap=prep->bitmap;exr_composite_state *state=prep->state;
  float *q=state->pixels+((size_t)y*bitmap->width+(size_t)x)*5;
  unsigned char *dst=bitmap->pixels+(size_t)y*bitmap->stride+(size_t)x*4;
  size_t minx=0,maxx=0;int wrote=0;
  for(int i=0;i<count;i++,q+=5,dst+=4) {
    unsigned cov=coverage[i];if(!cov) continue;
    if(q[4]!=0 || dst[3]!=255 || cov==255) {
      exr_pixel_composite(bitmap,x+i,y,prep->color,cov,EXR_BLEND_NORMAL,state);
      continue;
    }
    double alpha=exr_byte255[cov];
    for(unsigned j=0;j<3;j++) {
      double back=exr_byte255[dst[j]];
      double outv=(1-alpha)*back+alpha*prep->src[j];
      double cl=outv<0?0:outv<1?outv:1;
      q[j]=(float)cl;
      dst[j]=clamp_round_u8(outv*255);
    }
    q[3]=1.0f;q[4]=(float)alpha;dst[3]=255;
    size_t px=(size_t)(x+i);
    if(!wrote) { minx=px;wrote=1; }
    maxx=px;
  }
  if(wrote) {
    if(minx<state->left) state->left=(uint32_t)minx;
    if((size_t)y<state->top) state->top=(uint32_t)y;
    if(maxx>=state->right) state->right=(uint32_t)maxx+1;
    if((size_t)y>=state->bottom) state->bottom=(uint32_t)y+1;
  }
}
#ifdef EXR_SOFTLIGHT_AVX2
__attribute__((target("avx2")))
static void span_emit_avx2(exr_pixel_span_prep *prep,int x,int y,int count,const unsigned char *coverage) {
  exr_bitmap *bitmap=prep->bitmap;exr_composite_state *state=prep->state;
  __m256d src=_mm256_set_pd(0.0,prep->src[2],prep->src[1],prep->src[0]);
  __m256d one=_mm256_set1_pd(1.0),zero=_mm256_setzero_pd();
  float *q=state->pixels+((size_t)y*bitmap->width+(size_t)x)*5;
  unsigned char *dst=bitmap->pixels+(size_t)y*bitmap->stride+(size_t)x*4;
  size_t minx=0,maxx=0;int wrote=0;
  for(int i=0;i<count;i++,q+=5,dst+=4) {
    unsigned cov=coverage[i];if(!cov) continue;
    if(q[4]!=0 || dst[3]!=255 || cov==255) {
      exr_pixel_composite(bitmap,x+i,y,prep->color,cov,EXR_BLEND_NORMAL,state);
      continue;
    }
    double alpha=exr_byte255[cov];
    __m256d b=_mm256_set_pd(0.0,exr_byte255[dst[2]],exr_byte255[dst[1]],exr_byte255[dst[0]]);
    __m256d a=_mm256_set1_pd(alpha);
    __m256d outv=_mm256_add_pd(_mm256_mul_pd(_mm256_sub_pd(one,a),b),_mm256_mul_pd(a,src));
    __m256d qv=_mm256_max_pd(zero,_mm256_min_pd(one,outv));
    qv=_mm256_blend_pd(qv,one,0x8);
    _mm_storeu_ps(q,_mm256_cvtpd_ps(qv));q[4]=(float)alpha;
    __m256d r=_mm256_add_pd(_mm256_mul_pd(outv,_mm256_set1_pd(255.0)),_mm256_set1_pd(0.5));
    r=_mm256_max_pd(zero,_mm256_min_pd(_mm256_set1_pd(255.0),r));
    __m128i iv=_mm256_cvttpd_epi32(r);
    iv=_mm_packs_epi32(iv,iv);iv=_mm_packus_epi16(iv,iv);
    uint32_t packed=(uint32_t)_mm_cvtsi128_si32(iv);
    memcpy(dst,&packed,4);dst[3]=255;
    size_t px=(size_t)(x+i);
    if(!wrote) { minx=px;wrote=1; }
    maxx=px;
  }
  if(wrote) {
    if(minx<state->left) state->left=(uint32_t)minx;
    if((size_t)y<state->top) state->top=(uint32_t)y;
    if(maxx>=state->right) state->right=(uint32_t)maxx+1;
    if((size_t)y>=state->bottom) state->bottom=(uint32_t)y+1;
  }
}
#endif
void exr_pixel_span_emit(exr_pixel_span_prep *prep,int x,int y,int count,const unsigned char *coverage) {
  if(!prep->fast) {
    for(int i=0;i<count;i++) if(coverage[i])
      exr_pixel_composite(prep->bitmap,x+i,y,prep->color,coverage[i],EXR_BLEND_NORMAL,prep->state);
    return;
  }
#ifdef EXR_SOFTLIGHT_AVX2
  if(softlight_avx2_available()) { span_emit_avx2(prep,x,y,count,coverage); return; }
#endif
  span_emit_scalar(prep,x,y,count,coverage);
}
exr_status exr_composite_initialize(exr_bitmap *child,exr_composite_state *state,const exr_bitmap *parent,
  const exr_composite_state *parent_state,int origin_x,int origin_y,exr_raster_work *work,const exr_control *control,exr_error *e) {
  size_t y,x;
  state->backdrop=*parent;state->backdrop_state=parent_state;state->depth=parent_state ? parent_state->depth+1 : 1;
  state->left=child->width;state->top=child->height;
  state->origin_x=origin_x;state->origin_y=origin_y;
  if(state->backdrop_transparent) return exr_control_cancel(control,e);
  for(y=0;y<child->height;y++) {
    size_t py=y+(size_t)origin_y;
    if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
    if(!exr_vector_work(work,child->width)) return exr_fail(e,EXR_LIMIT,"Group backdrop copy exceeds work budget");
    if(state->cmyk_pixels && !state->pixels) continue;
    if(parent->channels==4) memcpy(child->pixels+y*child->stride,parent->pixels+py*parent->stride+(size_t)origin_x*4,child->width*4);
    else for(x=0;x<child->width;x++) { unsigned char *p=child->pixels+y*child->stride+x*4;p[0]=p[1]=p[2]=parent->pixels[py*parent->stride+(size_t)origin_x+x];p[3]=255; }
  }
  return EXR_OK;
}
void exr_pixel_blend(exr_bitmap *bitmap,int x,int y,uint32_t color,unsigned coverage,exr_blend_mode mode) {
  unsigned alpha=(color&255)*coverage/255,k;double b[3],s[3],blend[3],out[3],ab,as,a;
  unsigned char *p;
  if(mode==EXR_BLEND_NORMAL) { exr_pixel(bitmap,x,y,color,coverage);return; }
  if(!alpha) return;
  p=bitmap->pixels+(size_t)y*bitmap->stride+(size_t)x*bitmap->channels;
  /* Opaque 8-bit canvas Exclusion uses the same fixed-point product for
     both terms, b*(1-s) + s*(1-b). Ceil(b*s/256) preserves both endpoints
     and symmetry. Leave partial alpha and floating group buffers alone. */
  if(mode==EXR_BLEND_EXCLUSION && alpha==255 && bitmap->channels==4 && p[3]==255) {
    for(k=0;k<3;k++) {
      unsigned dst=p[k],src=(color>>(24-8*k))&255;
      p[k]=(unsigned char)(dst+src-2*((dst*src+255)>>8));
    }
    return;
  }
  /* With an opaque backdrop these separable blends have an exact
     numerator over 255*255. The odd denominator rules out half-byte ties. */
  if(bitmap->channels==4 && p[3]==255 &&
     (mode<=EXR_BLEND_LIGHTEN || mode==EXR_BLEND_HARD_LIGHT ||
      mode==EXR_BLEND_DIFFERENCE || mode==EXR_BLEND_EXCLUSION)) {
    for(k=0;k<3;k++) {
      unsigned dst=p[k],src=(color>>(24-8*k))&255,v;
      switch(mode) {
      case EXR_BLEND_MULTIPLY:v=dst*src;break;
      case EXR_BLEND_SCREEN:v=65025-(255-dst)*(255-src);break;
      case EXR_BLEND_OVERLAY:case EXR_BLEND_HARD_LIGHT:
        v=(mode==EXR_BLEND_OVERLAY ? dst : src)<128 ? 2*dst*src : 65025-2*(255-dst)*(255-src);break;
      case EXR_BLEND_DARKEN:v=255*(dst<src ? dst : src);break;
      case EXR_BLEND_LIGHTEN:v=255*(dst>src ? dst : src);break;
      case EXR_BLEND_DIFFERENCE:v=255*(dst>src ? dst-src : src-dst);break;
      default:v=dst*(255-src)+src*(255-dst);break;
      }
      p[k]=(unsigned char)((dst*255*(255-alpha)+v*alpha+32512)/65025);
    }
    return;
  }
  if(bitmap->channels==4 && p[3]==255 && (mode==EXR_BLEND_COLOR_DODGE || mode==EXR_BLEND_COLOR_BURN)) {
    for(k=0;k<3;k++) {
      unsigned dst=p[k],src=(color>>(24-8*k))&255;
      if((mode==EXR_BLEND_COLOR_DODGE && !src) || (mode==EXR_BLEND_COLOR_BURN && src==255)) continue;
      if((mode==EXR_BLEND_COLOR_DODGE && dst+src>=255) || (mode==EXR_BLEND_COLOR_BURN && dst+src<=255)) {
        unsigned result=mode==EXR_BLEND_COLOR_DODGE ? 255 : 0;
        p[k]=(unsigned char)((dst*(255-alpha)+result*alpha+127)/255);
      } else {
        /* A non-saturated ratio can land exactly at a half-byte. */
        double d=dst/255.,v=src/255.,t=alpha/255.;
        double mixed=mode==EXR_BLEND_COLOR_DODGE ? d/(1-v) : 1-(1-d)/v;
        p[k]=clamp_round_u8(255*((1-t)*d+t*mixed));
      }
    }
    return;
  }
  ab=bitmap->channels==1 ? 1 : p[3]/255.;as=alpha/255.;a=as+ab*(1-as);
  for(k=0;k<3;k++) { b[k]=p[bitmap->channels==1 ? 0 : k]/255.;s[k]=((color>>(24-8*k))&255)/255.; }
  blend_rgb(b,s,mode,blend);
  if(bitmap->channels==4 && p[3]==255) {
    for(k=0;k<3;k++) p[k]=clamp_round_u8(255*((1-as)*b[k]+as*blend[k]));
    return;
  }
  for(k=0;k<3;k++) out[k]=255*((1-as)*ab*b[k]+as*((1-ab)*s[k]+ab*blend[k]))/a;
  if(bitmap->channels==1) {
    for(k=0;k<3;k++) out[k]=fmax(0,fmin(255,out[k]));
    p[0]=clamp_round_u8((77*out[0]+150*out[1]+29*out[2])/256);
  } else {
    for(k=0;k<3;k++) p[k]=clamp_round_u8(out[k]);
    p[3]=unit_byte(a);
  }
}

exr_status exr_bitmap_to_gray(exr_bitmap *b,const exr_control *control,exr_error *e) {
  unsigned char *gray;size_t y,x;
  if(!b || b->channels!=4 || !b->pixels) return exr_fail(e,EXR_ARGUMENT,"Missing owned RGB bitmap");
  gray=malloc((size_t)b->width*b->height);if(!gray) return exr_fail(e,EXR_MEMORY,"Gray output allocation failed");
  for(y=0;y<b->height;y++) {
    if(exr_control_cancel(control,e)!=EXR_OK) { free(gray);return EXR_CANCELLED; }
    for(x=0;x<b->width;x++) { const unsigned char *p=b->pixels+y*b->stride+x*4;gray[y*b->width+x]=(unsigned char)((77*p[0]+150*p[1]+29*p[2]+128)>>8); }
  }
  if(!exr_output_bitmap_release(b->pixels)) free(b->pixels);
  b->pixels=gray;b->channels=1;b->stride=b->width;return EXR_OK;
}

static exr_status frame_cmyk(exr_bitmap *target,const exr_bitmap *source,double opacity,exr_blend_mode mode,
  const exr_clip_mask *clip,exr_composite_state *target_state,const exr_composite_state *source_state,
  int origin_x,int origin_y,exr_raster_work *work,const exr_control *control,exr_error *e) {
  size_t y,x,left=source_state->left,top=source_state->top,right=source_state->right,bottom=source_state->bottom;
  unsigned cost=mode==EXR_BLEND_NORMAL ? 1 : mode<EXR_BLEND_HUE ? 24 : 64;
  int dst_cmyk=target_state && target_state->cmyk_pixels;
  size_t width=right>left ? right-left : 0;
  int scan=!target_state && target->channels==4 && source_state->isolated && !source_state->shape && width>=8;
  int shared=source_state->repeated_ink_rows,uniform=0;
  double last_ink[4]={0},rgb[3]={0};int cached=0;
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  for(y=top;y<bottom;y++) {
    size_t ty=y+(size_t)origin_y;
    const unsigned char *clip_row=exr_clip_row(clip,ty);
    if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
    if(!exr_vector_work(work,width*(size_t)(cost+64))) return exr_fail(e,EXR_LIMIT,"Layer composite work budget exceeded");
    /* Equal isolated inks, clip coverage and plain RGBA backdrops give
       identical output, including translucent groups. Compare adjacent
       pixels in bulk before changing the destination. The first pixel
       still takes the ordinary ICC and compositing path. */
    const float *inks=source_state->cmyk_pixels+(shared ? 0 : y*source->width*6);
    unsigned char *repeat=NULL;
    if(scan) {
      size_t tx=left+(size_t)origin_x,n=width-1;
      const float *q=inks+left*6;
      unsigned char *dst=target->pixels+ty*target->stride+tx*4;
      /* A shared ink row needs only one uniformity check. Its backdrop
         and clip can still vary independently on each output row. */
      if(shared && y==top) uniform=!memcmp(q,q+6,n*6*sizeof(float));
      if((shared ? uniform : !memcmp(q,q+6,6*sizeof(float))) && !memcmp(dst,dst+4,n*4) &&
         (!clip_row || !memcmp(clip_row+tx,clip_row+tx+1,n)) &&
         (shared || !memcmp(q+6,q+12,(n-1)*6*sizeof(float)))) repeat=dst;
    }
    size_t stop=repeat ? left+1 : right;
    for(x=left;x<stop;x++) {
      size_t tx=x+(size_t)origin_x;
      const float *q=inks+x*6;
      double covered=clip_row ? clip_row[tx]/255. : 1,base_alpha,alpha,src[4],back[5],out[5],obj;
      if(!q[source_state->isolated ? 4 : 5] && !(target_state && (target_state->knockout || target_state->shape))) continue;
      double shape=source_state->shape ? source_state->shape[y*source->width+x] : 1,object_opacity=opacity;unsigned k;
      if(target_state && target_state->soft_mask) object_opacity*=
        tx<target_state->soft_mask_width && ty<target_state->soft_mask_height ? target_state->soft_mask[ty*target_state->soft_mask_width+tx]/255. : 0;
      if(target_state && (target_state->alpha_flags&EXR_ALPHA_CONSTANT_SHAPE)) shape*=object_opacity;
      if(!covered || !shape) continue;
      if(!object_opacity && !(target_state && (target_state->knockout || target_state->shape))) continue;
      if(source_state->isolated) {
        base_alpha=q[4]*object_opacity;
        if(base_alpha<=0 && !(target_state && (target_state->knockout || target_state->shape))) continue;
        for(k=0;k<4;k++) src[k]=q[4]>0 ? unit(q[k]/q[4]) : 0;
      } else {
        obj=q[5];if(obj<=0 && !(target_state && (target_state->knockout || target_state->shape))) continue;
        read_cmyk_backdrop(source_state,x,y,back);
        for(k=0;k<4;k++) src[k]=obj>0 ? unit((q[k]-(1-obj)*back[k])/obj) : 0;
        base_alpha=obj*object_opacity;
      }
      alpha=base_alpha*covered;
      if(dst_cmyk) {
        if(target_state->knockout) {
          double base[5],painted[5],current[5];unsigned c;
          read_cmyk_backdrop(target_state,tx,ty,base);
          read_cmyk(target,target_state,tx,ty,current);
          over_cmyk(base,src,base_alpha/shape,mode,painted);
          for(c=0;c<5;c++) out[c]=covered*shape*painted[c]+(1-covered*shape)*current[c];
          write_cmyk(target,target_state,tx,ty,out,base_alpha*covered,covered*shape);
        } else {
          /* A flat ink span over a flat isolated backdrop has the same
             premultiplied result and object alpha throughout. */
          size_t end=x+1;
          float *dst=target_state->cmyk_pixels+(ty*target->width+tx)*6;
          if(source_state->isolated && target_state->isolated && !target_state->pixels &&
             !target_state->shape && !source_state->shape && !clip_row && !target_state->soft_mask)
            while(end<right && !memcmp(q,q+(end-x)*6,6*sizeof(float)) &&
                  !memcmp(dst,dst+(end-x)*6,6*sizeof(float))) end++;
          read_cmyk(target,target_state,tx,ty,back);
          over_cmyk(back,src,alpha,mode,out);
          write_cmyk(target,target_state,tx,ty,out,alpha,covered*shape);
          if(end>x+1) {
            for(size_t i=1;i<end-x;i++) memcpy(dst+i*6,dst,6*sizeof(float));
            if(target_state->right<tx+end-x) target_state->right=(uint32_t)(tx+end-x);
            x=end-1;
          }
        }
      } else {
        /* Repeated inks share one transform, including across row breaks.
           Cache the unrounded colour, before clip, opacity and blending. */
        if(!cached || memcmp(src,last_ink,sizeof(last_ink))) {
          exr_device_cmyk_rgb(source_state->cmyk_profile,src,rgb,1);
          if(target_state && target_state->gray) {
            /* Convert the finished group only once, before applying
               the parent's blend, opacity, mask and knockout shape. */
            uint32_t packed=((uint32_t)unit_byte(rgb[0])<<24)|((uint32_t)unit_byte(rgb[1])<<16)|
              ((uint32_t)unit_byte(rgb[2])<<8)|255;
            rgb[0]=rgb[1]=rgb[2]=(exr_gray_color(packed)>>24)/255.;
          }
          memcpy(last_ink,src,sizeof(last_ink));cached=1;
        }
        if(!target_state && alpha==1 && mode==EXR_BLEND_NORMAL && target->channels==4) {
          unsigned char *dst=target->pixels+ty*target->stride+tx*4;
          for(k=0;k<3;k++) dst[k]=unit_byte(rgb[k]);
          dst[3]=255;
          if(source_state->isolated && !clip_row && !source_state->shape) {
            while(x+1<stop && !memcmp(q,q+6,5*sizeof(float))) {
              memcpy(dst+4,dst,4);dst+=4;q+=6;x++;
            }
          }
          continue;
        }
        if(target_state && target_state->knockout) {
          double base[4],painted[4],current[4];unsigned c;
          read_backdrop(target_state,tx,ty,base);read_rgba(target,target_state,tx,ty,current);
          over_rgba(base,rgb,base_alpha/shape,mode,painted);
          for(c=0;c<4;c++) out[c]=covered*shape*painted[c]+(1-covered*shape)*current[c];
          write_rgba(target,target_state,tx,ty,out,base_alpha*covered,covered*shape);
        } else {
          double rgba[4];read_rgba(target,target_state,tx,ty,rgba);
          over_rgba(rgba,rgb,alpha,mode,out);
          write_rgba(target,target_state,tx,ty,out,alpha,covered*shape);
        }
      }
    }
    if(repeat) {
      size_t i=1;uint32_t pixel;memcpy(&pixel,repeat,4);
#if defined(__SSE2__) || defined(_M_X64)
      __m128i packed=_mm_set1_epi32((int)pixel);
      for(;i+4<=width;i+=4) _mm_storeu_si128((__m128i *)(repeat+4*i),packed);
#endif
      for(;i<width;i++) memcpy(repeat+4*i,&pixel,4);
    }
  }
  return EXR_OK;
}
/* While row zero stands for the whole ink plane, an element whose rows
   also agree needs compositing once. The other rows take the same charge.
   Anything else writes the plane out first. Returns 1 when finished. */
static int composite_ink_row(exr_bitmap *target,const exr_bitmap *source,double opacity,exr_blend_mode mode,
  const exr_clip_mask *clip,exr_composite_state *target_state,const exr_composite_state *source_state,
  int origin_x,int origin_y,exr_raster_work *work,const exr_control *control,exr_error *e,exr_status *status) {
  size_t rows=target->height,width=target->width,before=work->used;
  unsigned cost=mode==EXR_BLEND_NORMAL ? 1 : mode<EXR_BLEND_HUE ? 24 : 64;
  int same=!origin_x && !origin_y && source->width==width && source->height==rows && source->channels==4 &&
    !clip && !target_state->soft_mask && !target_state->shape && !target_state->knockout && !target_state->pixels &&
    (!control || !control->cancelled) && exr_vector_work_fits(work,rows*width*(cost+97));
  if(same && source_state)
    same=source_state->repeated_ink_rows && source_state->isolated && !source_state->pixels &&
      !source_state->shape && !source_state->top && source_state->bottom==rows;
  else if(same) same=!memcmp(source->pixels,source->pixels+source->stride,(rows-1)*source->stride);
  if(!same) { exr_expand_ink_rows(target,target_state);return 0; }
  exr_bitmap row=*source;exr_composite_state inks;
  row.height=1;
  if(source_state) { inks=*source_state;inks.bottom=1;source_state=&inks; }
  target_state->repeated_ink_rows=0;
  *status=exr_composite_frame(target,&row,opacity,mode,NULL,target_state,source_state,NULL,0,0,work,control,e);
  target_state->repeated_ink_rows=1;
  if(*status==EXR_OK) exr_vector_work(work,(rows-1)*(work->used-before));
  return 1;
}
static int zero_source_nonzero(const unsigned char *source,size_t bytes) {
  if(!bytes) return 0;
#if defined(__SSE2__) || defined(_M_X64)
  __m128i any=_mm_setzero_si128();
  size_t i=0;
  for(;i+16<=bytes;i+=16) any=_mm_or_si128(any,_mm_loadu_si128((const __m128i *)(source+i)));
  if(_mm_movemask_epi8(_mm_cmpeq_epi8(any,_mm_setzero_si128()))!=0xffff) return 1;
  for(;i<bytes;i++) if(source[i]) return 1;
  return 0;
#else
  for(size_t i=0;i<bytes;i++) if(source[i]) return 1;
  return 0;
#endif
}
static exr_status composite_frame_impl(exr_bitmap *target,const exr_bitmap *source,double opacity,exr_blend_mode mode,
  const exr_clip_mask *clip,exr_composite_state *target_state,const exr_composite_state *source_state,
  const exr_layer_damage *damage,int origin_x,int origin_y,exr_raster_work *work,const exr_control *control,exr_error *e,
  int clear_source,int *source_zeroed) {
  size_t y,x,left=0,top=0,right=source->width,bottom=source->height;unsigned cost=mode==EXR_BLEND_NORMAL ? 1 : mode<EXR_BLEND_HUE ? 24 : 64;
  int clean=clear_source!=0;
  if(source_zeroed) *source_zeroed=0;
  int sl_fast=mode==EXR_BLEND_SOFT_LIGHT && opacity==1 && !target_state && target->channels==4 &&
    source_state && source_state->pixels && !source_state->isolated && !source_state->knockout &&
    !source_state->shape && !source_state->soft_mask && !source_state->backdrop_transparent &&
    source_state->backdrop.pixels==target->pixels && !source_state->backdrop_state &&
    source_state->origin_x==origin_x && source_state->origin_y==origin_y;
#ifdef EXR_SOFTLIGHT_AVX2
  int sl_avx2=sl_fast ? softlight_avx2_available() : 0;
#endif
  const uint16_t *solid=clip && clip->solid_is_rect ? clip->solid_rect : NULL;
  const unsigned char *previous_mask=NULL;
  unsigned char last_rgb[3];double inks[4];int have_inks=0;
  uint32_t last_gray=0,last_color=0; /* black converts to black */
  unsigned row_coverage=255;
  int gray_only=target_state && target_state->gray && !target_state->pixels && !target_state->cmyk_pixels &&
    !target_state->soft_mask && !target_state->shape && !target_state->knockout;
  int plain=opacity==1 && mode==EXR_BLEND_NORMAL && source->channels==4 && target->channels==4 &&
    (!target_state || (!target_state->pixels && !target_state->soft_mask && !target_state->shape &&
      !target_state->knockout && !target_state->gray && !target_state->cmyk_pixels)) &&
    (!source_state || (!source_state->cmyk_pixels && !source_state->shape && (!source_state->pixels || source_state->isolated)));
  if(target_state && target_state->repeated_ink_rows) {
    exr_status status;
    if(composite_ink_row(target,source,opacity,mode,clip,target_state,source_state,origin_x,origin_y,work,control,e,&status))
      return status;
  }
  if(source_state && source_state->cmyk_pixels)
    return frame_cmyk(target,source,opacity,mode,clip,target_state,source_state,origin_x,origin_y,work,control,e);
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  if(source_state) { left=source_state->left;top=source_state->top;right=source_state->right;bottom=source_state->bottom; }
  if(sl_fast && (!damage || !damage->band_height)) {
    clean=0;
    for(y=top;y<bottom;y++) {
      size_t ty=y+(size_t)origin_y;
      if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
      if(!exr_vector_work(work,right-left)) return exr_fail(e,EXR_LIMIT,"Layer composite work budget exceeded");
      const unsigned char *clip_row=exr_clip_row(clip,ty);
      const float *g=source_state->pixels+y*source->width*5;
      unsigned char *dstrow=target->pixels+ty*target->stride;
      for(x=left;x<right;x++) {
        double ag=g[5*x+4];
        if(ag==0) continue;
        size_t tx=x+(size_t)origin_x;
        unsigned cov=clip_row ? clip_row[tx] : 255;
        if(!cov) continue;
        if(!exr_vector_work(work,cost+32)) return exr_fail(e,EXR_LIMIT,"Group backdrop removal exceeds work budget");
        unsigned char *dst=dstrow+tx*4;
        const float *q=g+5*x;
        if(cov==255 && dst[3]==255) {
#ifdef EXR_SOFTLIGHT_AVX2
          if(sl_avx2 && ag<1) { softlight_pixel_avx2(dst,q,ag); continue; }
#endif
          double b,s,blend,outv;
          for(unsigned k=0;k<3;k++) {
            b=exr_byte255[dst[k]];
            s=ag>=1 ? fmax(0,fmin(1,(double)q[k])) :
              fmax(0,fmin(1,(q[k]-(1-ag)*b)/ag));
            blend=soft_light_component(b,s);
            outv=(1-ag)*b+ag*((1-1.0)*s+1.0*blend);
            dst[k]=clamp_round_u8(outv*255);
          }
          dst[3]=255;continue;
        }
        double back[4],initial[4],rgb[3],out[4];unsigned k;
        read_rgba(target,NULL,tx,ty,back);
        if(ag<1) read_backdrop(source_state,x,y,initial);
        for(k=0;k<3;k++) rgb[k]=ag>=1 ? fmax(0,fmin(1,(double)q[k])) :
          (ag>0 ? fmax(0,fmin(1,(q[k]-(1-ag)*initial[k])/ag)) : 0);
        double a2=ag*((double)cov/255.0);
        over_rgba(back,rgb,a2,EXR_BLEND_SOFT_LIGHT,out);
        write_rgba(target,NULL,tx,ty,out,a2,(double)cov/255.0);
      }
    }
    return EXR_OK;
  }
  for(y=top;y<bottom;y++) {
    size_t ty=y+(size_t)origin_y;
    if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
    if(!exr_vector_work(work,right-left)) return exr_fail(e,EXR_LIMIT,"Layer composite work budget exceeded");
    size_t first=left,last=right;
    if(damage && damage->band_height) {
      size_t band=y/damage->band_height;
      if(first<damage->bands[band].left) first=damage->bands[band].left;
      if(last>damage->bands[band].right) last=damage->bands[band].right;
      if(first>=last) continue;
    }
    const unsigned char *clip_row=exr_clip_row(clip,ty);
    if(plain) {
      if(solid) {
        row_coverage=(ty>=solid[1] && ty<solid[3] &&
                 first+(size_t)origin_x>=solid[0] && last+(size_t)origin_x<=solid[2]) ? 255 : 0;
      } else {
        const unsigned char *mask=clip_row ? clip_row+(size_t)origin_x : NULL;
        if(mask!=previous_mask) {
          row_coverage=255;
          for(x=left;mask && x<right;x++) row_coverage&=mask[x];
          previous_mask=mask;
        }
      }
      /* Reserve the maximum blend charge. Near the limit, retain the generic
         loop's partial-row writes and exact failure point. */
      if(row_coverage==255 && exr_vector_work(work,last-first)) {
        size_t skipped=0;
        const unsigned char *p=source->pixels+y*source->stride+first*4;
        unsigned char *q=target->pixels+ty*target->stride+(first+(size_t)origin_x)*4;
        /* Classify a block while it is hot. Transparent blocks only refund
           the reserved work. Opaque blocks replace any backdrop in one copy. */
        for(x=first;x<last;) {
          size_t n=last-x<32 ? last-x : 32;
          unsigned any=0,all=255;
          int nonzero=0;
          if(n==32) {
            /* Reduce two RGBA pixels per word. Byte indices keep the
               alpha test independent of alignment and machine order. */
            uint64_t ones=UINT64_MAX,bits=0;
            for(size_t j=0;j<128;j+=32) {
              uint64_t v[4];
              memcpy(v,p+j,sizeof(v));
              ones&=v[0]&v[1]&v[2]&v[3];
              bits|=v[0]|v[1]|v[2]|v[3];
            }
            const unsigned char *hi=(const unsigned char *)&ones,*lo=(const unsigned char *)&bits;
            any=lo[3]|lo[7];all=hi[3]&hi[7];
            nonzero=bits!=0;
          } else for(size_t i=0;i<n;i++) {
            any|=p[4*i+3]; all&=p[4*i+3];
            nonzero|=p[4*i]|p[4*i+1]|p[4*i+2]|p[4*i+3];
          }
          if(!any) skipped+=n;
          else if(all==255) memcpy(q,p,n*4);
#if defined(__SSE2__) || defined(_M_X64)
          else if(n==32 && opaque_block_best(p,q,&skipped)) { /* composited */ }
#endif
          else for(size_t i=0;i<n;i++) {
            const unsigned char *src=p+4*i;
            if(!src[3]) skipped++;
            else if(src[3]==255) memcpy(q+4*i,src,4);
            else if(!(src[0]|src[1]|src[2]) && q[4*i]==255 && q[4*i+1]==255 &&
                    q[4*i+2]==255 && q[4*i+3]==255) {
              q[4*i]=q[4*i+1]=q[4*i+2]=(unsigned char)(255-src[3]);
            }
            else {
              uint32_t color=((uint32_t)src[0]<<24)|((uint32_t)src[1]<<16)|((uint32_t)src[2]<<8)|src[3];
              exr_pixel(target,(int)(x+i+(size_t)origin_x),(int)ty,color,255);
            }
          }
          if(clear_source && nonzero) memset((unsigned char *)p,0,n*4);
          p+=4*n; q+=4*n; x+=n;
        }
        work->used-=skipped;
        continue;
      }
    }
    if(clear_source && !plain) clean=0;
    /* A non-isolated group retains its backdrop in the byte image.
       Only the independent group alpha can identify untouched runs.
       A stateful parent may still consume shape at zero alpha. */
    const float *group=!target_state && source_state && source_state->pixels && !source_state->isolated ?
      source_state->pixels+y*source->width*5 : NULL;
    for(x=first;x<last;x++) {
      if(group) {
        while(x<last && group[5*x+4]==0) x++;
        if(x==last) break;
      }
      size_t tx=x+(size_t)origin_x;
      unsigned char gray_pixel[4];const unsigned char *p=source->pixels+y*source->stride+x*4;
      if(!source_state && !p[3] && !(target_state && (target_state->shape || target_state->knockout))) continue;
      unsigned a,coverage=clip_row ? clip_row[tx] : 255;uint32_t color;
      double shape=source_state && source_state->shape ? source_state->shape[y*source->width+x] : 1,object_opacity=opacity;
      if(target_state && target_state->soft_mask) {
        unsigned mask=tx<target_state->soft_mask_width && ty<target_state->soft_mask_height ? target_state->soft_mask[ty*target_state->soft_mask_width+tx] : 0;
        object_opacity*=mask/255.;
      }
      if(target_state && (target_state->alpha_flags&EXR_ALPHA_CONSTANT_SHAPE)) shape*=object_opacity;
      a=plain ? p[3] : (unsigned)(p[3]*object_opacity+.5);
      if(!coverage || !shape) continue;
      if(target_state && target_state->cmyk_pixels) {
        /* An isolated RGB child converts only its finished colour, preserving
           the parent's inks and blending the group opacity in the parent space. */
        double rgb[3],out[5],alpha=p[3]/255.*object_opacity,covered=coverage/255.;unsigned k;
        if(!alpha && !(target_state->knockout || target_state->shape)) continue;
        if(!exr_vector_work(work,cost+96)) return exr_fail(e,EXR_LIMIT,"RGB to CMYK group commit exceeds work budget");
        if(!have_inks || memcmp(p,last_rgb,3)) {
          for(k=0;k<3;k++) rgb[k]=p[k]/255.;
          exr_device_cmyk_from_rgb(target_state->cmyk_profile,rgb,inks);
          memcpy(last_rgb,p,3);have_inks=1;
        }
        if(target_state->knockout) {
          double base[5],painted[5],current[5];
          read_cmyk_backdrop(target_state,tx,ty,base);read_cmyk(target,target_state,tx,ty,current);
          over_cmyk(base,inks,alpha/shape,mode,painted);
          for(k=0;k<5;k++) out[k]=covered*shape*painted[k]+(1-covered*shape)*current[k];
          write_cmyk(target,target_state,tx,ty,out,alpha*covered,covered*shape);
        } else {
          double back[5];read_cmyk(target,target_state,tx,ty,back);
          over_cmyk(back,inks,alpha*covered,mode,out);write_cmyk(target,target_state,tx,ty,out,alpha*covered,covered*shape);
        }
        continue;
      }
      if(target_state && target_state->gray) {
        color=((uint32_t)p[0]<<24)|((uint32_t)p[1]<<16)|((uint32_t)p[2]<<8);
        if(color!=last_color) { last_gray=exr_gray_color(color);last_color=color; }
        color=last_gray;
        gray_pixel[0]=gray_pixel[1]=gray_pixel[2]=(unsigned char)(color>>24);gray_pixel[3]=p[3];p=gray_pixel;
      }
      if(target_state && target_state->knockout) {
        /* A group nested in a knockout group is one element: it composites with the
           knockout group's initial backdrop and replaces the accumulated result. */
        double base[4],painted[4],current[4],out[4],rgb[3],alpha=(p[3]/255.)*object_opacity,covered=coverage/255.;unsigned k;
        read_backdrop(target_state,tx,ty,base);read_rgba(target,target_state,tx,ty,current);
        if(source_state && source_state->pixels && !source_state->isolated) {
          const float *q=source_state->pixels+(y*source->width+x)*5;double initial[4],ag=q[4];
          read_backdrop(source_state,x,y,initial);
          for(k=0;k<3;k++) rgb[k]=ag>0 ? fmax(0,fmin(1,(q[k]-(1-ag)*initial[k])/ag)) : 0;
          alpha=ag*object_opacity;
        } else for(k=0;k<3;k++) rgb[k]=p[k]/255.;
        over_rgba(base,rgb,alpha/shape,mode,painted);
        for(k=0;k<4;k++) out[k]=covered*shape*painted[k]+(1-covered*shape)*current[k];
        write_rgba(target,target_state,tx,ty,out,alpha*covered,covered*shape);
        continue;
      }
      if((source_state && source_state->pixels && !source_state->isolated) || (target_state && target_state->pixels)) {
        double back[4],rgb[3],out[4],ag=exr_byte255[p[3]];unsigned k;
        const float *q=source_state && source_state->pixels && !source_state->isolated ? source_state->pixels+(y*source->width+x)*5 : NULL;
        if(q) ag=q[4];
        if((!ag || !object_opacity) && !(target_state && target_state->shape)) continue;
      if(!exr_vector_work(work,cost+32+(target_state ? target_state->depth*4 : 0))) return exr_fail(e,EXR_LIMIT,"Group backdrop removal exceeds work budget");
      if(sl_fast && q && ag>0 && object_opacity==1 && coverage==255) {
        unsigned char *dst=target->pixels+ty*target->stride+tx*4;
        if(dst[3]==255) {
#ifdef EXR_SOFTLIGHT_AVX2
          if(sl_avx2 && ag<1) {
            softlight_pixel_avx2(dst,q,ag);
            continue;
          }
#endif
          double b,s,blend,outv;
          for(k=0;k<3;k++) {
            b=exr_byte255[dst[k]];
            s=ag>=1 ? fmax(0,fmin(1,(double)q[k])) :
              fmax(0,fmin(1,(q[k]-(1-ag)*b)/ag));
            blend=soft_light_component(b,s);
            outv=(1-ag)*b+ag*((1-1.0)*s+1.0*blend);
            dst[k]=clamp_round_u8(outv*255);
          }
          dst[3]=255;continue;
        }
      }
      if(q && ag==1 && object_opacity==1 && coverage==255 && mode==EXR_BLEND_NORMAL && !target_state && target->channels==4) {
          unsigned char *dst=target->pixels+ty*target->stride+tx*4;
          const unsigned char *mask=clip_row ? clip_row+(size_t)origin_x : NULL;
          const unsigned char rgba[4]={unit_byte(q[0]),unit_byte(q[1]),unit_byte(q[2]),255};
          const float *next=q+5;
          size_t end=x+1;
          /* Opaque spans from an aligned shading share the same RGB. Keep
             the float-to-byte conversion and work charge of the first pixel. */
          while(end<last && (!mask || mask[end]==255) && next[4]==1 &&
                next[0]==q[0] && next[1]==q[1] && next[2]==q[2]) {
            end++;next+=5;
          }
          if(!exr_vector_work(work,(end-x-1)*(cost+32))) {
            /* The first pixel is already paid. Keep exactly the writable prefix. */
            memcpy(dst,rgba,4);
            while(++x<end && exr_vector_work(work,cost+32)) { dst+=4;memcpy(dst,rgba,4); }
            return exr_fail(e,EXR_LIMIT,"Group backdrop removal exceeds work budget");
          }
          for(;x<end;x++,dst+=4) memcpy(dst,rgba,4);
          x--;continue;
        }
        size_t end=x+1;
        unsigned char *dst=target->pixels+ty*target->stride+tx*target->channels;
        /* Non-isolated children remove the original backdrop before
           blending. Only repeat when both the float data and that same
           backdrop agree. The first pixel has already paid its charge. */
        if(q && !target_state && target->channels==4 && !source_state->shape &&
           source_state->backdrop.pixels==target->pixels && !source_state->backdrop_state &&
           source_state->origin_x==origin_x && source_state->origin_y==origin_y &&
           exr_vector_work_fits(work,(last-end)*(cost+32))) {
          while(end<last && (!clip_row || clip_row[tx+end-x]==coverage) &&
                !memcmp(q,q+(end-x)*5,5*sizeof(float)) && !memcmp(dst,dst+(end-x)*4,4)) end++;
          exr_vector_work(work,(end-x-1)*(cost+32));
          /* Normal compositing back onto the same opaque pixel. Retain
             the backdrop removal and clamp before applying coverage.
             Antialiased gray strokes need only one channel on gray paper. */
          if(mode==EXR_BLEND_NORMAL && dst[3]==255 && !source_state->backdrop_transparent &&
             source_state->backdrop.stride==target->stride && source_state->backdrop.channels==4) {
            double a=ag*(object_opacity*coverage/255.);
            unsigned channels=q[0]==q[1] && q[0]==q[2] && dst[0]==dst[1] && dst[0]==dst[2] ? 1 : 3;
            for(k=0;k<channels;k++) {
              double b=exr_byte255[dst[k]];
              double s=ag>=1 ? unit(q[k]) : unit((q[k]-(1-ag)*b)/ag);
              dst[k]=clamp_round_u8(((1-a)*b+a*s)*255);
            }
            if(channels==1) dst[1]=dst[2]=dst[0];
            for(size_t j=1;j<end-x;j++) memcpy(dst+j*4,dst,4);
            x=end-1;continue;
          }
        }
        read_rgba(target,target_state,tx,ty,back);
        { double initial[4];if(q && ag<1) read_backdrop(source_state,x,y,initial);
          for(k=0;k<3;k++) rgb[k]=q ? (ag>=1 ? fmax(0,fmin(1,(double)q[k])) : (ag>0 ? fmax(0,fmin(1,(q[k]-(1-ag)*initial[k])/ag)) : 0)) : exr_byte255[p[k]]; }
        ag*=object_opacity*coverage/255.;over_rgba(back,rgb,ag,mode,out);
        write_rgba(target,target_state,tx,ty,out,ag,shape*coverage/255.);
        for(size_t j=1;j<end-x;j++) memcpy(dst+j*4,dst,4);
        x=end-1;continue;
      }
      if(!a) continue;
      if(!exr_vector_work(work,cost)) return exr_fail(e,EXR_LIMIT,"Layer blend work budget exceeded");
      color=((uint32_t)p[0]<<24)|((uint32_t)p[1]<<16)|((uint32_t)p[2]<<8)|a;
      if((!target_state || gray_only) && target->channels==4 && (!source_state || !source_state->shape) &&
         exr_vector_work_fits(work,(last-x-1)*cost)) {
        p=source->pixels+y*source->stride+x*4;
        unsigned char *dst=target->pixels+ty*target->stride+tx*4;
        size_t end=x+1;
        while(end<last && (!clip_row || clip_row[tx+end-x]==coverage) &&
              !memcmp(p,p+(end-x)*4,4) && !memcmp(dst,dst+(end-x)*4,4)) end++;
        exr_vector_work(work,(end-x-1)*cost);
        exr_pixel_blend(target,(int)tx,(int)ty,color,coverage,mode);
        for(size_t j=1;j<end-x;j++) memcpy(dst+j*4,dst,4);
        x=end-1;
      } else exr_pixel_blend(target,(int)tx,(int)ty,color,coverage,mode);
    }
    if(clear_source) {
      unsigned char *row=(unsigned char *)source->pixels+y*source->stride+first*4;
      size_t bytes=(last-first)*4;
      if(zero_source_nonzero(row,bytes)) memset(row,0,bytes);
    }
  }
  if(source_zeroed) *source_zeroed=clean;
  return EXR_OK;
}
exr_status exr_composite_frame(exr_bitmap *target,const exr_bitmap *source,double opacity,exr_blend_mode mode,
  const exr_clip_mask *clip,exr_composite_state *target_state,const exr_composite_state *source_state,
  const exr_layer_damage *damage,int origin_x,int origin_y,exr_raster_work *work,const exr_control *control,exr_error *e) {
  return composite_frame_impl(target,source,opacity,mode,clip,target_state,source_state,damage,origin_x,origin_y,
                              work,control,e,0,NULL);
}
exr_status exr_composite_frame_zeroed(exr_bitmap *target,const exr_bitmap *source,double opacity,exr_blend_mode mode,
  const exr_clip_mask *clip,exr_composite_state *target_state,const exr_composite_state *source_state,
  const exr_layer_damage *damage,int origin_x,int origin_y,exr_raster_work *work,const exr_control *control,exr_error *e,
  int *source_zeroed) {
  return composite_frame_impl(target,source,opacity,mode,clip,target_state,source_state,damage,origin_x,origin_y,
                              work,control,e,1,source_zeroed);
}

/* ISO 32000-1 11.6.2: fill+stroke form one transparency element. Each
   visible subobject sees the original backdrop; visible stroke shape replaces
   fill. A zero-opacity stroke does not hide a visible fill. An entirely
   zero-opacity element still has shape when a knockout/shape parent needs it.
   Clip covers the resulting element once. Pixels where both coverages are zero
   are left untouched. Charge the actual bounding rectangle for scanning
   and the covered pixels separately for compositing. */
static exr_status compound_scan(const exr_bitmap *target,const uint32_t bounds[4],size_t *y0,size_t *y1,size_t *x0,size_t *x1,
  exr_raster_work *work,const exr_control *control,exr_error *e) {
  *x0=bounds[0];*y0=bounds[1];*x1=bounds[2]<target->width ? bounds[2] : target->width;*y1=bounds[3]<target->height ? bounds[3] : target->height;
  if(*x0>=*x1 || *y0>=*y1) *x0=*x1=*y0=*y1=0;
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  (void)work;
  return EXR_OK;
}
exr_status exr_composite_compound_at(exr_bitmap *target,const exr_bitmap *fill,const exr_bitmap *stroke,uint32_t mask_x,uint32_t mask_y,
  const uint32_t bounds[4],uint32_t fill_color,uint32_t stroke_color,exr_blend_mode mode,const exr_clip_mask *clip,exr_composite_state *state,
  exr_raster_work *work,const exr_control *control,exr_error *e) {
  size_t y,x,y0,y1,x0,x1;unsigned cost=mode==EXR_BLEND_NORMAL ? 12 : mode<EXR_BLEND_HUE ? 60 : 140;
  int opaque=mode==EXR_BLEND_NORMAL && !state && target->channels==4 && ((fill_color&stroke_color)&255)==255;
  const unsigned char fill_rgba[4]={(unsigned char)(fill_color>>24),(unsigned char)(fill_color>>16),(unsigned char)(fill_color>>8),255};
  const unsigned char stroke_rgba[4]={(unsigned char)(stroke_color>>24),(unsigned char)(stroke_color>>16),(unsigned char)(stroke_color>>8),255};
  uint32_t fill_px,stroke_px;
  double fr_d=fill_rgba[0],fg_d=fill_rgba[1],fb_d=fill_rgba[2],sr_d=stroke_rgba[0],sg_d=stroke_rgba[1],sb_d=stroke_rgba[2];
  exr_status status=compound_scan(target,bounds,&y0,&y1,&x0,&x1,work,control,e);
  memcpy(&fill_px,fill_rgba,4); memcpy(&stroke_px,stroke_rgba,4);
  if(status!=EXR_OK) return status;
  for(y=y0;y<y1;y++) {
    size_t start_work=work->used;
    const unsigned char *fill_row=fill->pixels+(y-mask_y)*fill->stride+(x0-mask_x);
    const unsigned char *stroke_row=stroke->pixels+(y-mask_y)*stroke->stride+(x0-mask_x);
    const unsigned char *clip_row=exr_clip_row(clip,y);
    size_t w=x1-x0;
    exr_raster_work row_budget;
    int solid_spans;
    if(clip_row) clip_row+=x0;
    if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
    if(!exr_vector_work(work,w)) return exr_fail(e,EXR_LIMIT,"Compound path scan exceeds budget");
    /* Near the limit, keep the original pixel-by-pixel failure point. */
    row_budget=*work;
    solid_spans=opaque && exr_vector_work(&row_budget,w*cost);
    if(solid_spans && !clip_row) {
      unsigned char *dst_row=target->pixels+y*target->stride+x0*4;
      for(size_t i=0;i<w;) {
        unsigned fv=fill_row[i],sv=stroke_row[i];
        if(!(fv|sv)) {
          i++;
          while(i+8<=w) {
            uint64_t fw64,sw64;
            memcpy(&fw64,fill_row+i,8); memcpy(&sw64,stroke_row+i,8);
            if(fw64|sw64) break;
            i+=8;
          }
          continue;
        }
        if(sv==255) {
          size_t end=i+1;
          while(end+8<=w) {
            uint64_t sw64; memcpy(&sw64,stroke_row+end,8);
            if(sw64!=UINT64_MAX) break;
            end+=8;
          }
          while(end<w && stroke_row[end]==255) end++;
          exr_vector_work(work,(end-i)*cost);
          unsigned char *pixel=dst_row+i*4;
          size_t n=end-i;
          for(size_t k=0;k<n;k++) memcpy(pixel+k*4,&stroke_px,4);
          i=end; continue;
        }
        if(fv==255 && !sv) {
          size_t end=i+1;
          while(end+8<=w) {
            uint64_t fw64,sw64;
            memcpy(&fw64,fill_row+end,8); memcpy(&sw64,stroke_row+end,8);
            if(fw64!=UINT64_MAX || sw64!=0) break;
            end+=8;
          }
          while(end<w && fill_row[end]==255 && !stroke_row[end]) end++;
          exr_vector_work(work,(end-i)*cost);
          unsigned char *pixel=dst_row+i*4;
          size_t n=end-i;
          for(size_t k=0;k<n;k++) memcpy(pixel+k*4,&fill_px,4);
          i=end; continue;
        }
        /* Opaque normal-blend AA pixel with exact same double formula as below. */
        exr_vector_work(work,cost);
        {
          unsigned char *p=dst_row+i*4;
          double f=fv/255.,s=sv/255.,fw=f*(1-s),sw=s,bw=1-fw-sw;
          if(p[3]==255) {
            double a=fw+sw+bw;
            p[0]=clamp_round_u8((fw*fr_d+sw*sr_d+bw*p[0])/a);
            p[1]=clamp_round_u8((fw*fg_d+sw*sg_d+bw*p[1])/a);
            p[2]=clamp_round_u8((fw*fb_d+sw*sb_d+bw*p[2])/a);
            p[3]=clamp_round_u8(a*255);
          } else {
            double ba=p[3]/255.,a=fw+sw+bw*ba;
            p[0]=a>0 ? clamp_round_u8((fw*fr_d+sw*sr_d+bw*ba*p[0])/a) : 0;
            p[1]=a>0 ? clamp_round_u8((fw*fg_d+sw*sg_d+bw*ba*p[1])/a) : 0;
            p[2]=a>0 ? clamp_round_u8((fw*fb_d+sw*sb_d+bw*ba*p[2])/a) : 0;
            p[3]=clamp_round_u8(a*255);
          }
        }
        i++;
      }
      continue;
    }
    if(solid_spans) {
      unsigned char *dst_row=target->pixels+y*target->stride+x0*4;
      for(size_t i=0;i<w;) {
        unsigned fv=fill_row[i],sv=stroke_row[i],kv=clip_row[i];
        if(!kv || !(fv|sv)) { i++; continue; }
        if(kv==255 && (sv==255 || (fv==255 && !sv))) {
          size_t end=i+1;
          uint32_t px=sv==255 ? stroke_px : fill_px;
          if(sv==255) while(end<w && stroke_row[end]==255 && clip_row[end]==255) end++;
          else while(end<w && fill_row[end]==255 && !stroke_row[end] && clip_row[end]==255) end++;
          exr_vector_work(work,(end-i)*cost);
          unsigned char *pixel=dst_row+i*4;
          size_t n=end-i;
          for(size_t k=0;k<n;k++) memcpy(pixel+k*4,&px,4);
          i=end; continue;
        }
        exr_vector_work(work,cost);
        {
          unsigned char *p=dst_row+i*4;
          double f=fv/255.,s=sv/255.,k=kv/255.,fw=f*(1-s)*k,sw=s*k,bw=1-fw-sw;
          if(p[3]==255) {
            double a=fw+sw+bw;
            p[0]=clamp_round_u8((fw*fr_d+sw*sr_d+bw*p[0])/a);
            p[1]=clamp_round_u8((fw*fg_d+sw*sg_d+bw*p[1])/a);
            p[2]=clamp_round_u8((fw*fb_d+sw*sb_d+bw*p[2])/a);
            p[3]=clamp_round_u8(a*255);
          } else {
            double ba=p[3]/255.,a=fw+sw+bw*ba;
            p[0]=a>0 ? clamp_round_u8((fw*fr_d+sw*sr_d+bw*ba*p[0])/a) : 0;
            p[1]=a>0 ? clamp_round_u8((fw*fg_d+sw*sg_d+bw*ba*p[1])/a) : 0;
            p[2]=a>0 ? clamp_round_u8((fw*fb_d+sw*sb_d+bw*ba*p[2])/a) : 0;
            p[3]=clamp_round_u8(a*255);
          }
        }
        i++;
      }
      continue;
    }
    /* Identical input rows produce identical results, including fractional
       fill/stroke coverage. Compare before touching the backdrop. */
    size_t repeat=1;
    unsigned char *row=target->pixels+y*target->stride+x0*target->channels;
    if(!state && !clip && target->channels==4 && (!control || !control->cancelled)) {
      while(y+repeat<y1 && repeat<64 &&
            !memcmp(fill_row,fill_row+repeat*fill->stride,w) &&
            !memcmp(stroke_row,stroke_row+repeat*stroke->stride,w) &&
            !memcmp(row,row+repeat*target->stride,w*4)) repeat++;
    }
    for(size_t i=0;i<w;i++) {
      x=x0+i;
      unsigned char *p=target->pixels+y*target->stride+x*target->channels,fp[4]={0},sp[4]={0};
      double f=fill_row[i]/255.,s=stroke_row[i]/255.,k=clip_row ? clip_row[i]/255. : 1;
      double fw,sw,bw,fa,sa,ba,a,m=1;unsigned channel;
      exr_bitmap first={1,1,target->channels,fp,target->channels},second={1,1,target->channels,sp,target->channels};
      if((fill_color&255) || (stroke_color&255) || !(state && (state->knockout || state->shape))) {
        if(!(fill_color&255)) f=0;
        if(!(stroke_color&255)) s=0;
      }
      fw=f*(1-s)*k;sw=s*k;bw=1-fw-sw;
      if((!f && !s) || !k) continue;
      if(!exr_vector_work(work,cost+(state ? 64+state->depth*4 : 0))) return exr_fail(e,EXR_LIMIT,"Compound path blend exceeds budget");
      /* Full stroke (or unobscured full fill) replaces the entire element.
         On a flat backdrop one blend also serves every identical neighbour.
         Near the work limit retain the original pixel-by-pixel writes. */
      if(!state && target->channels==4 && (sw==1 || fw==1)) {
        size_t end=i+1;
        if(exr_vector_work_fits(work,(w-end)*cost)) {
          while(end<w && (!clip_row || clip_row[end]==255) &&
                (sw==1 ? stroke_row[end]==255 : fill_row[end]==255 && (!stroke_row[end] || !(stroke_color&255))) &&
                !memcmp(p,p+(end-i)*4,4)) end++;
          exr_vector_work(work,(end-i-1)*cost);
        }
        exr_pixel_blend(target,(int)x,(int)y,sw==1 ? stroke_color : fill_color,255,mode);
        for(size_t j=1;j<end-i;j++) memcpy(p+4*j,p,4);
        i=end-1;continue;
      }
      if(state && state->soft_mask) {
        m=((size_t)x<state->soft_mask_width && (size_t)y<state->soft_mask_height) ?
          state->soft_mask[(size_t)y*state->soft_mask_width+(size_t)x]/255. : 0;
        if(!m && (!(state->knockout || state->shape) || (state->alpha_flags&EXR_ALPHA_CONSTANT_SHAPE))) continue;
      }
      if(state && (state->pixels || (state->alpha_flags&EXR_ALPHA_CONSTANT_SHAPE))) {
        double back[4],base[4],fc[3],sc[3],fr[4],sr[4],out[4],af=(fill_color&255)/255.,as=(stroke_color&255)/255.;
        double opacity_mask=m,shape_mask=1;
        if(state->alpha_flags&EXR_ALPHA_CONSTANT_SHAPE) {
          f*=af;s*=as;af=as=1;opacity_mask=1;shape_mask=m;
          fw=f*(1-s)*k;sw=s*k;bw=1-fw-sw;
        }
        read_rgba(target,state,x,y,back);
        /* A knockout group treats fill+stroke as one element over the initial backdrop. */
        if(state->knockout) read_backdrop(state,x,y,base);else memcpy(base,back,sizeof(base));
        for(channel=0;channel<3;channel++) { fc[channel]=((fill_color>>(24-8*channel))&255)/255.;sc[channel]=((stroke_color>>(24-8*channel))&255)/255.; }
        over_rgba(base,fc,af*opacity_mask,mode,fr);over_rgba(base,sc,as*opacity_mask,mode,sr);
        for(channel=0;channel<4;channel++) out[channel]=shape_mask*(fw*fr[channel]+sw*sr[channel])+(shape_mask*bw+(1-shape_mask))*back[channel];
        write_rgba(target,state,x,y,out,shape_mask*opacity_mask*(fw*af+sw*as),shape_mask*(fw+sw));continue;
      }
      memcpy(fp,p,target->channels);memcpy(sp,p,target->channels);
      if(fw) exr_pixel_blend(&first,0,0,fill_color,255,mode);
      if(sw) exr_pixel_blend(&second,0,0,stroke_color,255,mode);
      if(target->channels==1) { p[0]=(unsigned char)floor(m*(fw*fp[0]+sw*sp[0])+(m*bw+(1-m))*p[0]+.5);continue; }
      fa=fp[3]/255.;sa=sp[3]/255.;ba=p[3]/255.;a=m*(fw*fa+sw*sa)+(m*bw+(1-m))*ba;
      for(channel=0;channel<3;channel++) p[channel]=a>0 ? clamp_round_u8((m*fw*fa*fp[channel]+m*sw*sa*sp[channel]+(m*bw+(1-m))*ba*p[channel])/a) : 0;
      p[3]=unit_byte(a);
    }
    size_t charged=work->used-start_work;
    for(size_t r=1;r<repeat && exr_vector_work(work,charged);r++) {
      memcpy(row+r*target->stride,row,w*4);y++;
    }
  }
  return EXR_OK;
}
exr_status exr_composite_compound(exr_bitmap *target,const exr_bitmap *fill,const exr_bitmap *stroke,const uint32_t bounds[4],
  uint32_t fill_color,uint32_t stroke_color,exr_blend_mode mode,const exr_clip_mask *clip,exr_composite_state *state,
  exr_raster_work *work,const exr_control *control,exr_error *e) {
  return exr_composite_compound_at(target,fill,stroke,0,0,bounds,fill_color,stroke_color,mode,clip,state,work,control,e);
}
exr_status exr_composite_compound_cmyk_at(exr_bitmap *target,const exr_bitmap *fill,const exr_bitmap *stroke,uint32_t mask_x,uint32_t mask_y,
  const uint32_t bounds[4],const double fill_cmyk[4],const double stroke_cmyk[4],double fill_alpha,double stroke_alpha,exr_blend_mode mode,
  const exr_clip_mask *clip,exr_composite_state *state,exr_raster_work *work,const exr_control *control,exr_error *e) {
  size_t y,x,y0,y1,x0,x1;unsigned cost=mode==EXR_BLEND_NORMAL ? 12 : mode<EXR_BLEND_HUE ? 60 : 140;exr_status status;
  if(!state || !state->cmyk_pixels) {
    double rf[3],rs[3];uint32_t fc=0,sc=0;unsigned c;
    exr_device_cmyk_rgb(state ? state->cmyk_profile : NULL,fill_cmyk,rf,1);exr_device_cmyk_rgb(state ? state->cmyk_profile : NULL,stroke_cmyk,rs,1);
    for(c=0;c<3;c++) { fc|=(uint32_t)fmin(255,floor(rf[c]*255+.5))<<(24-8*c);sc|=(uint32_t)fmin(255,floor(rs[c]*255+.5))<<(24-8*c); }
    return exr_composite_compound_at(target,fill,stroke,mask_x,mask_y,bounds,fc|(uint32_t)fmin(255,floor(fill_alpha*255+.5)),
      sc|(uint32_t)fmin(255,floor(stroke_alpha*255+.5)),mode,clip,state,work,control,e);
  }
  status=compound_scan(target,bounds,&y0,&y1,&x0,&x1,work,control,e);
  if(status!=EXR_OK) return status;
  for(y=y0;y<y1;y++) {
    const unsigned char *fill_row=fill->pixels+(y-mask_y)*fill->stride+(x0-mask_x);
    const unsigned char *stroke_row=stroke->pixels+(y-mask_y)*stroke->stride+(x0-mask_x);
    if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
    if(!exr_vector_work(work,x1-x0)) return exr_fail(e,EXR_LIMIT,"Compound path scan exceeds budget");
    const unsigned char *clip_row=exr_clip_row(clip,y);
    for(size_t i=0;i<x1-x0;i++) {
      x=x0+i;
      double f=fill_row[i]/255.,s=stroke_row[i]/255.,k=clip_row ? clip_row[x]/255. : 1;
      double fw,sw,bw,m=1,back[5],base[5],fr[5],sr[5],out[5],af=fill_alpha,as=stroke_alpha,opacity_mask,shape_mask=1;unsigned c;
      if(fill_alpha>0 || stroke_alpha>0 || !(state->knockout || state->shape)) {
        if(fill_alpha<=0) f=0;
        if(stroke_alpha<=0) s=0;
      }
      fw=f*(1-s)*k;sw=s*k;bw=1-fw-sw;
      if((!f && !s) || !k) continue;
      if(!exr_vector_work(work,cost+64+(size_t)state->depth*4)) return exr_fail(e,EXR_LIMIT,"Compound path blend exceeds budget");
      if(state->soft_mask) {
        m=((size_t)x<state->soft_mask_width && (size_t)y<state->soft_mask_height) ?
          state->soft_mask[(size_t)y*state->soft_mask_width+(size_t)x]/255. : 0;
        if(!m && (!(state->knockout || state->shape) || (state->alpha_flags&EXR_ALPHA_CONSTANT_SHAPE))) continue;
      }
      opacity_mask=m;
      if(state->alpha_flags&EXR_ALPHA_CONSTANT_SHAPE) {
        f*=af;s*=as;af=as=1;opacity_mask=1;shape_mask=m;
        fw=f*(1-s)*k;sw=s*k;bw=1-fw-sw;
      }
      read_cmyk(target,state,x,y,back);
      if(state->knockout) {
        read_cmyk_backdrop(state,x,y,base);
      } else memcpy(base,back,sizeof(base));
      over_cmyk(base,fill_cmyk,af*opacity_mask,mode,fr);
      over_cmyk(base,stroke_cmyk,as*opacity_mask,mode,sr);
      for(c=0;c<5;c++) out[c]=shape_mask*(fw*fr[c]+sw*sr[c])+(shape_mask*bw+(1-shape_mask))*back[c];
      write_cmyk(target,state,x,y,out,shape_mask*opacity_mask*(fw*af+sw*as),shape_mask*(fw+sw));
    }
  }
  return EXR_OK;
}
exr_status exr_composite_compound_cmyk(exr_bitmap *target,const exr_bitmap *fill,const exr_bitmap *stroke,const uint32_t bounds[4],
  const double fill_cmyk[4],const double stroke_cmyk[4],double fill_alpha,double stroke_alpha,exr_blend_mode mode,
  const exr_clip_mask *clip,exr_composite_state *state,exr_raster_work *work,const exr_control *control,exr_error *e) {
  return exr_composite_compound_cmyk_at(target,fill,stroke,0,0,bounds,fill_cmyk,stroke_cmyk,fill_alpha,stroke_alpha,mode,clip,state,work,control,e);
}
