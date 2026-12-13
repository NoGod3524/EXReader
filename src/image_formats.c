/* SPDX-License-Identifier: MIT */
/* Optional CBZ/graphics image codecs. The always-built PNG/JPEG/BMP/GIF path
   lives in images.c; this file adds multi-page and animated probes plus the
   optional WebP, TIFF and AVIF decoders. All decoders share the same dimension,
   expanded-byte and page limits and zero their output on failure. */
#include "graphics_internal.h"
#include <stb_image.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#if defined(EXR_ENABLE_IMAGE_WEBP)
#include <webp/decode.h>
#include <webp/demux.h>
#endif
#if defined(EXR_ENABLE_IMAGE_TIFF)
#include <tiffio.h>
#endif
#if defined(EXR_ENABLE_IMAGE_AVIF)
#include <avif/avif.h>
#endif

#define EXR_IMAGE_MAX_DIMENSION 8192u
#define EXR_IMAGE_MAX_PIXELS ((size_t)16 * 1024 * 1024)
#define EXR_IMAGE_MAX_PAGES 4096u
#define EXR_IMAGE_MAX_EXPANDED ((size_t)256 * 1024 * 1024)
#define EXR_IMAGE_GIF_MAX_EXPANDED ((size_t)96 * 1024 * 1024)
#define EXR_IMAGE_MAX_INPUT ((size_t)32 * 1024 * 1024)

typedef enum {
  EXR_IMAGE_UNKNOWN = 0, EXR_IMAGE_PNG, EXR_IMAGE_JPEG, EXR_IMAGE_GIF,
  EXR_IMAGE_BMP, EXR_IMAGE_WEBP, EXR_IMAGE_TIFF, EXR_IMAGE_AVIF
} image_kind;

static uint32_t le16(const unsigned char *p) { return (uint32_t)p[0] | ((uint32_t)p[1] << 8); }
static uint32_t be32(const unsigned char *p) {
  return ((uint32_t)p[0]<<24) | ((uint32_t)p[1]<<16) | ((uint32_t)p[2]<<8) | p[3];
}
static uint64_t ftyp_size(const unsigned char *p,size_t size,size_t *header) {
  if(size<8 || memcmp(p+4,"ftyp",4)) return 0;
  uint32_t n=be32(p);
  *header=n==1 ? 16 : 8;
  if(n==1) return size<16 ? 0 : ((uint64_t)be32(p+8)<<32) | be32(p+12);
  return n ? n : UINT64_MAX;
}

int exr_image_format_detect(const void *data,size_t size) {
  const unsigned char *p = data;
  size_t i;
  if(!p || !size) return EXR_IMAGE_UNKNOWN;
  if(size >= 8 && !memcmp(p,"\x89PNG\r\n\x1a\n",8)) return EXR_IMAGE_PNG;
  if(size >= 3 && p[0] == 0xff && p[1] == 0xd8 && p[2] == 0xff) return EXR_IMAGE_JPEG;
  if(size >= 6 && (!memcmp(p,"GIF87a",6) || !memcmp(p,"GIF89a",6))) return EXR_IMAGE_GIF;
  if(size >= 14 && p[0] == 'B' && p[1] == 'M') return EXR_IMAGE_BMP;
  if(size >= 12 && !memcmp(p,"RIFF",4) && !memcmp(p + 8,"WEBP",4)) return EXR_IMAGE_WEBP;
  if(size >= 4 && ((p[0] == 'I' && p[1] == 'I' && p[2] == 42 && p[3] == 0) ||
                   (p[0] == 'M' && p[1] == 'M' && p[2] == 0 && p[3] == 42) ||
                   (p[0] == 'I' && p[1] == 'I' && p[2] == 43 && p[3] == 0) ||
                   (p[0] == 'M' && p[1] == 'M' && p[2] == 0 && p[3] == 43))) return EXR_IMAGE_TIFF;
  size_t header=0;
  uint64_t box=ftyp_size(p,size,&header);
  if(box>=header+8 && size>=header+4) {
    size_t limit=box<size ? (size_t)box : size;
    for(i=header; i<=limit-4; i+=i==header ? 8 : 4)
      if(!memcmp(p + i,"avif",4) || !memcmp(p + i,"avis",4)) return EXR_IMAGE_AVIF;
  }
  return EXR_IMAGE_UNKNOWN;
}
#if !defined(EXR_ENABLE_IMAGE_WEBP) || !defined(EXR_ENABLE_IMAGE_TIFF) || !defined(EXR_ENABLE_IMAGE_AVIF)
static exr_status unavailable(const char *name,exr_error *e) {
  return exr_fail(e,EXR_UNSUPPORTED,"%s image decoding is not enabled in this build",name);
}
#endif
static void clear_bitmap(exr_bitmap *bitmap) {
  if(!bitmap) return;
  free(bitmap->pixels);
  memset(bitmap,0,sizeof(*bitmap));
}
static exr_status image_limits(uint32_t width,uint32_t height,size_t pages,exr_error *e) {
  if(!width || !height || width > EXR_IMAGE_MAX_DIMENSION || height > EXR_IMAGE_MAX_DIMENSION ||
     (size_t)width * height > EXR_IMAGE_MAX_PIXELS)
    return exr_fail(e,EXR_LIMIT,"Image exceeds 16 million pixels or 8192 dimensions");
  if(!pages) return exr_fail(e,EXR_FORMAT,"Image contains no pages");
  if(pages > EXR_IMAGE_MAX_PAGES) return exr_fail(e,EXR_LIMIT,"Animated/multi-page image exceeds 4096 pages");
  return EXR_OK;
}

