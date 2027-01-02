/* SPDX-License-Identifier: MIT */
#include "vector_internal.h"
#include "pixels_internal.h"
#include <fenv.h>
#include <float.h>
#if defined(__SSE2__) || defined(_M_X64)
#include <emmintrin.h>
#endif
#ifdef EXR_PROFILE_IMAGE
#include <windows.h>
#include <stdio.h>
static struct { unsigned long long ticks[4],pixels,sampled,samples; int active,depth; } image_profile;
static unsigned long long image_tick(void) { LARGE_INTEGER t; QueryPerformanceCounter(&t); return (unsigned long long)t.QuadPart; }
static double image_clock_overhead(void) {
  static double overhead; unsigned i; unsigned long long total=0;
  if(!overhead) { for(i=0;i<100000;i++) { unsigned long long a=image_tick(); total+=image_tick()-a; } overhead=total/100000.; }
  return overhead;
}
#endif
#if defined(EXR_PROFILE_IMAGE) && EXR_PROFILE_IMAGE == 1
#define IMAGE_START(name) unsigned long long name=image_profile.active ? image_tick() : 0
#define IMAGE_STOP(name,bucket) do { if(image_profile.active) image_profile.ticks[bucket]+=image_tick()-name; } while(0)
#else
#define IMAGE_START(name)
#define IMAGE_STOP(name,bucket)
#endif
static int storage(const exr_bitmap *b,int packed) {
  return b && b->pixels && b->width && b->height && b->width<=16384 && b->height<=16384 &&
    (b->channels==1 || b->channels==4 || (packed && b->channels==3)) && b->stride>=(size_t)b->width*b->channels && b->stride<=(size_t)64*1024*1024/b->height;
}
static int overlap(const exr_bitmap *a,const exr_bitmap *b) {
  uintptr_t x=(uintptr_t)a->pixels,y=(uintptr_t)b->pixels;
  return x<=y ? y-x<(size_t)a->stride*a->height : x-y<(size_t)b->stride*b->height;
}
typedef struct {
  double fraction;
  int first, second;
} image_tap;

static inline image_tap bilinear_tap(double coordinate, unsigned length) {
  double pos=coordinate*length-.5,max=length-1;
  pos=pos<=0 ? 0 : pos>max ? max : pos;
  int first=(int)pos;
  return (image_tap){pos-first,first,first+1<(int)length ? first+1 : first};
}

static inline void bilinear_sample(const unsigned char *row0,const unsigned char *row1,image_tap x,double wy,double out[4]) {
  double wx=x.fraction,weights[4]={(1-wx)*(1-wy),wx*(1-wy),(1-wx)*wy,wx*wy};
  const unsigned char *p[4]={row0+x.first*4,row0+x.second*4,row1+x.first*4,row1+x.second*4};
#if defined(__SSE2__) || defined(_M_X64)
  __m128d rg=_mm_setzero_pd(),ba=_mm_setzero_pd();
  for(unsigned i=0;i<4;i++) {
    int rgba;
    memcpy(&rgba,p[i],sizeof(rgba));
    __m128i channels=_mm_cvtsi32_si128(rgba);
    channels=_mm_unpacklo_epi8(channels,_mm_setzero_si128());
    channels=_mm_unpacklo_epi16(channels,_mm_setzero_si128());
    double a=p[i][3]*weights[i];
    rg=_mm_add_pd(rg,_mm_mul_pd(_mm_cvtepi32_pd(channels),_mm_set1_pd(a)));
    __m128d blue=_mm_cvtepi32_pd(_mm_srli_si128(channels,8));
    ba=_mm_add_pd(ba,_mm_unpacklo_pd(_mm_mul_sd(blue,_mm_set_sd(a)),_mm_set_sd(a)));
  }
  _mm_storeu_pd(out,rg);_mm_storeu_pd(out+2,ba);
#else
  double red=0,green=0,blue=0,alpha=0;
  for(unsigned i=0;i<4;i++) {
    double a=p[i][3]*weights[i];
    red+=p[i][0]*a;green+=p[i][1]*a;blue+=p[i][2]*a;alpha+=a;
  }
  out[0]=red;out[1]=green;out[2]=blue;out[3]=alpha;
#endif
}

/* Rounding decides on which side a sample exactly on a texel or image boundary
   falls. A cropped tile therefore evaluates the whole page's inverse at the
   whole page's pixel centers instead of translating the image matrix. In every
   sampler below inv[0..5] is that inverse, and inv[6],inv[7] are the integer
   coordinates of target pixel (0,0) on its grid. Both are zero for a whole
   page. Adding them to a pixel index and a quarter offset is exact. */
static inline int image_outside(double coordinate) {
  return !(coordinate>=0 && coordinate<1);
}
static inline uint32_t image_texel(double coordinate,unsigned extent) {
  uint32_t index=(uint32_t)(coordinate*extent);
  return index<extent ? index : extent-1;
}
/* The outermost samples of an axis-aligned rectangle bound all the others. */
static int finite_axis(const double inv[8],int x0,int y0,int x1,int y1) {
  double left=x0+inv[6]+.25,right=x1+inv[6]-.25,top=y0+inv[7]+.25,bottom=y1+inv[7]-.25;
  return isfinite(inv[0]*left+inv[2]*top+inv[4]) && isfinite(inv[0]*right+inv[2]*top+inv[4]) &&
    isfinite(inv[1]*left+inv[3]*top+inv[5]) && isfinite(inv[1]*left+inv[3]*bottom+inv[5]);
}
/* Private previews may retain opaque DeviceGray or DeviceRGB samples.
   Expand just the requested texel, before applying the independent mask. */
static inline void nearest_texel(const exr_bitmap *b,uint32_t x,uint32_t y,double out[4]) {
  const unsigned char *p=b->pixels+(size_t)y*b->stride+x*b->channels;
  out[3]=b->channels==4 ? p[3] : 255;
  if(b->channels==1) out[0]=out[1]=out[2]=p[0]*out[3];
  else for(unsigned k=0;k<3;k++) out[k]=p[k]*out[3];
}
static void sample(const exr_bitmap *b,double u,double v,int interpolate,double out[4]) {
  if(!interpolate) {
    nearest_texel(b,image_texel(u,b->width),image_texel(v,b->height),out);
  } else {
    image_tap x=bilinear_tap(u,b->width),y=bilinear_tap(v,b->height);
    const unsigned char *a=b->pixels+(size_t)y.first*b->stride,*c=b->pixels+(size_t)y.second*b->stride;
    if(b->channels==1) {
      /* Expand only the four mask texels. Reuse the RGBA arithmetic,
         including the order of accumulation of the alpha weights. */
      unsigned char p=a[x.first],q=a[x.second],r=c[x.first],s=c[x.second];
      unsigned char taps[16]={p,p,p,255,q,q,q,255,r,r,r,255,s,s,s,255};
      bilinear_sample(taps,taps+8,(image_tap){x.fraction,0,1},y.fraction,out);
    } else bilinear_sample(a,c,x,y.fraction,out);
  }
}
static void texture_sample(const exr_vector_texture *texture,double u,double v,double out[4],double *shape,unsigned flags) {
  unsigned k;
#if defined(EXR_PROFILE_IMAGE) && EXR_PROFILE_IMAGE == 1
  int root=image_profile.depth++==0;
  unsigned long long start=root && image_profile.active ? image_tick() : 0;
#endif
  sample(&texture->bitmap,u,v,(int)texture->interpolate,out);
#if defined(EXR_PROFILE_IMAGE) && EXR_PROFILE_IMAGE == 1
  if(root) { IMAGE_STOP(start,0); if(image_profile.active) image_profile.samples++; }
#endif
  if(shape) *shape=flags&EXR_ALPHA_IMAGE_SHAPE ? out[3]/255. : 1;
  if(texture->mask) {
    double mask[4],a;
    IMAGE_START(mask_start);
    texture_sample(texture->mask,u,v,mask,NULL,0);
    IMAGE_STOP(mask_start,1);
    IMAGE_START(matte_start);
    a=(texture->mask_mode==1 ? mask[0]/255 : mask[3])/255;
    if(texture->has_matte && out[3]) {
      for(k=0;k<3;k++) out[k]=a ? fmax(0,fmin(255,(out[k]/out[3]-(1-a)*texture->matte[k]*255)/a))*out[3]*a : 0;
    } else for(k=0;k<3;k++) out[k]*=a;
    out[3]*=a;
    if(shape && (texture->mask_mode==2 || (flags&EXR_ALPHA_CONSTANT_SHAPE))) *shape*=a;
    IMAGE_STOP(matte_start,2);
  }
#if defined(EXR_PROFILE_IMAGE) && EXR_PROFILE_IMAGE == 1
  image_profile.depth--;
#endif
}
/* Matching nearest-neighbor layers share the texel address. Keep the two mask
   divisions and subsequent products in the same order as texture_sample. */
static inline void masked_nearest_at(const exr_vector_texture *texture,uint32_t x,uint32_t y,double out[4],double *shape,unsigned flags) {
  const exr_bitmap *b=&texture->bitmap,*mask=&texture->mask->bitmap;
  const unsigned char *q; unsigned k; double a;
  IMAGE_START(source_start);
  nearest_texel(b,x,y,out);
  IMAGE_STOP(source_start,0);
#if defined(EXR_PROFILE_IMAGE) && EXR_PROFILE_IMAGE == 1
  if(image_profile.active) image_profile.samples++;
#endif
  *shape=flags&EXR_ALPHA_IMAGE_SHAPE ? out[3]/255. : 1;
  IMAGE_START(mask_start);
  q=mask->pixels+(size_t)y*mask->stride+x*mask->channels;
  unsigned opacity=mask->channels==4 ? q[3] : 255;
  if(texture->has_matte) {
    /* The packed root is opaque. Undo its matte and round to the same
       byte as the full decoder before applying the mask and shape. */
    double ma=q[0]/255.;
    for(k=0;k<3;k++) {
      double bg=texture->matte[k];
      double value=ma ? bg+(out[k]/65025.-bg)/ma : 0;
      unsigned byte=value<=0 ? 0 : value>=1 ? 255 : (unsigned)(value*255+.5);
      out[k]=byte*255;
    }
  }
  a=texture->mask_mode==1 ? (double)q[0]*opacity : opacity;
  IMAGE_STOP(mask_start,1);
  IMAGE_START(apply_start);
  a=(texture->mask_mode==1 ? a/255 : a)/255;
  for(k=0;k<3;k++) out[k]*=a;
  out[3]*=a;
  if(texture->mask_mode==2 || (flags&EXR_ALPHA_CONSTANT_SHAPE)) *shape*=a;
  IMAGE_STOP(apply_start,2);
}
static void masked_nearest_sample(const exr_vector_texture *texture,double u,double v,double out[4],double *shape,unsigned flags) {
  const exr_bitmap *b=&texture->bitmap;
  masked_nearest_at(texture,image_texel(u,b->width),image_texel(v,b->height),out,shape,flags);
}
/* Bound the columns of a row whose four taps can touch the image, [0] to
   [1], and those whose taps are all inside it, [2] to [3]. Each coordinate
   is monotone in x. The margin exceeds its rounding error and one pixel
   of slack covers the quotients. Leave extreme values to the checks. */
static void image_columns(const double inv[8],int x0,int x1,int y,int out[4]) {
  double first=x0,last=x1,from=x0,to=x1;
  out[0]=x0;out[1]=x1;out[2]=out[3]=x0;
  for(unsigned k=0;k<2;k++) {
    double slope=inv[k],a=inv[k+2]*(y+inv[7]+.25)+inv[k+4],b=inv[k+2]*(y+inv[7]+.75)+inv[k+4];
    double reach=fabs(slope)*(fmax(fabs(x0+inv[6]),fabs(x1+inv[6]))+1)+fabs(inv[k+2])*(fabs(y+inv[7])+1)+fabs(inv[k+4]);
    if(!(reach<1e9)) return;
    double margin=1e-9+16*DBL_EPSILON*reach,low=fmin(a,b),high=fmax(a,b);
    if(!slope) {
      if(high< -margin || low>1+margin) last=first;
      if(low<margin || high>1-margin) to=from;
      continue;
    }
    double enter=slope>0 ? -margin-high : 1+margin-low,leave=slope>0 ? 1+margin-low : -margin-high;
    first=fmax(first,floor(enter/slope-inv[6]-.75)-1);last=fmin(last,ceil(leave/slope-inv[6]-.25)+2);
    enter=slope>0 ? margin-low : 1-margin-high;leave=slope>0 ? 1-margin-high : margin-low;
    from=fmax(from,ceil(enter/slope-inv[6]-.25)+1);to=fmin(to,floor(leave/slope-inv[6]-.75)-1);
  }
  out[1]=x0;
  if(first<last) { out[0]=(int)first;out[1]=(int)last; }
  if(from<to) { out[2]=(int)from;out[3]=(int)to; }
}
#if (defined(__SSE2__) || defined(_M_X64)) && !defined(__wasm__) && !defined(EXR_PROFILE_IMAGE)
#define EXR_SKEWED_IMAGE 1
/* Average four bilinear taps in single precision. The result is within
   2e-4 of the double formula, so a channel is settled when it stays clear
   of a rounding boundary. An alpha of exactly 255 excludes translucent
   texels. Returns 0 to leave the pixel to the ordinary sampler. */
static inline int skewed_pixel(const exr_bitmap *b,const double pos[4][2],unsigned char *dst) {
  const __m128i zero=_mm_setzero_si128();
  __m128 sum=_mm_setzero_ps();
  for(unsigned i=0;i<4;i++) {
    double px=pos[i][0],py=pos[i][1];
    px=px<=0 ? 0 : px>b->width-1. ? b->width-1. : px;
    py=py<=0 ? 0 : py>b->height-1. ? b->height-1. : py;
    unsigned x=(unsigned)px,y=(unsigned)py;
    size_t right=x+1<b->width ? 4 : 0,down=y+1<b->height ? b->stride : 0;
    const unsigned char *p=b->pixels+(size_t)y*b->stride+4*(size_t)x;
    int texel[4];
    memcpy(texel,p,4);memcpy(texel+1,p+right,4);memcpy(texel+2,p+down,4);memcpy(texel+3,p+down+right,4);
    __m128i all=_mm_loadu_si128((const __m128i *)texel);
    __m128i lo=_mm_unpacklo_epi8(all,zero),hi=_mm_unpackhi_epi8(all,zero);
    __m128 a=_mm_cvtepi32_ps(_mm_unpacklo_epi16(lo,zero)),c=_mm_cvtepi32_ps(_mm_unpackhi_epi16(lo,zero));
    __m128 d=_mm_cvtepi32_ps(_mm_unpacklo_epi16(hi,zero)),e=_mm_cvtepi32_ps(_mm_unpackhi_epi16(hi,zero));
    __m128 wx=_mm_set1_ps((float)(px-x)),wy=_mm_set1_ps((float)(py-y));
    a=_mm_add_ps(a,_mm_mul_ps(_mm_sub_ps(c,a),wx));
    d=_mm_add_ps(d,_mm_mul_ps(_mm_sub_ps(e,d),wx));
    sum=_mm_add_ps(sum,_mm_add_ps(a,_mm_mul_ps(_mm_sub_ps(d,a),wy)));
  }
  __m128 value=_mm_add_ps(_mm_mul_ps(sum,_mm_set1_ps(.25f)),_mm_set1_ps(.5f));
  __m128i whole=_mm_cvttps_epi32(value);
  __m128 rest=_mm_sub_ps(value,_mm_cvtepi32_ps(whole));
  __m128 settled=_mm_and_ps(_mm_cmpgt_ps(rest,_mm_set1_ps(.001f)),_mm_cmplt_ps(rest,_mm_set1_ps(.999f)));
  settled=_mm_and_ps(settled,_mm_cmpge_ps(value,_mm_setr_ps(0,0,0,255.5f)));
  if(_mm_movemask_ps(settled)!=15) return 0;
  whole=_mm_packs_epi32(whole,whole);
  int rgba=_mm_cvtsi128_si32(_mm_packus_epi16(whole,whole));
  memcpy(dst,&rgba,4);
  return 1;
}
#endif
/* Sample sums produce finite, nonnegative channel values bounded by 255.
   Truncation after +.5 is the same rounding as floor, including saturation. */
