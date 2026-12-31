/* SPDX-License-Identifier: MIT */
/* The feature macro must precede every system header: including <stdio.h>
   first fixes glibc's feature set and leaves clock_gettime undeclared. */
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdio.h>
#include "pdf_raster_internal.h"
#include "pdf_jpx_internal.h"
#include <errno.h>
#if defined(__GNUC__) && (defined(__x86_64__) || defined(_M_X64))
#include <tmmintrin.h>
__attribute__((target("ssse3")))
static void expand_rgb_row(unsigned char *dst,const unsigned char *src,unsigned width) {
  const __m128i shuffle=_mm_setr_epi8(0,1,2,-1,3,4,5,-1,6,7,8,-1,9,10,11,-1);
  const __m128i alpha=_mm_set1_epi32((int)0xff000000u);
  unsigned x=0;
  while(x+10<=width) {
    __m128i a=_mm_loadu_si128((const __m128i *)src);
    __m128i b=_mm_loadu_si128((const __m128i *)(src+12));
    _mm_storeu_si128((__m128i *)dst,_mm_or_si128(_mm_shuffle_epi8(a,shuffle),alpha));
    _mm_storeu_si128((__m128i *)(dst+16),_mm_or_si128(_mm_shuffle_epi8(b,shuffle),alpha));
    src+=24;dst+=32;x+=8;
  }
  for(;x<width;x++,src+=3,dst+=4) {
    dst[0]=src[0];dst[1]=src[1];dst[2]=src[2];dst[3]=255;
  }
}
__attribute__((target("ssse3")))
static void expand_gray_row(unsigned char *dst,const unsigned char *src,unsigned width) {
  const __m128i shuffle=_mm_setr_epi8(0,0,0,-1,1,1,1,-1,2,2,2,-1,3,3,3,-1);
  const __m128i alpha=_mm_set1_epi32((int)0xff000000u);
  unsigned x=0;
  for(;x+4<=width;x+=4,src+=4,dst+=16) {
    unsigned raw=0;
    memcpy(&raw,src,4);
    __m128i v=_mm_cvtsi32_si128((int)raw);
    _mm_storeu_si128((__m128i *)dst,_mm_or_si128(_mm_shuffle_epi8(v,shuffle),alpha));
  }
  for(;x<width;x++,src++,dst+=4) {
    dst[0]=dst[1]=dst[2]=src[0];dst[3]=255;
  }
}
static int image_have_ssse3(void) {
  return __builtin_cpu_supports("ssse3") != 0;
}
#endif
typedef struct { exr_pdf_file *file; exr_error error; } image_reader;
typedef enum { IMAGE_SOURCE,IMAGE_DISPLAY,IMAGE_INKS,IMAGE_PREVIEW,IMAGE_TILE } image_target;
typedef enum { MASK_RGBA, MASK_GRAY_NEAREST, MASK_GRAY_BILINEAR } mask_storage;
static int display_target(image_target target) {
  return target==IMAGE_DISPLAY || target==IMAGE_PREVIEW || target==IMAGE_TILE;
}
typedef struct { unsigned width,height,oblique; } scan_size;
typedef struct { uint32_t active[16]; size_t depth,live; image_target target; scan_size scan; } image_chain;
/* All PDF-owned textures have this private header, including mask children. */
typedef struct { exr_vector_texture texture;size_t refs;unsigned uncacheable,uses_intent,bilevel,filtered; } pdf_texture;
static uint32_t get(image_reader *r,uint32_t dict,const char *key) {
  uint32_t id=EXR_PDF_NONE; if(r->error.code==EXR_OK) exr_pdf_resolve(r->file,exr_pdf_get(r->file,dict,key),&id,&r->error);
  if(id!=EXR_PDF_NONE && exr_pdf_value_at(r->file,id)->kind==EXR_PDF_NULL) id=EXR_PDF_NONE;
  return id;
}
static int integer(image_reader *r,uint32_t id,uint32_t *out) {
  const exr_pdf_value *v=exr_pdf_value_at(r->file,id);
  if(!v || v->kind!=EXR_PDF_INT || v->u.integer<0 || (uint64_t)v->u.integer>UINT32_MAX) return 0;
  *out=(uint32_t)v->u.integer; return 1;
}
static int image_boolean(image_reader *r,uint32_t id,int *out) {
  const exr_pdf_value *v=exr_pdf_value_at(r->file,id);
  if(!v) { *out=0; return 1; }
  if(v->kind!=EXR_PDF_BOOL) return 0;
  *out=v->u.integer!=0; return 1;
}
static uint32_t resolve(image_reader *r,uint32_t id) {
  uint32_t out=EXR_PDF_NONE; if(r->error.code==EXR_OK) exr_pdf_resolve(r->file,id,&out,&r->error); return out;
}
static unsigned sample_at(const unsigned char *bytes,size_t index,unsigned bits) {
  if(bits==8) return bytes[index];
  if(bits==16) return ((unsigned)bytes[index*2]<<8)|bytes[index*2+1];
  if(bits==4) return (bytes[index>>1]>>((1-(index&1))<<2))&0x0fu;
  if(bits==2) return (bytes[index>>2]>>((3-(index&3))<<1))&0x03u;
  return (bytes[index>>3]>>(7-(index&7)))&0x01u;
}
/* ISO 32000-1 Table 13. Adobe APP14 wins over DecodeParms, including an
   APP14 between SOF and SOS. JFIF and component names do not override PDF. */
static int jpeg_frame(image_reader *r,uint32_t parameters,const unsigned char *data,size_t size,
                      uint32_t width,uint32_t height,unsigned channels,exr_jpeg_transform *transform,int *ycck_preview) {
  size_t at=2;
  uint32_t id=get(r,parameters,"ColorTransform"),value=channels==3;
  int adobe=-1,frame=0;
  if(r->error.code!=EXR_OK) return 0;
  if(id!=EXR_PDF_NONE && (!integer(r,id,&value) || value>1)) {
    exr_fail(&r->error,EXR_FORMAT,"Invalid PDF JPEG ColorTransform");return 0;
  }
  if(size<4 || data[0]!=0xff || data[1]!=0xd8) return 0;
  while(at<size) {
    unsigned marker,length;
    if(data[at++]!=0xff) return 0;
    while(at<size && data[at]==0xff) at++;
    if(at==size) return 0;
    marker=data[at++];
    if(marker==0xd9 || !marker) return 0;
    if(marker==1 || (marker>=0xd0 && marker<=0xd8)) continue;
    if(size-at<2) return 0;
    length=((unsigned)data[at]<<8)|data[at+1];
    if(length<2 || length>size-at) return 0;
    if(marker==0xda) {
      if(!frame || (adobe>0 && !((channels==3 && adobe==1) || (channels==4 && adobe==2)))) return 0;
      /* Keep the existing display approximation limited to explicitly
         tagged YCCK. Other CMYK images need the document's ICC conversion. */
      if(ycck_preview) *ycck_preview=adobe==2 && id!=EXR_PDF_NONE && value==1;
      if(adobe>=0) value=adobe!=0;
      *transform=channels!=1 && value ? EXR_JPEG_YCC : EXR_JPEG_DIRECT;
      return 1;
    }
    if(marker==0xee && length>=14 && !memcmp(data+at+2,"Adobe",5)) adobe=data[at+13];
    if(marker==0xc0 || marker==0xc1 || marker==0xc2) {
      if(frame || length!=8+3*channels || data[at+2]!=8 || data[at+7]!=channels ||
         (((unsigned)data[at+3]<<8)|data[at+4])!=height || (((unsigned)data[at+5]<<8)|data[at+6])!=width) return 0;
      frame=1;
    }
    at+=length;
  }
  return 0;
}
/* Charge the full RGBA footprint even when an opaque preview can keep
   the original samples. The allocation never exceeds this amount. */
static size_t texture_charge(const exr_bitmap *b) {
  return (size_t)b->width*b->height*4;
}
static void release_texture(exr_vector_texture *texture,image_chain *chain) {
  if(!texture) return;
  if(--((pdf_texture *)texture)->refs) return;
  release_texture(texture->mask,chain);
  if(chain && texture->bitmap.pixels) chain->live-=texture_charge(&texture->bitmap);
  free(texture->bitmap.pixels); free(texture);
}
void exr_pdf_image_release(exr_vector_texture *texture) { release_texture(texture,NULL); }
/* Paint consumes the samples synchronously. Only recycle a private stencil
   while the file is live. Shared textures keep their pixels and ordinary
   releases never need to access the file. */
static int stencil_scratch(size_t bytes) {
  /* Leave tiny images to the stencil cache. A single return should
     occupy at most one sixteenth of the 64 MiB operation pool. */
  return bytes>=64u*1024 && bytes<=4u*1024*1024;
}
void exr_pdf_image_release_painted(exr_pdf_file *file,exr_vector_texture *texture) {
  pdf_texture *t=(pdf_texture *)texture;
  if(t && t->refs==1 && t->uncacheable==8 && !t->bilevel && !t->filtered) {
    size_t bytes=(size_t)texture->bitmap.stride*texture->bitmap.height;
    if(stencil_scratch(bytes)) {
      exr_buffer_put(exr_pdf_buffer_pool(file),texture->bitmap.pixels,bytes);
      texture->bitmap.pixels=NULL;
    }
  }
  exr_pdf_image_release(texture);
}
/* A matte also depends on the decoded soft-mask sample. Include that byte in
   the key or skip memoization if the full tuple cannot fit in 64 bits. */
typedef struct { uint64_t key; unsigned char valid,rgba[4],inks[4]; } pixel_memo;
typedef struct { unsigned char *pixel; pixel_memo *slot; uint64_t key; } pending_pixel;
enum { MEMO_BITS=10, RGB_MEMO_BITS=18, CMYK_MEMO_BITS=16 };
static size_t memo_index(uint64_t packed,unsigned memo_bits) {
  return (size_t)(((packed^(packed>>32))*UINT64_C(0x9E3779B97F4A7C15))>>(64-memo_bits));
}
static pixel_memo *memo_slot(pixel_memo *memo,uint64_t packed,unsigned memo_bits) {
  return memo+memo_index(packed,memo_bits);
}
/* RGB keys reserve a tag bit. CMYK needs all 32 bits, so its separate
   table uses the output alpha as a valid bit instead. */
typedef struct { uint32_t key;unsigned char rgba[4]; } rgb_memo;
/* JPEG samples are converted in place. Eight identical pixels can share a
   hit in the committed table. Leave misses in their normal batch so that
   pending conversions, collision order and work charges stay the same. */
static inline int uniform_rgb_hit(unsigned char *p,const rgb_memo *memo,unsigned bits) {
  uint32_t first,second,color;
  memcpy(&first,p,4); memcpy(&second,p+4,4);
  if(first!=second) return 0;
  uint64_t pair[4];
  memcpy(pair,p,sizeof(pair));
  if((pair[0]^pair[1])|(pair[0]^pair[2])|(pair[0]^pair[3])) return 0;
  uint32_t key=(uint32_t)p[0]<<16|(uint32_t)p[1]<<8|p[2];
  const rgb_memo *entry=memo+memo_index(key,bits);
  if(entry->key!=(key|0x1000000u)) return 0;
  memcpy(&color,entry->rgba,4);
  if(color!=first) {
    uint32_t fill[8]={color,color,color,color,color,color,color,color};
    memcpy(p,fill,sizeof(fill));
  }
  return 1;
}
/* Screen preview for untagged DeviceCMYK samples. The input is ink
   coverage after Decode, at the source precision. Quadratic coefficients
   rounded from PDF.js DeviceCmykCS (Mozilla, Apache-2.0, licenses/pdfjs.txt).
   Keep this separate from profile conversion and native separations. */
static void display_cmyk(const double *values,unsigned char *pixel) {
  static const double model[3][14]={
    {-285.23310,-5.49700,17.51193,-189.48181, -4.38733,1.71498,-2.52173,-21.86122,
     54.48615,18.82291,212.25662,-5.60967,-17.87387,-21.24892},
    {-79.29708,-190.94533,-24.86742,-187.80454, 8.84104,-15.31036,4.44434,-20.73733,
     60.11803,6.87143,31.15910,17.57525,131.35251,9.86329},
    {-14.18358,-112.23884,-193.58209,-180.12614, .88425,10.49593,.03296,-22.33817,
     8.07868,30.89978,-.23883,63.02378,50.60696,115.60384}
  };
  double c=fmax(0,fmin(1,values[0])),m=fmax(0,fmin(1,values[1]));
  double y=fmax(0,fmin(1,values[2])),k=fmax(0,fmin(1,values[3]));
  for(unsigned i=0;i<3;i++) {
    const double *a=model[i];
    double v=255+c*(a[0]+a[4]*c+a[8]*m+a[9]*y+a[10]*k)+m*(a[1]+a[5]*m+a[11]*y+a[12]*k)
                +y*(a[2]+a[6]*y+a[13]*k)+k*(a[3]+a[7]*k);
    pixel[i]=(unsigned char)floor(fmax(0,fmin(255,v))+.5);
  }
  pixel[3]=255;
}
static void unblend_matte(double *values,unsigned channels,const double *matte,unsigned alpha) {
  double a=alpha/255.;
  for(unsigned k=0;k<channels;k++) values[k]=a>0 ? fmax(0,fmin(1,matte[k]+(values[k]-matte[k])/a)) : 0;
}
/* This cache is local to one image with a fixed Decode, profile and intent.
   Do not disturb the primary table. Its misses still determine batch order,
   work charges and cancellation checks. Keep one real transform per batch. */