/* ---- GIF structure walk (dimensions and frame count without decoding) ---- */
static exr_status gif_probe(const unsigned char *p,size_t size,int partial,uint32_t *width,uint32_t *height,size_t *pages,exr_error *e) {
  size_t at = 13, frames = 0;
  unsigned packed;
  if(size < 13) goto short_gif;
  *width = le16(p + 6); *height = le16(p + 8); packed = p[10];
  if(packed & 0x80) at += (size_t)3 * ((size_t)2 << (packed & 7));
  while(at < size) {
    unsigned block = p[at++];
    if(block == 0x3b) {
      if(!frames) return exr_fail(e,EXR_FORMAT,"GIF contains no frames");
      *pages=frames;
      return image_limits(*width,*height,frames,e);
    }
    if(block == 0x21) {
      if(at >= size) goto short_gif;
      at++;
    } else if(block == 0x2c) {
      if(size - at < 9) goto short_gif;
      packed = p[at + 8];
      at += 9;
      if(packed & 0x80) at += (size_t)3 * ((size_t)2 << (packed & 7));
      if(at >= size) goto short_gif;
      at++; /* LZW minimum code size */
      frames++;
      if(frames > EXR_IMAGE_MAX_PAGES) return exr_fail(e,EXR_LIMIT,"GIF exceeds 4096 frames");
    } else return exr_fail(e,EXR_FORMAT,"Invalid GIF block");
    for(;;) {
      unsigned n;
      if(at==size) goto short_gif;
      n=p[at++];
      if(!n) break;
      if(n>size-at) goto short_gif;
      at+=n;
    }
  }
short_gif:
  return partial ? EXR_OK : exr_fail(e,EXR_FORMAT,"Truncated GIF frame directory");
}
static exr_status gif_decode(const unsigned char *data,size_t size,size_t page,const exr_control *control,exr_bitmap *out,exr_error *e) {
  int w = 0,h = 0,frames = 0,comp = 0;
  int *delays = NULL;
  unsigned char *all;
  size_t bytes,row;
  exr_status status;
  if(page > EXR_IMAGE_MAX_PAGES) return exr_fail(e,EXR_LIMIT,"GIF frame index exceeds 4096");
  all = stbi_load_gif_from_memory(data,(int)size,&delays,&w,&h,&frames,&comp,4);
  if(!all) {
    stbi_image_free(delays);
    return exr_fail(e,EXR_FORMAT,"GIF decoding failed");
  }
  status = image_limits((uint32_t)w,(uint32_t)h,(size_t)frames,e);
  if(status == EXR_OK && page >= (size_t)frames) status = exr_fail(e,EXR_LIMIT,"GIF page index exceeds frame count");
  bytes = (size_t)w * (size_t)h * 4;
  if(status == EXR_OK && (bytes > EXR_IMAGE_GIF_MAX_EXPANDED || bytes > EXR_IMAGE_GIF_MAX_EXPANDED / (size_t)frames))
    status = exr_fail(e,EXR_LIMIT,"GIF expanded frames exceed the 96 MiB decode budget");
  if(status == EXR_OK) {
    out->pixels = malloc(bytes);
    if(!out->pixels) status = exr_fail(e,EXR_MEMORY,"GIF pixel allocation failed");
  }
  if(status == EXR_OK) {
    out->width = (uint32_t)w; out->height = (uint32_t)h; out->stride = (uint32_t)w * 4; out->channels = 4;
    for(row = 0; row < (size_t)h; row++) {
      if(!(row & 31) && exr_control_cancel(control,e) != EXR_OK) { status = EXR_CANCELLED; break; }
      memcpy(out->pixels + row * out->stride,all + page * bytes + row * out->stride,out->stride);
    }
  }
  stbi_image_free(all); stbi_image_free(delays);
  if(status != EXR_OK) clear_bitmap(out);
  return status;
}