static uint32_t image_byte(double value) {
  uint32_t rounded=(uint32_t)(value+.5); return rounded>255 ? 255 : rounded;
}
/* With nearest taps the source RGB beneath a zero gray byte contributes
   nothing. Matte removal can leave different colours at those positions.
   Require identical opaque colour at every visible position. */
static const unsigned char *solid_mask_color(const exr_bitmap *color,const exr_bitmap *mask) {
  size_t bytes=(size_t)color->width*4;
  const unsigned char *solid=NULL;
  for(size_t y=0;y<color->height;y++) {
    const unsigned char *row=color->pixels+y*color->stride;
    const unsigned char *gray=mask->pixels+y*mask->stride;
    for(size_t x=0;x<bytes;x+=4) {
      if(gray[x+3]!=255) return NULL;
      if(!gray[x]) continue;
      if(row[x+3]!=255 || (solid && memcmp(row+x,solid,3))) return NULL;
      solid=row+x;
    }
  }
  return solid ? solid : color->pixels;
}
static int nearest_index(double coordinate,unsigned extent) {
  return image_outside(coordinate) ? -1 : (int)image_texel(coordinate,extent);
}
#ifndef EXR_PROFILE_IMAGE
/* Matching, axis-aligned soft masks share the same texel grid. Read the
   mask before the source. Zero mask samples need no source colours.
   At full opacity the matte reversal rounds back to the input byte. */
static exr_status mask_axis(exr_bitmap *target,const exr_vector_texture *source,const double inv[8],
                            const exr_clip_mask *clip,int x0,int y0,int x1,int y1,
                            int *columns,exr_composite_state *state,size_t cost,
                            exr_raster_work *work,const exr_control *control,exr_error *e) {
  const exr_bitmap *src=&source->bitmap,*mask=&source->mask->bitmap;
  unsigned n=src->channels,mc=mask->channels;
  double px0=x0+inv[6]+.25,py0=y0+inv[7]+.25;
  for(int x=x0;x<x1;x++) {
    columns[2*(x-x0)]=nearest_index(inv[0]*(x+inv[6]+.25)+inv[2]*py0+inv[4],src->width);
    columns[2*(x-x0)+1]=nearest_index(inv[0]*(x+inv[6]+.75)+inv[2]*py0+inv[4],src->width);
  }
  for(int y=y0;y<y1;y++) {
    if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
    if(!exr_vector_work(work,(size_t)(x1-x0)*cost)) return exr_fail(e,EXR_LIMIT,"Affine image work budget exceeded");
    const unsigned char *cr=exr_clip_row(clip,(size_t)y);
    int a=nearest_index(inv[1]*px0+inv[3]*(y+inv[7]+.25)+inv[5],src->height);
    int b=nearest_index(inv[1]*px0+inv[3]*(y+inv[7]+.75)+inv[5],src->height);
    int row[2]={a,b};
    unsigned char *dst=target->pixels+(size_t)y*target->stride;
    /* An enlarged image repeats its four taps along the row. The sampled
       colour then repeats, and so does the result on an equal backdrop. */
    int from=-1;
    uint32_t color=0,below=0,result=0;
    unsigned covered=0;
    for(int x=x0;x<x1;x++) {
      unsigned coverage=cr ? cr[x] : 255;
      if(!coverage) continue;
      const int *col=columns+2*(x-x0);
      if(from>=0 && !memcmp(col,columns+2*from,2*sizeof(*col))) {
        if(!color) continue;
        if(state) { exr_pixel_composite(target,x,y,color,coverage,EXR_BLEND_NORMAL,state);continue; }
        if(covered==coverage && !memcmp(dst+4*x,&below,4)) { memcpy(dst+4*x,&result,4);continue; }
        goto blend;
      }
      from=x-x0;color=0;
      unsigned red=0,green=0,blue=0,count=0;
      int binary=1;
      int mode1=source->mask_mode==1;
      for(int i=0;i<4;i++) {
        int sx=col[i&1],sy=row[i>>1];
        if(sx<0 || sy<0) continue;
        const unsigned char *q=mask->pixels+(size_t)sy*mask->stride+mc*sx;
        unsigned opacity=mc==4 ? q[3] : 255;
        if(mode1) { if(!q[0] || !opacity) continue; }
        else if(!opacity) continue;
        const unsigned char *p=src->pixels+(size_t)sy*src->stride+n*sx;
        if((mode1 && q[0]!=255) || opacity!=255 || (n==4 && p[3]!=255)) { binary=0;break; }
        red+=p[0];green+=p[n==1 ? 0 : 1];blue+=p[n==1 ? 0 : 2];count++;
      }
      /* Fully covered samples have alpha 255 and contribute whole bytes.
         RGB divides by the number of opaque taps, alpha by all four. */
      if(binary) {
        if(!count) continue;
        unsigned h=count/2;
        color=((red+h)/count)<<24|((green+h)/count)<<16|((blue+h)/count)<<8|(255*count+2)/4;
      } else {
        /* Any fractional tap requires the original sample arithmetic and
           accumulation order, including the matte correction. */
        double sums[4]={0};
        for(int i=0;i<4;i++) {
          int sx=col[i&1],sy=row[i>>1];
          if(sx<0 || sy<0) continue;
          double value[4],shape;
          masked_nearest_at(source,(unsigned)sx,(unsigned)sy,value,&shape,0);
          for(unsigned k=0;k<4;k++) sums[k]+=value[k];
        }
        if(!sums[3]) continue;
        color=image_byte(sums[3]/4);
        for(unsigned k=0;k<3;k++) color|=image_byte(sums[k]/sums[3])<<(24-8*k);
      }
      if(state) { exr_pixel_composite(target,x,y,color,coverage,EXR_BLEND_NORMAL,state);continue; }
blend:
      memcpy(&below,dst+4*x,4);covered=coverage;
      exr_pixel(target,x,y,color,coverage);
      memcpy(&result,dst+4*x,4);
    }
  }
  return exr_fail(e,EXR_OK,"");
}
#endif
#if defined(__GNUC__)
__attribute__((noinline))
#elif defined(_MSC_VER)
__declspec(noinline)
#endif
static exr_status solid_mask_blend(exr_bitmap *target,const exr_bitmap *mask,const double inv[8],
                                  const exr_clip_mask *clip,int x0,int y0,int x1,int y1,int *columns,uint32_t rgb,
                                  const int cover[4],size_t cost,exr_raster_work *work,const exr_control *control,exr_error *e) {
  double px0=x0+inv[6]+.25,py0=y0+inv[7]+.25;
  int omit_from=x1,omit_to=x1;
  if(cover) {
    omit_from=cover[0]>x0 ? cover[0] : x0;
    omit_to=cover[2]<x1 ? cover[2] : x1;
    if(omit_from>=omit_to) cover=NULL;
  }
#if defined(__SSE2__) || defined(_M_X64)
  const __m128i rgba=_mm_setr_epi16((short)(rgb>>24),(short)((rgb>>16)&255),(short)((rgb>>8)&255),255,0,0,0,0);
#endif
  /* The cross terms are zero. Retain the general sampler's expression so
     multiply-add contraction cannot move a tap across a texel boundary. */
  for(int x=x0;x<x1;x++) {
    columns[2*(x-x0)]=nearest_index(inv[0]*(x+inv[6]+.25)+inv[2]*py0+inv[4],mask->width);
    columns[2*(x-x0)+1]=nearest_index(inv[0]*(x+inv[6]+.75)+inv[2]*py0+inv[4],mask->width);
  }
  for(int y=y0;y<y1;y++) {
    int y_first=nearest_index(inv[1]*px0+inv[3]*(y+inv[7]+.25)+inv[5],mask->height);
    int y_second=nearest_index(inv[1]*px0+inv[3]*(y+inv[7]+.75)+inv[5],mask->height);
    const unsigned char *first=y_first<0 ? NULL : mask->pixels+(size_t)y_first*mask->stride;
    const unsigned char *second=y_second<0 ? NULL : mask->pixels+(size_t)y_second*mask->stride;
    const unsigned char *coverage=exr_clip_row(clip,(size_t)y);
    if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
    /* Charge the original row even when the next fill overwrites its pixels. */
    if(!exr_vector_work(work,(size_t)(x1-x0)*cost)) return exr_fail(e,EXR_LIMIT,"Affine image work budget exceeded");
    if(!first && !second) continue;
    int start=x0,end=cover && y>=cover[1] && y<cover[3] ? omit_from : x1;
    for(;;) {
      const int *column=columns+2*(start-x0);
      for(int x=start;x<end;x++,column+=2) {
        unsigned opacity=0,covered=coverage ? coverage[x] : 255;
        if(!covered) continue;
        for(unsigned tap=0;tap<2;tap++) if(column[tap]>=0) {
          int offset=column[tap]*4;
          if(first) opacity+=first[offset];
          if(second) opacity+=second[offset];
        }
        /* With opaque source and mask texels each quarter sample contributes
           its gray byte exactly. Missing taps contribute zero. Every nonzero
           premultiplied RGB sample has the same straight color. */
        opacity=(opacity+2)/4;
#if defined(__SSE2__) || defined(_M_X64)
        if(opacity && target->channels==4) {
          unsigned char *p=target->pixels+(size_t)y*target->stride+(size_t)x*4;
          if(p[3]==255) {
            unsigned a=opacity*covered/255;int packed;memcpy(&packed,p,4);
            __m128i dst=_mm_unpacklo_epi8(_mm_cvtsi32_si128(packed),_mm_setzero_si128());
            __m128i sum=_mm_add_epi16(_mm_mullo_epi16(dst,_mm_set1_epi16((short)(255-a))),_mm_mullo_epi16(rgba,_mm_set1_epi16((short)a)));
            /* For 0 <= n <= 65025, (n+127)/255 equals (t+(t>>8))>>8,
               t=n+128. All intermediate unsigned lanes fit in 16 bits. */
            sum=_mm_add_epi16(sum,_mm_set1_epi16(128));
            sum=_mm_srli_epi16(_mm_add_epi16(sum,_mm_srli_epi16(sum,8)),8);
            packed=_mm_cvtsi128_si32(_mm_packus_epi16(sum,_mm_setzero_si128()));memcpy(p,&packed,4);
            continue;
          }
        }
#endif
        if(opacity) exr_pixel(target,x,y,rgb|opacity,covered);
      }
      if(end==x1 || omit_to==x1) break;
      start=omit_to;end=x1;
    }
  }
  return exr_fail(e,EXR_OK,"");
}
static void ink_sample(const exr_vector_texture *source,const exr_bitmap *inks,double u,double v,double out[5],double *shape,unsigned flags) {
  double rgba[4],weights[4]={1,0,0,0},a=0;unsigned i,k,n=1;uint32_t xs[4],ys[4];
  texture_sample(source,u,v,rgba,shape,flags);memset(out,0,5*sizeof(*out));
  if(source->interpolate) {
    double x=fmax(0,fmin(inks->width-1,u*inks->width-.5)),y=fmax(0,fmin(inks->height-1,v*inks->height-.5));
    double wx=x-floor(x),wy=y-floor(y);n=4;
    xs[0]=xs[2]=(uint32_t)x;ys[0]=ys[1]=(uint32_t)y;
    xs[1]=xs[3]=xs[0]+1<inks->width ? xs[0]+1 : xs[0];
    ys[2]=ys[3]=ys[0]+1<inks->height ? ys[0]+1 : ys[0];
    weights[0]=(1-wx)*(1-wy);weights[1]=wx*(1-wy);weights[2]=(1-wx)*wy;weights[3]=wx*wy;
  } else { xs[0]=image_texel(u,inks->width);ys[0]=image_texel(v,inks->height); }
  for(i=0;i<n;i++) {
    const unsigned char *p=inks->pixels+(size_t)ys[i]*inks->stride+xs[i]*4;
    double w=weights[i]*source->bitmap.pixels[(size_t)ys[i]*source->bitmap.stride+xs[i]*4+3];a+=w;
    for(k=0;k<4;k++) out[k]+=p[k]*w;
  }
  if(a) for(k=0;k<4;k++) out[k]*=rgba[3]/a;
  out[4]=rgba[3];
}
#ifndef EXR_PROFILE_IMAGE
/* The pixel loop may contract a multiply and add differently. Scale the
   margin by the terms before cancellation. Both strict comparisons must
   pass, so non-finite values and overflowing margins fall back as well. */
static EXR_WEB_MINSIZE int ink_interior(double a,double b,double offset) {
  double value=a+b+offset,margin=16*DBL_EPSILON*(1+fabs(a)+fabs(b)+fabs(offset));
  return value>margin && value<1-margin;
}
/* At each subpixel y, both inverse coordinates are monotone in x. Test
   the extreme taps in the scalar evaluation order, including tile offsets. */
static EXR_WEB_MINSIZE int full_ink_row(const double inv[8],int first,int last,int y) {
  for(unsigned sy=0;sy<2;sy++) for(unsigned sx=0;sx<2;sx++) {
    double px=(sx ? last-1 : first)+inv[6]+.25+.5*sx,py=y+inv[7]+.25+.5*sy;
    if(!ink_interior(inv[0]*px,inv[2]*py,inv[4]) || !ink_interior(inv[1]*px,inv[3]*py,inv[5])) return 0;
  }
  return 1;
}
#endif
/* Four opaque nearest taps reduce to a rounded byte average. Each 16-bit
   lane holds at most 4*255+2. Pair alternate bytes to keep carries local. */
static inline uint32_t average_four_rgba(uint32_t a,uint32_t b,uint32_t c,uint32_t d) {
  const uint32_t lanes=0x00ff00ffu,round=0x00020002u;
  uint32_t even=((a&lanes)+(b&lanes)+(c&lanes)+(d&lanes)+round)>>2;
  uint32_t odd=(((a>>8)&lanes)+((b>>8)&lanes)+((c>>8)&lanes)+((d>>8)&lanes)+round)>>2;
  return (even&lanes)|((odd&lanes)<<8);
}
/* Axis-aligned, unmasked nearest-neighbor images without a composite state.
   With inv[1] and inv[2] zero, u depends only on the column and v only on the
   row, so the texel of every subsample is tabulated once with the generic
   loop's expressions. Nearest sums are exact integers in the generic double
   path, so integer accumulation followed by the same divisions is identical.
   Returns 0 when the case does not apply; the generic loop then runs. */