static int cached_cmyk_batch(const exr_pdf_colorspace *space,const double *values,const pending_pixel *pending,
                             size_t count,rgb_memo *cache,unsigned char *pixels,unsigned intent,
                             exr_error *error,exr_status *status) {
  double inputs[EXR_PDF_COLOR_BATCH*4];
  unsigned char source[EXR_PDF_COLOR_BATCH],converted[EXR_PDF_COLOR_BATCH*3];
  size_t n=0;
  for(size_t i=0;i<count;i++) {
    uint32_t key=(uint32_t)pending[i].key;
    const rgb_memo *entry=cache+memo_index(key,CMYK_MEMO_BITS);
    if(i && entry->rgba[3] && entry->key==key) {
      memcpy(pixels+3*i,entry->rgba,3);
      source[i]=EXR_PDF_COLOR_BATCH;
    } else if(i && pending[i-1].key==key && source[i-1]<EXR_PDF_COLOR_BATCH) {
      source[i]=source[i-1];
    } else {
      memcpy(inputs+4*n,values+4*i,4*sizeof(double));
      source[i]=(unsigned char)n++;
    }
  }
  if(!exr_pdf_colorspace_display_batch_u8(space,inputs,n,converted,intent,error,status)) return 0;
  if(*status==EXR_OK) for(size_t i=0;i<count;i++) if(source[i]<EXR_PDF_COLOR_BATCH) {
    uint32_t key=(uint32_t)pending[i].key;
    rgb_memo *entry=cache+memo_index(key,CMYK_MEMO_BITS);
    memcpy(pixels+3*i,converted+3*source[i],3);
    entry->key=key;
    memcpy(entry->rgba,pixels+3*i,3);entry->rgba[3]=255;
  }
  return 1;
}
static exr_status convert_color_row(const exr_pdf_colorspace *space,const unsigned char *samples,unsigned char *pixels,
  const unsigned char *mask,const double *matte,
  size_t width,unsigned channels,unsigned bits,const double *decode,unsigned intent,void *slots,unsigned memo_bits,
  rgb_memo *cmyk,int *unchanged,const exr_rgb8_levels *levels,exr_raster_work *work,exr_error *error) {
  double values[EXR_PDF_COLOR_BATCH*4],rgb[EXR_PDF_COLOR_BATCH*3];
  pending_pixel pending[EXR_PDF_COLOR_BATCH];
  size_t x=0,conversion=exr_pdf_colorspace_cost(space)-channels;
  rgb_memo *compact=channels==3 && bits==8 && !mask ? slots : NULL;
  pixel_memo *memo=compact ? NULL : slots;
  /* Charge every sample and every pending miss in the original order.
     Equal pending RGB keys share the transform result, but keep their
     own charge and table write. A hit cannot change that table. */
  if(!exr_vector_work(work,width*channels))
    return exr_fail(error,EXR_LIMIT,"PDF image sample/function work exceeds budget");
  while(x<width) {
    size_t count=0,i;
    _Static_assert(EXR_PDF_COLOR_BATCH<=UINT8_MAX,"Batch sentinel must fit a byte");
    unsigned char source[EXR_PDF_COLOR_BATCH],ready[EXR_PDF_COLOR_BATCH][3],raw_rgb[EXR_PDF_COLOR_BATCH*3];
    unsigned unique=0;
    if(compact) {
      if(!samples) for(;x+8<=width && count+8<=EXR_PDF_COLOR_BATCH;x+=8) {
        unsigned char *p0=pixels+x*4;
        if(uniform_rgb_hit(p0,compact,memo_bits)) continue;
        uint32_t keys[8],tags[8];
        rgb_memo *entries[8];
        for(unsigned m=0;m<8;m++) {
          const unsigned char *sm=p0+m*4;
          uint32_t key=(uint32_t)sm[0]<<16|(uint32_t)sm[1]<<8|sm[2];
          keys[m]=key;
          tags[m]=key|0x1000000u;
          entries[m]=compact+memo_index(key,memo_bits);
#if defined(__GNUC__) || defined(__clang__)
          __builtin_prefetch(entries[m],0,1);
#endif
        }
        for(unsigned m=0;m<8;m++) {
          unsigned char *p=p0+m*4;
          if(entries[m]->key==tags[m]) {
            memcpy(p,entries[m]->rgba,4);
            continue;
          }
          uint32_t key=keys[m];
          pending[count].pixel=p;pending[count].slot=NULL;pending[count].key=key;
          if(count && pending[count-1].key==key) {
            source[count]=source[count-1];
            if(source[count]==EXR_PDF_COLOR_BATCH) memcpy(ready[count],ready[count-1],3);
            count++;continue;
          }
          if(levels && count) {
            unsigned red=levels->byte[0][p[0]],green=levels->byte[1][p[1]],blue=levels->byte[2][p[2]];
            if((red|green|blue)<256) {
              ready[count][0]=(unsigned char)red;
              ready[count][1]=(unsigned char)green;
              ready[count][2]=(unsigned char)blue;
              source[count++]=EXR_PDF_COLOR_BATCH;continue;
            }
          }
          raw_rgb[unique*3]=p[0];raw_rgb[unique*3+1]=p[1];raw_rgb[unique*3+2]=p[2];
          source[count++]=(unsigned char)unique++;
        }
      }
      for(;x<width && count<EXR_PDF_COLOR_BATCH;x++) {
        unsigned char *p=pixels+x*4;
        const unsigned char *s=samples ? samples+3*x : p;
        unsigned char r0=s[0],g0=s[1],b0=s[2];
        uint32_t key=(uint32_t)r0<<16|(uint32_t)g0<<8|b0;
        rgb_memo *entry=compact+memo_index(key,memo_bits);
        if(entry->key==(key|0x1000000u)) {
          uint32_t color;
          memcpy(&color,entry->rgba,4);memcpy(p,&color,4);
          if(samples && x+1<width && r0==s[3] && g0==s[4] && b0==s[5]) {
            /* The current triplet is a committed hit. A 24-byte match
               at offset three extends it by exactly eight RGB pixels. */
            while(width-x>8 && !memcmp(s,s+3,24)) {
              uint32_t fill[8]={color,color,color,color,color,color,color,color};
              memcpy(pixels+4*(x+1),fill,sizeof(fill));
              x+=8;s+=24;
            }
            while(x+1<width && r0==s[3] && g0==s[4] && b0==s[5]) {
              memcpy(pixels+4*(++x),&color,4);s+=3;
            }
          }
          continue;
        }
        pending[count].pixel=p;pending[count].slot=NULL;pending[count].key=key;
        if(count && pending[count-1].key==key) {
          source[count]=source[count-1];
          if(source[count]==EXR_PDF_COLOR_BATCH) memcpy(ready[count],ready[count-1],3);
          count++;continue;
        }
        /* Keep the first conversion in every batch. This preserves
           transform availability, cancellation and the original charges. */
        if(levels && count) {
          unsigned red=levels->byte[0][r0],green=levels->byte[1][g0],blue=levels->byte[2][b0];
          if((red|green|blue)<256) {
            ready[count][0]=(unsigned char)red;
            ready[count][1]=(unsigned char)green;
            ready[count][2]=(unsigned char)blue;
            source[count++]=EXR_PDF_COLOR_BATCH;continue;
          }
        }
        raw_rgb[unique*3]=r0;raw_rgb[unique*3+1]=g0;raw_rgb[unique*3+2]=b0;
        source[count++]=(unsigned char)unique++;
      }
    } else for(;x<width && count<EXR_PDF_COLOR_BATCH;x++) {
      unsigned char *p=pixels+x*4;
      unsigned k,raws[4];uint64_t packed=0;pixel_memo *slot=NULL;
      /* Gray ICC planes have only 256 possible keys. Keep misses in the
         normal batch so pending conversions and their charges stay identical. */
      if(samples && memo && channels==1 && bits==8 && !mask) {
        packed=samples[x];
        slot=memo_slot(memo,packed,memo_bits);
        if(slot->valid && slot->key==packed) {
          uint32_t color;
          memcpy(&color,slot->rgba,4);memcpy(p,&color,4);
          while(x+1<width && samples[x+1]==packed) memcpy(pixels+4*(++x),&color,4);
          continue;
        }
        values[count]=decode[0]+(packed/255.)*(decode[1]-decode[0]);
        pending[count].pixel=p;pending[count].slot=slot;pending[count].key=packed;count++;
        continue;
      }
      for(k=0;k<channels;k++) raws[k]=samples ? sample_at(samples,x*channels+k,bits) : p[k];
      if(memo) {
        for(k=0;k<channels;k++) packed=(packed<<bits)|raws[k];
        if(mask) packed=mask[x*4] ? (packed<<8)|mask[x*4] : 0;
        slot=memo_slot(memo,packed,memo_bits);
        if(slot->valid && slot->key==packed) { memcpy(p,slot->rgba,4);continue; }
      }
      for(k=0;k<channels;k++) {
        double unit=(double)raws[k]/((1u<<bits)-1);
        values[count*channels+k]=decode[k*2]+unit*(decode[k*2+1]-decode[k*2]);
      }
      if(mask) unblend_matte(values+count*channels,channels,matte,mask[x*4]);
      pending[count].pixel=p;pending[count].slot=slot;pending[count].key=packed;count++;
    }
    if(count) {
      *unchanged=0;
      if(!exr_vector_work(work,count*conversion))
        return exr_fail(error,EXR_LIMIT,"PDF image sample/function work exceeds budget");
      unsigned char rgb_u8[EXR_PDF_COLOR_BATCH*3];
      exr_status status=EXR_OK;
      if(!compact && (cmyk ? cached_cmyk_batch(space,values,pending,count,cmyk,rgb_u8,intent,error,&status) :
                     exr_pdf_colorspace_display_batch_u8(space,values,count,rgb_u8,intent,error,&status))) {
        if(status!=EXR_OK) return status;
        for(i=0;i<count;i++) {
          unsigned char *p=pending[i].pixel;pixel_memo *slot=pending[i].slot;
          p[0]=rgb_u8[i*3]; p[1]=rgb_u8[i*3+1]; p[2]=rgb_u8[i*3+2]; p[3]=255;
          if(slot) { slot->key=pending[i].key;memcpy(slot->rgba,p,4);slot->valid=1; }
        }
        continue;
      }
      if(compact && unique && exr_pdf_colorspace_rgb8_batch_u8(space,decode,raw_rgb,unique,rgb_u8,intent,error,&status)) {
        if(status!=EXR_OK) return status;
        for(i=0;i<count;i++) {
          unsigned char *p=pending[i].pixel;size_t j=source[i];
          if(j==EXR_PDF_COLOR_BATCH) memcpy(p,ready[i],3);
          else { p[0]=rgb_u8[j*3]; p[1]=rgb_u8[j*3+1]; p[2]=rgb_u8[j*3+2]; }
          p[3]=255;
          uint32_t key=(uint32_t)pending[i].key;
          rgb_memo *entry=compact+memo_index(key,memo_bits);
          entry->key=key|0x1000000u;memcpy(entry->rgba,p,4);
        }
        continue;
      }
      if(compact && count<=EXR_PDF_COLOR_BATCH) for(i=0;i<unique;i++) for(unsigned k=0;k<3;k++)
        values[i*3+k]=decode[2*k]+(raw_rgb[i*3+k]/255.)*(decode[2*k+1]-decode[2*k]);
      status=exr_pdf_colorspace_rgb_batch(space,values,compact ? unique : count,rgb,intent,error);
      if(status!=EXR_OK) return status;
      for(i=0;i<count && i<EXR_PDF_COLOR_BATCH;i++) {
        unsigned char *p=pending[i].pixel;pixel_memo *slot=pending[i].slot;unsigned k;
        size_t j=compact ? source[i] : i;
        if(j==EXR_PDF_COLOR_BATCH) memcpy(p,ready[i],3);
        else for(k=0;k<3;k++) p[k]=(unsigned char)floor(rgb[j*3+k]*255+.5);
        p[3]=255;
        if(compact) {
          uint32_t key=(uint32_t)pending[i].key;
          rgb_memo *entry=compact+memo_index(key,memo_bits);
          entry->key=key|0x1000000u;memcpy(entry->rgba,p,4);
        } else if(slot) { slot->key=pending[i].key;memcpy(slot->rgba,p,4);slot->valid=1; }
      }
    }
  }
  return EXR_OK;
}
/* Bit population in a byte, shared by whole and partial spans. */
#define BYTE_POP4(n) n,n+1,n+1,n+2
#define BYTE_POP16(n) BYTE_POP4(n),BYTE_POP4(n+1),BYTE_POP4(n+1),BYTE_POP4(n+2)
#define BYTE_POP64(n) BYTE_POP16(n),BYTE_POP16(n+1),BYTE_POP16(n+1),BYTE_POP16(n+2)
static const unsigned char byte_ones[256]={
  BYTE_POP64(0),BYTE_POP64(1),BYTE_POP64(1),BYTE_POP64(2)
};
#undef BYTE_POP64
#undef BYTE_POP16
#undef BYTE_POP4
enum { SCAN_EDGE=2048 };
static uint32_t single_filter(image_reader *r,uint32_t image) {
  uint32_t filter=get(r,image,"Filter");
  const exr_pdf_value *entry=exr_pdf_value_at(r->file,filter);
  if(entry && entry->kind==EXR_PDF_ARRAY && entry->first!=EXR_PDF_NONE &&
     exr_pdf_value_at(r->file,entry->first)->next==EXR_PDF_NONE)
    return resolve(r,entry->first);
  return filter;
}
/* Keep the normal 1024-pixel policy for ordinary images. Larger display
   sizes can still integrate oversized 1-bit fax rows directly. These
   sources exceed the full display decoder's pixel cap. */