#if defined(EXR_ENABLE_IMAGE_WEBP)
static exr_status webp_probe(const unsigned char *data,size_t size,size_t total,uint32_t *width,uint32_t *height,size_t *pages,exr_error *e) {
  WebPBitstreamFeatures features;
  VP8StatusCode result=WebPGetFeatures(data,size,&features);
  int w,h;
  if(result==VP8_STATUS_NOT_ENOUGH_DATA && size<total) return EXR_OK;
  if(result!=VP8_STATUS_OK) return exr_fail(e,EXR_FORMAT,"Invalid WebP header");
  w=features.width;h=features.height;
  if(features.has_animation) {
    WebPData bitstream = {data,size};
    uint32_t riff_size=le16(data+4) | (le16(data+6)<<16);
    if(riff_size>total-8) return exr_fail(e,EXR_FORMAT,"Truncated WebP animation");
    if(riff_size>size-8) return EXR_OK;
    WebPDemuxer *demux = WebPDemux(&bitstream);
    if(!demux) return exr_fail(e,EXR_FORMAT,"Invalid WebP animation");
    *pages = WebPDemuxGetI(demux,WEBP_FF_FRAME_COUNT);
    w = (int)WebPDemuxGetI(demux,WEBP_FF_CANVAS_WIDTH);
    h = (int)WebPDemuxGetI(demux,WEBP_FF_CANVAS_HEIGHT);
    WebPDemuxDelete(demux);
  } else *pages=1;
  *width = (uint32_t)w; *height = (uint32_t)h;
  return image_limits(*width,*height,*pages,e);
}
static exr_status webp_decode(const unsigned char *data,size_t size,size_t page,const exr_control *control,exr_bitmap *out,exr_error *e) {
  uint32_t width = 0,height = 0; size_t pages = 0,bytes; exr_status status;
  status = webp_probe(data,size,size,&width,&height,&pages,e);
  if(status != EXR_OK) return status;
  if(page >= pages) return exr_fail(e,EXR_LIMIT,"WebP page index exceeds frame count");
  if(exr_control_cancel(control,e) != EXR_OK) return EXR_CANCELLED;
  bytes = (size_t)width * height * 4;
  if(pages > 1 && (bytes > EXR_IMAGE_MAX_EXPANDED / pages))
    return exr_fail(e,EXR_LIMIT,"WebP animation expand exceeds the decode budget");
  out->pixels = malloc(bytes);
  if(!out->pixels) return exr_fail(e,EXR_MEMORY,"WebP pixel allocation failed");
  out->width = width; out->height = height; out->stride = width * 4; out->channels = 4;
  if(pages == 1) {
    if(!WebPDecodeRGBAInto(data,size,out->pixels,(int)bytes,(int)out->stride)) { clear_bitmap(out); return exr_fail(e,EXR_FORMAT,"WebP decoding failed"); }
  } else {
    WebPData bitstream = {data,size}; WebPAnimDecoderOptions options; WebPAnimDecoder *decoder; uint8_t *buffer = NULL; int timestamp = 0; size_t i;
    if(!WebPAnimDecoderOptionsInit(&options)) { clear_bitmap(out); return exr_fail(e,EXR_MEMORY,"WebP decoder option allocation failed"); }
    options.color_mode = MODE_RGBA; options.use_threads = 0;
    decoder = WebPAnimDecoderNew(&bitstream,&options);
    if(!decoder) { clear_bitmap(out); return exr_fail(e,EXR_FORMAT,"Invalid WebP animation"); }
    for(i = 0; i <= page; i++) {
      if(exr_control_cancel(control,e) != EXR_OK) { status = EXR_CANCELLED; break; }
      if(!WebPAnimDecoderGetNext(decoder,&buffer,&timestamp)) { status = exr_fail(e,EXR_FORMAT,"WebP animation frame decoding failed"); break; }
    }
    if(status == EXR_OK) memcpy(out->pixels,buffer,bytes);
    WebPAnimDecoderDelete(decoder);
    if(status != EXR_OK) { clear_bitmap(out); return status; }
  }
  if(exr_control_cancel(control,e) != EXR_OK) { clear_bitmap(out); return EXR_CANCELLED; }
  return EXR_OK;
}
#endif