static int nearest_axis(exr_bitmap *target,const exr_vector_texture *source,const double inv[8],double alpha,
                        const exr_clip_mask *clip,exr_blend_mode mode,int x0,int y0,int x1,int y1,size_t cost,
                        exr_raster_work *work,const exr_control *control,exr_error *e,exr_status *result) {
  const exr_bitmap *b=&source->bitmap; size_t width=(size_t)(x1-x0),height=(size_t)(y1-y0),k; int32_t *columns,*rows; int x,y;
  if(source->interpolate || source->mask || source->has_matte || target->channels!=4 || inv[1]!=0 || inv[2]!=0 || x1<=x0 || y1<=y0) return 0;
  columns=malloc((2*width+2*height)*sizeof(*columns)); if(!columns) return 0;
  rows=columns+2*width;
  for(k=0;k<2*width;k++) {
    double px=(x0+(int)(k>>1))+inv[6]+.25+.5*(double)(k&1),py=y0+inv[7]+.25,u=inv[0]*px+inv[2]*py+inv[4];
    if(!isfinite(u)) { free(columns); return 0; }
    columns[k]=image_outside(u) ? -1 : (int32_t)image_texel(u,b->width)*4;
  }
  for(k=0;k<2*height;k++) {
    double px=x0+inv[6]+.25,py=(y0+(int)(k>>1))+inv[7]+.25+.5*(double)(k&1),v=inv[1]*px+inv[3]*py+inv[5];
    if(!isfinite(v)) { free(columns); return 0; }
    rows[k]=image_outside(v) ? -1 : (int32_t)image_texel(v,b->height);
  }
  int repeatable=0;
  for(y=y0;y<y1;y++) {
    const int32_t *ry=rows+2*(size_t)(y-y0); const unsigned char *line[2];
    const unsigned char *mask=exr_clip_row(clip,(size_t)y);
    if(exr_control_cancel(control,e)!=EXR_OK) { free(columns); *result=EXR_CANCELLED; return 1; }
    if(!exr_vector_work(work,width*cost)) { free(columns); *result=exr_fail(e,EXR_LIMIT,"Affine image work budget exceeded"); return 1; }
    /* Only a fully overwritten scanline is independent of the destination.
       On magnification both vertical taps often repeat. Charge each row and
       poll cancellation before copying, including when the image is flipped. */
    if(repeatable && ry[0]==ry[-2] && ry[1]==ry[-1]) {
      unsigned char *dst=target->pixels+(size_t)y*target->stride+(size_t)x0*4;
      memcpy(dst,dst-target->stride,4*width);
      continue;
    }
    repeatable=0;
    if(ry[0]<0 && ry[1]<0) continue;
    repeatable=!clip;
    for(k=0;k<2;k++) line[k]=ry[k]<0 ? NULL : b->pixels+(size_t)ry[k]*b->stride;
    for(x=x0;x<x1;x++) {
      const int32_t *cx=columns+2*(size_t)(x-x0); unsigned coverage=mask ? mask[x] : 255,sy,sx; uint32_t s[4]={0},color=0;
      const unsigned char *first=NULL; int same=1;
      if(!coverage) continue;
      if(alpha==1 && mode==EXR_BLEND_NORMAL && coverage==255 && line[0] && line[1] && cx[0]>=0 && cx[1]>=0) {
        const unsigned char *p0=line[0]+cx[0],*p1=line[0]+cx[1],*p2=line[1]+cx[0],*p3=line[1]+cx[1];
        unsigned a0=p0[3],a1=p1[3],a2=p2[3],a3=p3[3];
        if((a0&a1&a2&a3)==255) {
          uint32_t a,bv,c,d;
          memcpy(&a,p0,4); memcpy(&bv,p1,4); memcpy(&c,p2,4); memcpy(&d,p3,4);
          uint32_t rgba=average_four_rgba(a,bv,c,d);
          memcpy(target->pixels+(size_t)y*target->stride+(size_t)x*4,&rgba,4);
          continue;
        }
        repeatable=0;
        unsigned asum=a0+a1+a2+a3;
        if(!asum) continue;
        /* Identical RGB across four valid taps reduces exact double quotients
           to p0's RGB and (asum+2)/4 (exact for 0 <= asum <= 1020). */
        uint32_t a,bv,c,d,rgb_mask;
        unsigned char am[4]={255,255,255,0};
        memcpy(&rgb_mask,am,4);
        memcpy(&a,p0,4); memcpy(&bv,p1,4); memcpy(&c,p2,4); memcpy(&d,p3,4);
        if(!(((a^bv)|(a^c)|(a^d))&rgb_mask)) {
          color=((uint32_t)p0[0]<<24)|((uint32_t)p0[1]<<16)|((uint32_t)p0[2]<<8)|((asum+2)>>2);
          exr_pixel(target,x,y,color,255);
          continue;
        }
      }
      repeatable=0;
      for(sy=0;sy<2;sy++) {
        if(!line[sy]) continue;
        for(sx=0;sx<2;sx++) {
          const unsigned char *p; unsigned a;
          if(cx[sx]<0) continue;
          p=line[sy]+cx[sx]; a=p[3];
          if(!first) first=p; else if(p!=first) same=0;
          s[3]+=a; s[0]+=p[0]*a; s[1]+=p[1]*a; s[2]+=p[2]*a;
        }
      }
      if(!s[3]) continue;
      /* One texel: each quotient is that texel's integer channel exactly. */
      if(same) color=((uint32_t)first[0]<<24)|((uint32_t)first[1]<<16)|((uint32_t)first[2]<<8);
      else for(k=0;k<3;k++) color|=image_byte((double)s[k]/(double)s[3])<<(24-8*k);
      color|=image_byte((double)s[3]*alpha/4);
      if(mode==EXR_BLEND_NORMAL) exr_pixel(target,x,y,color,coverage); else exr_pixel_blend(target,x,y,color,coverage,mode);
    }
  }
  free(columns); *result=exr_fail(e,EXR_OK,""); return 1;
}
/* General nearest-neighbor images with a rotated, transposed or sheared
   affine transform and no mask, matte or composite state. Precompute the
   separable terms of the generic loop's exact IEEE-754 expressions. Four
   valid opaque taps reduce to the same integer byte average as nearest_axis;
   partial, transparent and clipped pixels use the generic double sums. */
static int nearest_general(exr_bitmap *target,const exr_vector_texture *source,const double inv[8],double alpha,
                           const exr_clip_mask *clip,exr_blend_mode mode,int x0,int y0,int x1,int y1,size_t cost,
                           exr_raster_work *work,const exr_control *control,exr_error *e,exr_status *result) {
  const exr_bitmap *b=&source->bitmap; size_t width=(size_t)(x1-x0);
  if(source->interpolate || source->mask || source->has_matte || target->channels!=4 ||
     alpha!=1 || mode!=EXR_BLEND_NORMAL || x1<=x0 || y1<=y0 || (inv[1]==0 && inv[2]==0)) return 0;
  double mag=fabs(inv[0])+fabs(inv[1])+fabs(inv[2])+fabs(inv[3])+fabs(inv[4])+fabs(inv[5]);
  if(!isfinite(mag) || mag>1e100) return 0;
  double *cols=malloc(4*width*sizeof(*cols));
  if(!cols) return 0;
  for(size_t k=0;k<width;k++) {
    double px=(double)(x0+(int)k)+inv[6]+.25;
    cols[4*k+0]=inv[0]*px;
    cols[4*k+1]=inv[0]*(px+.5);
    cols[4*k+2]=inv[1]*px;
    cols[4*k+3]=inv[1]*(px+.5);
  }
  unsigned n=b->channels;
  for(int y=y0;y<y1;y++) {
    if(exr_control_cancel(control,e)!=EXR_OK) { free(cols); *result=EXR_CANCELLED; return 1; }
    if(!exr_vector_work(work,width*cost)) {
      free(cols); *result=exr_fail(e,EXR_LIMIT,"Affine image work budget exceeded"); return 1;
    }
    const unsigned char *clip_row=exr_clip_row(clip,(size_t)y);
    unsigned char *dst=target->pixels+(size_t)y*target->stride;
    double py=(double)y+inv[7]+.25;
    double uy[2]={inv[2]*py,inv[2]*(py+.5)};
    double vy[2]={inv[3]*py,inv[3]*(py+.5)};
    for(size_t k=0;k<width;k++) {
      int x=x0+(int)k;
      unsigned coverage=clip_row ? clip_row[x] : 255;
      if(!coverage) continue;
      const double *cx=cols+4*k;
      int xi[4]={0,0,0,0},yi[4]={0,0,0,0}; unsigned char valid[4]={0,0,0,0};
      for(unsigned sy=0;sy<2;sy++) for(unsigned sx=0;sx<2;sx++) {
        unsigned idx=(sy<<1)|sx;
        double u=(cx[sx]+uy[sy])+inv[4];
        double v=(cx[2+sx]+vy[sy])+inv[5];
        if(!image_outside(u) && !image_outside(v)) {
          xi[idx]=(int)image_texel(u,b->width);
          yi[idx]=(int)image_texel(v,b->height);
          valid[idx]=1;
        }
      }
      if(valid[0]&&valid[1]&&valid[2]&&valid[3] && n==4 && coverage==255) {
        const unsigned char *p0=b->pixels+(size_t)yi[0]*b->stride+(size_t)xi[0]*4;
        const unsigned char *p1=b->pixels+(size_t)yi[1]*b->stride+(size_t)xi[1]*4;
        const unsigned char *p2=b->pixels+(size_t)yi[2]*b->stride+(size_t)xi[2]*4;
        const unsigned char *p3=b->pixels+(size_t)yi[3]*b->stride+(size_t)xi[3]*4;
        if((p0[3]&p1[3]&p2[3]&p3[3])==255) {
          uint32_t a,bv,c,d;
          memcpy(&a,p0,4); memcpy(&bv,p1,4); memcpy(&c,p2,4); memcpy(&d,p3,4);
          uint32_t rgba=average_four_rgba(a,bv,c,d);
          memcpy(dst+(size_t)x*4,&rgba,4);
          continue;
        }
      }
      double sums[4]={0,0,0,0};
      for(unsigned sy=0;sy<2;sy++) for(unsigned sx=0;sx<2;sx++) {
        unsigned idx=(sy<<1)|sx;
        if(!valid[idx]) continue;
        const unsigned char *p=b->pixels+(size_t)yi[idx]*b->stride+(size_t)xi[idx]*n;
        double s[4]; s[3]=n==4 ? p[3] : 255;
        if(n==1) s[0]=s[1]=s[2]=p[0]*s[3];
        else { s[0]=p[0]*s[3]; s[1]=p[1]*s[3]; s[2]=p[2]*s[3]; }
        sums[0]+=s[0]; sums[1]+=s[1]; sums[2]+=s[2]; sums[3]+=s[3];
      }
      if(!sums[3]) continue;
      uint32_t color=image_byte(sums[3]/4);
      for(unsigned c=0;c<3;c++) color|=image_byte(sums[c]/sums[3])<<(24-8*c);
      exr_pixel(target,x,y,color,coverage);
    }
  }
  free(cols); *result=exr_fail(e,EXR_OK,""); return 1;
}
#if defined(__SSE2__) || defined(_M_X64)
/* A source row converted once to doubles: {r,g,b,1} per texel plus a separate
   alpha array, covering texels lo..hi. One texel past the last image column
   repeats it, so the clamped right-edge tap (second==first) reads first+1. */
typedef struct { int row; double *rgb1,*alpha; } converted_row;
static void convert_row(const exr_bitmap *source,int row,unsigned lo,unsigned hi,converted_row *out) {
  const unsigned char *line=source->pixels+(size_t)row*source->stride;
  for(unsigned x=lo;x<=hi;x++) {
    const unsigned char *p=line+(size_t)(x<source->width ? x : source->width-1)*4;
    double *q=out->rgb1+4*(size_t)(x-lo);
    q[0]=p[0];q[1]=p[1];q[2]=p[2];q[3]=1;out->alpha[x-lo]=p[3];
  }
  out->row=row;
}
static const converted_row *find_row(converted_row slots[4],const int need[4],unsigned count,int row,
                                     const exr_bitmap *source,unsigned lo,unsigned hi) {
  unsigned s,k;
  for(s=0;s<4;s++) if(slots[s].row==row) return slots+s;
  for(s=0;s<4;s++) {
    for(k=0;k<count && need[k]!=slots[s].row;k++) {}
    if(k==count) break;
  }
  convert_row(source,row,lo,hi,slots+s);
  return slots+s;
}
/* One bilinear sample from converted rows, added to the running sums. With
   w=[1-wx,wx] the weight products, tap alphas, channel products and the
   sequential tap order are the scalar sampler's; 1*a is a exactly, and the
   scalar sampler's 0+x is x for these nonnegative terms. */
static inline void converted_sample(const converted_row *r0,const converted_row *r1,size_t index,
                                    __m128d w,__m128d wy0,__m128d wy1,__m128d *rg,__m128d *ba) {
  const double *t0=r0->rgb1+4*index,*t1=r1->rgb1+4*index;
  __m128d a01=_mm_mul_pd(_mm_loadu_pd(r0->alpha+index),_mm_mul_pd(w,wy0));
  __m128d a23=_mm_mul_pd(_mm_loadu_pd(r1->alpha+index),_mm_mul_pd(w,wy1));
  __m128d a=_mm_unpacklo_pd(a01,a01);
  __m128d red_green=_mm_mul_pd(_mm_loadu_pd(t0),a),blue_alpha=_mm_mul_pd(_mm_loadu_pd(t0+2),a);
  a=_mm_unpackhi_pd(a01,a01);
  red_green=_mm_add_pd(red_green,_mm_mul_pd(_mm_loadu_pd(t0+4),a));
  blue_alpha=_mm_add_pd(blue_alpha,_mm_mul_pd(_mm_loadu_pd(t0+6),a));
  a=_mm_unpacklo_pd(a23,a23);
  red_green=_mm_add_pd(red_green,_mm_mul_pd(_mm_loadu_pd(t1),a));
  blue_alpha=_mm_add_pd(blue_alpha,_mm_mul_pd(_mm_loadu_pd(t1+2),a));
  a=_mm_unpackhi_pd(a23,a23);
  red_green=_mm_add_pd(red_green,_mm_mul_pd(_mm_loadu_pd(t1+4),a));
  blue_alpha=_mm_add_pd(blue_alpha,_mm_mul_pd(_mm_loadu_pd(t1+6),a));
  *rg=_mm_add_pd(*rg,red_green);*ba=_mm_add_pd(*ba,blue_alpha);
}
#endif
#if defined(__SSE2__) || defined(_M_X64)
/* One layer of the axis path: column taps on its own width, and for an
   interpolated layer the converted-row cache over the used span. A nearest
   layer stores the generic sampler's clamped texel in first. */
