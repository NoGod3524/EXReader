/* SPDX-License-Identifier: MIT */
#include "graphics_internal.h"
typedef union {
  size_t size;
#ifdef _MSC_VER
  /* MSVC's C headers omit max_align_t; preserve its 16-byte malloc alignment. */
  __declspec(align(16)) unsigned char alignment[16];
#else
  max_align_t alignment;
#endif
} allocation;
#ifdef _MSC_VER
#define IMAGE_TLS __declspec(thread)
#else
#define IMAGE_TLS _Thread_local
#endif
static IMAGE_TLS size_t working_bytes;
static IMAGE_TLS int allocation_limited;
static IMAGE_TLS int allocation_failed;
static void *image_allocate(size_t n) {
  allocation *p;
  if (n > 128 * 1024 * 1024 - working_bytes) {
    allocation_limited = 1;
    return NULL;
  }
  p = malloc(sizeof(*p) + n);
  if (!p) {
    allocation_failed = 1;
    return NULL;
  }
  p->size = n;
  working_bytes += n;
  return p + 1;
}
static void image_free(void *memory) {
  allocation *p;
  if (!memory)
    return;
  p = (allocation *)memory - 1;
  working_bytes -= p->size;
  free(p);
}
static void *image_reallocate(void *memory, size_t n) {
  allocation *p, *next;
  size_t old;
  if (!memory)
    return image_allocate(n);
  p = (allocation *)memory - 1;
  old = p->size;
  if (n > 128 * 1024 * 1024 - (working_bytes - old)) {
    allocation_limited = 1;
    return NULL;
  }
  next = realloc(p, sizeof(*p) + n);
  if (!next) {
    allocation_failed = 1;
    return NULL;
  }
  next->size = n;
  working_bytes = working_bytes - old + n;
  return next + 1;
}
#define STBI_MALLOC image_allocate
#define STBI_REALLOC image_reallocate
#define STBI_FREE image_free
#define STB_IMAGE_IMPLEMENTATION
#define STBI_ONLY_PNG
#define STBI_ONLY_JPEG
#define STBI_ONLY_BMP
#define STBI_ONLY_GIF
#define STBI_NO_STDIO
#define STBI_MAX_DIMENSIONS INT_MAX /* Dimensions are checked after reading the header. */
#include <stb_image.h>
/* Keep the real prefix as stb's rewind buffer. Its normal memory reader
   synthesizes zeroes at EOF, which can complete a split JPEG SOF marker. */
static int probe_read(void *context,char *buffer,int n) {
  (void)buffer;(void)n;*(int *)context=1;return 0;
}
static void probe_skip(void *context,int n) { (void)n;*(int *)context=1; }
static int probe_eof(void *context) { return *(int *)context; }
int exr_stb_info(const unsigned char *data,int size,int *w,int *h,int *short_read,int *components) {
  stbi__context s={0};
  int valid;
  *short_read=0;
  stbi__start_mem(&s,data,size);
  s.io=(stbi_io_callbacks){probe_read,probe_skip,probe_eof};
  s.io_user_data=short_read;s.read_from_callbacks=1;s.buflen=sizeof(s.buffer_start);
  valid=stbi__info_main(&s,w,h,NULL);
  /* stb's public JPEG info collapses four encoded planes to three. */
  if(components) *components=valid ? s.img_n : 0;
  return valid;
}
/* Remove the stb budget prefix in place so the caller owns a plain malloc
   pointer. The move overlaps and leaves no second full-size allocation. */
unsigned char *exr_image_take_pixels(unsigned char *pixels,size_t size) {
  allocation *p=(allocation *)pixels-1;
  if(p->size>working_bytes) { free(p);return NULL; }
  working_bytes-=p->size;
  if(size>p->size) { free(p);return NULL; }
  return memmove(p,pixels,size);
}
/* Reuse the pinned stb entropy/IDCT and row resamplers. Its public JPEG loader
   converts CMYK to RGB too early for PDF Decode, color keys and ICCBased.
   Row reconstruction follows stb_image's load_jpeg_image (dual MIT/public domain). */