#if defined(EXR_ENABLE_IMAGE_TIFF)
typedef struct { const unsigned char *data; size_t size,available,at; int short_read; } tiff_memory;
static tmsize_t tiff_read(thandle_t handle,void *buffer,tmsize_t size) {
  tiff_memory *m = handle; size_t n;
  if(!m || size < 0) return 0;
  if((size_t)size>m->size-m->at) size=(tmsize_t)(m->size-m->at);
  n = m->at < m->available ? m->available - m->at : 0;
  if((size_t)size > n) m->short_read=1;
  else n=(size_t)size;
  if(!n) return 0;
  memcpy(buffer,m->data + m->at,n); m->at += n; return (tmsize_t)n;
}
static tmsize_t tiff_write(thandle_t handle,void *buffer,tmsize_t size) { (void)handle;(void)buffer;(void)size;return -1; }
static toff_t tiff_seek(thandle_t handle,toff_t offset,int whence) {
  tiff_memory *m = handle; uint64_t next;
  if(!m) return (toff_t)-1;
  if(whence == SEEK_SET) next = offset;
  else if(whence == SEEK_CUR) next = (uint64_t)m->at + offset;
  else if(whence == SEEK_END) next = (uint64_t)m->size + offset;
  else return (toff_t)-1;
  if(next > m->size) return (toff_t)-1;
  m->at = (size_t)next; return (toff_t)next;
}
static int tiff_close(thandle_t handle) { (void)handle; return 0; }
static toff_t tiff_size(thandle_t handle) { tiff_memory *m = handle; return m ? (toff_t)m->size : 0; }
static int tiff_map(thandle_t handle,void **base,toff_t *size) {
  tiff_memory *m = handle; if(!m || m->available!=m->size) return 0; *base = (void *)m->data; *size = (toff_t)m->size; return 1;
}
static void tiff_unmap(thandle_t handle,void *base,toff_t size) { (void)handle;(void)base;(void)size; }
static int tiff_prefix_diagnostic(TIFF *tif,void *context,const char *module,const char *format,va_list args) {
  (void)tif;(void)module;(void)format;(void)args;
  return ((tiff_memory *)context)->short_read;
}
static TIFF *tiff_open(const unsigned char *data,size_t size,size_t total,tiff_memory *memory,exr_error *e) {
  TIFFOpenOptions *options; TIFF *tif;
  options = TIFFOpenOptionsAlloc();
  if(!options) { exr_fail(e,EXR_MEMORY,"TIFF option allocation failed"); return NULL; }
  TIFFOpenOptionsSetMaxSingleMemAlloc(options,(tmsize_t)64 * 1024 * 1024);
  TIFFOpenOptionsSetMaxCumulatedMemAlloc(options,(tmsize_t)128 * 1024 * 1024);
  *memory=(tiff_memory){data,total,size,0,0};
  /* Track short reads on a prefix: libtiff can treat a missing next-IFD link as EOF. */
  if(size<total) {
    TIFFOpenOptionsSetErrorHandlerExtR(options,tiff_prefix_diagnostic,memory);
    TIFFOpenOptionsSetWarningHandlerExtR(options,tiff_prefix_diagnostic,memory);
  }
  tif = TIFFClientOpenExt("memory",size<total ? "rm" : "r",(thandle_t)memory,tiff_read,tiff_write,tiff_seek,tiff_close,tiff_size,tiff_map,tiff_unmap,options);
  TIFFOpenOptionsFree(options);
  if(!tif) exr_fail(e,EXR_FORMAT,"Invalid TIFF header or directory");
  return tif;
}
static exr_status tiff_inspect(TIFF *tif,size_t page,uint32_t *width,uint32_t *height,size_t *pages,
                               uint32_t **sizes,exr_error *e) {
  tdir_t count=TIFFNumberOfDirectories(tif),i;
  uint32_t selected_width=0,selected_height=0,*dimensions=NULL;
  exr_status status=EXR_OK;
  if(!count) return exr_fail(e,EXR_FORMAT,"TIFF contains no directories");
  if(count > EXR_IMAGE_MAX_PAGES) return exr_fail(e,EXR_LIMIT,"TIFF exceeds 4096 pages");
  if(sizes) {
    dimensions=malloc((size_t)count*2*sizeof(*dimensions));
    if(!dimensions) return exr_fail(e,EXR_MEMORY,"Image page size allocation failed");
  }
  for(i = 0; i < count; i++) {
    uint32_t w = 0,h = 0;
    if((i && !TIFFReadDirectory(tif)) || !TIFFGetField(tif,TIFFTAG_IMAGEWIDTH,&w) ||
       !TIFFGetField(tif,TIFFTAG_IMAGELENGTH,&h))
      status=exr_fail(e,EXR_FORMAT,"Invalid TIFF directory dimensions");
    else status=image_limits(w,h,1,e);
    if(status!=EXR_OK) break;
    if(i==page) { selected_width=w;selected_height=h; }
    if(dimensions) { dimensions[2*i]=w;dimensions[2*i+1]=h; }
  }
  if(status==EXR_OK && !TIFFLastDirectory(tif)) status=exr_fail(e,EXR_FORMAT,"Invalid TIFF directory chain");
  if(status==EXR_OK && page>=count) status=exr_fail(e,EXR_LIMIT,"TIFF page index exceeds directory count");
  if(status!=EXR_OK) { free(dimensions);return status; }
  *width=selected_width;*height=selected_height;*pages=count;
  if(sizes) *sizes=dimensions;
  return EXR_OK;
}
static exr_status tiff_probe(const unsigned char *data,size_t size,size_t total,size_t page,uint32_t *width,uint32_t *height,
                             size_t *pages,uint32_t **sizes,exr_error *e) {
  exr_error local;
  if(!e) e=&local;
  tiff_memory memory={0};TIFF *tif=tiff_open(data,size,total,&memory,e);
  exr_status status=tif ? tiff_inspect(tif,page,width,height,pages,sizes,e) : e->code;
  if(tif) TIFFClose(tif);
  if((status==EXR_OK || status==EXR_FORMAT) && size<total && memory.short_read) {
    if(sizes) { free(*sizes);*sizes=NULL; }
    *pages=0;
    return exr_fail(e,EXR_OK,"");
  }
  return status;
}
static exr_status tiff_decode(const unsigned char *data,size_t size,size_t page,const exr_control *control,exr_bitmap *out,exr_error *e) {
  tiff_memory memory; TIFF *tif; uint32_t w = 0,h = 0; size_t bytes,pages; exr_status status;
  tif = tiff_open(data,size,size,&memory,e);
  if(!tif) return e ? e->code : EXR_FORMAT;
  status = tiff_inspect(tif,page,&w,&h,&pages,NULL,e);
  if(status == EXR_OK && exr_control_cancel(control,e) != EXR_OK) status = EXR_CANCELLED;
  if(status == EXR_OK && page+1!=pages && !TIFFSetDirectory(tif,(tdir_t)page))
    status = exr_fail(e,EXR_FORMAT,"Invalid TIFF directory dimensions");
  bytes = (size_t)w * h * 4;
  if(status == EXR_OK) {
    out->pixels = malloc(bytes);
    if(!out->pixels) status = exr_fail(e,EXR_MEMORY,"TIFF pixel allocation failed");
    else { out->width = w; out->height = h; out->stride = w * 4; out->channels = 4; }
  }
  if(status == EXR_OK && !TIFFReadRGBAImageOriented(tif,w,h,(uint32_t *)out->pixels,ORIENTATION_TOPLEFT,0))
    status = exr_fail(e,EXR_FORMAT,"TIFF decoding failed");
  /* libtiff returns associated-alpha ABGR words. Public bitmaps and the
     shared image compositor use straight RGBA, independent of host endian. */
  for(size_t y=0;status==EXR_OK && y<h;y++) {
    if(!(y&31) && exr_control_cancel(control,e)!=EXR_OK) { status=EXR_CANCELLED;break; }
    for(size_t x=0;x<w;x++) {
      size_t at=y*w+x;uint32_t sample=((uint32_t *)out->pixels)[at];
      unsigned alpha=TIFFGetA(sample),rgb[3]={TIFFGetR(sample),TIFFGetG(sample),TIFFGetB(sample)};
      unsigned char *pixel=out->pixels+at*4;
      for(unsigned k=0;k<3;k++) {
        unsigned value=alpha ? (rgb[k]*255+alpha/2)/alpha : 0;
        pixel[k]=(unsigned char)(value>255 ? 255 : value);
      }
      pixel[3]=(unsigned char)alpha;
    }
  }
  if(status == EXR_OK && exr_control_cancel(control,e) != EXR_OK) status = EXR_CANCELLED;
  TIFFClose(tif);
  if(status != EXR_OK) clear_bitmap(out);
  return status;
}
#endif