typedef struct { const exr_bitmap *bitmap; image_tap *columns; double *storage; converted_row slots[4]; unsigned lo,hi; int interpolate; } axis_layer;
static void axis_layer_free(axis_layer *l) { free(l->columns);free(l->storage); }
static int axis_layer_init(axis_layer *l,const exr_bitmap *b,int interpolate,const double inv[8],int x0,int y0,size_t width) {
  memset(l,0,sizeof(*l)); l->bitmap=b; l->interpolate=interpolate; l->lo=b->width;
  l->columns=malloc(2*width*sizeof(*l->columns)); if(!l->columns) return 0;
  for(size_t i=0;i<2*width;i++) {
    double px=(x0+(int)(i>>1))+inv[6]+.25+.5*(i&1),u=inv[0]*px+inv[2]*(y0+inv[7]+.25)+inv[4];
    if(image_outside(u)) { l->columns[i]=(image_tap){0,-1,-1}; continue; }
    if(!interpolate) { int t=(int)image_texel(u,b->width); l->columns[i]=(image_tap){0,t,t}; continue; }
    l->columns[i]=bilinear_tap(u,b->width);
    if((unsigned)l->columns[i].first<l->lo) l->lo=(unsigned)l->columns[i].first;
    if((unsigned)l->columns[i].first+1>l->hi) l->hi=(unsigned)l->columns[i].first+1;
  }
  if(!interpolate) return 1;
  /* Convert each source row once when the used span is comparable to the
     destination width; strong minification keeps per-tap conversion. */
  if(l->lo>l->hi || (size_t)(l->hi-l->lo)>4*width) return 0;
  size_t span=(size_t)(l->hi-l->lo+1);
  l->storage=malloc(4*5*span*sizeof(double)); if(!l->storage) return 0;
  for(unsigned s=0;s<4;s++) { l->slots[s].row=-1;l->slots[s].rgb1=l->storage+s*5*span;l->slots[s].alpha=l->slots[s].rgb1+4*span; }
  return 1;
}
/* One destination row of the axis path. */
typedef struct {
  exr_bitmap *target; const unsigned char *coverage; const axis_layer *color,*mask; double alpha; int y,x0,x1,full_x0,full_x1,luminosity,valid[2];
  const converted_row *crows[2][2],*mrows[2][2]; double cwy[2][2],mwy[2][2]; const unsigned char *mline[2];
} axis_row;
/* texture_sample's mask factor: a=(mode 1 ? m0/255 : m3)/255. */
static inline double axis_mask_factor(int luminosity,double m0,double m3) { return (luminosity ? m0/255 : m3)/255; }
/* exr_pixel with effective alpha 255 stores the source bytes on every RGBA
   branch: opaque destination (c*255+127)/255=c; transparent destination;
   partial destination with denominator 255*255, giving c and alpha 255. */
static inline int axis_opaque(uint32_t color,unsigned coverage) { return (color&coverage&255)==255; }
static inline void axis_opaque_store(unsigned char *p,uint32_t color) {
  const unsigned char bytes[4]={(unsigned char)(color>>24),(unsigned char)(color>>16),(unsigned char)(color>>8),255};
  memcpy(p,bytes,4);
}
static inline void axis_fill32(unsigned char *d,uint32_t packed,int n) {
  if(n>=4) {
    __m128i v=_mm_set1_epi32((int)packed);
    while(n>=4) { _mm_storeu_si128((__m128i *)d,v); d+=16; n-=4; }
  }
  while(n--) { memcpy(d,&packed,4); d+=4; }
}
/* Identify the single contiguous full-coverage span [full_x0, full_x1) on a
   clip row; non-convex rows with interior gaps fall back to an empty span. */
static void axis_clip_full_span(const unsigned char *cov,int x0,int x1,int *full_x0,int *full_x1) {
  if(!cov) { *full_x0=x0; *full_x1=x1; return; }
  int a=x0,b=x1;
  while(a<b && cov[a]!=255) a++;
  while(b>a && cov[b-1]!=255) b--;
  int p=a;
  const __m128i ones=_mm_cmpeq_epi32(_mm_setzero_si128(),_mm_setzero_si128());
  while(p+16<=b) {
    __m128i v=_mm_loadu_si128((const __m128i *)(cov+p));
    if(_mm_movemask_epi8(_mm_cmpeq_epi8(v,ones))!=0xFFFF) { *full_x0=0; *full_x1=0; return; }
    p+=16;
  }
  while(p<b) { if(cov[p]!=255) { *full_x0=0; *full_x1=0; return; } p++; }
  *full_x0=a; *full_x1=b;
}
static inline void axis_sample_pixel(const axis_row *r,int x,double sums[4]) {
  const axis_layer *c=r->color,*m=r->mask;
  const image_tap *cc=c->columns+2*(size_t)(x-r->x0),*mc=m ? m->columns+2*(size_t)(x-r->x0) : NULL;
  __m128d rg=_mm_setzero_pd(),ba=_mm_setzero_pd();
  for(unsigned sy=0;sy<2;sy++) if(r->valid[sy]) {
    __m128d cy0=_mm_set1_pd(r->cwy[sy][0]),cy1=_mm_set1_pd(r->cwy[sy][1]);
    for(unsigned sx=0;sx<2;sx++) if(cc[sx].first>=0) {
      __m128d w=_mm_set_pd(cc[sx].fraction,1-cc[sx].fraction);
      size_t index=(size_t)(cc[sx].first-(int)c->lo);
      if(!m) { converted_sample(r->crows[sy][0],r->crows[sy][1],index,w,cy0,cy1,&rg,&ba); continue; }
      __m128d srg=_mm_setzero_pd(),sba=_mm_setzero_pd();double m0,m3;
      converted_sample(r->crows[sy][0],r->crows[sy][1],index,w,cy0,cy1,&srg,&sba);
      if(m->interpolate) {
        __m128d mrg=_mm_setzero_pd(),mba=_mm_setzero_pd();
        converted_sample(r->mrows[sy][0],r->mrows[sy][1],(size_t)(mc[sx].first-(int)m->lo),
          _mm_set_pd(mc[sx].fraction,1-mc[sx].fraction),_mm_set1_pd(r->mwy[sy][0]),_mm_set1_pd(r->mwy[sy][1]),&mrg,&mba);
        m0=_mm_cvtsd_f64(mrg);m3=_mm_cvtsd_f64(_mm_unpackhi_pd(mba,mba));
      } else { const unsigned char *p=r->mline[sy]+(size_t)mc[sx].first*4; m3=p[3];m0=p[0]*m3; }
      __m128d a=_mm_set1_pd(axis_mask_factor(r->luminosity,m0,m3));
      rg=_mm_add_pd(rg,_mm_mul_pd(srg,a));ba=_mm_add_pd(ba,_mm_mul_pd(sba,a));
    }
  }
  _mm_storeu_pd(sums,rg);_mm_storeu_pd(sums+2,ba);
}
static inline void axis_store(const axis_row *r,int x,const double sums[4],unsigned coverage) {
  if(!sums[3]) return;
  uint32_t color=image_byte(sums[3]*r->alpha/4);
  if(!color) return;
  for(unsigned k=0;k<3;k++) color|=image_byte(sums[k]/sums[3])<<(24-8*k);
  if(axis_opaque(color,coverage)) axis_opaque_store(r->target->pixels+(size_t)r->y*r->target->stride+(size_t)x*4,color);
  else exr_pixel(r->target,x,r->y,color,coverage);
}
#if defined(__GNUC__)
__attribute__((noinline))
#elif defined(_MSC_VER)
__declspec(noinline)
#endif
static void axis_row_paint_clipped(const axis_row *r,int first,int last) {
  for(int x=first;x<last;x++) {
    unsigned coverage=r->coverage ? r->coverage[x] : 255;
    double sums[4];
    if(!coverage) continue;
    axis_sample_pixel(r,x,sums);
    axis_store(r,x,sums,coverage);
  }
}
#if defined(__GNUC__)
__attribute__((noinline))
#elif defined(_MSC_VER)
__declspec(noinline)
#endif
static void axis_row_paint_full(const axis_row *r,int first,int last) {
  unsigned char *row=r->target->pixels+(size_t)r->y*r->target->stride;
  for(int x=first;x<last;x++) {
    double sums[4];
    axis_sample_pixel(r,x,sums);
    if(!sums[3]) continue;
    uint32_t color=image_byte(sums[3]*r->alpha/4);
    if(!color) continue;
    for(unsigned k=0;k<3;k++) color|=image_byte(sums[k]/sums[3])<<(24-8*k);
    if((color&255)==255) axis_opaque_store(row+(size_t)x*4,color);
    else exr_pixel(r->target,x,r->y,color,255);
  }
}
static inline void axis_row_paint(const axis_row *r,int first,int last) {
  int f0=first>r->full_x0 ? first : r->full_x0;
  int f1=last<r->full_x1 ? last : r->full_x1;
  if(f0>=f1) { axis_row_paint_clipped(r,first,last); return; }
  if(first<f0) axis_row_paint_clipped(r,first,f0);
  axis_row_paint_full(r,f0,f1);
  if(f1<last) axis_row_paint_clipped(r,f1,last);
}
/* With constant RGBA source and coverage 255, exr_pixel is a pure function of
   the 4-byte destination pixel. Compute once per constant-destination span. */
static inline void axis_flat_blend_run(exr_bitmap *target,int y,int start,int end,uint32_t rgba) {
  unsigned char *d=target->pixels+(size_t)y*target->stride+(size_t)start*4;
  uint32_t last_dst,last_out;
  memcpy(&last_dst,d,4);
  exr_pixel(target,start,y,rgba,255);
  memcpy(&last_out,d,4);
  int k=start+1; d+=4;
  if(k+4<=end) {
    __m128i vdst=_mm_set1_epi32((int)last_dst);
    __m128i vout=_mm_set1_epi32((int)last_out);
    while(k+4<=end) {
      __m128i cur4=_mm_loadu_si128((const __m128i *)d);
      if(_mm_movemask_epi8(_mm_cmpeq_epi32(cur4,vdst))==0xFFFF) {
        _mm_storeu_si128((__m128i *)d,vout);
        k+=4; d+=16;
      } else {
        for(int j=0;j<4;j++,k++,d+=4) {
          uint32_t cur; memcpy(&cur,d,4);
          if(cur==last_dst) memcpy(d,&last_out,4);
          else { exr_pixel(target,k,y,rgba,255); last_dst=cur; memcpy(&last_out,d,4); }
        }
        vdst=_mm_set1_epi32((int)last_dst);
        vout=_mm_set1_epi32((int)last_out);
      }
    }
  }
  for(;k<end;k++,d+=4) {
    uint32_t cur; memcpy(&cur,d,4);
    if(cur==last_dst) memcpy(d,&last_out,4);
    else { exr_pixel(target,k,y,rgba,255); last_dst=cur; memcpy(&last_out,d,4); }
  }
}
static int has_flat_footprints(const exr_bitmap *source,double step) {
  /* Quantised gradients often have equal neighbours but too few long runs
     to justify a run search over the separable filter. Probe the support
     of four output pixels (3.5 steps between the outer subpixel taps)
     on two rows. With step <= 2 the probe spans at most eight texels. */
  unsigned matches=0;
  if(source->width<128 || source->height<128) return 0;
  size_t span=4*(size_t)ceil(3.5*step);
  for(unsigned i=1;i<=4;i++) {
    unsigned x=source->width*i/5,y=source->height*i/5;
    const unsigned char *p=source->pixels+(size_t)y*source->stride+(size_t)x*4;
    if(p[3]==255 && !memcmp(p,p+4,span ? span : 4) && !memcmp(p,p+source->stride,span+4)) matches++;
  }
  return matches>=2;
}
static void axis_flat_row_paint(const axis_row *r,const image_tap ytaps[2]) {
  const exr_bitmap *color=r->color->bitmap,*mask=r->mask ? r->mask->bitmap : NULL;
  int top=ytaps[0].first<ytaps[1].first ? ytaps[0].first : ytaps[1].first;
  int bottom=ytaps[0].second>ytaps[1].second ? ytaps[0].second : ytaps[1].second;
  const unsigned char *rows[4],*masks[4];
  int pending=r->x0,next=0;
  if(!r->valid[0] || !r->valid[1] || bottom-top>=4) {
    axis_row_paint(r,r->x0,r->x1);
    return;
  }
  for(int i=0;i<=bottom-top;i++) {
    rows[i]=color->pixels+(size_t)(top+i)*color->stride;
    masks[i]=mask ? mask->pixels+(size_t)(top+i)*mask->stride : NULL;
  }
  for(int x=r->x0;x<r->x1;) {
    const image_tap *tap=r->color->columns+2*(size_t)(x-r->x0);
    int left=tap[0].first,right=tap[1].second;
    if(left<next || right<0) { x++;continue; }
    const unsigned char *p=rows[0]+(size_t)left*4,*q=mask ? masks[0]+(size_t)left*4 : NULL;
    next=left+1;
    if(p[3]!=255 || (q && q[3]!=255)) { x++;continue; }
    /* All four subsamples lie inside this footprint. Equal opaque texels
       interpolate to their byte values within rounding error. The nearest
       gray mask samples the same footprint, so alpha also rounds to its byte. */
    int limit=r->color->hi<(unsigned)color->width ? (int)r->color->hi : (int)color->width-1;
    int col=left;
    for(;col<=limit;col++) {
      size_t offset=(size_t)col*4;
      int i=0;
      while(i<=bottom-top && !memcmp(rows[i]+offset,p,4) &&
            (!mask || !memcmp(masks[i]+offset,q,4))) i++;
      if(i<=bottom-top) break;
    }
    if(right>=col) { if(col>next) next=col;x++;continue; }
    next=col;
    if(pending<x) axis_row_paint(r,pending,x);
    uint32_t rgba=((uint32_t)p[0]<<24)|((uint32_t)p[1]<<16)|((uint32_t)p[2]<<8)|(q ? q[0] : 255);
    int start=x;
    do { x++;tap+=2; } while(x<r->x1 && tap[1].second>=0 && tap[1].second<next);
    int end=x;
    unsigned alpha_byte=rgba&255;
    if(!alpha_byte) {
      /* Effective alpha 0: exr_pixel is a no-op. */
    } else if(start>=r->full_x0 && end<=r->full_x1) {
      if(alpha_byte==255) {
        unsigned char *d=r->target->pixels+(size_t)r->y*r->target->stride+(size_t)start*4;
        const unsigned char bytes[4]={p[0],p[1],p[2],255};
        uint32_t packed; memcpy(&packed,bytes,4);
        axis_fill32(d,packed,end-start);
      } else {
        axis_flat_blend_run(r->target,r->y,start,end,rgba);
      }
    } else if(alpha_byte==255) {
      unsigned char *d=r->target->pixels+(size_t)r->y*r->target->stride+(size_t)start*4;
      const unsigned char bytes[4]={p[0],p[1],p[2],255};
      for(int k=start;k<end;k++,d+=4) {
        unsigned coverage=r->coverage ? r->coverage[k] : 255;
        if(coverage==255) memcpy(d,bytes,4); else exr_pixel(r->target,k,r->y,rgba,coverage);
      }
    } else {
      for(int k=start;k<end;k++) {
        unsigned coverage=r->coverage ? r->coverage[k] : 255;
        exr_pixel(r->target,k,r->y,rgba,coverage);
      }
    }
    pending=x;
  }
  if(pending<r->x1) axis_row_paint(r,pending,r->x1);
}
static inline __m128 unpack_rgba(const unsigned char *p,unsigned *opaque) {
  unsigned word;
  memcpy(&word,p,4);
  *opaque&=word;
  __m128i v=_mm_unpacklo_epi8(_mm_cvtsi32_si128((int)word),_mm_setzero_si128());
  return _mm_cvtepi32_ps(_mm_unpacklo_epi16(v,_mm_setzero_si128()));
}
/* Four adjacent RGBA texels. Unpack to the same per-texel float
   accumulators, with one unaligned load and one alpha check per group. */