int exr_pdf_image_use_preview(exr_pdf_file *file,uint32_t image,const double m[6]) {
  double w=hypot(m[0],m[1]),h=hypot(m[2],m[3]);
  if(w<=1024 && h<=1024) return 1;
  if(!(w<=SCAN_EDGE && h<=SCAN_EDGE)) return 0;
  image_reader r={.file=file};
  uint32_t width,height,bits;
  image=resolve(&r,image);
  return integer(&r,get(&r,image,"BitsPerComponent"),&bits) && bits==1 &&
    integer(&r,get(&r,image,"Width"),&width) && integer(&r,get(&r,image,"Height"),&height) &&
    height && width>EXR_PDF_DISPLAY_PIXELS/height &&
    exr_pdf_name_is(file,single_filter(&r,image),"CCITTFaxDecode") &&
    exr_pdf_name_is(file,get(&r,image,"ColorSpace"),"DeviceGray");
}
/* Integrate packed one-bit samples directly into the preview. A source
   sample spans dst.width by dst.height integer units. Each output pixel
   covers exactly width*height units, including fractional source edges.
   Only a row of sums is live. No full-size RGBA scan is allocated. */
static exr_status scan_preview(const unsigned char *data,size_t stride,unsigned width,unsigned height,
  unsigned invert,exr_bitmap *dst,exr_raster_work *work,const exr_control *control,exr_error *e) {
  unsigned dw=dst->width,dh=dst->height,area=width*height,top=0;
  uint32_t sums[SCAN_EDGE];uint16_t weights[SCAN_EDGE];
  struct { uint16_t whole,shift,part; } columns[SCAN_EDGE];
  if(!dw || dw>SCAN_EDGE || !dh || dh>SCAN_EDGE)
    return exr_fail(e,EXR_LIMIT,"Invalid PDF scan preview dimensions");
  memset(sums,0,dw*sizeof(*sums));
  for(unsigned i=0;i<dw;i++) {
    unsigned boundary=(i+1)*width;
    unsigned end=boundary/dw;
    columns[i].whole=(uint16_t)(end>>3);columns[i].shift=(uint16_t)(7-(end&7));
    columns[i].part=(uint16_t)(boundary%dw);
  }
  unsigned char *pixel=dst->pixels;
  for(unsigned y=0;y<height;y++) {
    if(!(y&31) && exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
    /* Count whole bytes once. Only a boundary byte needs a partial
       population count, so work scales with packed bytes plus columns. */
    if(!exr_vector_work(work,stride+2*dw)) return exr_fail(e,EXR_LIMIT,"PDF scan preview work exceeds budget");
    const unsigned char *row=data+(size_t)y*stride;
    unsigned finish=top+dh>=height;
    unsigned weight=finish ? height-top : dh;
    if(!y || memcmp(row,row-stride,stride)) {
      /* At most 16,384 columns. Only complete source bytes contribute
         to the prefix and the last partial byte is read separately. */
      uint16_t prefix[2049];
      prefix[0]=0;
      unsigned full=width>>3,x=0;
      for(;x<full;x++) prefix[x+1]=(uint16_t)(prefix[x]+byte_ones[row[x]]);
      unsigned previous=0;
      for(unsigned i=0;i<dw;i++) {
        unsigned whole=columns[i].whole;
        unsigned boundary=whole<stride ? row[whole]>>columns[i].shift : 0;
        unsigned total=(prefix[whole]+byte_ones[boundary>>1])*dw+(boundary&1)*columns[i].part;
        weights[i]=(uint16_t)(total-previous);
        previous=total;
      }
    }
    for(unsigned i=0;i<dw;i++) sums[i]+=weights[i]*weight;
    if(finish) {
      for(unsigned i=0;i<dw;i++) {
        /* Weighting fits the source area. Scale in 64 bits for large scans. */
        unsigned count=invert ? area-sums[i] : sums[i];
        unsigned gray=count==area ? 255 : !count ? 0 : (unsigned)(((uint64_t)count*255u+area/2)/area);
        pixel[0]=pixel[1]=pixel[2]=(unsigned char)gray;pixel[3]=255;pixel+=4;
        sums[i]=weights[i]*(dh-weight);
      }
    }
    top+=dh;
    if(finish) top-=height;
  }
  return EXR_OK;
}
static exr_status decode_image(exr_pdf_file *file,uint32_t image,exr_pdf_file *resource_file,uint32_t resources,uint32_t color,
                                 unsigned intent,exr_vector_texture **out,exr_raster_work *work,const exr_control *control,exr_error *e,
                                 image_chain *chain,unsigned *kind,exr_bitmap *inks,mask_storage requested) {
  image_reader r={0}; uint32_t width,height,bits=1,id,filter=EXR_PDF_NONE,key[2*EXR_PDF_MAX_COLORANTS]={0}; unsigned channels=1,k,indexed=0,color_key=0;
  exr_pdf_image_buffer temporary={0};
  int stencil=0,interpolate=0; double decode[2*EXR_PDF_MAX_COLORANTS]={0,1}; exr_pdf_colorspace *space=NULL;
  const unsigned char *bytes=NULL; unsigned char *jpx_samples=NULL,*reduced=NULL; size_t size=0,row,y,x,owned=0,jpx_live=0,reduced_live=0; exr_raster_work local_work={0}; exr_bitmap bitmap={0}; exr_vector_texture *mask_texture=NULL; const exr_pdf_value *v;
  uint32_t mask=EXR_PDF_NONE; unsigned soft=0,entered=0,charged=0,matte=0,own_intent=0; double matte_rgb[4]={0};
  exr_pdf_jpx_alpha embedded={0};
  unsigned jpx_channels=0,jpx_bits=0;
  exr_pdf_stream_codec codec=EXR_PDF_STREAM_RAW; uint32_t parameters=EXR_PDF_NONE; pixel_memo *memo=NULL;
  rgb_memo *cmyk=NULL;
  size_t cmyk_live=0;
  if(out) *out=NULL;
  if(inks) memset(inks,0,sizeof(*inks));
  if(!file || !out) return exr_fail(e,EXR_ARGUMENT,"Missing PDF image input/output");
  r.file=file; if(!work) work=&local_work;
  if(exr_control_cancel(control,&r.error)!=EXR_OK) goto done;
  if(exr_pdf_resolve(file,image,&image,&r.error)!=EXR_OK) goto done;
  v=exr_pdf_value_at(file,image); if(!v || v->kind!=EXR_PDF_STREAM) goto invalid;
  if(chain->depth==16) { exr_fail(&r.error,EXR_LIMIT,"PDF image mask nesting exceeds 16"); goto done; }
  for(x=0;x<chain->depth;x++) if(chain->active[x]==image) goto invalid;
  chain->active[chain->depth++]=image; entered=1;
  if(!integer(&r,get(&r,image,"Width"),&width) || !integer(&r,get(&r,image,"Height"),&height) || !width || !height) goto invalid;
  int oversized=width>8192 || height>8192 || width>(size_t)16*1024*1024/height;
  int display=display_target(chain->target);
  int streamed=chain->target==IMAGE_PREVIEW || chain->target==IMAGE_TILE;
  size_t max_pixels=streamed ? EXR_PDF_STREAMED_PIXELS : EXR_PDF_DISPLAY_PIXELS;
  /* Only the compressed-domain path can preview a JPEG beyond the
     full sample limit. Never pass such a source to a pixel decoder. */
  int dc_preview=width>max_pixels/height;
  if(oversized && (!display || file!=resource_file || width>16384 || height>16384 ||
                   (dc_preview && (chain->target!=IMAGE_PREVIEW || chain->depth>2)))) {
    exr_fail(&r.error,EXR_LIMIT,"PDF image exceeds display or source limits"); goto done;
  }
  if(!image_boolean(&r,get(&r,image,"ImageMask"),&stencil) || !image_boolean(&r,get(&r,image,"Interpolate"),&interpolate)) goto invalid;
  id=get(&r,image,"SMaskInData");
  if(id!=EXR_PDF_NONE && (!integer(&r,id,&embedded.mode) || embedded.mode>2)) goto invalid;
  if(embedded.mode) {
    /* ISO 32000-1 7.4.9: one common opacity plane, no subsidiary SMask. */
    if(stencil || get(&r,image,"SMask")!=EXR_PDF_NONE || get(&r,image,"Mask")!=EXR_PDF_NONE) goto invalid;
    if(oversized) { exr_fail(&r.error,EXR_LIMIT,"PDF JPX image exceeds source limits");goto done; }
    if(exr_pdf_image_payload(file,image,&bytes,&size,&codec,&parameters,&r.error)!=EXR_OK) goto done;
    if(codec!=EXR_PDF_STREAM_JPX) goto invalid;
    if(get(&r,image,"ColorSpace")==EXR_PDF_NONE || get(&r,image,"BitsPerComponent")==EXR_PDF_NONE) {
      if(r.error.code!=EXR_OK || exr_pdf_jpx_defaults(bytes,size,&jpx_channels,&jpx_bits,control,&r.error)!=EXR_OK) goto done;
    }
  }
  id=get(&r,image,"BitsPerComponent");
  if(id==EXR_PDF_NONE && embedded.mode) bits=jpx_bits;
  else if((id!=EXR_PDF_NONE || !stencil) && !integer(&r,id,&bits)) goto invalid;
  if((stencil && bits!=1) || (bits!=1 && bits!=2 && bits!=4 && bits!=8 && bits!=16)) goto invalid;
  /* ISO 32000-1 8.6.5.8: an image may override the graphics-state intent. */
  if(chain->depth==1) { uint32_t ri=EXR_PDF_NONE;
    if(exr_pdf_resolve(file,exr_pdf_get(file,image,"Intent"),&ri,&r.error)!=EXR_OK) goto done;
    if(ri!=EXR_PDF_NONE && exr_pdf_value_at(file,ri)->kind!=EXR_PDF_NULL) {
      own_intent=1;
      const char *names[4]={"Perceptual","RelativeColorimetric","Saturation","AbsoluteColorimetric"}; unsigned n;int found=0;
      for(n=0;n<4;n++) if(exr_pdf_name_is(file,ri,names[n])) { intent=n;found=1;break; }
      if(!found) { exr_fail(&r.error,EXR_FORMAT,"Invalid PDF image rendering intent"); goto done; }
    }
  }
  id=get(&r,image,"ColorSpace");
  if(stencil) { if(id!=EXR_PDF_NONE) goto invalid; }
  else {
    /* A subsidiary soft mask supplies coverage, even under DefaultGray.
       Ignore its intent and keep its DeviceGray samples (Table 145). */
    uint32_t color_resources=chain->depth>1 && exr_pdf_name_is(file,id,"DeviceGray") ? EXR_PDF_NONE : resources;
    if(id==EXR_PDF_NONE && embedded.mode) {
      if(!jpx_channels) { exr_fail(&r.error,EXR_UNSUPPORTED,"Unsupported JP2 colour space");goto done; }
      if(exr_pdf_colorspace_jpx(jpx_channels,&space,&r.error)!=EXR_OK) goto done;
    } else if(exr_pdf_colorspace_open_image(file,id,resource_file,color_resources,intent,control,&space,&r.error)!=EXR_OK) goto done;
    channels=exr_pdf_colorspace_components(space); indexed=exr_pdf_colorspace_indexed(space);
    if(embedded.mode && (indexed || (channels!=1 && channels!=3 && channels!=4))) {
      exr_fail(&r.error,EXR_UNSUPPORTED,"Unsupported JPX opacity colour space");goto done;
    }
    exr_pdf_colorspace_ranges(space,decode);
    if(!channels || (indexed && bits==16)) { if(r.error.code==EXR_OK) exr_fail(&r.error,EXR_FORMAT,"Unsupported or invalid PDF image color space"); goto done; }
    if(indexed) decode[1]=(1u<<bits)-1;
  }
  mask=get(&r,image,"SMask");
  if(mask!=EXR_PDF_NONE && exr_pdf_name_is(file,mask,"None")) mask=EXR_PDF_NONE;
  if(mask!=EXR_PDF_NONE && exr_pdf_diag_skip(EXR_DIAG_SOFTMASK)) {
    soft=1;
    mask=EXR_PDF_NONE;
  }
  if(mask!=EXR_PDF_NONE) {
    if(stencil || exr_pdf_value_at(file,mask)->kind!=EXR_PDF_STREAM) goto invalid;
    soft=1;
  }
  if(mask!=EXR_PDF_NONE || embedded.mode==2) {
    uint32_t at;
    id=get(&r,embedded.mode==2 ? image : mask,"Matte");
    if(id!=EXR_PDF_NONE) {
      double values[4]={0};
      if(!exr_pdf_colorspace_device(space) && !exr_pdf_colorspace_substituted(space)) {
        exr_fail(&r.error,EXR_FORMAT,"PDF image matte colour space is unsupported"); goto done;
      }
      v=exr_pdf_value_at(file,id); if(v->kind!=EXR_PDF_ARRAY) goto invalid; at=v->first;
      for(k=0;k<channels;k++) {
        uint32_t value=resolve(&r,at); v=exr_pdf_value_at(file,value);
        if(!v || (v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL)) goto invalid;
        values[k]=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
        if(!isfinite(values[k]) || values[k]<0 || values[k]>1) goto invalid;
        at=exr_pdf_value_at(file,at)->next;
      }
      if(at!=EXR_PDF_NONE) goto invalid;
      if(embedded.mode==2) memcpy(embedded.matte,values,sizeof(values));
      else { memcpy(matte_rgb,values,sizeof(values));matte=1; }
    }
  }
  id=soft ? EXR_PDF_NONE : get(&r,image,"Mask");
  if(id!=EXR_PDF_NONE) {
    uint32_t at; v=exr_pdf_value_at(file,id); if(stencil) goto invalid;
    if(v->kind==EXR_PDF_STREAM) mask=id;
    else {
      if(v->kind!=EXR_PDF_ARRAY) goto invalid;
      at=v->first;
      for(k=0;k<2*channels;k++) {
        if(at==EXR_PDF_NONE || !integer(&r,resolve(&r,at),&key[k]) || key[k]>((1u<<bits)-1)) goto invalid;
        at=exr_pdf_value_at(file,at)->next;
      }
      if(at!=EXR_PDF_NONE) goto invalid;
      for(k=0;k<channels;k++) if(key[2*k]>key[2*k+1]) goto invalid;
      color_key=1;
    }
  }
  if(r.error.code!=EXR_OK) goto done;
  /* Large figures often share a page. When the destination is small,
     avoid retaining every full-resolution inflated stream in the parser. */
  filter=single_filter(&r,image);
  /* Beyond the full-sample cap allow only packed fax data or the
     compressed-run reducer. Neither allocates a full sample plane. */
  int fax=dc_preview && bits==1 && !stencil && !indexed && !color_key && !interpolate &&
    mask==EXR_PDF_NONE && exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_GRAY &&
    exr_pdf_name_is(file,filter,"CCITTFaxDecode");
  int run_preview=dc_preview && bits==8 && !stencil && !indexed && !color_key && !matte &&
    (mask==EXR_PDF_NONE || soft) && exr_pdf_name_is(file,filter,"FlateDecode") &&
    get(&r,image,"DecodeParms")==EXR_PDF_NONE &&
    (exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_GRAY || exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_RGB);
  if(fax || run_preview) dc_preview=0;
  int dc_gray=dc_preview && channels==1 && exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_GRAY;
  if(dc_preview && (stencil || indexed || color_key || matte || mask!=EXR_PDF_NONE ||
     bits!=8 || (!dc_gray && (channels!=3 || exr_pdf_colorspace_device(space)!=EXR_PDF_DEVICE_RGB)) ||
     !exr_pdf_name_is(file,filter,"DCTDecode"))) {
    exr_fail(&r.error,EXR_LIMIT,"PDF image exceeds display or source limits"); goto done;
  }
  int palette_rgb=oversized && indexed && bits==8 && !matte && (mask==EXR_PDF_NONE || soft) &&
    exr_pdf_name_is(file,filter,"FlateDecode") && get(&r,image,"Decode")==EXR_PDF_NONE;
  int small_view=chain->target==IMAGE_PREVIEW && file==resource_file &&
    (size_t)width*height>=8*1024*1024 && bits==8 && !stencil && !indexed && !color_key && !matte &&
    (mask==EXR_PDF_NONE || soft) && (exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_RGB ||
      (chain->depth>1 && exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_GRAY)) &&
    exr_pdf_name_is(file,filter,"FlateDecode") && get(&r,image,"DecodeParms")==EXR_PDF_NONE;
  if(r.error.code!=EXR_OK) goto done;
  int packed_scan=oversized && chain->target==IMAGE_PREVIEW &&
    (chain->depth==1 || (chain->depth==2 && (stencil || exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_GRAY))) &&
    bits==1 && !interpolate && !color_key && mask==EXR_PDF_NONE &&
    (stencil || indexed || exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_GRAY) &&
    chain->scan.width && chain->scan.height && width*2>=3*chain->scan.width && height*2>=3*chain->scan.height &&
    (exr_pdf_name_is(file,filter,"JBIG2Decode") || exr_pdf_name_is(file,filter,"CCITTFaxDecode") ||
     exr_pdf_name_is(file,filter,"FlateDecode"));
  if((oversized && !packed_scan) || small_view) {
    if(fax) { exr_fail(&r.error,EXR_LIMIT,"Oversized fax requires packed preview");goto done; }
    /* Average continuous samples before conversion. Indexed, stencil,
       colour-key and premultiplied samples need different filters. */
    exr_pdf_color_space device=exr_pdf_colorspace_device(space);
    if(stencil || ((indexed || color_key) && !palette_rgb) || matte || bits!=8 || (mask!=EXR_PDF_NONE && !soft) ||
       (!palette_rgb && device!=EXR_PDF_DEVICE_GRAY && device!=EXR_PDF_DEVICE_RGB &&
        !((channels==1 || channels==3) && exr_pdf_colorspace_can_batch(space)))) {
      exr_fail(&r.error,EXR_LIMIT,"Oversized PDF image requires 8-bit gray or RGB samples"); goto done;
    }
    int dct_reduce=oversized && !small_view && (dc_gray || (channels==3 && device==EXR_PDF_DEVICE_RGB)) &&
      (exr_pdf_name_is(file,filter,"DCTDecode") || exr_pdf_name_is(file,filter,"DCT"));
    if(dct_reduce) {
      exr_pdf_stream_codec jpeg_codec=EXR_PDF_STREAM_RAW;
      uint32_t jpeg_parameters=EXR_PDF_NONE,expected_w,expected_h;
      exr_jpeg_transform transform;
      unsigned step; uint64_t rw64,rh64; size_t reduced_size,reduced_work;
      if(exr_pdf_image_payload(file,image,&bytes,&size,&jpeg_codec,&jpeg_parameters,&r.error)!=EXR_OK) goto done;
      if(jpeg_codec!=EXR_PDF_STREAM_JPEG) goto invalid;
      if(!jpeg_frame(&r,jpeg_parameters,bytes,size,width,height,channels,&transform,NULL)) goto invalid;
      step=dc_preview ? 8 : exr_pdf_reduce_step(width,height,chain->target==IMAGE_TILE);
      rw64=((uint64_t)width+step-1)/step; rh64=((uint64_t)height+step-1)/step;
      if(!rw64 || !rh64 || rw64*rh64>(uint64_t)2048*2048 || rw64*rh64*channels>(uint64_t)SIZE_MAX) {
        exr_fail(&r.error,EXR_LIMIT,"Reduced PDF JPEG exceeds display limits"); goto done;
      }
      expected_w=(uint32_t)rw64; expected_h=(uint32_t)rh64;
      reduced_size=(size_t)expected_w*expected_h*channels;
      /* Six 8x8 coefficient blocks per 4:2:0 MCU, including edge padding. */
      reduced_work=dc_gray ? (size_t)expected_w*expected_h*64 :
        dc_preview ? (size_t)((width+15)/16)*((height+15)/16)*6*64 : (size_t)width*height;
      if(exr_pdf_reduce_room(file,size,reduced_work,reduced_size,&r.error)!=EXR_OK) goto done;
      if(chain->live>(size_t)128*1024*1024 || reduced_size>(size_t)128*1024*1024-chain->live) {
        exr_fail(&r.error,EXR_LIMIT,"PDF reduced JPEG samples exceed image-chain budget"); goto done;
      }
      chain->live+=reduced_size; reduced_live=reduced_size;
      {
        unsigned char *jpeg_reduced=NULL; uint32_t out_w=0,out_h=0;
        if(dc_preview) {
          if(exr_pdf_jpeg_dc_preview(bytes,size,width,height,channels,transform,control,&jpeg_reduced,&r.error)!=EXR_OK) goto done;
          out_w=expected_w; out_h=expected_h;
        } else if(exr_pdf_jpeg_reduce_rgb(bytes,size,width,height,step,transform,control,
             &jpeg_reduced,&out_w,&out_h,&r.error)!=EXR_OK) goto done;
        if(out_w!=expected_w || out_h!=expected_h) { free(jpeg_reduced); goto invalid; }
        free(reduced); reduced=jpeg_reduced;
        width=out_w; height=out_h; bytes=reduced; size=reduced_size;
        codec=EXR_PDF_STREAM_RAW; parameters=EXR_PDF_NONE;
      }
    } else {
      /* Look up colors before averaging. Palette indices are not intensities. */
      unsigned char palette[4*256];
      if(palette_rgb) {
        if(exr_pdf_colorspace_prepare_image(space,resource_file,control,&r.error)!=EXR_OK) goto done;
        for(unsigned i=0;i<256;i++) {
          double index=i,rgb[3];
          if(exr_pdf_colorspace_rgb_intent(space,&index,rgb,intent,&r.error)!=EXR_OK) goto done;
          for(k=0;k<3;k++) palette[4*i+k]=(unsigned char)floor(255*rgb[k]+.5);
          palette[4*i+3]=color_key && key[0]<=i && i<=key[1] ? 0 : 255;
        }
      }
      if(exr_pdf_reduce_flate(file,image,&width,&height,channels,chain->target==IMAGE_TILE,
                              palette_rgb ? palette : NULL,&reduced,&r.error)!=EXR_OK) goto done;
      if(palette_rgb) channels=4;
      bytes=reduced; size=(size_t)width*height*channels;
    }
  } else if((chain->target==IMAGE_PREVIEW || chain->target==IMAGE_DISPLAY) &&
            exr_pdf_name_is(file,filter,"FlateDecode")) {
    size_t hint=bits==8 && channels<=3 ? (size_t)width*height*channels : 0;
    if(exr_pdf_preview_payload(file,image,hint,&bytes,&size,&codec,&parameters,&temporary,&r.error)!=EXR_OK) goto done;
  } else if(!embedded.mode && exr_pdf_image_payload(file,image,&bytes,&size,&codec,&parameters,&r.error)!=EXR_OK) goto done;
  /* PDF 1.7 sections 3.3.8/4.8.4: non-mask JPX ignores Decode, including Indexed. */
  id=codec==EXR_PDF_STREAM_JPX && !stencil ? EXR_PDF_NONE : get(&r,image,"Decode");
  if(id!=EXR_PDF_NONE) {
    uint32_t at; v=exr_pdf_value_at(file,id); if(v->kind!=EXR_PDF_ARRAY) goto invalid; at=v->first;
    for(k=0;k<2*channels;k++) {
      uint32_t value; if(at==EXR_PDF_NONE || exr_pdf_resolve(file,at,&value,&r.error)!=EXR_OK) goto invalid;
      v=exr_pdf_value_at(file,value); if(!v || (v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL)) goto invalid;
      decode[k]=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
      if(!isfinite(decode[k]) || fabs(decode[k])>1e7) goto invalid;
      at=exr_pdf_value_at(file,at)->next;
    }
    if(at!=EXR_PDF_NONE) goto invalid;
  }
  if(stencil && !((decode[0]==0 && decode[1]==1) || (decode[0]==1 && decode[1]==0))) goto invalid;
  if(r.error.code!=EXR_OK) goto done;
  row=((size_t)width*channels*bits+7)/8;
  if(packed_scan && (codec!=EXR_PDF_STREAM_RAW ||
       !((decode[0]==0 && decode[1]==1) || (decode[0]==1 && decode[1]==0)))) goto invalid;
  owned=packed_scan ? (size_t)chain->scan.width*chain->scan.height*4 : (size_t)width*height*4;
  if(inks && exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_CMYK) owned*=2;
  if(owned>(size_t)128*1024*1024-chain->live) { exr_fail(&r.error,EXR_LIMIT,"PDF image/mask pixels exceed 128 MiB"); goto done; }
  chain->live+=owned; charged=1;
  if(codec==EXR_PDF_STREAM_JPX) {
    size_t decoded_size=0,planes,total,opacity=embedded.mode ? (size_t)width*height : 0;
    unsigned count=channels+(embedded.mode!=0);
    exr_status status;
    if(stencil) goto invalid;
    if((size_t)width*height>((size_t)64*1024*1024)/sizeof(int32_t)/count) {
      exr_fail(&r.error,EXR_LIMIT,"PDF JPX component planes exceed workspace budget");goto done;
    }
    planes=(size_t)width*height*count*sizeof(int32_t);
    total=row*height+opacity;
    if(total>(size_t)64*1024*1024-planes || planes+total>(size_t)128*1024*1024-chain->live) {
      exr_fail(&r.error,EXR_LIMIT,"PDF JPX samples exceed payload or image-chain budget");goto done;
    }
    if(opacity && !exr_vector_work(work,opacity*(embedded.mode==2 ? channels+1 : 1))) {
      exr_fail(&r.error,EXR_LIMIT,"PDF JPX opacity work exceeds budget");goto done;
    }
    jpx_live=planes+total;chain->live+=jpx_live;
    status=exr_pdf_jpx_decode(bytes,size,width,height,channels,bits,(int)indexed,
                              embedded.mode ? &embedded : NULL,control,&jpx_samples,&decoded_size,&r.error);
    if(status!=EXR_OK) { if(r.error.code==EXR_OK) r.error.code=status;goto done; }
    if(decoded_size!=total) goto invalid;
    /* The adapter has destroyed its component planes before handing off bytes. */
    chain->live-=planes;jpx_live-=planes;
    bytes=jpx_samples;size=decoded_size-opacity;
  }
  if(inks && exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_CMYK) {
    inks->width=width;inks->height=height;inks->stride=width*4;inks->channels=4;
    inks->pixels=malloc((size_t)inks->stride*height);
    if(!inks->pixels) { exr_fail(&r.error,EXR_MEMORY,"PDF native ink allocation failed");goto done; }
  }
  int ycck_preview=0,bilevel=0,filtered=0,packed=0,transfer=0;
  mask_storage child=MASK_RGBA;
  exr_pdf_color_space dev_space=exr_pdf_colorspace_device(space);
  int device_8bit=bits==8 && !stencil && !color_key &&
    (dev_space==EXR_PDF_DEVICE_GRAY || dev_space==EXR_PDF_DEVICE_RGB);
  int identity=device_8bit;
  for(k=0;identity && k<channels;k++) if(decode[k*2]!=0 || decode[k*2+1]!=1) identity=0;
  if(codec==EXR_PDF_STREAM_JPEG) {
    exr_status status;
    exr_jpeg_transform transform;
    if(stencil || indexed || bits!=8 || (channels!=1 && channels!=3 && channels!=4)) goto invalid;
    if(!jpeg_frame(&r,parameters,bytes,size,width,height,channels,&transform,
                   chain->target==IMAGE_PREVIEW ? &ycck_preview : NULL)) goto invalid;
    status=channels==1 ? exr_image_decode_control(bytes,size,control,&bitmap,&r.error) :
      exr_pdf_jpeg_decode(bytes,size,channels,transform,control,&bitmap,&r.error);
    if(status!=EXR_OK) { if(r.error.code==EXR_OK) r.error.code=status; goto done; }
    if(bitmap.width!=width || bitmap.height!=height) goto invalid;
  } else {
    if(row>SIZE_MAX/height || size<row*height) goto invalid;
    /* Some writers include a final LF after the complete raster, even
       when compressing the samples. Never consume it as a sample. */
    int raster_lf=(stencil || bits==8) && codec==EXR_PDF_STREAM_RAW && size-row*height==1 &&
      bytes[size-1]=='\n' && (filter==EXR_PDF_NONE || exr_pdf_name_is(file,filter,"FlateDecode"));
    if(size!=row*height && !raster_lf) {
      /* Short gray scan pads and final RGB blocks aligned to 16 pixels
         are accepted only with an all-zero tail. */
      size_t tail=size-row*height;
      int gray=bits==1 && tail<=16 && exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_GRAY;
      int rgb=bits==8 && tail<48 && !(size%48) && exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_RGB;
      if((!gray && !rgb) || codec!=EXR_PDF_STREAM_RAW || stencil ||
         !exr_pdf_name_is(file,get(&r,image,"Filter"),"FlateDecode")) goto invalid;
      for(size_t i=row*height;i<size;i++) if(bytes[i]) goto invalid;
    }
    bilevel=packed_scan || (chain->target==IMAGE_PREVIEW && chain->depth==1 && codec==EXR_PDF_STREAM_RAW &&
      bits==1 && !stencil && !interpolate && !color_key && mask==EXR_PDF_NONE &&
      exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_GRAY &&
      ((decode[0]==0 && decode[1]==1) || (decode[0]==1 && decode[1]==0)));
    filtered=bilevel && (!chain->scan.oblique || packed_scan) && chain->scan.width && chain->scan.height &&
      width*2>=3*chain->scan.width && height*2>=3*chain->scan.height;
    bitmap.width=filtered ? chain->scan.width : width;
    bitmap.height=filtered ? chain->scan.height : height;
    /* Even when color conversion or interpolation needs RGBA, a small
       preview can sample an independent gray mask directly. Require
       matching sampling modes and keep the full mask for matte removal. */
    int minified=chain->target==IMAGE_PREVIEW && !indexed &&
      codec==EXR_PDF_STREAM_RAW && !reduced && !inks && !filtered &&
      (size_t)width*height>=65536 && chain->scan.width && chain->scan.height &&
      (size_t)width*height>8*(size_t)chain->scan.width*chain->scan.height;
    if(minified && chain->depth==1 && soft) {
      packed=identity && !interpolate && (channels==1 || channels==3);
      if(packed) child=MASK_GRAY_NEAREST;
      else if(!matte && !color_key && !stencil && bits==8 && channels==3)
        child=interpolate ? MASK_GRAY_BILINEAR : MASK_GRAY_NEAREST;
    } else if(minified && chain->depth==2 && identity && channels==1 && mask==EXR_PDF_NONE) {
      packed=requested==(interpolate ? MASK_GRAY_BILINEAR : MASK_GRAY_NEAREST);
    }
    bitmap.channels=4;bitmap.stride=bitmap.width*4;
    if(palette_rgb) { bitmap.pixels=reduced; reduced=NULL; }
  }
  if(mask!=EXR_PDF_NONE) {
    unsigned mask_kind=0;
    if(decode_image(file,mask,resource_file,resources,0xffffffff,intent,&mask_texture,work,control,&r.error,chain,&mask_kind,NULL,child)!=EXR_OK) goto done;
    if((soft && mask_kind!=1) || (!soft && mask_kind!=0)) goto invalid;
  }
  if(matte && (!mask_texture || mask_texture->bitmap.width!=width || mask_texture->bitmap.height!=height || mask_texture->mask)) goto invalid;
  /* A matte is removed at source resolution before interpolation. Only
     defer it when both layers use the same nearest-neighbour address. */
  if(packed && matte && mask_texture->interpolate) packed=0;
  if(!bitmap.pixels) {
    transfer=packed && temporary.data && temporary.data==bytes &&
      temporary.capacity>=row*height && temporary.capacity<=owned;
    if(packed) { bitmap.channels=channels;bitmap.stride=bitmap.width*channels; }
    if(!transfer) {
      size_t bytes_needed=(size_t)bitmap.stride*bitmap.height;
      bitmap.pixels=stencil && !filtered && stencil_scratch(bytes_needed) ?
        exr_buffer_take(exr_pdf_buffer_pool(file),bytes_needed,0) : malloc(bytes_needed);
      if(!bitmap.pixels) { exr_fail(&r.error,EXR_MEMORY,"PDF image pixel allocation failed"); goto done; }
    }
  }
  if(palette_rgb) {
    if(!exr_vector_work(work,(size_t)width*height*exr_pdf_colorspace_cost(space))) {
      exr_fail(&r.error,EXR_LIMIT,"PDF palette image work exceeds budget"); goto done;
    }
  } else if(filtered) {
    if(scan_preview(bytes,row,width,height,decode[0]==1,&bitmap,work,control,&r.error)!=EXR_OK) goto done;
    /* The filtered sample is coverage. Keep stencil paint unassociated
       and interpolate actual palette colors for two-color scans. */
    if(stencil || indexed) {
      unsigned char palette[2][3];
      if(indexed) {
        if(exr_pdf_colorspace_prepare_image(space,resource_file,control,&r.error)!=EXR_OK) goto done;
        for(unsigned i=0;i<2;i++) {
          double index=i,rgb[3];
          if(exr_pdf_colorspace_rgb_intent(space,&index,rgb,intent,&r.error)!=EXR_OK) goto done;
          for(k=0;k<3;k++) palette[i][k]=(unsigned char)floor(255*rgb[k]+.5);
        }
      }
      for(y=0;y<bitmap.height;y++) {
        unsigned char *p=bitmap.pixels+y*bitmap.stride;
        if(exr_control_cancel(control,&r.error)!=EXR_OK) goto done;
        if(!exr_vector_work(work,bitmap.width)) { exr_fail(&r.error,EXR_LIMIT,"PDF scan color work exceeds budget"); goto done; }
        for(x=0;x<bitmap.width;x++,p+=4) {
          unsigned t=p[0];
          if(stencil) {
            p[0]=(unsigned char)(color>>24); p[1]=(unsigned char)(color>>16);
            p[2]=(unsigned char)(color>>8); p[3]=(unsigned char)(255-t);
          } else for(k=0;k<3;k++)
            p[k]=(unsigned char)(((255-t)*palette[0][k]+t*palette[1][k]+127)/255);
        }
      }
    }
  } else {
    int jpeg=codec==EXR_PDF_STREAM_JPEG;
    int jpeg_rgba=jpeg && identity && !matte;
    int preview=display && chain->depth==1 && dev_space==EXR_PDF_DEVICE_CMYK &&
      ((codec==EXR_PDF_STREAM_RAW && !own_intent && !mask_texture) || (ycck_preview && !matte)) &&
      intent==1 && !color_key;
    if(!preview && exr_pdf_colorspace_prepare_image(space,resource_file,control,&r.error)!=EXR_OK) goto done;
    size_t row_cost=(size_t)width*(preview ? channels : stencil ? 1 : exr_pdf_colorspace_cost(space));
    unsigned char (*matte_lut)[3][256]=NULL;
    if(device_8bit && matte && !packed) matte_lut=malloc(256*sizeof(*matte_lut));
    if(jpeg_rgba || packed) {
      /* Charge each row even if the texture can take ownership directly.
         Borrowed streams must be copied before the operation ends. */
      for(y=0;y<height;y++) {
        if(!(y&63) && exr_control_cancel(control,&r.error)!=EXR_OK) goto done;
        if(!exr_vector_work(work,row_cost)) { exr_fail(&r.error,EXR_LIMIT,"PDF image sample/function work exceeds budget"); goto done; }
        if(packed && !transfer) memcpy(bitmap.pixels+y*row,bytes+y*row,row);
      }
    } else if(stencil && codec==EXR_PDF_STREAM_RAW && !matte && (!inks || !inks->pixels)) {
      /* Decode was validated as one of the two polarities. Stencils
         store the caller's RGB even when a sample is transparent. */
      unsigned char colors[2][4];
      for(unsigned i=0;i<2;i++) {
        colors[i][0]=(unsigned char)(color>>24);
        colors[i][1]=(unsigned char)(color>>16);
        colors[i][2]=(unsigned char)(color>>8);
        colors[i][3]=decode[i] ? 0 : 255;
      }
      /* Each nibble expands to four complete RGBA pixels. */
      unsigned char four[16][16];
      for(unsigned v=0;v<16;v++) for(unsigned i=0;i<4;i++)
        memcpy(four[v]+4*i,colors[(v>>(3-i))&1],4);
      for(y=0;y<height;y++) {
        if(!(y&63) && exr_control_cancel(control,&r.error)!=EXR_OK) goto done;
        if(!exr_vector_work(work,row_cost)) { exr_fail(&r.error,EXR_LIMIT,"PDF image sample/function work exceeds budget"); goto done; }
        const unsigned char *s=bytes+y*row;
        unsigned char *p=bitmap.pixels+y*bitmap.stride;
        x=0;
        for(;x+8<=width;x+=8) {
          unsigned v=s[x>>3];
          memcpy(p+4*x,four[v>>4],16);
          memcpy(p+4*x+16,four[v&15],16);
        }
        for(;x<width;x++) memcpy(p+4*x,colors[(s[x>>3]>>(7-(x&7)))&1],4);
      }
    } else if(indexed && channels==1 && bits==1 && codec==EXR_PDF_STREAM_RAW &&
              !stencil && !matte && !color_key && (!inks || !inks->pixels)) {
      /* Two-entry 1-bit indexed images with a separate stencil mask keep the
         mask in the texture layer. Expand both palette entries once and write
         complete RGBA nibbles per source byte. */
      unsigned char colors[2][4];
      for(unsigned raw=0;raw<2;raw++) {
        double value=decode[0]+raw*(decode[1]-decode[0]),rgb[3];
        if(exr_pdf_colorspace_rgb_intent(space,&value,rgb,intent,&r.error)!=EXR_OK) goto done;
        for(k=0;k<3;k++) colors[raw][k]=(unsigned char)floor(rgb[k]*255+.5);
        colors[raw][3]=exr_pdf_colorspace_no_paint(space) ? 0 : 255;
      }
      unsigned char four[16][16];
      for(unsigned v=0;v<16;v++) for(unsigned i=0;i<4;i++)
        memcpy(four[v]+4*i,colors[(v>>(3-i))&1],4);
      for(y=0;y<height;y++) {
        if(!(y&63) && exr_control_cancel(control,&r.error)!=EXR_OK) goto done;
        if(!exr_vector_work(work,row_cost)) { exr_fail(&r.error,EXR_LIMIT,"PDF image sample/function work exceeds budget"); goto done; }
        const unsigned char *s=bytes+y*row;
        unsigned char *p=bitmap.pixels+y*bitmap.stride;
        x=0;
        for(;x+8<=width;x+=8) {
          unsigned v=s[x>>3];
          memcpy(p+4*x,four[v>>4],16);
          memcpy(p+4*x+16,four[v&15],16);
        }
        for(;x<width;x++) memcpy(p+4*x,colors[(s[x>>3]>>(7-(x&7)))&1],4);
      }
    } else if(!jpeg && device_8bit && !matte) {
      unsigned char lut[3][256];
      uint32_t gray_rgba[256];
      int copy_rgb=channels==3 && identity,copy_gray=channels==1 && identity;
#if defined(__GNUC__) && (defined(__x86_64__) || defined(_M_X64))
      int simd=image_have_ssse3();
#endif
      if(!copy_rgb && !copy_gray) for(k=0;k<channels;k++) {
        unsigned raw;
        for(raw=0;raw<256;raw++) {
          double unit=(double)raw/255.;
          double val=decode[2*k]+unit*(decode[2*k+1]-decode[2*k]);
          val=fmax(0,fmin(1,val));
          lut[k][raw]=(unsigned char)floor(val*255+.5);
        }
      }
      if(channels==1 && !copy_gray) {
        unsigned raw;
        for(raw=0;raw<256;raw++) {
          unsigned char g=lut[0][raw],px[4]={g,g,g,255};
          memcpy(&gray_rgba[raw],px,4);
        }
      }
      for(y=0;y<height;y++) {
        const unsigned char *s=bytes+y*row;
        unsigned char *p=bitmap.pixels+y*bitmap.stride;
        if(!(y&63) && exr_control_cancel(control,&r.error)!=EXR_OK) goto done;
        if(!exr_vector_work(work,row_cost)) { exr_fail(&r.error,EXR_LIMIT,"PDF image sample/function work exceeds budget"); goto done; }
        if(copy_gray) {
#if defined(__GNUC__) && (defined(__x86_64__) || defined(_M_X64))
          if(simd) expand_gray_row(p,s,width); else
#endif
          for(x=0;x<width;x++) {
            p[4*x]=p[4*x+1]=p[4*x+2]=s[x]; p[4*x+3]=255;
          }
        } else if(channels==1) {
          for(x=0;x<width;x++) memcpy(p+x*4,&gray_rgba[s[x]],4);
        } else if(copy_rgb) {
#if defined(__GNUC__) && (defined(__x86_64__) || defined(_M_X64))
          if(simd) expand_rgb_row(p,s,width); else
#endif
          for(x=0;x<width;x++,s+=3,p+=4) {
            p[0]=s[0]; p[1]=s[1]; p[2]=s[2]; p[3]=255;
          }
        } else {
          for(x=0;x<width;x++,s+=3,p+=4) {
            p[0]=lut[0][s[0]]; p[1]=lut[1][s[1]]; p[2]=lut[2][s[2]]; p[3]=255;
          }
        }
      }
    } else if(matte_lut) {
      /* A decoded JPEG already occupies the destination RGBA rows.
         Read each channel before replacing it, and keep opaque identity
         samples intact. Raw streams use the original component stride. */
      unsigned step=jpeg ? 4 : channels;
      int keep_opaque=jpeg && identity;
      unsigned char matte_ready[256]={0};
      uint32_t opaque_black;
      { unsigned char z[4]={0,0,0,255}; memcpy(&opaque_black,z,4); }
      for(y=0;y<height;y++) {
        const unsigned char *m=mask_texture->bitmap.pixels+y*mask_texture->bitmap.stride;
        unsigned char *p=bitmap.pixels+y*bitmap.stride;
        const unsigned char *s=jpeg ? p : bytes+y*row;
        unsigned last_ma=256;
        unsigned char (*mlut)[256]=NULL;
        if(!(y&63) && exr_control_cancel(control,&r.error)!=EXR_OK) { free(matte_lut); goto done; }
        if(!exr_vector_work(work,row_cost)) { free(matte_lut); exr_fail(&r.error,EXR_LIMIT,"PDF image sample/function work exceeds budget"); goto done; }
        if(channels==3) {
          for(x=0;x<width;x++,s+=step,m+=4,p+=4) {
            unsigned ma=m[0];
            if(!ma) { memcpy(p,&opaque_black,4); continue; }
            if(keep_opaque && ma==255) continue;
            if(ma!=last_ma) {
              if(!matte_ready[ma]) {
                double a=ma/255.;
                for(k=0;k<3;k++) {
                  unsigned raw;
                  for(raw=0;raw<256;raw++) {
                    double unit=(double)raw/255.;
                    double val=decode[2*k]+unit*(decode[2*k+1]-decode[2*k]);
                    val=fmax(0,fmin(1,matte_rgb[k]+(val-matte_rgb[k])/a));
                    matte_lut[ma][k][raw]=(unsigned char)floor(val*255+.5);
                  }
                }
                matte_ready[ma]=1;
              }
              last_ma=ma;
              mlut=matte_lut[ma];
            }
            p[0]=mlut[0][s[0]]; p[1]=mlut[1][s[1]]; p[2]=mlut[2][s[2]]; p[3]=255;
          }
        } else {
          for(x=0;x<width;x++,s+=step,m+=4,p+=4) {
            unsigned ma=m[0],g;
            if(!ma) { memcpy(p,&opaque_black,4); continue; }
            if(keep_opaque && ma==255) continue;
            if(ma!=last_ma) {
              if(!matte_ready[ma]) {
                double a=ma/255.; unsigned raw;
                for(raw=0;raw<256;raw++) {
                  double unit=(double)raw/255.;
                  double val=decode[0]+unit*(decode[1]-decode[0]);
                  val=fmax(0,fmin(1,matte_rgb[0]+(val-matte_rgb[0])/a));
                  matte_lut[ma][0][raw]=(unsigned char)floor(val*255+.5);
                }
                matte_ready[ma]=1;
              }
              last_ma=ma;
              mlut=matte_lut[ma];
            }
            g=mlut[0][s[0]];
            p[0]=(unsigned char)g; p[1]=(unsigned char)g; p[2]=(unsigned char)g; p[3]=255;
          }
        }
      }
      free(matte_lut);
    } else if(indexed && channels==1 && bits==8 && codec==EXR_PDF_STREAM_RAW &&
              !matte && !color_key && (!inks || !inks->pixels)) {
      /* Key the palette by the original byte, including for reversed Decode.
         Resolve only referenced entries, in the original sample order. */
      unsigned char palette[256][4],valid[256]={0};
      for(y=0;y<height;y++) {
        const unsigned char *s=bytes+y*row;
        unsigned char *p=bitmap.pixels+y*bitmap.stride;
        if(!(y&63) && exr_control_cancel(control,&r.error)!=EXR_OK) goto done;
        if(!exr_vector_work(work,row_cost)) { exr_fail(&r.error,EXR_LIMIT,"PDF image sample/function work exceeds budget"); goto done; }
        /* Reuse only an identical, already converted row. No new palette
           entry can be encountered, even with a non-default Decode. */
        if(y && width>=64 && !memcmp(s,s-row,row)) {
          memcpy(p,p-bitmap.stride,bitmap.stride);
          continue;
        }
        for(x=0;x<width;x++) {
          unsigned raw=s[x];
          if(!valid[raw]) {
            double value=decode[0]+(raw/255.)*(decode[1]-decode[0]),rgb[3];
            if(exr_pdf_colorspace_rgb_intent(space,&value,rgb,intent,&r.error)!=EXR_OK) goto done;
            for(k=0;k<3;k++) palette[raw][k]=(unsigned char)floor(rgb[k]*255+.5);
            palette[raw][3]=exr_pdf_colorspace_no_paint(space) ? 0 : 255;
            valid[raw]=1;
          }
          memcpy(p+4*x,palette[raw],4);
        }
      }
    } else {
      int large_rgb=channels==3 && bits==8 && (size_t)width*height>=256*1024;
      int batch=!preview && !stencil && !color_key && (!inks || !inks->pixels) &&
        (exr_pdf_colorspace_can_batch(space) || (large_rgb && !matte && exr_pdf_colorspace_calrgb(space)));
      /* Large RGB figures revisit colors across many scanlines. Reserve
         more slots only when the image chain has room for the table. */
      int unchanged=0;
      unsigned memo_bits=MEMO_BITS;
      if(batch && large_rgb &&
         (1u<<RGB_MEMO_BITS)*sizeof(*memo)<=(size_t)128*1024*1024-chain->live) memo_bits=RGB_MEMO_BITS;
      if(matte ? batch && channels*bits<=56 : channels*bits<=64)
        memo=calloc(1u<<memo_bits,batch && channels==3 && bits==8 && !matte ? sizeof(rgb_memo) : sizeof(*memo));
      size_t cmyk_bytes=(size_t)(1u<<CMYK_MEMO_BITS)*sizeof(*cmyk);
      if(batch && memo && !matte && dev_space==EXR_PDF_DEVICE_CMYK && channels==4 && bits==8 && intent==1 &&
         (size_t)width*height>=65536 && chain->live<=(size_t)128*1024*1024-cmyk_bytes-(1u<<MEMO_BITS)*sizeof(*memo)) {
        cmyk=calloc(1u<<CMYK_MEMO_BITS,sizeof(*cmyk));
        if(cmyk) { cmyk_live=cmyk_bytes; chain->live+=cmyk_live; }
      }
      exr_rgb8_levels table;
      const exr_rgb8_levels *levels=NULL;
      if(batch && memo && !matte && channels==3 && bits==8 && (size_t)width*height>=4096 &&
         exr_pdf_colorspace_rgb8_levels(space,decode,intent,&table)) levels=&table;
      for(y=0;y<height;y++) {
        if(!(y&63) && exr_control_cancel(control,&r.error)!=EXR_OK) goto done;
        if(batch) {
          const unsigned char *s=codec==EXR_PDF_STREAM_JPEG ? NULL : bytes+y*row;
          unsigned char *p=bitmap.pixels+y*bitmap.stride;
          /* Only reuse a row that had no conversions. Every entry must
             then still be present and no pending miss can be skipped. */
          if(unchanged && s && !matte && width>=64 && !memcmp(s,s-row,row)) {
            if(!exr_vector_work(work,(size_t)width*channels)) {
              exr_fail(&r.error,EXR_LIMIT,"PDF image sample/function work exceeds budget");goto done;
            }
            memcpy(p,p-bitmap.stride,(size_t)width*4);continue;
          }
          unchanged=1;
          if(convert_color_row(space,s,p,
            matte ? mask_texture->bitmap.pixels+y*mask_texture->bitmap.stride : NULL,matte_rgb,
            width,channels,bits,decode,intent,memo,memo_bits,cmyk,&unchanged,levels,work,&r.error)!=EXR_OK) goto done;
          continue;
        }
        if(!exr_vector_work(work,row_cost)) { exr_fail(&r.error,EXR_LIMIT,"PDF image sample/function work exceeds budget"); goto done; }
        for(x=0;x<width;x++) {
          double values[EXR_PDF_MAX_COLORANTS]; unsigned char *p=bitmap.pixels+y*bitmap.stride+x*4; unsigned transparent=color_key;
          unsigned raws[EXR_PDF_MAX_COLORANTS]; pixel_memo *slot=NULL;
          for(k=0;k<channels;k++) raws[k]=codec==EXR_PDF_STREAM_JPEG ? p[k] : sample_at(bytes+y*row,(size_t)x*channels+k,bits);
          if(memo) {
            uint64_t packed=0;
            for(k=0;k<channels;k++) packed=(packed<<bits)|raws[k];
            slot=memo_slot(memo,packed,memo_bits);
            if(slot->valid && slot->key==packed) {
              memcpy(p,slot->rgba,4);
              if(inks && inks->pixels) memcpy(inks->pixels+y*inks->stride+x*4,slot->inks,4);
              continue;
            }
            slot->valid=0; slot->key=packed;
          }
          for(k=0;k<channels;k++) {
            unsigned raw=raws[k];
            double unit=(double)raw/((1u<<bits)-1);
            if(color_key && (raw<key[2*k] || raw>key[2*k+1])) transparent=0;
            values[k]=decode[2*k]+unit*(decode[2*k+1]-decode[2*k]);
          }
          if(matte) unblend_matte(values,channels,matte_rgb,mask_texture->bitmap.pixels[y*mask_texture->bitmap.stride+x*4]);
          if(inks && inks->pixels) for(k=0;k<4;k++)
            inks->pixels[y*inks->stride+x*4+k]=(unsigned char)floor(fmax(0,fmin(1,values[k]))*255+.5);
          if(preview) display_cmyk(values,p);
          else if(stencil) { p[0]=(unsigned char)(color>>24); p[1]=(unsigned char)(color>>16); p[2]=(unsigned char)(color>>8); p[3]=(unsigned char)floor((1-values[0])*255+.5); }
          else {
            double rgb[3]; if(exr_pdf_colorspace_rgb_intent(space,values,rgb,intent,&r.error)!=EXR_OK) goto done;
            for(k=0;k<3;k++) p[k]=(unsigned char)floor(rgb[k]*255+.5);
            p[3]=exr_pdf_colorspace_no_paint(space) ? 0 : 255;
            if(transparent) p[3]=0;
          }
          if(slot) {
            memcpy(slot->rgba,p,4);
            if(inks && inks->pixels) memcpy(slot->inks,inks->pixels+y*inks->stride+x*4,4);
            slot->valid=1;
          }
        }
      }
    }
  }
  /* The sampler weights straight RGB by this coverage, including bilinear
     taps. Do not attach a second mask or premultiply the colours here. */
  if(embedded.mode && !exr_pdf_diag_skip(EXR_DIAG_SOFTMASK)) {
    for(y=0;y<height;y++) {
      const unsigned char *a=jpx_samples+size+y*width;
      unsigned char *p=bitmap.pixels+y*bitmap.stride;
      if(!(y&63) && exr_control_cancel(control,&r.error)!=EXR_OK) goto done;
      for(x=0;x<width;x++,p+=4) if(p[3]) p[3]=a[x];
    }
  }
  if(r.error.code==EXR_OK && exr_control_cancel(control,&r.error)==EXR_OK) {
    pdf_texture *owned_texture=calloc(1,sizeof(*owned_texture));
    exr_vector_texture *texture=(exr_vector_texture *)owned_texture;
    if(!texture) { exr_fail(&r.error,EXR_MEMORY,"PDF image layer allocation failed"); goto done; }
    /* A filtered child stencil also depends on the aligned preview grid.
       Key the entire texture by that grid and snap the shared transform. */
    int mask_filtered=mask_texture && ((pdf_texture *)mask_texture)->filtered;
    owned_texture->bilevel=bilevel || mask_filtered;
    owned_texture->filtered=filtered || mask_filtered;
    /* Matte was reversed using this object's decoded mask. A local intent
       replaces the caller's intent for both the image and its descendants. */
    owned_texture->uses_intent=!own_intent && (exr_pdf_colorspace_uses_intent(space) ||
      (display && exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_CMYK) ||
      (mask_texture && ((pdf_texture *)mask_texture)->uses_intent));
    owned_texture->refs=1;owned_texture->uncacheable=(channels*bits>64 ? 2u : 0u)|
      (!exr_pdf_colorspace_cacheable(space) ? 4u : 0u)|(stencil ? 8u : 0u)|
      /* A child stencil is decoded with fixed white, independent of fill color. */
      (mask_texture ? ((pdf_texture *)mask_texture)->uncacheable&~8u : 0u);
    if(transfer) bitmap.pixels=exr_pdf_preview_take(file,&temporary);
    texture->bitmap=bitmap; texture->mask=mask_texture; texture->interpolate=interpolate!=0;
    texture->mask_mode=soft ? 1 : 2; texture->has_matte=packed && matte;
    if(texture->has_matte) for(unsigned k=0;k<3;k++) texture->matte[k]=matte_rgb[channels==1 ? 0 : k];
    *kind=stencil ? 0 : exr_pdf_colorspace_device(space) ? (unsigned)exr_pdf_colorspace_device(space) : 5; *out=texture; memset(&bitmap,0,sizeof(bitmap)); mask_texture=NULL; charged=0;
  }
  goto done;
invalid:
  if(r.error.code==EXR_OK) exr_fail(&r.error,EXR_FORMAT,"Invalid PDF image dictionary, samples or Decode array");
done:
  if(entered) chain->depth--;
  exr_pdf_preview_release(file,&temporary);
  chain->live-=jpx_live;free(jpx_samples);free(reduced);
  if(charged) chain->live-=owned;
  chain->live-=reduced_live;
  chain->live-=cmyk_live; free(cmyk);
  release_texture(mask_texture,chain); free(bitmap.pixels); free(memo); exr_pdf_colorspace_free(space);
  if(r.error.code!=EXR_OK && inks) { free(inks->pixels);memset(inks,0,sizeof(*inks)); }
  if(e) *e=r.error;
  return r.error.code;
}
exr_status exr_pdf_image_load(exr_pdf_file *file,uint32_t image,uint32_t resources,uint32_t color,
                               exr_vector_texture **out,exr_raster_work *work,const exr_control *control,exr_error *e) {
  return exr_pdf_image_load_from(file,image,file,resources,color,1,out,work,control,e);
}
typedef struct {
  uint32_t image,length,spaces;unsigned intent;image_target target;scan_size scan;
  exr_vector_texture *texture;exr_bitmap inks;size_t bytes,work,used;
} image_cache_entry;
typedef struct {
  image_cache_entry entries[128];size_t byte_limit,entry_limit,clock;
  /* A stencil is baked with the current fill. Only keep the last small
     preview, and always discard it before evicting an ordinary image. */
  image_cache_entry stencil;
  uint32_t stencil_color;
  size_t stencil_work;
#ifdef EXR_ENABLE_DIAG_BENCH
  unsigned profile;
#endif
  exr_pdf_image_cache_stats stats;
} image_cache;
static void cache_evict(image_cache *cache,image_cache_entry *entry) {
  cache->stats.bytes-=entry->bytes;cache->stats.entries--;
  exr_pdf_image_release(entry->texture);free(entry->inks.pixels);memset(entry,0,sizeof(*entry));
}
static void drop_stencil(image_cache *cache) {
  if(cache->stencil.texture) cache_evict(cache,&cache->stencil);
}
static void cache_free(void *data) {
  image_cache *cache=data;size_t i;if(!cache) return;
  drop_stencil(cache);
  for(i=0;i<128;i++) if(cache->entries[i].texture) cache_evict(cache,cache->entries+i);
  free(cache);
}
static image_cache *cache_get(exr_pdf_file *file) {
  void **slot=exr_pdf_image_cache_slot(file,cache_free);image_cache *cache;
  if(!slot) return NULL;
  if(!*slot) {
    const char *limit=getenv("EXR_PDF_IMAGE_CACHE_BYTES");
    cache=calloc(1,sizeof(*cache));if(!cache) return NULL;
    cache->byte_limit=(size_t)64*1024*1024;cache->entry_limit=128;
#ifdef EXR_ENABLE_DIAG_BENCH
    const char *profile=getenv("EXR_PDF_IMAGE_PROFILE");
    cache->profile=profile && !strcmp(profile,"1");
#endif
    if(limit && *limit>='0' && *limit<='9') {
      char *end;unsigned long long bytes;errno=0;bytes=strtoull(limit,&end,10);
      if(!errno && !*end && bytes<=SIZE_MAX) cache->byte_limit=(size_t)bytes;
    }
    *slot=cache;
  }
  return *slot;
}
void exr_pdf_image_cache_limits(exr_pdf_file *file,size_t bytes,size_t entries) {
  image_cache *cache=cache_get(file);size_t i;if(!cache) return;
  drop_stencil(cache);
  for(i=0;i<128;i++) if(cache->entries[i].texture) cache_evict(cache,cache->entries+i);
  cache->byte_limit=bytes;cache->entry_limit=entries<128 ? entries : 128;
}
void exr_pdf_image_cache_report(exr_pdf_file *file,exr_pdf_image_cache_stats *out) {
  image_cache *cache=cache_get(file);if(out) *out=cache ? cache->stats : (exr_pdf_image_cache_stats){0};
}
static size_t texture_bytes(const exr_vector_texture *texture) {
  return texture ? sizeof(pdf_texture)+texture_charge(&texture->bitmap)+texture_bytes(texture->mask) : 0;
}
static int bitmap_copy(const exr_bitmap *source,exr_bitmap *out) {
  *out=*source;
  if(source->pixels) {
    size_t bytes=(size_t)source->stride*source->height;
    out->pixels=malloc(bytes);if(!out->pixels) return 0;
    memcpy(out->pixels,source->pixels,bytes);
  }
  return 1;
}
#ifdef EXR_ENABLE_DIAG_BENCH
/* Ablation EXR_ATTRIBUTION_SKIP=image-decode: an opaque placeholder with the
   image's size, /Interpolate and /SMask structure, built without reading the
   payload, so the paint path runs unchanged and decode cost is t(full)-t(this). */
static uint32_t diag_dict_value(exr_pdf_file *file,uint32_t image,const char *key) {
  uint32_t id=EXR_PDF_NONE; exr_error ignored={0};
  if(exr_pdf_resolve(file,exr_pdf_get(file,image,key),&id,&ignored)!=EXR_OK) return EXR_PDF_NONE;
  return id;
}
static exr_vector_texture *diag_placeholder(exr_pdf_file *file,uint32_t image,unsigned depth) {
  const exr_pdf_value *w=exr_pdf_value_at(file,diag_dict_value(file,image,"Width")),*h=exr_pdf_value_at(file,diag_dict_value(file,image,"Height"));
  const exr_pdf_value *interpolate=exr_pdf_value_at(file,diag_dict_value(file,image,"Interpolate"));
  uint32_t smask=diag_dict_value(file,image,"SMask"); pdf_texture *t;
  if(!w || !h || w->kind!=EXR_PDF_INT || h->kind!=EXR_PDF_INT || w->u.integer<1 || h->u.integer<1 || w->u.integer>8192 || h->u.integer>8192) return NULL;
  if(!(t=calloc(1,sizeof(*t)))) return NULL;
  t->refs=1; t->texture.bitmap.width=(uint32_t)w->u.integer; t->texture.bitmap.height=(uint32_t)h->u.integer;
  t->texture.bitmap.channels=4; t->texture.bitmap.stride=t->texture.bitmap.width*4;
  t->texture.interpolate=interpolate && interpolate->kind==EXR_PDF_BOOL && interpolate->u.integer;
  t->texture.bitmap.pixels=malloc((size_t)t->texture.bitmap.stride*t->texture.bitmap.height);
  if(!t->texture.bitmap.pixels) { free(t); return NULL; }
  memset(t->texture.bitmap.pixels,255,(size_t)t->texture.bitmap.stride*t->texture.bitmap.height);
  if(!depth && smask!=EXR_PDF_NONE && exr_pdf_value_at(file,smask) && exr_pdf_value_at(file,smask)->kind==EXR_PDF_STREAM) {
    t->texture.mask=diag_placeholder(file,smask,1); t->texture.mask_mode=1;
  }
  return &t->texture;
}
#endif
static exr_status load_cached(exr_pdf_file *file,uint32_t image,exr_pdf_file *resource_file,uint32_t resources,uint32_t color,
  unsigned intent,image_target target,scan_size scan,exr_vector_texture **out,exr_bitmap *inks,exr_raster_work *work,const exr_control *control,exr_error *e) {
  image_chain chain={0};unsigned kind=0;size_t before,i,bytes;exr_raster_work local_work={0};exr_status status;
  image_cache *cache=NULL;image_cache_entry *entry=NULL;
  uint32_t length=0,length_id;const exr_pdf_value *length_value;
  chain.target=target;chain.scan=scan;
  if(out) *out=NULL;
  if(inks) memset(inks,0,sizeof(*inks));
  if(!file || !out) return exr_fail(e,EXR_ARGUMENT,"Missing PDF image input/output");
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  if(exr_pdf_resolve(file,image,&image,e)!=EXR_OK) return e ? e->code : EXR_FORMAT;
  if(!work) work=&local_work;
  /* Inline operand arenas borrow a different resource file and are deliberately
     uncached. Parsed stream value IDs are unique and stable within this file. */
  if(file==resource_file) cache=cache_get(file);
  if(cache) {
    if(exr_pdf_resolve(file,exr_pdf_get(file,image,"Length"),&length_id,e)!=EXR_OK) return e ? e->code : EXR_FORMAT;
    length_value=exr_pdf_value_at(file,length_id);
    if(!length_value || length_value->kind!=EXR_PDF_INT || length_value->u.integer<0 || (uint64_t)length_value->u.integer>UINT32_MAX) cache=NULL;
    else length=(uint32_t)length_value->u.integer;
  }
  /* A cached DeviceRGB image can be drawn again inside a Form that
     supplies DefaultRGB. Do not reuse the original untagged result. */
  uint32_t spaces=cache ? exr_pdf_get(file,resources,"ColorSpace") : EXR_PDF_NONE;
  if(spaces!=EXR_PDF_NONE) {
    if(exr_pdf_resolve(file,spaces,&spaces,e)!=EXR_OK) return e ? e->code : EXR_FORMAT;
    /* An unrelated named space does not change a device image. */
    if(exr_pdf_get(file,spaces,"DefaultGray")==EXR_PDF_NONE &&
       exr_pdf_get(file,spaces,"DefaultRGB")==EXR_PDF_NONE &&
       exr_pdf_get(file,spaces,"DefaultCMYK")==EXR_PDF_NONE) spaces=EXR_PDF_NONE;
  }
  if(cache && cache->byte_limit && cache->entry_limit) {
    size_t comparison=65536;
    size_t remaining=cache->stats.entries-(cache->stencil.texture!=NULL);
    for(i=0;i<128 && remaining;i++) {
      image_cache_entry *candidate=cache->entries+i;
      if(!candidate->texture) continue;
      remaining--;
      if(candidate->length==length && candidate->target==target &&
         candidate->spaces==spaces &&
         (candidate->image==image || ((target==IMAGE_PREVIEW || target==IMAGE_DISPLAY) && candidate->texture->mask &&
           exr_pdf_same_masked_image(file,candidate->image,image,&comparison))) &&
         (!((pdf_texture *)candidate->texture)->bilevel ||
           (candidate->scan.width==scan.width && candidate->scan.height==scan.height &&
            candidate->scan.oblique==scan.oblique)) &&
         (!((pdf_texture *)candidate->texture)->uses_intent || candidate->intent==intent)) {
        /* Display paths share a texture by reference. The painter
           charges each output sample. Preserve the full charge for the
           source and separation paths, which can copy decoded data. */
        if(!exr_vector_work(work,65536-comparison) ||
           !exr_vector_work(work,display_target(target) ? 1 : candidate->work))
          return exr_fail(e,EXR_LIMIT,"PDF image sample/function work exceeds budget");
        if(inks && !bitmap_copy(&candidate->inks,inks)) return exr_fail(e,EXR_MEMORY,"PDF cached ink allocation failed");
        candidate->used=++cache->clock;cache->stats.hits++;
        ((pdf_texture *)candidate->texture)->refs++;*out=candidate->texture;
        return exr_fail(e,EXR_OK,"");
      }
    }
    if(!exr_vector_work(work,65536-comparison))
      return exr_fail(e,EXR_LIMIT,"PDF image comparison work exceeds budget");
  }
  /* Check after regular lookups so stream comparisons still charge
     exactly the same work. Retry the ordinary row loop for a short
     budget or a callback. It owns the partial charges and polls. */
  int preview_stencil=cache && cache->entry_limit && cache->byte_limit &&
    target==IMAGE_PREVIEW && !inks && (!control || (!control->cancelled && !control->progress));
#ifdef EXR_ENABLE_DIAG_BENCH
  if(exr_pdf_diag_skip(EXR_DIAG_IMAGE_DECODE)) preview_stencil=0;
#endif
  size_t parsed=0;
  size_t lookup=preview_stencil ? exr_pdf_ready_image_work(file,image,&parsed) : SIZE_MAX;
  if(lookup!=SIZE_MAX) {
    image_cache_entry *s=&cache->stencil;
    if(s->texture && s->image==image && s->length==length && s->spaces==spaces &&
       cache->stencil_color==color && s->intent==intent && exr_vector_work_fits(work,s->work) &&
       exr_pdf_repeat_lookup_work(file,cache->stencil_work)) {
      work->used+=s->work;
      ((pdf_texture *)s->texture)->refs++;
      *out=s->texture;cache->stats.hits++;
      return exr_fail(e,EXR_OK,"");
    }
  }
  if(cache) cache->stats.misses++;
#ifdef EXR_ENABLE_DIAG_BENCH
  if(exr_pdf_diag_skip(EXR_DIAG_IMAGE_DECODE) && !inks) {
    *out=diag_placeholder(file,image,0);
    return *out ? exr_fail(e,EXR_OK,"") : exr_fail(e,EXR_UNSUPPORTED,"image-decode ablation placeholder unavailable");
  }
#endif
  before=work->used;
#ifdef EXR_ENABLE_DIAG_BENCH
  double started=cache && cache->profile ? exr_pdf_diag_ms() : 0;
#endif
  status=decode_image(file,image,resource_file,resources,color,intent,out,work,control,e,&chain,&kind,inks,MASK_RGBA);
#ifdef EXR_ENABLE_DIAG_BENCH
  if(cache && cache->profile) cache->stats.decode_ms+=exr_pdf_diag_ms()-started;
  if(cache && cache->profile && exr_pdf_diag_trace) { const exr_vector_texture *t=status==EXR_OK ? *out : NULL;
    fprintf(exr_pdf_diag_trace,"IMGDEC %u %.6f %u %u %d\n",(unsigned)image,exr_pdf_diag_ms()-started,t ? (unsigned)t->bitmap.width : 0u,t ? (unsigned)t->bitmap.height : 0u,t && t->mask ? 1 : 0); }
#endif
  if(status==EXR_OK && cache) {
    unsigned skip=((pdf_texture *)*out)->uncacheable;
    if(skip&2) cache->stats.wide_bypasses++;
    /* Only oversized stencils can undergo scan-dependent filtering.
       Exclude those even if their resulting bitmap fits this slot. */
    if(lookup!=SIZE_MAX && skip==8 && !kind && !(*out)->mask && !(*out)->has_matte &&
       !((pdf_texture *)*out)->bilevel && !((pdf_texture *)*out)->filtered &&
       (size_t)(*out)->bitmap.width*(*out)->bitmap.height<=4096) {
      /* Resolving an indirect field may have loaded new objects. Never
         charge a later draw for that first parse or a cold decompression. */
      size_t values=0;
      size_t after=exr_pdf_ready_image_work(file,image,&values);
      bytes=texture_bytes(*out);
      /* Leave the previous stencil in place when this one cannot fit.
         Neither small stencil may evict an ordinary decoded image. */
      if(after!=SIZE_MAX && values==parsed && after>=lookup && bytes<=cache->byte_limit &&
         cache->stats.bytes-cache->stencil.bytes<=cache->byte_limit-bytes) {
        if(cache->stencil.texture) {
          drop_stencil(cache);cache->stats.evictions++;
        }
        if(cache->stats.entries<cache->entry_limit) {
          cache->stencil=(image_cache_entry){.image=image,.length=length,.spaces=spaces,.intent=intent,
            .texture=*out,.work=work->used-before,.bytes=bytes};
          cache->stencil_color=color;
          cache->stencil_work=after-lookup;
          ((pdf_texture *)*out)->refs++;
          cache->stats.bytes+=bytes;cache->stats.entries++;
          return status;
        }
      }
    }
    if(skip&12) cache->stats.state_bypasses++;
  }
  if(status!=EXR_OK || !cache || !cache->byte_limit || !cache->entry_limit || ((pdf_texture *)*out)->uncacheable) return status;
  bytes=texture_bytes(*out)+(inks && inks->pixels ? (size_t)inks->stride*inks->height : 0);
  if(bytes>cache->byte_limit) return status;
  while(cache->stats.bytes>cache->byte_limit-bytes || cache->stats.entries>=cache->entry_limit) {
    if(cache->stencil.texture) {
      drop_stencil(cache);cache->stats.evictions++;continue;
    }
    image_cache_entry *oldest=NULL;
    for(i=0;i<128;i++) if(cache->entries[i].texture && (!oldest || cache->entries[i].used<oldest->used)) oldest=cache->entries+i;
    cache_evict(cache,oldest);cache->stats.evictions++;
  }
  for(i=0;i<128;i++) if(!cache->entries[i].texture) { entry=cache->entries+i;break; }
  if(inks && !bitmap_copy(inks,&entry->inks)) return status; /* optional cache */
  entry->image=image;entry->length=length;entry->target=target;entry->intent=intent;entry->spaces=spaces;entry->scan=scan;
  entry->texture=*out;((pdf_texture *)*out)->refs++;
  entry->bytes=bytes;entry->work=work->used-before;entry->used=++cache->clock;
  cache->stats.bytes+=bytes;cache->stats.entries++;
  return status;
}
exr_status exr_pdf_image_load_from(exr_pdf_file *file,uint32_t image,exr_pdf_file *resource_file,uint32_t resources,uint32_t color,
                               unsigned intent,exr_vector_texture **out,exr_raster_work *work,const exr_control *control,exr_error *e) {
  return load_cached(file,image,resource_file,resources,color,intent,IMAGE_SOURCE,(scan_size){0},out,NULL,work,control,e);
}
exr_status exr_pdf_image_load_preview(exr_pdf_file *file,uint32_t image,exr_pdf_file *resource_file,uint32_t resources,uint32_t color,double m[6],
  unsigned intent,exr_vector_texture **out,exr_raster_work *work,const exr_control *control,exr_error *e) {
  scan_size scan={0};
  double aligned[6]={0};
  /* Round both edges on the page grid. Translating by an integer tile
     origin preserves the sample grid, including reflections and 90° turns. */
  if((!m[1] && !m[2]) || (!m[0] && !m[3])) {
    unsigned x=m[1]!=0,y=1-x;
    aligned[4]=floor(m[4]+.5);aligned[5]=floor(m[5]+.5);
    aligned[x]=floor(m[4+x]+m[x]+.5)-aligned[4+x];
    aligned[2+y]=floor(m[4+y]+m[2+y]+.5)-aligned[4+y];
    if(fabs(aligned[x])<=SCAN_EDGE && fabs(aligned[2+y])<=SCAN_EDGE) {
      scan.width=(unsigned)fabs(aligned[x]);scan.height=(unsigned)fabs(aligned[2+y]);
    }
  } else {
    /* Use the lengths of the transformed source axes for oversized scans.
       Keep the original placement, including rotation and shear. */
    double w=hypot(m[0],m[1]),h=hypot(m[2],m[3]);
    if(w>=.5 && h>=.5 && w<=SCAN_EDGE && h<=SCAN_EDGE) {
      scan.width=(unsigned)floor(w+.5); scan.height=(unsigned)floor(h+.5);
      scan.oblique=1;
    }
  }
  exr_status status=load_cached(file,image,resource_file,resources,color,intent,IMAGE_PREVIEW,scan,out,NULL,work,control,e);
  if(status==EXR_OK && !scan.oblique && ((pdf_texture *)*out)->filtered) memcpy(m,aligned,sizeof(aligned));
  return status;
}
exr_status exr_pdf_image_load_tile(exr_pdf_file *file,uint32_t image,exr_pdf_file *resource_file,uint32_t resources,uint32_t color,
  unsigned intent,exr_vector_texture **out,exr_raster_work *work,const exr_control *control,exr_error *e) {
  /* Keep tile entries separate. A zoomed texture must never satisfy a
     full-page load with a different source limit, or a preview request. */
  return load_cached(file,image,resource_file,resources,color,intent,IMAGE_TILE,(scan_size){0},out,NULL,work,control,e);
}
exr_status exr_pdf_image_load_inks(exr_pdf_file *file,uint32_t image,exr_pdf_file *resource_file,uint32_t resources,uint32_t color,
  unsigned intent,exr_vector_texture **out,exr_bitmap *inks,exr_raster_work *work,const exr_control *control,exr_error *e) {
  return load_cached(file,image,resource_file,resources,color,intent,inks ? IMAGE_INKS : IMAGE_DISPLAY,(scan_size){0},out,inks,work,control,e);
}
exr_status exr_pdf_image_decode(exr_pdf_file *file,uint32_t image,uint32_t resources,uint32_t color,
                                 exr_bitmap *out,int *interpolate,exr_raster_work *work,const exr_control *control,exr_error *e) {
  exr_vector_texture *texture=NULL; exr_status status; exr_raster_work local_work={0};
  if(out) memset(out,0,sizeof(*out));
  if(interpolate) *interpolate=0;
  if(!out || !interpolate) return exr_fail(e,EXR_ARGUMENT,"Missing PDF decoded image output");
  if(!work) work=&local_work;
  status=exr_pdf_image_load(file,image,resources,color,&texture,work,control,e);
  if(status!=EXR_OK) return status;
  if(!texture->mask) {
    if(((pdf_texture *)texture)->refs==1) { *out=texture->bitmap;texture->bitmap.pixels=NULL; }
    else if(!bitmap_copy(&texture->bitmap,out)) status=exr_fail(e,EXR_MEMORY,"PDF decoded image copy allocation failed");
  }
  else {
    double matrix[6]={texture->bitmap.width,0,0,texture->bitmap.height,0,0};
    *out=texture->bitmap; out->pixels=calloc((size_t)out->stride*out->height,1);
    if(!out->pixels) status=exr_fail(e,EXR_MEMORY,"PDF flattened image allocation failed");
    else status=exr_vector_texture_paint(out,texture,matrix,1,NULL,work,control,e);
  }
  if(status==EXR_OK) *interpolate=(int)texture->interpolate;
  else { free(out->pixels); memset(out,0,sizeof(*out)); }
  exr_pdf_image_release(texture); return status;
}