exr_status exr_pdf_jpeg_decode(const void *data,size_t size,unsigned components,
                              const exr_control *control,exr_bitmap *out,exr_error *e) {
  stbi__context context; stbi__jpeg *jpeg=NULL; stbi__resample rows[4];
  unsigned char *planes[4]; uint32_t width,height,y,x; unsigned k;
  exr_status status;
  memset(out,0,sizeof(*out));
  status=exr_image_dimensions(data,size,&width,&height,e); if(status!=EXR_OK) return status;
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  jpeg=calloc(1,sizeof(*jpeg)); if(!jpeg) return exr_fail(e,EXR_MEMORY,"JPEG component state allocation failed");
  stbi__start_mem(&context,data,(int)size); context.img_n=0; jpeg->s=&context; stbi__setup_jpeg(jpeg);
  status=EXR_FORMAT;
  if(!stbi__decode_jpeg_image(jpeg)) goto done;
  if((components!=3 && components!=4) || context.img_n!=(int)components ||
     context.img_x!=width || context.img_y!=height ||
     (components==4 && jpeg->app14_color_transform!=-1 &&
      jpeg->app14_color_transform!=0 && jpeg->app14_color_transform!=2)) goto done;
  if(exr_control_cancel(control,e)!=EXR_OK) { status=EXR_CANCELLED; goto done; }
  /* Progressive scans have completed IDCT. Their coefficient planes no
     longer participate in upsampling, so release them before allocating
     RGBA. Clear the owners for stb's normal cleanup on every exit. */
  for(k=0;k<components;k++) {
    image_free(jpeg->img_comp[k].raw_coeff);
    jpeg->img_comp[k].raw_coeff=NULL; jpeg->img_comp[k].coeff=NULL;
  }
  for(k=0;k<components;k++) {
    stbi__resample *r=&rows[k];
    jpeg->img_comp[k].linebuf=image_allocate((size_t)width+3);
    if(!jpeg->img_comp[k].linebuf) goto done;
    r->hs=jpeg->img_h_max/jpeg->img_comp[k].h; r->vs=jpeg->img_v_max/jpeg->img_comp[k].v;
    r->ystep=r->vs/2; r->w_lores=((int)width+r->hs-1)/r->hs; r->ypos=0;
    r->line0=r->line1=jpeg->img_comp[k].data;
    if(r->hs==1 && r->vs==1) r->resample=resample_row_1;
    else if(r->hs==1 && r->vs==2) r->resample=stbi__resample_row_v_2;
    else if(r->hs==2 && r->vs==1) r->resample=stbi__resample_row_h_2;
    else if(r->hs==2 && r->vs==2) r->resample=jpeg->resample_row_hv_2_kernel;
    else r->resample=stbi__resample_row_generic;
  }
  if((size_t)width*height*4>128*1024*1024-working_bytes) { status=EXR_LIMIT;goto done; }
  out->pixels=malloc((size_t)width*height*4);
  if(!out->pixels) { status=EXR_MEMORY; goto done; }
  /* A full-resolution first plane needs no interpolation. Store its rows
     in the untouched tail of the result and drop the padded IDCT plane
     before writing RGBA. For h remaining rows, input starts 3*h rows of
     width bytes ahead of output. Only the final row can overlap. */
  if(rows[0].hs==1 && rows[0].vs==1) {
    unsigned char *tail=out->pixels+(size_t)width*height*3;
    for(y=0;y<height;y++)
      memcpy(tail+(size_t)y*width,jpeg->img_comp[0].data+(size_t)y*jpeg->img_comp[0].w2,width);
    image_free(jpeg->img_comp[0].raw_data);
    jpeg->img_comp[0].raw_data=NULL; jpeg->img_comp[0].data=NULL;
    jpeg->img_comp[0].w2=(int)width;
    rows[0].line0=rows[0].line1=tail;
  }
  for(y=0;y<height;y++) {
    unsigned char *p=out->pixels+(size_t)y*width*4;
    if(!(y&63) && exr_control_cancel(control,e)!=EXR_OK) { status=EXR_CANCELLED; goto done; }
    for(k=0;k<components;k++) {
      stbi__resample *r=&rows[k]; int bottom=r->ystep>=r->vs/2;
      planes[k]=r->resample(jpeg->img_comp[k].linebuf,bottom ? r->line1 : r->line0,
                            bottom ? r->line0 : r->line1,r->w_lores,r->hs);
      if(++r->ystep>=r->vs) {
        r->ystep=0; r->line0=r->line1;
        if(++r->ypos<jpeg->img_comp[k].y) r->line1+=jpeg->img_comp[k].w2;
      }
    }
    if(y+1==height && !jpeg->img_comp[0].raw_data)
      planes[0]=memcpy(jpeg->img_comp[0].linebuf,planes[0],width);
    if(components==3) {
      if(jpeg->rgb==3 || (jpeg->app14_color_transform==0 && !jpeg->jfif)) {
        for(x=0;x<width;x++) {
          for(k=0;k<3;k++) p[x*4+k]=planes[k][x];
          p[x*4+3]=255;
        }
      } else jpeg->YCbCr_to_RGB_kernel(p,planes[0],planes[1],planes[2],(int)width,4);
    } else if(jpeg->app14_color_transform==2) {
      jpeg->YCbCr_to_RGB_kernel(p,planes[0],planes[1],planes[2],(int)width,4);
      for(x=0;x<width;x++) { for(k=0;k<3;k++) p[x*4+k]=(unsigned char)(255-p[x*4+k]); p[x*4+3]=planes[3][x]; }
    } else for(x=0;x<width;x++) for(k=0;k<4;k++) p[x*4+k]=planes[k][x];
  }
  out->width=width; out->height=height; out->stride=width*4; out->channels=4; status=EXR_OK;
done:
  stbi__cleanup_jpeg(jpeg); free(jpeg);
  if(status!=EXR_OK) {
    free(out->pixels); memset(out,0,sizeof(*out));
    if(status!=EXR_CANCELLED) status=allocation_limited ? EXR_LIMIT : allocation_failed ? EXR_MEMORY : status;
    return exr_fail(e,status,components==4 ? "Four-component JPEG decoding failed" : "RGB JPEG decoding failed");
  }
  return exr_fail(e,EXR_OK,"");
}
void exr_image_budget_reset(void) { allocation_limited=allocation_failed=0; }
exr_status exr_image_budget_status(exr_status status,exr_error *e) {
  if(status==EXR_FORMAT && allocation_limited) return exr_fail(e,EXR_LIMIT,"Image decoding exceeds the working budget");
  if(status==EXR_FORMAT && allocation_failed) return exr_fail(e,EXR_MEMORY,"Image decoding allocation failed");
  return status;
}
exr_status exr_image_dimensions(const void *data,size_t n,uint32_t *width,uint32_t *height,exr_error *e) {
  uint32_t w=0,h=0; exr_status status;
  if(width) *width=0;
  if(height) *height=0;
  if(!width || !height) return exr_fail(e,EXR_ARGUMENT,"Invalid image header input/output");
  status=exr_image_page_dimensions(data,n,0,&w,&h,e);
  if(status!=EXR_OK) return status;
  *width=w; *height=h; return exr_fail(e,EXR_OK,"");
}
exr_status exr_image_decode(const void *data, size_t n, exr_bitmap *out, exr_error *e) {
  return exr_image_decode_page_control(data,n,0,NULL,out,e);
}