static inline void vertical_four(__m128 sum[4],const unsigned char *p,__m128 weight,__m128i *opaque) {
  __m128i bytes=_mm_loadu_si128((const __m128i *)p),zero=_mm_setzero_si128();
  *opaque=_mm_and_si128(*opaque,bytes);
  __m128i lo=_mm_unpacklo_epi8(bytes,zero),hi=_mm_unpackhi_epi8(bytes,zero);
  sum[0]=_mm_add_ps(sum[0],_mm_mul_ps(weight,_mm_cvtepi32_ps(_mm_unpacklo_epi16(lo,zero))));
  sum[1]=_mm_add_ps(sum[1],_mm_mul_ps(weight,_mm_cvtepi32_ps(_mm_unpackhi_epi16(lo,zero))));
  sum[2]=_mm_add_ps(sum[2],_mm_mul_ps(weight,_mm_cvtepi32_ps(_mm_unpacklo_epi16(hi,zero))));
  sum[3]=_mm_add_ps(sum[3],_mm_mul_ps(weight,_mm_cvtepi32_ps(_mm_unpackhi_epi16(hi,zero))));
}
/* Each stage is a convex sum of at most four nonnegative terms <=255.
   The error from weights, products and additions in both stages
   is below 0.001 byte. Reevaluate near half-integers in double. */
static inline int opaque_rounded(unsigned char *dst,__m128 v) {
  __m128i rounded=_mm_cvtps_epi32(v);
  __m128 delta=_mm_andnot_ps(_mm_set1_ps(-0.0f),_mm_sub_ps(v,_mm_cvtepi32_ps(rounded)));
  if(_mm_movemask_ps(_mm_cmplt_ps(delta,_mm_set1_ps(.498f)))!=15) return 0;
  __m128i words=_mm_packs_epi32(rounded,rounded);
  int pixel=_mm_cvtsi128_si32(_mm_packus_epi16(words,words));
  memcpy(dst,&pixel,4);
  return 1;
}
/* An opaque pixel next to a rounding boundary. Smooth gradients reach exact
   halves often. Repeat the products, sums and division of bilinear_sample
   and axis_store in the same order, but keep them in registers. */
static void opaque_exact(const unsigned char *rows[4],const image_tap yt[2],const image_tap t[2],unsigned char *dst) {
  const __m128i zero=_mm_setzero_si128();
  __m128d rg=_mm_setzero_pd(),ba=_mm_setzero_pd();
  for(int j=0;j<2;j++) for(int i=0;i<2;i++) {
    const double wx=t[i].fraction,wy=yt[j].fraction;
    const double weights[4]={(1-wx)*(1-wy),wx*(1-wy),(1-wx)*wy,wx*wy};
    const size_t first=(size_t)t[i].first*4,second=(size_t)t[i].second*4;
    const unsigned char *p[4]={rows[2*j]+first,rows[2*j]+second,rows[2*j+1]+first,rows[2*j+1]+second};
    __m128d red_green=_mm_setzero_pd(),blue_alpha=_mm_setzero_pd();
    for(int k=0;k<4;k++) {
      int texel;
      memcpy(&texel,p[k],4);
      __m128i c=_mm_unpacklo_epi16(_mm_unpacklo_epi8(_mm_cvtsi32_si128(texel),zero),zero);
      __m128d a=_mm_set_sd(255*weights[k]);
      __m128d blue=_mm_mul_sd(_mm_cvtepi32_pd(_mm_unpackhi_epi64(c,c)),a);
      red_green=_mm_add_pd(red_green,_mm_mul_pd(_mm_cvtepi32_pd(c),_mm_unpacklo_pd(a,a)));
      blue_alpha=_mm_add_pd(blue_alpha,_mm_unpacklo_pd(blue,a));
    }
    rg=_mm_add_pd(rg,red_green);ba=_mm_add_pd(ba,blue_alpha);
  }
  const __m128d half=_mm_set1_pd(.5),sum=_mm_unpackhi_pd(ba,ba);
  __m128i red_green=_mm_cvttpd_epi32(_mm_add_pd(_mm_div_pd(rg,sum),half));
  int blue=_mm_cvttsd_si32(_mm_add_sd(_mm_div_sd(ba,sum),half));
  dst[0]=(unsigned char)_mm_cvtsi128_si32(red_green);
  dst[1]=(unsigned char)_mm_cvtsi128_si32(_mm_srli_si128(red_green,4));
  dst[2]=(unsigned char)blue;dst[3]=255;
}
/* A cut-out (a mesh outline, for example) has alpha 0 or 255 in every texel.
   Classify its columns over the four vertical taps: bit 0 is transparent,
   bit 1 opaque and zero an edge. Return 0 for translucent texels, or if
   more than a quarter of the columns need the weighted sampler. */
static int cutout_columns(const unsigned char *rows[4],unsigned lo,unsigned limit,unsigned char *kind) {
  unsigned odd=0,edges=0;
  for(unsigned i=lo;i<limit;i++) {
    unsigned a=rows[0][4*i+3],b=rows[1][4*i+3],c=rows[2][4*i+3],d=rows[3][4*i+3];
    unsigned all=a&b&c&d,any=a|b|c|d;
    odd|=((a+1)|(b+1)|(c+1)|(d+1))&254;
    kind[i-lo]=(unsigned char)((any==0)|((all==255)<<1));
    edges+=any!=all;
  }
  return !odd && edges<=(limit-lo)/4;
}
/* For opaque RGB the four bilinear samples are separable. Combine the
   vertical taps once per source column. The normal converted-row storage
   has more than enough room for one temporary float RGBA row, followed by
   the column classes of a cut-out. */
static int opaque_axis_row(const axis_row *r,axis_layer *layer,const image_tap yt[2],const float *horizontal) {
  const exr_bitmap *src=layer->bitmap;
  const unsigned char *rows[4];
  __m128 weights[4];
  if(!r->valid[0] || !r->valid[1] || layer->lo>=src->width) return 0;
  for(int i=0;i<2;i++) {
    rows[i*2]=src->pixels+(size_t)yt[i].first*src->stride;
    rows[i*2+1]=src->pixels+(size_t)yt[i].second*src->stride;
    weights[i*2]=_mm_set1_ps((float)(.5*(1-yt[i].fraction)));
    weights[i*2+1]=_mm_set1_ps((float)(.5*yt[i].fraction));
  }
  /* A translucent texel sends the row back to the caller. Invalidate all
     converted rows before borrowing their storage and delay writes to
     the target until the complete source span passes the alpha check. */
  for(int i=0;i<4;i++) layer->slots[i].row=-1;
  float *tmp=(float *)layer->storage;
  unsigned opaque=~0u;
  unsigned limit=layer->hi<src->width ? layer->hi+1 : src->width;
  unsigned i=layer->lo;
  __m128i solid=_mm_set1_epi32(-1);
  int joined=rows[1]==rows[2];
  if(joined) weights[1]=_mm_add_ps(weights[1],weights[2]);
  for(;i+4<=limit;i+=4) {
    __m128 sum[4]={_mm_setzero_ps(),_mm_setzero_ps(),_mm_setzero_ps(),_mm_setzero_ps()};
    vertical_four(sum,rows[0]+4*i,weights[0],&solid);
    vertical_four(sum,rows[1]+4*i,weights[1],&solid);
    if(!joined) vertical_four(sum,rows[2]+4*i,weights[2],&solid);
    vertical_four(sum,rows[3]+4*i,weights[3],&solid);
    for(int k=0;k<4;k++) _mm_storeu_ps(tmp+4*(i-layer->lo+k),sum[k]);
  }
  const unsigned char *kind=NULL;
  int clear=(_mm_movemask_epi8(_mm_cmpeq_epi8(solid,_mm_set1_epi8(-1)))&0x8888)!=0x8888;
  for(;i<limit;i++) {
    __m128 v=_mm_mul_ps(weights[0],unpack_rgba(rows[0]+4*i,&opaque));
    for(int j=1;j<4;j++) if(j!=2 || !joined)
      v=_mm_add_ps(v,_mm_mul_ps(weights[j],unpack_rgba(rows[j]+4*i,&opaque)));
    _mm_storeu_ps(tmp+4*(i-layer->lo),v);
  }
  if(clear || (opaque>>24)!=255) {
    unsigned char *columns=(unsigned char *)(tmp+4*(size_t)(limit-layer->lo));
    if(!cutout_columns(rows,layer->lo,limit,columns)) return -1;
    kind=columns;
  }
  unsigned char *dst=r->target->pixels+(size_t)r->y*r->target->stride;
  for(int x=r->x0;x<r->x1;x++) {
    const image_tap *t=layer->columns+2*(x-r->x0);
    unsigned coverage=r->coverage ? r->coverage[x] : 255;
    if(!coverage) continue;
    unsigned inside=2;
    if(kind && t[0].first>=0 && t[1].first>=0) {
      inside=kind[(unsigned)t[0].first-layer->lo]&kind[(unsigned)t[0].second-layer->lo]&
             kind[(unsigned)t[1].first-layer->lo]&kind[(unsigned)t[1].second-layer->lo];
      if(inside&1) continue;
    }
    if(inside && coverage==255 && t[0].first>=0 && t[1].first>=0) {
      __m128 w=_mm_loadu_ps(horizontal+4*(x-r->x0));
      __m128 w0=_mm_shuffle_ps(w,w,0),w1=_mm_shuffle_ps(w,w,85);
      __m128 w2=_mm_shuffle_ps(w,w,170),w3=_mm_shuffle_ps(w,w,255);
      int same=t[0].second==t[1].first;
      if(same) w1=_mm_add_ps(w1,w2);
      __m128 v=_mm_mul_ps(_mm_loadu_ps(tmp+4*((unsigned)t[0].first-layer->lo)),w0);
      v=_mm_add_ps(v,_mm_mul_ps(_mm_loadu_ps(tmp+4*((unsigned)t[0].second-layer->lo)),w1));
      if(!same) v=_mm_add_ps(v,_mm_mul_ps(_mm_loadu_ps(tmp+4*((unsigned)t[1].first-layer->lo)),w2));
      v=_mm_add_ps(v,_mm_mul_ps(_mm_loadu_ps(tmp+4*((unsigned)t[1].second-layer->lo)),w3));
      if(!opaque_rounded(dst+4*x,v)) opaque_exact(rows,yt,t,dst+4*x);
      continue;
    }
    double sum[4]={0};
    for(int j=0;j<2;j++) for(int i=0;i<2;i++) if(t[i].first>=0) {
      double sample[4];
      bilinear_sample(rows[2*j],rows[2*j+1],t[i],yt[j].fraction,sample);
      for(int k=0;k<4;k++) sum[k]+=sample[k];
    }
    axis_store(r,x,sum,coverage);
  }
  return 1;
}
/* Axis-aligned interpolated image, optionally with an image soft mask (no
   matte, no nested mask), without composite state. Masked samples follow
   the generic loop's sy/sx order, sampling each layer on its own grid.
   Returns 0 when the converted-row form does not apply. */
static int axis_paint(exr_bitmap *target,const exr_bitmap *source,const exr_vector_texture *mt,unsigned mask_mode,const double inv[8],double alpha,
                      const exr_clip_mask *clip,int x0,int y0,int x1,int y1,size_t cost,
                      exr_raster_work *work,const exr_control *control,exr_error *e,exr_status *result) {
  axis_layer color,mask; size_t width;
  if(target->channels!=4 || inv[1] || inv[2] || x1<=x0 || y1<=y0) return 0;
  if(!finite_axis(inv,x0,y0,x1,y1)) return 0;
  width=(size_t)(x1-x0); memset(&mask,0,sizeof(mask));
  if(!axis_layer_init(&color,source,1,inv,x0,y0,width) ||
     (mt && !axis_layer_init(&mask,&mt->bitmap,(int)mt->interpolate,inv,x0,y0,width))) {
    axis_layer_free(&color);axis_layer_free(&mask); return 0;
  }
  /* Equal opaque texels resolve to their bytes at any scale. Up to two texels
     per pixel the footprint check stays short; taller footprints fall back
     per row in axis_flat_row_paint. */
  int separable=!mt && source->channels==4 && alpha==1 && width>=128 &&
    fegetround()==FE_TONEAREST && _MM_GET_ROUNDING_MODE()==_MM_ROUND_NEAREST;
  int flat=alpha==1 && inv[0]>0 && inv[0]*source->width<=2 && fabs(inv[3])*source->height<=2 &&
    (!mt || (mask_mode==1 && !mask.interpolate && mt->bitmap.width==source->width && mt->bitmap.height==source->height)) &&
    has_flat_footprints(source,separable ? inv[0]*source->width : 0) && fegetround()==FE_TONEAREST;
  if(flat) separable=0;
  /* X taps are invariant across scanlines. Preserve the original double
     fractions for the rounding guard and for partial coverage. */
  float *horizontal=separable ? malloc(width*4*sizeof(float)) : NULL;
  if(!horizontal) separable=0;
  else for(size_t i=0;i<2*width;i++) {
    horizontal[2*i]=(float)(.5*(1-color.columns[i].fraction));
    horizontal[2*i+1]=(float)(.5*color.columns[i].fraction);
  }
  *result=EXR_OK;
  for(int y=y0;y<y1;y++) {
    *result=exr_control_cancel(control,e);
    if(*result!=EXR_OK) break;
    if(!exr_vector_work(work,width*cost)) { *result=exr_fail(e,EXR_LIMIT,"Affine image work budget exceeded");break; }
    axis_row r; int cneed[4],mneed[4]; unsigned ccount=0,mcount=0; image_tap ctap[2]={{0,0,0},{0,0,0}},mtap[2]={{0,0,0},{0,0,0}};
    memset(&r,0,sizeof(r));
    r.target=target;r.coverage=exr_clip_row(clip,(size_t)y);r.color=&color;r.mask=mt ? &mask : NULL;
    r.alpha=alpha;r.y=y;r.x0=x0;r.x1=x1;r.luminosity=mask_mode==1;
    axis_clip_full_span(r.coverage,x0,x1,&r.full_x0,&r.full_x1);
    for(unsigned sy=0;sy<2;sy++) {
      double py=y+inv[7]+.25+.5*sy,v=inv[1]*(x0+inv[6]+.25)+inv[3]*py+inv[5];
      if(image_outside(v)) continue;
      r.valid[sy]=1; ctap[sy]=bilinear_tap(v,source->height);
      cneed[ccount++]=ctap[sy].first;cneed[ccount++]=ctap[sy].second;
      if(!mt) continue;
      if(mask.interpolate) { mtap[sy]=bilinear_tap(v,mt->bitmap.height);mneed[mcount++]=mtap[sy].first;mneed[mcount++]=mtap[sy].second; }
      else r.mline[sy]=mt->bitmap.pixels+(size_t)image_texel(v,mt->bitmap.height)*mt->bitmap.stride;
    }
    if(!ccount) continue;
    if(separable) {
      int painted=opaque_axis_row(&r,&color,ctap,horizontal);
      if(painted>0) continue;
      /* Preserve converted rows on subsequent lines of translucent images. */
      if(painted<0) separable=0;
    }
    for(unsigned sy=0;sy<2;sy++) if(r.valid[sy]) {
      r.crows[sy][0]=find_row(color.slots,cneed,ccount,ctap[sy].first,source,color.lo,color.hi);
      r.crows[sy][1]=find_row(color.slots,cneed,ccount,ctap[sy].second,source,color.lo,color.hi);
      r.cwy[sy][0]=1-ctap[sy].fraction;r.cwy[sy][1]=ctap[sy].fraction;
      if(mt && mask.interpolate) {
        r.mrows[sy][0]=find_row(mask.slots,mneed,mcount,mtap[sy].first,&mt->bitmap,mask.lo,mask.hi);
        r.mrows[sy][1]=find_row(mask.slots,mneed,mcount,mtap[sy].second,&mt->bitmap,mask.lo,mask.hi);
        r.mwy[sy][0]=1-mtap[sy].fraction;r.mwy[sy][1]=mtap[sy].fraction;
      }
    }
    if(flat) axis_flat_row_paint(&r,ctap);
    else axis_row_paint(&r,r.x0,r.x1);
  }
  free(horizontal);
  axis_layer_free(&color);axis_layer_free(&mask);
  if(*result==EXR_OK) *result=exr_fail(e,EXR_OK,"");
  return 1;
}
#if defined(FLT_EVAL_METHOD) && FLT_EVAL_METHOD==0 && !defined(__FMA__) && !defined(__FMA4__) && \
    !defined(__FAST_MATH__) && !defined(_M_FP_FAST) && !defined(__AVX2__) && !defined(EXR_PROFILE_IMAGE)