#if defined(EXR_ENABLE_IMAGE_AVIF)
/* A short successful read means EOF to libavif. A missing box or directory
   inside the member must instead suspend parsing, even at a box boundary. */
static avifResult avif_prefix_read(avifIO *io,uint32_t flags,uint64_t offset,size_t n,avifROData *out) {
  const avifROData *prefix=io->data;
  if(flags || offset>io->sizeHint) return AVIF_RESULT_IO_ERROR;
  if(n>io->sizeHint-offset) n=(size_t)(io->sizeHint-offset);
  if(!n) { *out=(avifROData){prefix->data,0};return AVIF_RESULT_OK; }
  if(offset>prefix->size || n>prefix->size-(size_t)offset) return AVIF_RESULT_WAITING_ON_IO;
  out->data=prefix->data+(size_t)offset;out->size=n;
  return AVIF_RESULT_OK;
}
static exr_status avif_open(const unsigned char *data,size_t size,avifIO *io,avifDecoder **out,exr_error *e) {
  avifDecoder *decoder = avifDecoderCreate();
  avifResult result;
  *out=NULL;
  if(!decoder) return exr_fail(e,EXR_MEMORY,"AVIF decoder allocation failed");
  decoder->maxThreads = 1;
  decoder->imageSizeLimit = (uint32_t)EXR_IMAGE_MAX_PIXELS;
  decoder->imageDimensionLimit = EXR_IMAGE_MAX_DIMENSION;
  decoder->strictFlags = AVIF_STRICT_DISABLED;
  if(io) { avifDecoderSetIO(decoder,io); result=AVIF_RESULT_OK; }
  else result=avifDecoderSetIOMemory(decoder,data,size);
  if(result==AVIF_RESULT_OK) result=avifDecoderParse(decoder);
  if(result != AVIF_RESULT_OK) {
    avifDecoderDestroy(decoder);
    if(io && result==AVIF_RESULT_WAITING_ON_IO) return EXR_OK;
    return exr_fail(e,result==AVIF_RESULT_OUT_OF_MEMORY ? EXR_MEMORY : EXR_FORMAT,"AVIF parse failed: %s",avifResultToString(result));
  }
  *out=decoder;return EXR_OK;
}
static exr_status avif_probe(const unsigned char *data,size_t size,size_t total,uint32_t *width,uint32_t *height,size_t *pages,exr_error *e) {
  avifROData prefix={data,size};
  avifIO io={.read=avif_prefix_read,.sizeHint=total,.persistent=AVIF_TRUE,.data=&prefix};
  avifDecoder *decoder;
  exr_status status=avif_open(data,size,size<total ? &io : NULL,&decoder,e);
  if(!decoder) return status;
  if(!decoder->imageCount) { avifDecoderDestroy(decoder); return exr_fail(e,EXR_FORMAT,"AVIF contains no frames"); }
  *width = decoder->image->width; *height = decoder->image->height; *pages = decoder->imageCount;
  avifDecoderDestroy(decoder);
  return image_limits(*width,*height,*pages,e);
}
static exr_status avif_decode(const unsigned char *data,size_t size,size_t page,const exr_control *control,exr_bitmap *out,exr_error *e) {
  avifDecoder *decoder; avifRGBImage rgb; avifResult result; size_t i; uint32_t w,h; exr_status status;
  status=avif_open(data,size,NULL,&decoder,e);
  if(status!=EXR_OK) return status;
  if(!decoder->imageCount) { status=exr_fail(e,EXR_FORMAT,"AVIF contains no frames");goto done; }
  status=image_limits(decoder->image->width,decoder->image->height,(size_t)decoder->imageCount,e);
  if(status!=EXR_OK) goto done;
  if(page >= (size_t)decoder->imageCount) { status=exr_fail(e,EXR_LIMIT,"AVIF page index exceeds frame count");goto done; }
  if(decoder->imageCount > 1 && (size_t)decoder->image->width * decoder->image->height * 4 > EXR_IMAGE_MAX_EXPANDED / (size_t)decoder->imageCount) {
    status = exr_fail(e,EXR_LIMIT,"AVIF expanded frames exceed the decode budget"); goto done;
  }
  result = AVIF_RESULT_OK;
  for(i = 0; i <= page; i++) {
    if(exr_control_cancel(control,e) != EXR_OK) { status = EXR_CANCELLED; goto done; }
    result = avifDecoderNextImage(decoder);
    if(result != AVIF_RESULT_OK) break;
  }
  if(result != AVIF_RESULT_OK) { status = exr_fail(e,EXR_FORMAT,"AVIF decoding failed: %s",avifResultToString(result)); goto done; }
  w = decoder->image->width; h = decoder->image->height;
  status = image_limits(w,h,1,e); if(status != EXR_OK) goto done;
  out->pixels = malloc((size_t)w * h * 4);
  if(!out->pixels) { status = exr_fail(e,EXR_MEMORY,"AVIF pixel allocation failed"); goto done; }
  out->width = w; out->height = h; out->stride = w * 4; out->channels = 4;
  avifRGBImageSetDefaults(&rgb,decoder->image);
  rgb.width = w; rgb.height = h; rgb.depth = 8; rgb.format = AVIF_RGB_FORMAT_RGBA;
  rgb.pixels = out->pixels; rgb.rowBytes = out->stride;
  result = avifImageYUVToRGB(decoder->image,&rgb);
  if(result != AVIF_RESULT_OK) status = exr_fail(e,EXR_FORMAT,"AVIF color conversion failed: %s",avifResultToString(result));
  if(status == EXR_OK && exr_control_cancel(control,e) != EXR_OK) status = EXR_CANCELLED;
done:
  avifDecoderDestroy(decoder);
  if(status != EXR_OK) clear_bitmap(out);
  return status;
}
#endif