#define EXR_TURNED_IMAGE 1
/* Quarter turns map a destination column to two vertical taps and a
   row to two horizontal taps. Keep the source in its original order
   for partial coverage, non-opaque texels and ambiguous rounding. */
static int turned_image(exr_bitmap *target,const exr_bitmap *src,const double inv[8],
                        const exr_clip_mask *clip,int x0,int y0,int x1,int y1,size_t cost,
                        exr_raster_work *work,const exr_control *control,exr_error *e,exr_status *status) {
  if(inv[0]!=0 || inv[3]!=0 || x0>=x1 || y0>=y1 || x1-x0>4096 ||
     (control && (control->cancelled || control->progress)) || fegetround()!=FE_TONEAREST ||
     _MM_GET_ROUNDING_MODE()!=_MM_ROUND_NEAREST) return 0;
  for(unsigned k=0;k<2;k++) {
    double py=k ? y1+inv[7]-.25 : y0+inv[7]+.25;
    if(!isfinite(inv[0]*(x0+inv[6]+.25)+inv[2]*py+inv[4])) return 0;
  }
  size_t width=(size_t)(x1-x0);
  image_tap *columns=malloc(2*width*sizeof(*columns));
  if(!columns) return 0;
  for(size_t i=0;i<2*width;i++) {
    double px=(x0+(int)(i/2))+inv[6]+.25+.5*(i&1);
    double v=inv[1]*px+inv[3]*(y0+inv[7]+.25)+inv[5];
    if(!isfinite(v)) { free(columns);return 0; }
    columns[i]=image_outside(v) ? (image_tap){0,-1,-1} : bilinear_tap(v,src->height);
  }
  axis_row row={.target=target,.alpha=1};
  *status=EXR_OK;
  for(int y=y0;y<y1;y++) {
    *status=exr_control_cancel(control,e);
    if(*status!=EXR_OK) break;
    if(!exr_vector_work(work,width*cost)) { *status=exr_fail(e,EXR_LIMIT,"Affine image work budget exceeded");break; }
    row.y=y;
    const unsigned char *mask=exr_clip_row(clip,(size_t)y);
    image_tap u[2];
    for(int i=0;i<2;i++) {
      double py=y+inv[7]+.25+.5*i,a=inv[0]*(x0+inv[6]+.25)+inv[2]*py+inv[4];
      u[i]=image_outside(a) ? (image_tap){0,-1,-1} : bilinear_tap(a,src->width);
    }
    int pair=u[0].first>=0 && u[1].first>=0;
    const int taps[4]={u[0].first,u[0].second,u[1].first,u[1].second};
    __m128 weights[4];
    for(int j=0;j<2;j++) {
      weights[2*j]=_mm_set1_ps((float)(.5*(1-u[j].fraction)));
      weights[2*j+1]=_mm_set1_ps((float)(.5*u[j].fraction));
    }
    int shared=pair && u[0].second==u[1].first ? 1 : pair && u[0].first==u[1].second ? 2 : 0;
    if(shared==1) weights[1]=_mm_add_ps(weights[1],weights[2]);
    if(shared==2) weights[0]=_mm_add_ps(weights[0],weights[3]);
    for(int x=x0;x<x1;x++) {
      unsigned coverage=mask ? mask[x] : 255;
      if(!coverage) continue;
      const image_tap *v=columns+2*(x-x0);
      if(pair && coverage==255 && v[0].first>=0 && v[1].first>=0) {
        unsigned opaque=~0u;
        __m128 total=_mm_setzero_ps();
        for(int j=0;j<2;j++) for(int i=0;i<2;i++) {
          const unsigned char *line=src->pixels+(size_t)(i ? v[j].second : v[j].first)*src->stride;
          __m128 sum=_mm_mul_ps(weights[0],unpack_rgba(line+4*taps[0],&opaque));
          sum=_mm_add_ps(sum,_mm_mul_ps(weights[1],unpack_rgba(line+4*taps[1],&opaque)));
          if(shared!=1) sum=_mm_add_ps(sum,_mm_mul_ps(weights[2],unpack_rgba(line+4*taps[2],&opaque)));
          if(shared!=2) sum=_mm_add_ps(sum,_mm_mul_ps(weights[3],unpack_rgba(line+4*taps[3],&opaque)));
          double factor=i ? v[j].fraction : 1-v[j].fraction;
          total=_mm_add_ps(total,_mm_mul_ps(sum,_mm_set1_ps((float)(.5*factor))));
        }
        if((opaque>>24)==255 && opaque_rounded(target->pixels+(size_t)y*target->stride+4*x,total)) continue;
      }
      double sum[4]={0};
      for(int sy=0;sy<2;sy++) if(u[sy].first>=0)
        for(int sx=0;sx<2;sx++) if(v[sx].first>=0) {
          double parts[4];
          bilinear_sample(src->pixels+(size_t)v[sx].first*src->stride,
                          src->pixels+(size_t)v[sx].second*src->stride,
                          u[sy],v[sx].fraction,parts);
          for(unsigned k=0;k<4;k++) sum[k]+=parts[k];
        }
      axis_store(&row,x,sum,coverage);
    }
  }
  free(columns);
  if(*status==EXR_OK) *status=exr_fail(e,EXR_OK,"");
  return 1;
}
#endif
#endif
/* A one-axis shear keeps horizontal taps constant down each column. When
   both vertical taps stay on the same source rows across a destination row,
   reuse their converted texels; crossing rows retain the scalar sampler.
   Coordinates, weights and four-sample accumulation keep their original order. */
static int bilinear_shear(exr_bitmap *target,const exr_bitmap *source,const double inv[8],double alpha,
                         const exr_clip_mask *clip,int x0,int y0,int x1,int y1,size_t cost,
                         exr_raster_work *work,const exr_control *control,exr_error *e,exr_status *result) {
  /* The body below is SSE2-only; other targets take the scalar fallback, so
     these parameters must be explicitly discarded to keep -Werror quiet. */
  (void)target;(void)source;(void)inv;(void)alpha;(void)clip;
  (void)x0;(void)y0;(void)x1;(void)y1;(void)cost;(void)work;
  (void)control;(void)e;(void)result;
#if defined(__SSE2__) || defined(_M_X64)
  if(!inv[1] || inv[2] || x1<=x0 || y1<=y0) return 0;
  const double left=x0+inv[6]+.25,right=x1+inv[6]-.25,top=y0+inv[7]+.25,bottom=y1+inv[7]-.25;
  double first=inv[0]*left+inv[2]*top+inv[4];
  double last=inv[0]*right+inv[2]*top+inv[4];
  if(!isfinite(first) || !isfinite(last)) return 0;
  for(unsigned i=0;i<4;i++) {
    double v=inv[1]*(i&1 ? right : left)+inv[3]*(i&2 ? bottom : top)+inv[5];
    if(!isfinite(v)) return 0;
  }
  size_t width=(size_t)(x1-x0);unsigned lo=source->width,hi=0;
  image_tap *columns=malloc(2*width*sizeof(*columns));
  if(!columns) return 0;
  for(size_t i=0;i<2*width;i++) {
    double u=inv[0]*((x0+(int)(i>>1))+inv[6]+.25+.5*(i&1))+inv[2]*top+inv[4];
    columns[i]=image_outside(u) ? (image_tap){0,-1,-1} : bilinear_tap(u,source->width);
    if(columns[i].first>=0) {
      if((unsigned)columns[i].first<lo) lo=(unsigned)columns[i].first;
      if((unsigned)columns[i].first+1>hi) hi=(unsigned)columns[i].first+1;
    }
  }
  double *storage_rows=lo<=hi && (size_t)(hi-lo)<=4*width ? malloc(4*5*(size_t)(hi-lo+1)*sizeof(double)) : NULL;
  if(!storage_rows) { free(columns);return 0; }
  converted_row slots[4];size_t span=(size_t)(hi-lo+1);
  for(unsigned i=0;i<4;i++) { slots[i].row=-1;slots[i].rgb1=storage_rows+i*5*span;slots[i].alpha=slots[i].rgb1+4*span; }
  *result=EXR_OK;
  for(int y=y0;y<y1;y++) {
    *result=exr_control_cancel(control,e);if(*result!=EXR_OK) break;
    if(!exr_vector_work(work,width*cost)) { *result=exr_fail(e,EXR_LIMIT,"Affine image work budget exceeded");break; }
    const unsigned char *mask=exr_clip_row(clip,(size_t)y);
    int need[4],stable=1;unsigned count=0;
    const converted_row *rows[2][2];
    for(unsigned sy=0;sy<2;sy++) {
      double py=y+inv[7]+.25+.5*sy;
      double a=inv[1]*left+inv[3]*py+inv[5],b=inv[1]*right+inv[3]*py+inv[5];
      if(image_outside(a) || image_outside(b)) { stable=0;break; }
      image_tap ta=bilinear_tap(a,source->height),tb=bilinear_tap(b,source->height);
      if(ta.first!=tb.first || ta.second!=tb.second) { stable=0;break; }
      need[count++]=ta.first;need[count++]=ta.second;
    }
    if(stable) for(unsigned sy=0;sy<2;sy++) for(unsigned k=0;k<2;k++)
      rows[sy][k]=find_row(slots,need,count,need[2*sy+k],source,lo,hi);
    for(int x=x0;x<x1;x++) {
      unsigned coverage=mask ? mask[x] : 255;if(!coverage) continue;
      const image_tap *column=columns+2*(size_t)(x-x0);
      double sums[4]={0};__m128d rg=_mm_setzero_pd(),ba=_mm_setzero_pd();
      for(unsigned sy=0;sy<2;sy++) for(unsigned sx=0;sx<2;sx++) if(column[sx].first>=0) {
        double px=x+inv[6]+.25+.5*sx,py=y+inv[7]+.25+.5*sy;
        double v=inv[1]*px+inv[3]*py+inv[5];
        if(image_outside(v)) continue;
        if(stable) {
          double wy=bilinear_tap(v,source->height).fraction,wx=column[sx].fraction;
          converted_sample(rows[sy][0],rows[sy][1],(size_t)(column[sx].first-(int)lo),
            _mm_set_pd(wx,1-wx),_mm_set1_pd(1-wy),_mm_set1_pd(wy),&rg,&ba);
        } else {
          image_tap tap=bilinear_tap(v,source->height);double rgba[4];
          bilinear_sample(source->pixels+(size_t)tap.first*source->stride,source->pixels+(size_t)tap.second*source->stride,column[sx],tap.fraction,rgba);
          for(unsigned k=0;k<4;k++) sums[k]+=rgba[k];
        }
      }
      if(stable) { _mm_storeu_pd(sums,rg);_mm_storeu_pd(sums+2,ba); }
      if(!sums[3]) continue;
      uint32_t color=image_byte(sums[3]*alpha/4);
      for(unsigned k=0;k<3;k++) color|=image_byte(sums[k]/sums[3])<<(24-8*k);
      exr_pixel(target,x,y,color,coverage);
    }
  }
  free(storage_rows);free(columns);
  if(*result==EXR_OK) *result=exr_fail(e,EXR_OK,"");
  return 1;
#else
  return 0;
#endif
}
/* The separable transform gives each column the same two horizontal taps
   on every row. Keep the generic tap, weight and summation order. */
/* When a fully opaque image maps one-to-one to integer device pixels,
   its four bilinear taps reduce to a separable [1,6,1]/8 filter. Keep
   16 bits per channel (the largest two-pass sum is 255 * 64). At a byte
   rounding tie the floating transform can affect the result, so evaluate
   all four taps in the original order there. */