static exr_status probe_page(image_kind kind,const unsigned char *data,size_t size,size_t total,
                             uint32_t *width,uint32_t *height,size_t *pages,int *components,exr_error *e) {
  *width = *height = 0; *pages = 0;
  switch(kind) {
    case EXR_IMAGE_PNG:
    case EXR_IMAGE_JPEG:
    case EXR_IMAGE_BMP: {
      int w=0,h=0,short_read;
      int valid=exr_stb_info(data,(int)size,&w,&h,&short_read,components);
      if(short_read && size<total) return EXR_OK;
      if(!valid || short_read || w <= 0 || h <= 0)
        return exr_fail(e,EXR_FORMAT,"Unsupported or damaged image header");
      *width = (uint32_t)w; *height = (uint32_t)h; *pages = 1;
      return image_limits(*width,*height,*pages,e);
    }
    case EXR_IMAGE_GIF: return gif_probe(data,size,size<total,width,height,pages,e);
    case EXR_IMAGE_WEBP:
#if defined(EXR_ENABLE_IMAGE_WEBP)
      return webp_probe(data,size,total,width,height,pages,e);
#else
      return unavailable("WebP",e);
#endif
    case EXR_IMAGE_TIFF:
#if defined(EXR_ENABLE_IMAGE_TIFF)
      return tiff_probe(data,size,total,0,width,height,pages,NULL,e);
#else
      return unavailable("TIFF",e);
#endif
    case EXR_IMAGE_AVIF:
#if defined(EXR_ENABLE_IMAGE_AVIF)
      return avif_probe(data,size,total,width,height,pages,e);
#else
      return unavailable("AVIF",e);
#endif
    default:
      return exr_fail(e,EXR_FORMAT,"Unsupported image format");
  }
}

/* Entry check shared by the public image calls: one encoded-size limit and a
   fresh stb allocation budget, whose exhaustion exr_image_budget_status reports. */
static exr_status image_input(const void *data,size_t size,exr_error *e) {
  if(!data || !size) return exr_fail(e,EXR_ARGUMENT,"Invalid image header input/output");
  if(size > EXR_IMAGE_MAX_INPUT) return exr_fail(e,EXR_LIMIT,"Encoded image exceeds 32 MiB");
  exr_image_budget_reset();
  return EXR_OK;
}
exr_status exr_image_page_count(const void *data,size_t size,size_t *count,exr_error *e) {
  uint32_t w,h; exr_status status;
  if(!count) return exr_fail(e,EXR_ARGUMENT,"Missing image page count output");
  *count = 0;
  status = image_input(data,size,e);
  if(status == EXR_OK)
    status=exr_image_budget_status(probe_page(exr_image_format_detect(data,size),data,size,size,&w,&h,count,NULL,e),e);
  return status;
}
/* Every page's size in one pass. GIF, WebP and AVIF frames share one canvas;
   TIFF directories are read once, in order. */
exr_status exr_image_probe(const void *data,size_t size,size_t total,uint32_t **sizes,size_t *count,exr_error *e) {
  uint32_t w=0,h=0;size_t pages=0,i;exr_status status;image_kind kind;
  if(!sizes || !count) return exr_fail(e,EXR_ARGUMENT,"Missing image page size output");
  *sizes = NULL; *count = 0;
  if(!size || size>total) return exr_fail(e,EXR_ARGUMENT,"Invalid image prefix size");
  status = image_input(data,total,e);
  if(status != EXR_OK) return status;
  kind=exr_image_format_detect(data,size);
  if(kind==EXR_IMAGE_UNKNOWN && size<total) {
    size_t header=0;
    uint64_t box=ftyp_size(data,size,&header);
    if(size<16 || (box>size && (box<=total || box==UINT64_MAX))) return EXR_OK;
  }
#if defined(EXR_ENABLE_IMAGE_TIFF)
  if(kind==EXR_IMAGE_TIFF) return tiff_probe(data,size,total,0,&w,&h,count,sizes,e);
#endif
  status=exr_image_budget_status(probe_page(kind,data,size,total,&w,&h,&pages,NULL,e),e);
  if(status != EXR_OK) return status;
  if(!pages) {
    if((kind==EXR_IMAGE_PNG || kind==EXR_IMAGE_JPEG || kind==EXR_IMAGE_BMP) && size>=1024*1024)
      return exr_fail(e,EXR_LIMIT,"CBZ image header exceeds 1 MiB");
    return EXR_OK;
  }
  *sizes = malloc(pages * 2 * sizeof(**sizes));
  if(!*sizes) return exr_fail(e,EXR_MEMORY,"Image page size allocation failed");
  for(i = 0; i < pages; i++) { (*sizes)[2 * i] = w; (*sizes)[2 * i + 1] = h; }
  *count = pages;
  return EXR_OK;
}
exr_status exr_image_page_dimensions(const void *data,size_t size,size_t page,uint32_t *width,uint32_t *height,exr_error *e) {
  size_t pages;exr_status status;image_kind kind;
  if(!width || !height) return exr_fail(e,EXR_ARGUMENT,"Missing image dimension output");
  *width = *height = 0;
  status = image_input(data,size,e);
  if(status != EXR_OK) return status;
  kind=exr_image_format_detect(data,size);
#if defined(EXR_ENABLE_IMAGE_TIFF)
  if(kind==EXR_IMAGE_TIFF) return tiff_probe(data,size,size,page,width,height,&pages,NULL,e);
#endif
  status=exr_image_budget_status(probe_page(kind,data,size,size,width,height,&pages,NULL,e),e);
  if(status!=EXR_OK) return status;
  if(page >= pages) { *width = *height = 0; return exr_fail(e,EXR_LIMIT,"Image page index exceeds page count"); }
  return status;
}
static exr_status decode_page(const void *data,size_t size,size_t page,const exr_control *control,exr_bitmap *out,exr_error *e);
exr_status exr_image_decode_page_control(const void *data,size_t size,size_t page,const exr_control *control,exr_bitmap *out,exr_error *e) {
  exr_status status;
  if(!out) return exr_fail(e,EXR_ARGUMENT,"Missing image output");
  memset(out,0,sizeof(*out));
  status = image_input(data,size,e);
  if(status == EXR_OK) status = exr_image_budget_status(decode_page(data,size,page,control,out,e),e);
  return status;
}
static exr_status decode_page(const void *data,size_t size,size_t page,const exr_control *control,exr_bitmap *out,exr_error *e) {
  uint32_t width=0,height=0;size_t pages=0;exr_status status;image_kind kind=exr_image_format_detect(data,size);
  int components=0;
#if defined(EXR_ENABLE_IMAGE_WEBP)
  if(kind==EXR_IMAGE_WEBP) return webp_decode(data,size,page,control,out,e);
#endif
#if defined(EXR_ENABLE_IMAGE_TIFF)
  if(kind==EXR_IMAGE_TIFF) return tiff_decode(data,size,page,control,out,e);
#endif
#if defined(EXR_ENABLE_IMAGE_AVIF)
  if(kind==EXR_IMAGE_AVIF) return avif_decode(data,size,page,control,out,e);
#endif
  status = probe_page(kind,data,size,size,&width,&height,&pages,&components,e);
  if(status != EXR_OK) return status;
  if(page >= pages) return exr_fail(e,EXR_LIMIT,"Image page index exceeds page count");
  if(exr_control_cancel(control,e) != EXR_OK) return EXR_CANCELLED;
  /* Three-component JPEGs have identical RGBA semantics in the PDF and
     general readers. Leave grayscale and CMYK conversion to stb here. */
  if(kind==EXR_IMAGE_JPEG && components==3)
    return exr_pdf_jpeg_decode(data,size,3,control,out,e);
  /* Reject a multi-frame expansion before the codec allocates its frame
     array. GIF compositing needs every preceding frame. */
  if(kind == EXR_IMAGE_GIF && pages > 1 && (size_t)width * height * 4 > EXR_IMAGE_GIF_MAX_EXPANDED / pages)
    return exr_fail(e,EXR_LIMIT,"GIF expanded frames exceed the 96 MiB decode budget");
  switch(kind) {
    case EXR_IMAGE_PNG:
    case EXR_IMAGE_JPEG:
    case EXR_IMAGE_BMP: {
      int w = (int)width,h = (int)height,channels = 0;
      unsigned char *pixels = stbi_load_from_memory(data,(int)size,&w,&h,&channels,4);
      if(!pixels) return exr_fail(e,EXR_FORMAT,"Image decoding failed");
      if((size_t)w * h * 4 > EXR_IMAGE_MAX_EXPANDED) { stbi_image_free(pixels); return exr_fail(e,EXR_LIMIT,"Image expand exceeds decode budget"); }
      out->pixels=exr_image_take_pixels(pixels,(size_t)w*h*4);
      if(!out->pixels) return exr_fail(e,EXR_FORMAT,"Image decoder returned incomplete pixels");
      out->width = (uint32_t)w; out->height = (uint32_t)h; out->stride = (uint32_t)w * 4; out->channels = 4;
      return EXR_OK;
    }
    case EXR_IMAGE_GIF: return gif_decode(data,size,page,control,out,e);
    default: return exr_fail(e,EXR_FORMAT,"Unsupported image format");
  }
}
exr_status exr_image_decode_page(const void *data,size_t size,size_t page,exr_bitmap *out,exr_error *e) {
  return exr_image_decode_page_control(data,size,page,NULL,out,e);
}
exr_status exr_image_decode_control(const void *data,size_t size,const exr_control *control,exr_bitmap *out,exr_error *e) {
  return exr_image_decode_page_control(data,size,0,control,out,e);
}