static uint64_t packed_rgb(const unsigned char *p) {
  return (uint64_t)p[0]|((uint64_t)p[1]<<16)|((uint64_t)p[2]<<32);
}
static uint64_t packed_column(const unsigned char *a,const unsigned char *b,const unsigned char *c,size_t i) {
  return packed_rgb(a+i)+6*packed_rgb(b+i)+packed_rgb(c+i);
}
static void unit_tie(const exr_bitmap *src,const double inv[8],int x,int y,unsigned char *out) {
  double sums[4]={0};
  for(unsigned i=0;i<4;i++) {
    image_tap u=bilinear_tap(inv[0]*(x+inv[6]+(i&1 ? .75 : .25))+inv[4],src->width);
    image_tap v=bilinear_tap(inv[3]*(y+inv[7]+(i&2 ? .75 : .25))+inv[5],src->height);
    double rgba[4];
    bilinear_sample(src->pixels+(size_t)v.first*src->stride,src->pixels+(size_t)v.second*src->stride,u,v.fraction,rgba);
    for(unsigned k=0;k<4;k++) sums[k]+=rgba[k];
  }
  for(unsigned k=0;k<3;k++) out[k]=(unsigned char)image_byte(sums[k]/sums[3]);
}
static int unit_image(exr_bitmap *target,const exr_bitmap *src,const double inv[8],int x0,int y0,
                      size_t cost,exr_raster_work *work,const exr_control *control,exr_error *e,exr_status *result) {
  if(!exr_vector_work_fits(work,(size_t)src->width*src->height)) return 0;
  for(unsigned y=0;y<src->height;y++) {
    if(exr_control_cancel(control,e)!=EXR_OK) { *result=EXR_CANCELLED;return 1; }
    const unsigned char *row=src->pixels+(size_t)y*src->stride;
    for(unsigned x=0;x<src->width;x++) if(row[4*x+3]!=255) return 0;
  }
  for(unsigned y=0;y<src->height;y++) {
    if(exr_control_cancel(control,e)!=EXR_OK) { *result=EXR_CANCELLED;return 1; }
    if(!exr_vector_work(work,(size_t)src->width*cost)) {
      *result=exr_fail(e,EXR_LIMIT,"Affine image work budget exceeded");return 1;
    }
    unsigned j=inv[3]>0 ? y : src->height-1-y;
    const unsigned char *b=src->pixels+(size_t)j*src->stride;
    const unsigned char *a=j ? b-src->stride : b,*c=j+1<src->height ? b+src->stride : b;
    unsigned char *dst=target->pixels+(size_t)(y0+y)*target->stride+(size_t)x0*4;
    uint64_t mid=packed_column(a,b,c,0),left=mid;
    for(unsigned x=0;x<src->width;x++,dst+=4) {
      uint64_t right=x+1<src->width ? packed_column(a,b,c,(size_t)(x+1)*4) : mid;
      uint64_t sum=left+6*mid+right;
      if((sum&63)==32 || ((sum>>16)&63)==32 || ((sum>>32)&63)==32) unit_tie(src,inv,x0+(int)x,y0+(int)y,dst);
      else {
        sum+=UINT64_C(0x2000200020);
        dst[0]=(unsigned char)(sum>>6);dst[1]=(unsigned char)(sum>>22);dst[2]=(unsigned char)(sum>>38);
      }
      dst[3]=255;left=mid;mid=right;
    }
  }
  *result=exr_fail(e,EXR_OK,"");return 1;
}
/* Both quarter-pixel taps in an axis usually touch two or three
   adjacent texels. Combine their weights, reusing any shared support.
   A completely transparent footprint contributes nothing. For opaque
   samples the result is a convex sum of bytes. Near a half-byte
   boundary repeat the four premultiplied samples in the original order. */
static int opaque_square(const unsigned char *rows[2][2],const double wy[2],unsigned first,
                         const image_tap *taps,unsigned char *dst) {
  int start=taps[0].first;
  if(start<0 || taps[0].second!=start+1 ||
     (taps[1].first!=start && taps[1].first!=start+1)) return 0;
  size_t offset=(size_t)start*4,end=(size_t)(taps[1].second-start)*4;
  const unsigned char *a=rows[first][0]+offset,*b=rows[first][1]+offset,*c=rows[1-first][1]+offset;
  if((a[3]&a[7]&a[end+3]&b[3]&b[7]&b[end+3]&c[3]&c[7]&c[end+3])!=255)
    return !(a[3]|a[7]|a[end+3]|b[3]|b[7]|b[end+3]|c[3]|c[7]|c[end+3]);
  double left=.5*(1-taps[0].fraction),right=.5*taps[1].fraction;
  if(taps[1].first==start) left+=.5-right;
  double top=.5*(1-wy[first]),bottom=.5*wy[1-first];
  if(a==rows[1-first][0]+offset) top+=.5-bottom;
  unsigned char bytes[4];
  for(unsigned k=0;k<3;k++) {
    double p=a[k+4]+left*(a[k]-a[k+4])+right*(a[k+end]-a[k+4]);
    double q=b[k+4]+left*(b[k]-b[k+4])+right*(b[k+end]-b[k+4]);
    double r=c[k+4]+left*(c[k]-c[k+4])+right*(c[k+end]-c[k+4]);
    double value=q+top*(p-q)+bottom*(r-q)+.5;
    unsigned rounded=(unsigned)value;
    if(value-rounded<1e-7 || value-rounded>1-1e-7) return 0;
    bytes[k]=(unsigned char)rounded;
  }
  bytes[3]=255;memcpy(dst,bytes,4);return 1;
}
static int bilinear_axis(exr_bitmap *target,const exr_bitmap *source,const double inv[8],double alpha,
                         const exr_clip_mask *clip,int x0,int y0,int x1,int y1,size_t cost,
                         exr_raster_work *work,const exr_control *control,exr_error *e,exr_status *result) {
  if(inv[1] || inv[2] || x1<=x0 || y1<=y0) return 0;
  const double left=x0+inv[6]+.25,right=x1+inv[6]-.25,top=y0+inv[7]+.25,bottom=y1+inv[7]-.25;
  double x_first=inv[0]*left+inv[2]*top+inv[4],x_last=inv[0]*right+inv[2]*top+inv[4];
  double y_first=inv[1]*left+inv[3]*top+inv[5],y_last=inv[1]*left+inv[3]*bottom+inv[5];
  if(!isfinite(x_first) || !isfinite(x_last) || !isfinite(y_first) || !isfinite(y_last)) return 0;
  /* A single opaque texel covers this entire rectangle. The extrema
     above include both subpixel offsets, so there are no partial edges. */
  if(!clip && alpha==1 && source->width==1 && source->height==1 && source->pixels[3]==255 &&
     !image_outside(x_first) && !image_outside(x_last) && !image_outside(y_first) && !image_outside(y_last)) {
    for(int y=y0;y<y1;y++) {
      *result=exr_control_cancel(control,e);
      if(*result!=EXR_OK) return 1;
      if(!exr_vector_work(work,(size_t)(x1-x0)*cost)) {
        *result=exr_fail(e,EXR_LIMIT,"Affine image work budget exceeded");return 1;
      }
      unsigned char *dst=target->pixels+(size_t)y*target->stride;
      for(int x=x0;x<x1;x++) memcpy(dst+4*x,source->pixels,4);
    }
    *result=exr_fail(e,EXR_OK,"");return 1;
  }
#if defined(__SSE2__) || defined(_M_X64)
  if(axis_paint(target,source,NULL,0,inv,alpha,clip,x0,y0,x1,y1,cost,work,control,e,result)) return 1;
#endif
  size_t width=(size_t)(x1-x0);
  image_tap *columns=malloc(2*width*sizeof(*columns));
  if(!columns) return 0;
  unsigned lo=source->width,hi=0;
  for(size_t i=0;i<2*width;i++) {
    double px=(x0+(int)(i>>1))+inv[6]+.25+.5*(i&1);
    double u=inv[0]*px+inv[2]*top+inv[4];
    columns[i]=image_outside(u) ? (image_tap){0,-1,-1} : bilinear_tap(u,source->width);
    if(columns[i].first>=0) {
      if((unsigned)columns[i].first<lo) lo=(unsigned)columns[i].first;
      if((unsigned)columns[i].first+1>hi) hi=(unsigned)columns[i].first+1;
    }
  }
  for(int y=y0;y<y1;y++) {
    *result=exr_control_cancel(control,e);
    if(*result!=EXR_OK) break;
    if(!exr_vector_work(work,width*cost)) {
      *result=exr_fail(e,EXR_LIMIT,"Affine image work budget exceeded");break;
    }
    const unsigned char *mask=exr_clip_row(clip,(size_t)y);
    const unsigned char *rows[2][2]={{NULL,NULL},{NULL,NULL}};
    double wy[2]={0,0};
    for(unsigned sy=0;sy<2;sy++) {
      double py=y+inv[7]+.25+.5*sy,v=inv[1]*left+inv[3]*py+inv[5];
      if(image_outside(v)) continue;
      image_tap tap=bilinear_tap(v,source->height);
      rows[sy][0]=source->pixels+(size_t)tap.first*source->stride;
      rows[sy][1]=source->pixels+(size_t)tap.second*source->stride;
      wy[sy]=tap.fraction;
    }
    unsigned first=inv[3]<0;
    int square=alpha==1 && rows[0][0] && rows[1][0] &&
      (rows[first][1]==rows[1-first][0] || rows[first][0]==rows[1-first][0]);
    for(int x=x0;x<x1;x++) {
      unsigned coverage=mask ? mask[x] : 255;
      const image_tap *taps=columns+2*(size_t)(x-x0);
      double sums[4]={0};
      if(!coverage) continue;
      if(square && coverage==255 && opaque_square(rows,wy,first,taps,target->pixels+(size_t)y*target->stride+4*x))
        continue;
      for(unsigned sy=0;sy<2;sy++) if(rows[sy][0]) {
        for(unsigned sx=0;sx<2;sx++) if(taps[sx].first>=0) {
          double rgba[4];
          bilinear_sample(rows[sy][0],rows[sy][1],taps[sx],wy[sy],rgba);
          for(unsigned k=0;k<4;k++) sums[k]+=rgba[k];
        }
      }
      if(!sums[3]) continue;
      uint32_t color=image_byte(sums[3]*alpha/4);
      for(unsigned k=0;k<3;k++) color|=image_byte(sums[k]/sums[3])<<(24-8*k);
      exr_pixel(target,x,y,color,coverage);
    }
  }
  free(columns);
  if(*result==EXR_OK) *result=exr_fail(e,EXR_OK,"");
  return 1;
}

EXR_WEB_MINSIZE exr_status exr_vector_texture_blend_inks(exr_bitmap *target,const exr_vector_texture *source,const exr_bitmap *inks,const double m[6],double alpha,
                                     const exr_clip_mask *clip,exr_blend_mode mode,exr_composite_state *state,const int cover[4],int packed,
                                     const exr_image_grid *grid,exr_raster_work *work,const exr_control *control,exr_error *e) {
  exr_raster_work local_work={0}; size_t i; double det,inv[8],left=1e7,top=1e7,right=-1e7,bottom=-1e7; int x0,y0,x1,y1,x,y;
  const exr_vector_texture *layers[16],*layer=source; size_t depth=0,cost=0; int paired_nearest;
  if(mode<EXR_BLEND_NORMAL || mode>EXR_BLEND_LUMINOSITY) return exr_fail(e,EXR_ARGUMENT,"Invalid affine image blend mode");
  if(!storage(target,0) || !source || !m || !isfinite(alpha) || alpha<0 || alpha>1 ||
     (clip && (!storage(&clip->bitmap,0) || clip->bitmap.channels!=1 || clip->bitmap.width!=target->width || exr_clip_height(clip)!=target->height || overlap(target,&clip->bitmap))))
    return exr_fail(e,EXR_ARGUMENT,"Invalid affine image bitmap, alpha or clip");
  if(inks && (packed || !storage(inks,0) || inks->channels!=4 || inks->width!=source->bitmap.width ||
      inks->height!=source->bitmap.height || overlap(target,inks) || source->has_matte))
    return exr_fail(e,EXR_ARGUMENT,"Invalid native CMYK image samples");
  if(inks && (!state || !state->cmyk_pixels)) inks=NULL;
  int gray_mask=packed && source->bitmap.channels==4 && !source->has_matte &&
    source->mask && source->mask_mode==1 && !source->mask->mask && !source->mask->has_matte &&
    source->interpolate==source->mask->interpolate && source->mask->bitmap.channels==1;
  while(layer) {
    if(depth==16) return exr_fail(e,EXR_LIMIT,"Affine image mask depth exceeds 16");
    for(i=0;i<depth;i++) if(layers[i]==layer) return exr_fail(e,EXR_ARGUMENT,"Cyclic affine image mask");
    /* Only private previews can use a packed root or a gray soft mask.
       All public image layers still require RGBA. */
    if(!storage(&layer->bitmap,packed) ||
       (layer->bitmap.channels!=4 && (!packed || (layer->interpolate && !gray_mask) || (depth && layer->has_matte) ||
        (depth && (depth!=1 || source->mask_mode!=1 || layer->bitmap.channels!=1)))) ||
       overlap(target,&layer->bitmap) ||
       (layer->mask && layer->mask_mode!=1 && layer->mask_mode!=2)) return exr_fail(e,EXR_ARGUMENT,"Invalid affine image layer");
    if(layer->has_matte) for(i=0;i<3;i++) if(!isfinite(layer->matte[i]) || layer->matte[i]<0 || layer->matte[i]>1)
      return exr_fail(e,EXR_ARGUMENT,"Invalid affine image matte");
    cost+=layer->interpolate ? 24 : 12; layers[depth++]=layer; layer=layer->mask;
  }
  cost+=state ? 20+state->depth*4 : 0;
  cost+=inks ? 40 : 0;
  cost+=mode==EXR_BLEND_NORMAL ? 0 : mode<EXR_BLEND_HUE ? 24 : 64;
  paired_nearest=!inks && !source->interpolate && (!source->has_matte || packed) && source->mask &&
    !source->mask->interpolate && !source->mask->mask && source->bitmap.width==source->mask->bitmap.width &&
    source->bitmap.height==source->mask->bitmap.height;
  if(packed && !gray_mask && (source->bitmap.channels==4 || source->mask_mode!=1 || !source->mask ||
                (source->has_matte && !paired_nearest)))
    return exr_fail(e,EXR_ARGUMENT,"Invalid packed image layers");
  for(i=0;i<6;i++) if(!isfinite(m[i]) || fabs(m[i])>1e7) return exr_fail(e,EXR_ARGUMENT,"Invalid affine image transform");
  if(!work) work=&local_work;
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  det=m[0]*m[3]-m[1]*m[2];
  if(!det || (!alpha && (!state || !(state->knockout || state->shape) || (state->alpha_flags&EXR_ALPHA_CONSTANT_SHAPE)))) return exr_fail(e,EXR_OK,"");
  inv[0]=m[3]/det; inv[1]=-m[1]/det; inv[2]=-m[2]/det; inv[3]=m[0]/det;
  { const exr_image_grid whole={m[4],m[5],0,0}; const exr_image_grid *g=grid ? grid : &whole;
    inv[4]=-(inv[0]*g->x+inv[2]*g->y); inv[5]=-(inv[1]*g->x+inv[3]*g->y); inv[6]=g->left; inv[7]=g->top; }
  for(i=0;i<6;i++) if(!isfinite(inv[i])) return exr_fail(e,EXR_LIMIT,"Affine image inverse exceeds precision");
  for(i=0;i<4;i++) {
    double px=m[4]+(i&1 ? m[0] : 0)+(i&2 ? m[2] : 0),py=m[5]+(i&1 ? m[1] : 0)+(i&2 ? m[3] : 0);
    if(!isfinite(px) || !isfinite(py) || fabs(px)>1e7 || fabs(py)>1e7) return exr_fail(e,EXR_LIMIT,"Affine image bounds exceed coordinate budget");
    left=fmin(left,px); right=fmax(right,px); top=fmin(top,py); bottom=fmax(bottom,py);
  }
  x0=(int)fmax(0,floor(left)); x1=(int)fmin(target->width,ceil(right)); y0=(int)fmax(0,floor(top)); y1=(int)fmin(target->height,ceil(bottom));
  /* One full-size image can be drawn through many small text clips. The
     canvas keeps a conservative bound on the nonzero mask pixels. Restrict
     the walk before allocating spans or charging for image sampling. */
  if(clip) {
    if(x0<(int)clip->dirty_left) x0=(int)clip->dirty_left;
    if(y0<(int)clip->dirty_top) y0=(int)clip->dirty_top;
    if(x1>(int)clip->dirty_right) x1=(int)clip->dirty_right;
    if(y1>(int)clip->dirty_bottom) y1=(int)clip->dirty_bottom;
    if(x0>=x1 || y0>=y1) return exr_fail(e,EXR_OK,"");
  }
  if(clip && clip->compact_height && clip->solid_is_rect && x0<x1 && y0<y1 &&
     x0>=clip->solid_rect[0] && y0>=clip->solid_rect[1] && x1<=clip->solid_rect[2] && y1<=clip->solid_rect[3])
    clip=NULL;
#ifndef EXR_PROFILE_IMAGE
  if(!packed && !inks && !state) {
    exr_status fast;
    if(source->interpolate && !source->mask && !source->has_matte && mode==EXR_BLEND_NORMAL &&
       target->channels==4 && !clip && alpha==1 && !m[1] && !m[2] &&
       m[0]==source->bitmap.width && fabs(m[3])==source->bitmap.height &&
       m[4]==x0 && m[5]==(m[3]>0 ? y0 : y1) &&
       x1-x0==(int)source->bitmap.width && y1-y0==(int)source->bitmap.height &&
       unit_image(target,&source->bitmap,inv,x0,y0,cost,work,control,e,&fast)) return fast;
    if(nearest_axis(target,source,inv,alpha,clip,mode,x0,y0,x1,y1,cost,work,control,e,&fast)) return fast;
    if(nearest_general(target,source,inv,alpha,clip,mode,x0,y0,x1,y1,cost,work,control,e,&fast)) return fast;
    if(source->interpolate && !source->mask && !source->has_matte && mode==EXR_BLEND_NORMAL && target->channels==4 &&
       bilinear_shear(target,&source->bitmap,inv,alpha,clip,x0,y0,x1,y1,cost,work,control,e,&fast)) return fast;
    if(source->interpolate && !source->mask && !source->has_matte && mode==EXR_BLEND_NORMAL && target->channels==4 &&
       bilinear_axis(target,&source->bitmap,inv,alpha,clip,x0,y0,x1,y1,cost,work,control,e,&fast)) return fast;
#if defined(__SSE2__) || defined(_M_X64)
#ifdef EXR_TURNED_IMAGE
    if(source->interpolate && !source->mask && !source->has_matte && mode==EXR_BLEND_NORMAL && alpha==1 &&
       target->channels==4 && turned_image(target,&source->bitmap,inv,clip,x0,y0,x1,y1,cost,work,control,e,&fast)) return fast;
#endif
    if(source->interpolate && source->mask && !source->mask->mask && !source->has_matte && mode==EXR_BLEND_NORMAL && target->channels==4 &&
       axis_paint(target,&source->bitmap,source->mask,source->mask_mode,inv,alpha,clip,x0,y0,x1,y1,cost,work,control,e,&fast)) return fast;
#endif
  }
#endif
  /* Bound the validation scan by the destination work. Endpoints ensure the
     separable index calculations stay finite throughout the rectangle. */
  const unsigned char *solid;
  if(!packed && paired_nearest && source->mask_mode==1 && !state && mode==EXR_BLEND_NORMAL && alpha==1 &&
     (!control || !control->cancelled) && m[1]==0 && m[2]==0 && x1>x0 && y1>y0 &&
     (size_t)source->bitmap.width*source->bitmap.height<=8*(size_t)(x1-x0)*(y1-y0) &&
     finite_axis(inv,x0,y0,x1,y1) && fegetround()==FE_TONEAREST &&
     (solid=solid_mask_color(&source->bitmap,&source->mask->bitmap))!=NULL) {
    int *columns=malloc(2*(size_t)(x1-x0)*sizeof(*columns));
    if(columns) {
      uint32_t color=((uint32_t)solid[0]<<24)|((uint32_t)solid[1]<<16)|((uint32_t)solid[2]<<8);
      exr_status status=solid_mask_blend(target,&source->mask->bitmap,inv,clip,x0,y0,x1,y1,columns,color,cover,cost,work,control,e);
      free(columns);
      return status;
    }
  }
#ifndef EXR_PROFILE_IMAGE
  /* The shape-aware path needs each tap's separate shape contribution. */
  if(paired_nearest && (source->mask_mode==1 || source->mask_mode==2) &&
     target->channels==4 && (!state || (!state->knockout && !state->shape)) && mode==EXR_BLEND_NORMAL && alpha==1 &&
     !inv[1] && !inv[2] && x0<x1 && y0<y1 && finite_axis(inv,x0,y0,x1,y1)) {
    int *columns=malloc((size_t)(x1-x0)*2*sizeof(*columns));
    if(columns) {
      exr_status status=mask_axis(target,source,inv,clip,x0,y0,x1,y1,columns,state,cost,work,control,e);
      free(columns);
      return status;
    }
  }
  /* A single texel makes alpha independent of the tap in every layer.
     Larger constant images can still round bilinear weights differently. */
  int single_ink=inks && !clip && !cover && x1-x0>=4 && state->isolated &&
    !state->pixels && !state->shape && !state->knockout && !state->soft_mask;
  for(i=0;single_ink && i<depth;i++)
    single_ink=layers[i]->bitmap.width==1 && layers[i]->bitmap.height==1;
  if(state && state->repeated_ink_rows) {
    /* A full-height flat image keeps the rows equal. */
    size_t charge=(size_t)(x1>x0 ? x1-x0 : 0)*cost;
    int shared=single_ink && !y0 && y1>0 && (unsigned)y1==target->height && (!control || !control->cancelled) &&
      fegetround()==FE_TONEAREST && exr_vector_work_fits(work,y1*charge);
    for(y=y0;shared && y<y1;y++) shared=full_ink_row(inv,x0,x1,y);
    if(shared) {
      double rgba[4];
      texture_sample(source,.5,.5,rgba,NULL,0);
      double a=rgba[3];
      if(!a || exr_flat_ink_run(target,x0,x1,0,inks->pixels,(a+a+a+a)*alpha/(4*255),mode,state)) {
        exr_vector_work(work,y1*charge);
        return exr_fail(e,EXR_OK,"");
      }
    }
  }
#endif
  exr_expand_ink_rows(target,state);
#ifdef EXR_SKEWED_IMAGE
  int skewed=source->interpolate && !source->mask && !inks && !state && !cover && mode==EXR_BLEND_NORMAL && alpha==1 &&
    target->channels==4 && source->bitmap.channels==4 && source->bitmap.width<=65536 && source->bitmap.height<=65536;
#endif
#ifdef EXR_PROFILE_IMAGE
  memset(&image_profile,0,sizeof(image_profile));
  unsigned long long loop_start=image_tick();
#endif
  for(y=y0;y<y1;y++) {
    if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
    if(!exr_vector_work(work,(size_t)(x1>x0 ? x1-x0 : 0)*cost)) return exr_fail(e,EXR_LIMIT,"Affine image work budget exceeded");
#ifndef EXR_PROFILE_IMAGE
    if(single_ink && fegetround()==FE_TONEAREST && full_ink_row(inv,x0,x1,y)) {
      /* As in ink_sample, texture_sample supplies the effective alpha.
         Accumulate the four samples before scaling, as in the pixel loop. */
      double rgba[4];
      texture_sample(source,.5,.5,rgba,NULL,0);
      double a=rgba[3];
      if(!a || exr_flat_ink_run(target,x0,x1,y,inks->pixels,(a+a+a+a)*alpha/(4*255),mode,state)) continue;
    }
#endif
    const unsigned char *mask_row=exr_clip_row(clip,(size_t)y);
    int columns[4];
    image_columns(inv,x0,x1,y,columns);
    for(x=columns[0];x<columns[1];x++) {
      double sums[5]={0},shape_sum=0; unsigned sx,sy,k,coverage=mask_row ? mask_row[x] : 255; uint32_t color=0;
      if(!coverage) continue;
#ifdef EXR_SKEWED_IMAGE
      if(skewed && coverage==255 && x>=columns[2] && x<columns[3]) {
        double px=x+inv[6]+.25,py=y+inv[7]+.25,w=source->bitmap.width,h=source->bitmap.height;
        double u=(inv[0]*px+inv[2]*py+inv[4])*w-.5,v=(inv[1]*px+inv[3]*py+inv[5])*h-.5;
        double ux=.5*inv[0]*w,uy=.5*inv[2]*w,vx=.5*inv[1]*h,vy=.5*inv[3]*h;
        const double pos[4][2]={{u,v},{u+ux,v+vx},{u+uy,v+vy},{u+ux+uy,v+vx+vy}};
        if(skewed_pixel(&source->bitmap,pos,target->pixels+(size_t)y*target->stride+4*(size_t)x)) continue;
      }
#endif
#if defined(EXR_PROFILE_IMAGE) && EXR_PROFILE_IMAGE == 1
      image_profile.active=(image_profile.pixels++ % 256)==0;
      image_profile.sampled+=image_profile.active;
#endif
      for(sy=0;sy<2;sy++) for(sx=0;sx<2;sx++) {
        double px=x+inv[6]+.25+.5*sx,py=y+inv[7]+.25+.5*sy,u=inv[0]*px+inv[2]*py+inv[4],v=inv[1]*px+inv[3]*py+inv[5],s[5],sample_shape;
        if(!isfinite(u) || !isfinite(v)) return exr_fail(e,EXR_LIMIT,"Affine image sample exceeds precision");
        if(image_outside(u) || image_outside(v)) continue;
        if(inks) ink_sample(source,inks,u,v,s,&sample_shape,state ? state->alpha_flags : 0);
        else if(paired_nearest) masked_nearest_sample(source,u,v,s,&sample_shape,state ? state->alpha_flags : 0);
#ifndef EXR_PROFILE_IMAGE
        else if(!source->mask) {
          sample(&source->bitmap,u,v,(int)source->interpolate,s);
          sample_shape=state && (state->alpha_flags&EXR_ALPHA_IMAGE_SHAPE) ? s[3]/255. : 1;
        }
#endif
        else texture_sample(source,u,v,s,&sample_shape,state ? state->alpha_flags : 0);
        shape_sum+=sample_shape;
        for(k=0;k<(inks ? 5u : 4u);k++) sums[k]+=s[k];
      }
      IMAGE_START(composite_start);
      if(state && (state->knockout || state->shape)) {
        double object_alpha,shape,source_alpha=sums[inks ? 4 : 3]/(4*255.);
        exr_pixel_alpha_shape(state,(size_t)x,(size_t)y,source_alpha,shape_sum/4,alpha,coverage,&object_alpha,&shape);
        if(!shape) continue;
        if(inks) {
          double cmyk[4];for(k=0;k<4;k++) cmyk[k]=source_alpha ? sums[k]/(255*sums[4]) : 0;
          exr_pixel_object_cmyk(target,x,y,cmyk,object_alpha,shape,mode,state);
        } else {
          if(source_alpha) for(k=0;k<3;k++) color|=image_byte(sums[k]/sums[3])<<(24-8*k);
          exr_pixel_object(target,x,y,color,object_alpha,shape,mode,state);
        }
        IMAGE_STOP(composite_start,3);
        continue;
      }
      if(inks) {
        double cmyk[4];if(!sums[4]) continue;
        for(k=0;k<4;k++) cmyk[k]=sums[k]/(255*sums[4]);
        exr_pixel_composite_cmyk(target,x,y,cmyk,sums[4]*alpha/(4*255),coverage,mode,state);continue;
      }
      if(!sums[3]) { IMAGE_STOP(composite_start,3); continue; }
      for(k=0;k<3;k++) color|=image_byte(sums[k]/sums[3])<<(24-8*k);
      color|=image_byte(sums[3]*alpha/4); if(state) exr_pixel_composite(target,x,y,color,coverage,mode,state);else if(mode==EXR_BLEND_NORMAL) exr_pixel(target,x,y,color,coverage);else exr_pixel_blend(target,x,y,color,coverage,mode);
      IMAGE_STOP(composite_start,3);
    }
  }
#ifdef EXR_PROFILE_IMAGE
  { unsigned long long elapsed=image_tick()-loop_start; LARGE_INTEGER frequency; const char *path=getenv("EXR_PROFILE_IMAGE_OUT");
    QueryPerformanceFrequency(&frequency);
#if EXR_PROFILE_IMAGE == 2
    for(y=y0;y<y1;y++) for(x=x0;x<x1;x++) if(!clip || exr_clip_row(clip,(size_t)y)[x]) image_profile.pixels++;
#endif
    if(path) { FILE *f=fopen(path,"a"); if(f) {
      fprintf(f,"%u,%u,%u,%u,%u,%u,%u,%u,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%.6f,%u,%u,%u,%u\n",target->width,source->bitmap.width,source->bitmap.height,source->interpolate,source->mask!=NULL,source->has_matte,state!=NULL,state ? state->depth : 0,image_profile.pixels,image_profile.sampled,image_profile.samples,image_profile.ticks[0],image_profile.ticks[1],image_profile.ticks[2],image_profile.ticks[3],elapsed,(unsigned long long)frequency.QuadPart,image_clock_overhead(),source->mask ? source->mask->interpolate : 0,source->mask ? source->mask->bitmap.width : 0,source->mask ? source->mask->bitmap.height : 0,(unsigned)mode);
      fclose(f);
    } }
  }
#endif
  return exr_fail(e,EXR_OK,"");
}
exr_status exr_vector_texture_blend(exr_bitmap *target,const exr_vector_texture *source,const double m[6],double alpha,
  const exr_bitmap *clip,exr_blend_mode mode,exr_composite_state *state,exr_raster_work *work,const exr_control *control,exr_error *e) {
  /* A caller-supplied bitmap has no recorded coverage bounds. */
  return exr_vector_texture_blend_inks(target,source,NULL,m,alpha,clip ? &(exr_clip_mask){
    .bitmap=*clip,.dirty_right=clip->width,.dirty_bottom=clip->height} : NULL,mode,state,NULL,0,NULL,work,control,e);
}
exr_status exr_vector_image(exr_bitmap *target,const exr_bitmap *source,const double m[6],double alpha,
                             int interpolate,const exr_bitmap *clip,exr_raster_work *work,const exr_control *control,exr_error *e) {
  exr_vector_texture texture={0}; if(source) texture.bitmap=*source; texture.interpolate=interpolate!=0;
  return exr_vector_texture_paint(target,&texture,m,alpha,clip,work,control,e);
}

exr_status exr_vector_texture_paint(exr_bitmap *target,const exr_vector_texture *source,const double matrix[6],double alpha,
  const exr_bitmap *clip,exr_raster_work *work,const exr_control *control,exr_error *error) {
  return exr_vector_texture_blend(target,source,matrix,alpha,clip,EXR_BLEND_NORMAL,NULL,work,control,error);
}
