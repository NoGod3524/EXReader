/* SPDX-License-Identifier: MIT */
/* The feature macro must precede every header: the project headers below pull
   system headers first, and glibc then fixes its feature set so that
   clock_gettime stays undeclared. */
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#include "pdf_raster_internal.h"
#include "canvas_internal.h"
#include "pdf_face_internal.h"
#include "icc_internal.h"
#include "pixels_internal.h"
#include <float.h>
#ifdef EXR_ENABLE_DIAG_BENCH
#include <stdio.h>
#include <time.h>
#ifdef _WIN32
#include <windows.h>
#endif
double exr_pdf_diag_ms(void) {
#ifdef _WIN32
  LARGE_INTEGER t,f;
  QueryPerformanceCounter(&t);QueryPerformanceFrequency(&f);
  return (double)t.QuadPart*1000/(double)f.QuadPart;
#else
  struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);
  return (double)t.tv_sec*1000+(double)t.tv_nsec/1e6;
#endif
}
_Thread_local double diag_source_ms,diag_mask_ms,diag_image_ms;
_Thread_local size_t diag_sources,diag_masks;
_Thread_local FILE *exr_pdf_diag_trace;
#endif
typedef struct { const exr_pdf_font *key; exr_pdf_face *face; unsigned char geometric; } paint_face;
/* Simple fonts have a fixed glyph name and advance for each byte.
   Only untransformed outline commands are reusable across pages. */
typedef struct {
  exr_vector_segment *segments;
  size_t count,work;
  unsigned key;
  uint32_t dictionary;
  size_t face_bytes;
  double width;
} paint_outline;
#define OUTLINE_SLOTS 512u
#define BOOK_BITS 10u
#define BOOK_OUTLINES (1u<<BOOK_BITS)
static void free_book_outlines(void *data) {
  paint_outline *entries=data;
  if(entries) for(size_t i=0;i<BOOK_OUTLINES;i++) free(entries[i].segments);
  free(entries);
}
typedef struct { unsigned char *pixels;size_t bytes; } paint_mask;
/* Pattern colours have a resource identity as well as components. Keep the
   two selectors local to each content stream and its q/Q frames. The ordinary
   walker still owns paths, clipping, text, forms, images and transparency. */
typedef struct {
  uint32_t id,base,resources;
  unsigned enabled;
  double rgb[3],anchor[6];
} pattern_color;
typedef struct { pattern_color fill,stroke; } pattern_pair;
typedef struct pdf_painter pdf_painter;
typedef struct {
  pdf_painter *painter;
  exr_pdf_operator_fn visit;
  void *reader;
  uint32_t resources;
  double anchor[6];
  pattern_pair current,saved[128];
  size_t depth;
} pattern_scope;
typedef struct {
  double sx,sy;
  unsigned key,w,h;
  uint32_t dictionary;
  int left,top;
  unsigned char pixels[256];
} small_glyph;
struct pdf_painter {
  small_glyph *glyphs;
  small_glyph *local_glyphs;
  exr_pdf_shape_cache *shapes;
  unsigned shapes_shared;
  void **face_storage;
  exr_draw_sink_ex sink; exr_pdf_font_session font_session; exr_pdf_program_fn program; void *program_context; const exr_control *control; exr_raster_work *work;
  exr_icc *cmyk_profile;
  void **borrowed_slot;
  exr_pdf_file *file; /* mask rendering needs the object arena */
  size_t font_count,font_bytes,layer_budget,last_font; paint_face fonts[128];
  paint_outline *outlines,*book_outlines,*local_outlines;
  paint_mask group_masks[32];size_t group_depth,*mask_bytes;
  const exr_pdf_transfer *group_transfer[32],*tile_transfer;
  exr_canvas *bitmap_canvas;
  paint_mask cached_mask;
  uint32_t cached_smask;
  unsigned mask_width,mask_height;
  size_t mask_work;
  double mask_matrix[6];
  unsigned char text_coverage[8][256];
  struct { double values[3]; const unsigned char *coverage; unsigned space; uint32_t color; const exr_pdf_transfer *transfer; } glyph_ink;
  struct { double sx,sy,y; uint32_t dictionary; unsigned py4,base_hash,valid; int qy,oy; } glyph_run;
  struct { double ink[4]; unsigned intent,valid; uint32_t rgb; } display_ink;
  pdf_painter *parent;
  pattern_scope *patterns;
  void *reader;
  double initial[6],clip_matrix[6];
  uint32_t tile;
  size_t tile_bytes;
  struct { uint32_t id,resources; unsigned char rgba[4]; } dots[16];
  unsigned dot_count;
  struct {
    uint32_t base,resources;
    size_t count;
    double components[EXR_PDF_MAX_COLORANTS],rgb[3];
  } tint[4];
};
static paint_outline *book_outline_cache(pdf_painter *r) {
  if(!r->book_outlines) {
    void **slot=exr_pdf_outline_cache_slot(r->file,free_book_outlines);
    if(slot && !*slot) *slot=calloc(BOOK_OUTLINES,sizeof(paint_outline));
    if(slot) r->book_outlines=*slot;
  }
  return r->book_outlines;
}
/* exr_pdf_content_ops_resources receives the walker's private reader, not
   its drawing context. Bind the two for this synchronous visit only. Nested
   rasterizers push their own binding; unrelated text walks and mask probes
   have a different reader and bypass the decorator. */
#ifdef _MSC_VER
static __declspec(thread) pdf_painter *active_painter;
#else
static _Thread_local pdf_painter *active_painter;
#endif

static exr_status pattern_field(exr_pdf_file *file,uint32_t id,const char *key,uint32_t *out,exr_error *e) {
  return exr_pdf_resolve(file,exr_pdf_get(file,id,key),out,e);
}
static exr_status pattern_resource(pattern_scope *scope,exr_pdf_file *arena,uint32_t name,
                                   const char *kind,uint32_t *out,exr_error *e) {
  size_t n;char key[128];uint32_t dict;
  const unsigned char *s=exr_pdf_bytes(arena,name,&n);
  exr_pdf_file *file=scope->painter->file;
  if(!s || !n || n>=sizeof(key) || exr_pdf_value_at(arena,name)->kind!=EXR_PDF_NAME || memchr(s,0,n))
    return exr_fail(e,EXR_FORMAT,"Invalid PDF pattern resource name");
  memcpy(key,s,n);key[n]=0;
  exr_status status=pattern_field(file,scope->resources,kind,&dict,e);
  return status==EXR_OK ? pattern_field(file,dict,key,out,e) : status;
}
static int pattern_number(exr_pdf_file *file,uint32_t id,double *out) {
  const exr_pdf_value *v=exr_pdf_value_at(file,id);
  if(!v || (v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL)) return 0;
  *out=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
  return isfinite(*out) && fabs(*out)<=1e7;
}
static exr_status pattern_space(pattern_scope *scope,pattern_color *color,exr_pdf_file *arena,uint32_t name,exr_error *e) {
  exr_pdf_file *file=scope->painter->file;
  uint32_t id=EXR_PDF_NONE,base=EXR_PDF_NONE;
  color->enabled=0;
  if(!exr_pdf_name_is(arena,name,"Pattern")) {
    if(exr_pdf_name_is(arena,name,"DeviceGray") || exr_pdf_name_is(arena,name,"DeviceRGB") ||
       exr_pdf_name_is(arena,name,"DeviceCMYK")) return EXR_OK;
    exr_status status=pattern_resource(scope,arena,name,"ColorSpace",&id,e);
    if(status!=EXR_OK) return status;
    const exr_pdf_value *v=exr_pdf_value_at(file,id);
    if(v && v->kind==EXR_PDF_ARRAY && v->first!=EXR_PDF_NONE) {
      uint32_t first=v->first,next=exr_pdf_value_at(file,first)->next;
      status=exr_pdf_resolve(file,first,&id,e);
      if(status!=EXR_OK) return status;
      if(!exr_pdf_name_is(file,id,"Pattern")) return EXR_OK;
      /* [/Pattern] is the array spelling of the colored space. */
      if(next!=EXR_PDF_NONE) {
        if(exr_pdf_value_at(file,next)->next!=EXR_PDF_NONE)
          return exr_fail(e,EXR_FORMAT,"Invalid uncolored PDF pattern space");
        status=exr_pdf_resolve(file,next,&base,e);
        if(status!=EXR_OK) return status;
        if(base==EXR_PDF_NONE) return exr_fail(e,EXR_FORMAT,"Missing PDF pattern base color space");
      }
    } else if(!exr_pdf_name_is(file,id,"Pattern")) return EXR_OK;
  }
  color->enabled=1;color->base=base;color->id=EXR_PDF_NONE;color->resources=scope->resources;
  return EXR_OK;
}
static exr_status pattern_select(pattern_scope *scope,pattern_color *color,exr_pdf_file *arena,
                                const uint32_t *args,size_t n,exr_error *e) {
  pdf_painter *r=scope->painter;
  if(!n || n>EXR_PDF_MAX_COLORANTS+1) return exr_fail(e,EXR_FORMAT,"Invalid PDF pattern operands");
  exr_status status=pattern_resource(scope,arena,args[n-1],"Pattern",&color->id,e);
  if(status!=EXR_OK) return status;
  if(color->id==EXR_PDF_NONE) return exr_fail(e,EXR_FORMAT,"Missing PDF pattern resource");
  memcpy(color->anchor,scope->anchor,sizeof(color->anchor));
  if(color->base==EXR_PDF_NONE)
    return n==1 ? EXR_OK : exr_fail(e,EXR_FORMAT,"Colored PDF pattern takes no base color");
  exr_pdf_colorspace *space=NULL;
  double components[EXR_PDF_MAX_COLORANTS]={0};
  for(size_t i=0;i+1<n;i++) if(!pattern_number(arena,args[i],components+i))
    return exr_fail(e,EXR_FORMAT,"Invalid PDF pattern component");
  unsigned slot=color->id%4;
  for(unsigned i=0;i<4;i++) if(r->tint[i].count==n && r->tint[i].base==color->base && r->tint[i].resources==color->resources &&
     !memcmp(components,r->tint[i].components,(n-1)*sizeof(double))) {
    memcpy(color->rgb,r->tint[i].rgb,sizeof(r->tint[slot].rgb));
    return EXR_OK;
  }
  status=exr_pdf_colorspace_open(r->file,color->base,r->file,color->resources,r->control,&space,e);
  if(status!=EXR_OK) return status;
  if(n-1!=exr_pdf_colorspace_components(space)) status=exr_fail(e,EXR_FORMAT,"Wrong PDF pattern component count");
  else if(!exr_vector_work(r->work,exr_pdf_colorspace_cost(space))) status=exr_fail(e,EXR_LIMIT,"PDF pattern color work limit");
  else status=exr_pdf_colorspace_rgb(space,components,color->rgb,e);
  if(status==EXR_OK) {
    if(r->tint[slot].count) slot=(slot+1)%4;
    r->tint[slot].count=n;r->tint[slot].base=color->base;r->tint[slot].resources=color->resources;
    memcpy(r->tint[slot].components,components,(n-1)*sizeof(double));
    memcpy(r->tint[slot].rgb,color->rgb,sizeof(r->tint[slot].rgb));
  }
  exr_pdf_colorspace_free(space);
  return status;
}
static exr_status pattern_op(void *ctx,exr_pdf_file *arena,const char *op,const uint32_t *args,size_t n,exr_error *e) {
  pattern_scope *scope=ctx;
  pattern_color *color=op[0]>='A' && op[0]<='Z' ? &scope->current.stroke : &scope->current.fill;
  if(n==1 && (!strcmp(op,"cs") || !strcmp(op,"CS"))) {
    exr_status status=pattern_space(scope,color,arena,args[0],e);
    if(status!=EXR_OK || color->enabled) return status;
  } else if(color->enabled && (!strcmp(op,"scn") || !strcmp(op,"SCN")))
    return pattern_select(scope,color,arena,args,n,e);
  else if(!strcmp(op,"rg") || !strcmp(op,"RG") || !strcmp(op,"k") || !strcmp(op,"K") ||
          !strcmp(op,"g") || !strcmp(op,"G")) color->enabled=0;
  else if(!strcmp(op,"q") && scope->depth<128) scope->saved[scope->depth++]=scope->current;
  else if(!strcmp(op,"Q") && scope->depth) scope->current=scope->saved[--scope->depth];
  return scope->visit(scope->reader,arena,op,args,n,e);
}
exr_status exr_pdf_paint_ops_resources(exr_pdf_file *file,uint32_t resources,const void *data,size_t size,
  exr_pdf_operator_fn visit,void *reader,size_t *budget,const exr_control *control,exr_error *e) {
  pdf_painter *r=active_painter;
  int root=r && !r->reader;
  if(root && file==r->file) r->reader=reader;
  if(!r || file!=r->file || reader!=r->reader ||
     (!r->patterns && exr_pdf_get(file,resources,"Pattern")==EXR_PDF_NONE))
    return exr_pdf_content_ops_resources(file,resources,data,size,visit,reader,budget,control,e);
  pattern_scope *outer=r->patterns,*scope=calloc(1,sizeof(*scope));
  if(!scope) return exr_fail(e,EXR_MEMORY,"PDF pattern state allocation failed");
  scope->painter=r;scope->visit=visit;scope->reader=reader;scope->resources=resources;
  if(outer) scope->current=outer->current;
  memcpy(scope->anchor,root ? r->initial : r->clip_matrix,sizeof(scope->anchor));
  r->patterns=scope;
  exr_status status=exr_pdf_content_ops_resources(file,resources,data,size,pattern_op,scope,budget,control,e);
  r->patterns=outer;free(scope);
  return status;
}
/* Match the unbiased byte conversion of Uint8ClampedArray. Quantize PDF
   paint operands once, before the blend function sees them. Do not depend
   on the host rounding mode or change the precision of group composition. */
static unsigned color_byte(double component) {
  double value=component*255;
  unsigned lower=(unsigned)value;
  double delta=value-(lower+.5);
  /* PDF fractions accumulate decimal digits using powers of 0.1. Even
     a single digit can land one floating-point step above a half byte. */
  if(fabs(delta)<=DBL_EPSILON*value) return lower+(lower&1);
  return lower+(delta>0);
}
/* Output transfer is separate from source colour conversion, opacity,
   and the scalar transfer function of a soft mask. */
static uint32_t transfer_rgba(const exr_pdf_transfer *map,uint32_t rgba) {
  if(!map) return rgba;
  return ((uint32_t)map->channel[0][rgba>>24]<<24) |
         ((uint32_t)map->channel[1][(rgba>>16)&255]<<16) |
         ((uint32_t)map->channel[2][(rgba>>8)&255]<<8) | (rgba&255);
}
static void transfer_components(const exr_pdf_transfer *map,double *color,unsigned space) {
  for(unsigned k=0;k<(space==EXR_GROUP_CMYK ? 4u : 3u);k++) {
    unsigned v=color_byte(fmax(0,fmin(1,color[k])));
    /* Ink coverage has the opposite polarity to light intensity. */
    color[k]=(space==EXR_GROUP_CMYK ? 255-map->channel[k][255-v] : map->channel[k][v])/255.0;
  }
}
/* Synthetic paths use the same half-byte rule as DeviceGray and DeviceRGB
   page operators. Inputs have already been clamped to the unit interval. */
uint32_t exr_pdf_opaque_device_rgb(const double rgb[3]) {
  return (color_byte(rgb[0])<<24)|(color_byte(rgb[1])<<16)|(color_byte(rgb[2])<<8)|255u;
}
/* The fixed bitmap canvas owns the two-way default transform. Colour
   spaces opened during this walk can borrow its forward transform too.
   Leave a pre-existing document profile alone. The reader releases all
   its colour spaces before the painter detaches the borrowed pointer. */
static void release_default_profile(void *profile) { exr_icc_free(profile); }
static exr_status painter_cmyk(pdf_painter *r,exr_error *e) {
  exr_icc **slot=r->bitmap_canvas ? &r->bitmap_canvas->cmyk_profile : &r->cmyk_profile;
  exr_status status=*slot ? EXR_OK : exr_icc_default_cmyk(r->control,slot,e);
  if(status==EXR_OK) r->cmyk_profile=*slot;
  if(r->cmyk_profile && r->bitmap_canvas && r->bitmap_canvas->fixed_bitmap &&
     (!r->control || (!r->control->cancelled && !r->control->progress))) {
    void **cached=exr_pdf_cmyk_profile_slot(r->file,release_default_profile);
    if(!*cached) {
      *cached=r->cmyk_profile;
      r->borrowed_slot=cached;
    }
  }
  return status;
}
static uint32_t converted_rgb(const double rgb[3],unsigned a) {
  unsigned r=(unsigned)floor(rgb[0]*255+.5),g=(unsigned)floor(rgb[1]*255+.5),b=(unsigned)floor(rgb[2]*255+.5);
  return (r<<24)|(g<<16)|(b<<8)|a;
}
static uint32_t rgba(pdf_painter *paint,const exr_pdf_color *c,unsigned intent) {
  unsigned r,g,b,a=(unsigned)floor(c->alpha*255+.5);
  if(c->space==EXR_PDF_DEVICE_GRAY) r=g=b=color_byte(c->values[0]);
  else if(c->space==EXR_PDF_DEVICE_RGB) {
    r=color_byte(c->values[0]);g=color_byte(c->values[1]);b=color_byte(c->values[2]);
  }
  else { double rgb[3];exr_device_cmyk_rgb(paint->cmyk_profile,c->values,rgb,intent);
    return converted_rgb(rgb,a); }
  return (r<<24)|(g<<16)|(b<<8)|a;
}
static exr_status display_rgba(pdf_painter *r,const exr_pdf_color *c,unsigned intent,uint32_t *out,exr_error *e) {
  if(c->space!=EXR_PDF_DEVICE_CMYK) { *out=rgba(r,c,intent);return EXR_OK; }
  /* This painter uses one document display profile. Keep exact ink values
     and rendering intent; alpha is independent of the ICC conversion. */
  unsigned alpha=(unsigned)floor(c->alpha*255+.5);
  int reusable=!r->control || !r->control->cancelled;
  if(reusable && r->display_ink.valid && r->display_ink.intent==intent &&
     !memcmp(r->display_ink.ink,c->values,sizeof(r->display_ink.ink))) {
    *out=r->display_ink.rgb|alpha;
    return EXR_OK;
  }
  double rgb[3];
  exr_status status=exr_pdf_display_cmyk(r->file,c->values,intent,r->control,rgb,e);
  if(status==EXR_OK) {
    *out=converted_rgb(rgb,alpha);
    if(reusable) {
      memcpy(r->display_ink.ink,c->values,sizeof(r->display_ink.ink));
      r->display_ink.intent=intent;r->display_ink.rgb=*out&0xffffff00u;r->display_ink.valid=1;
    }
  }
  return status;
}
static void cmyk_color(exr_icc *profile,const exr_pdf_color *c,double out[4]) {
  double rgb[3];unsigned k;
  if(c->space==EXR_PDF_DEVICE_CMYK) { for(k=0;k<4;k++) out[k]=c->values[k];return; }
  if(c->space==EXR_PDF_DEVICE_GRAY) rgb[0]=rgb[1]=rgb[2]=c->values[0];
  else if(c->space==EXR_PDF_DEVICE_RGB) { for(k=0;k<3;k++) rgb[k]=c->values[k]; }
  else for(k=0;k<3;k++) rgb[k]=1-fmin(1,c->values[k]+c->values[3]);
  exr_device_cmyk_from_rgb(profile,rgb,out);
}
static void multiply(const double a[6],const double b[6],double out[6]) {
  out[0]=a[0]*b[0]+a[2]*b[1]; out[1]=a[1]*b[0]+a[3]*b[1];
  out[2]=a[0]*b[2]+a[2]*b[3]; out[3]=a[1]*b[2]+a[3]*b[3];
  out[4]=a[0]*b[4]+a[2]*b[5]+a[4]; out[5]=a[1]*b[4]+a[3]*b[5]+a[5];
}
/* Apply the mask separately to each element (ISO 32000-1 11.6.5.2).
   The rendered samples only depend on the mask, device matrix and extent.
   Keep one top-level result per fixed render. Nested masks never evict a
   buffer in use, and controlled renders retain all callbacks. */
static void drop_cached_mask(pdf_painter *r) {
  if(r->cached_mask.pixels) {
    exr_buffer_put(exr_pdf_buffer_pool(r->file),r->cached_mask.pixels,r->cached_mask.bytes);
    r->cached_mask=(paint_mask){0};
  }
}
static exr_status mask_begin(pdf_painter *r,const exr_pdf_paint_state *paint,paint_mask *mask,exr_error *e) {
  unsigned width=0,height=0; exr_status status;
  memset(mask,0,sizeof(*mask));
  if(paint->smask==EXR_PDF_NONE || exr_pdf_diag_skip(EXR_DIAG_SOFTMASK)) return EXR_OK;
  status=exr_sink_extent(&r->sink,&width,&height,e); if(status!=EXR_OK) return status;
  /* A bounded transparency group consumes only its own rectangle of a
     device-space mask. Rasterize that rectangle directly, and include
     the translated origin in the mask cache key. */
  double local[6];
  const double *matrix=paint->smask_matrix;
  const exr_canvas *canvas=r->bitmap_canvas;
  if(canvas && width==canvas->canvas_width && height==canvas->canvas_height &&
     (width!=canvas->bitmap.width || height!=canvas->bitmap.height) &&
     canvas->offset_x>=0 && canvas->offset_y>=0 &&
     canvas->bitmap.width<=width && canvas->bitmap.height<=height &&
     (unsigned)canvas->offset_x<=width-canvas->bitmap.width &&
     (unsigned)canvas->offset_y<=height-canvas->bitmap.height) {
    width=canvas->bitmap.width; height=canvas->bitmap.height;
    memcpy(local,matrix,sizeof(local));
    local[4]-=canvas->offset_x; local[5]-=canvas->offset_y;
    matrix=local;
  }
  if(!width || !height || width>(size_t)64*1024*1024/height || *r->mask_bytes>(size_t)64*1024*1024 ||
      (size_t)width*height>(size_t)64*1024*1024-*r->mask_bytes)
    return exr_fail(e,EXR_LIMIT,"PDF active soft masks exceed 64 MiB");
  int reuse=r->bitmap_canvas && !*r->mask_bytes && (!r->control || (!r->control->cancelled && !r->control->progress));
  size_t start_work=r->work->used;
  mask->bytes=(size_t)width*height;*r->mask_bytes+=mask->bytes;
  if(reuse && r->cached_mask.pixels) {
    if(r->cached_smask==paint->smask && width==r->mask_width && height==r->mask_height &&
       !memcmp(r->mask_matrix,matrix,sizeof(r->mask_matrix)) && exr_vector_work(r->work,r->mask_work)) {
      mask->pixels=r->cached_mask.pixels;
      return exr_sink_soft_mask(&r->sink,mask->pixels,width,height,e);
    }
    drop_cached_mask(r);
  }
#ifdef EXR_ENABLE_DIAG_BENCH
  double started=exr_pdf_diag_ms();
#endif
  status=exr_pdf_soft_mask_build(r->file,paint->smask,matrix,width,height,&mask->pixels,r->work,r->layer_budget,r->mask_bytes,r->control,e);
#ifdef EXR_ENABLE_DIAG_BENCH
  diag_mask_ms+=exr_pdf_diag_ms()-started;diag_masks++;
#endif
  if(status!=EXR_OK) { *r->mask_bytes-=mask->bytes;mask->bytes=0;return status; }
  if(reuse) {
    r->cached_mask=*mask;r->cached_smask=paint->smask;r->mask_width=width;r->mask_height=height;
    r->mask_work=r->work->used-start_work;
    memcpy(r->mask_matrix,matrix,sizeof(r->mask_matrix));
  }
  return exr_sink_soft_mask(&r->sink,mask->pixels,width,height,e);
}
static exr_status mask_end(pdf_painter *r,paint_mask *mask,exr_status prior,exr_error *e) {
  exr_status status=EXR_OK;
  exr_error cleanup={0};
  if(mask->pixels) status=exr_sink_soft_mask(&r->sink,NULL,0,0,prior==EXR_OK ? e : &cleanup);
  *r->mask_bytes-=mask->bytes;
  if(mask->pixels!=r->cached_mask.pixels) exr_buffer_put(exr_pdf_buffer_pool(r->file),mask->pixels,mask->bytes);
  memset(mask,0,sizeof(*mask));
  return prior==EXR_OK ? status : prior;
}
static exr_status blend_state(pdf_painter *r,exr_blend_mode mode,exr_error *e) {
  if(r->sink.blend) {
    exr_status status=r->sink.blend(r->sink.base.context,mode,e);
    return status==EXR_OK && e && e->code!=EXR_OK ? e->code : status;
  }
  return mode==EXR_BLEND_NORMAL ? EXR_OK : exr_fail(e,EXR_FORMAT,"Drawing consumer does not support blend state");
}
static exr_status pattern_geometry(pdf_painter *r,const exr_vector_segment *segments,size_t count,const double transform[6],
                             const exr_pdf_paint_state *paint,unsigned flags,exr_vector_rule rule,int text_clip,exr_error *e);
static exr_status geometry(pdf_painter *r,const exr_vector_segment *segments,size_t count,const double transform[6],
                             const exr_pdf_paint_state *paint,unsigned flags,exr_vector_rule rule,int text_clip,exr_error *e) {
  if(r->patterns && (((flags&EXR_PDF_FILL) && r->patterns->current.fill.enabled) ||
                     ((flags&EXR_PDF_STROKE) && r->patterns->current.stroke.enabled)))
    return pattern_geometry(r,segments,count,transform,paint,flags,rule,text_clip,e);
  /* A clip-only form boundary has no paint to send to the sink.
     Keep the ordinary setup when a CMYK profile may be needed. */
  if(flags==EXR_PDF_CLIP && r->sink.base.path && r->sink.base.clip &&
     paint->fill.space!=EXR_PDF_DEVICE_CMYK && paint->stroke.space!=EXR_PDF_DEVICE_CMYK)
    return r->sink.base.clip(r->sink.base.context,segments,count,transform,rule,text_clip!=0,e);
  if(flags==EXR_PDF_FILL && rule==EXR_VECTOR_NONZERO && transform && count<=64 && r->file && r->bitmap_canvas &&
     r->sink.base.path &&
     !r->bitmap_canvas->cmyk_groups && !r->bitmap_canvas->gray_groups &&
     !r->bitmap_canvas->composite && !r->bitmap_canvas->soft_mask &&
     !r->cmyk_profile && !r->bitmap_canvas->cmyk_profile &&
     paint->blend==EXR_BLEND_NORMAL && paint->fill.alpha==1 &&
     paint->smask==EXR_PDF_NONE && !paint->alpha_is_shape &&
     (!r->control || (!r->control->cancelled && !r->control->progress))) {
    uint32_t color;
    exr_status fast_status=display_rgba(r,&paint->fill,paint->intent,&color,e);
    if(fast_status!=EXR_OK) return fast_status;
    color=transfer_rgba(paint->transfer,color);
    if((color&255)==255 && exr_canvas_small_fill_direct(r->bitmap_canvas,segments,count,transform,color,&fast_status,e))
      return fast_status;
  }
  exr_draw_style style=exr_draw_style_defaults(); exr_status status=EXR_OK; paint_mask mask={0}; int painting;
  int native_cmyk=paint->fill.space==EXR_PDF_DEVICE_CMYK || paint->stroke.space==EXR_PDF_DEVICE_CMYK;
  /* The built-in canvas ignores ink arguments outside CMYK groups.
     Do not create a reverse transform just to convert them back. */
  int display=native_cmyk && r->file && r->bitmap_canvas && !r->bitmap_canvas->cmyk_groups && r->sink.base.path;
  if(display && !r->cmyk_profile && !r->bitmap_canvas->cmyk_profile) {
    status=display_rgba(r,&paint->fill,paint->intent,&style.fill,e);
    if(status==EXR_OK) status=display_rgba(r,&paint->stroke,paint->intent,&style.stroke,e);
    if(status!=EXR_OK) return status;
  } else {
    if((native_cmyk || (r->sink.path_cmyk && !r->sink.base.path)) && !r->cmyk_profile) {
      status=painter_cmyk(r,e);if(status!=EXR_OK) return status;
    }
    style.fill=rgba(r,&paint->fill,paint->intent);style.stroke=rgba(r,&paint->stroke,paint->intent);
  }
  style.fill=transfer_rgba(paint->transfer,style.fill);
  style.stroke=transfer_rgba(paint->transfer,style.stroke);
  style.flags=flags&3;style.rule=rule;
  style.line=paint->line; style.dashes=paint->dashes; style.dash_count=paint->dash_count; style.dash_phase=paint->dash_phase; style.stroke_matrix=paint->matrix;
  /* Keep thin rules legible on the display bitmap. Only use a device
     hairline when even the widest direction of the transformed pen is
     subpixel. Leave text outlines, dash lengths and vector sinks alone. */
  if(r->bitmap_canvas && !transform && (flags&EXR_PDF_STROKE) && style.line.width>0) {
    const double *m=paint->matrix;
    double max_scale=.5*(hypot(m[0]+m[3],m[1]-m[2])+hypot(m[0]-m[3],m[1]+m[2]));
    if(style.line.width*max_scale<1) style.line.width=0;
  }
  painting=(style.flags!=0)&&(r->sink.base.path||r->sink.path_cmyk);
  if(painting) status=exr_sink_alpha_source(&r->sink,paint->alpha_is_shape ? EXR_ALPHA_CONSTANT_SHAPE : 0,e);
  if(status==EXR_OK && painting) status=blend_state(r,paint->blend,e);
  if(status==EXR_OK && painting) status=mask_begin(r,paint,&mask,e);
  if(status==EXR_OK && painting) {
    if(!display && r->sink.path_cmyk && (native_cmyk || !r->sink.base.path)) {
      double fill[4],stroke[4];cmyk_color(r->cmyk_profile,&paint->fill,fill);cmyk_color(r->cmyk_profile,&paint->stroke,stroke);
      if(paint->transfer) {
        transfer_components(paint->transfer,fill,EXR_GROUP_CMYK);
        transfer_components(paint->transfer,stroke,EXR_GROUP_CMYK);
      }
      status=r->sink.path_cmyk(r->sink.base.context,segments,count,transform,&style,fill,stroke,e);
    } else status=r->sink.base.path(r->sink.base.context,segments,count,transform,&style,e);
  }
  if(mask.pixels) status=mask_end(r,&mask,status,e);
  if(status==EXR_OK && (flags&EXR_PDF_CLIP) && r->sink.base.clip) status=r->sink.base.clip(r->sink.base.context,segments,count,transform,rule,text_clip!=0,e);
  return status;
}
/* PDF paths already include their construction CTM. With small drawing
   units the inverse translation or a local vertex can exceed the canvas
   limit. Only change the pen's unit if it would otherwise be out of range. */
static int needs_pen_rescale(const exr_pdf_path_paint *p,double scale) {
  const double *m=p->paint.matrix;
  double limit=1e7*fabs(m[0]*m[3]-m[1]*m[2]);
  if(scale>limit) return 0; /* Singular or unrepresentable linear inverse. */
  if(fabs(m[3]*m[4]-m[2]*m[5])>limit || fabs(m[0]*m[5]-m[1]*m[4])>limit) return 1;
  if(scale>=1./1024) return 0;
  for(size_t i=0;i<p->count;i++) {
    const exr_vector_segment *s=p->segments+i;
    unsigned n=s->verb==EXR_VECTOR_CLOSE ? 0 : s->verb==EXR_VECTOR_CUBIC ? 3 : s->verb==EXR_VECTOR_QUAD ? 2 : 1;
    for(unsigned k=0;k<n;k++) {
      double x=s->points[k].x-m[4],y=s->points[k].y-m[5];
      if(fabs(m[3]*x-m[2]*y)>limit || fabs(m[0]*y-m[1]*x)>limit) return 1;
    }
  }
  return 0;
}
/* Paired powers of two preserve device geometry, translation and miter ratio. */
static exr_status rescaled_pen(pdf_painter *r,const exr_pdf_path_paint *p,unsigned flags,double scale,exr_error *e) {
  exr_pdf_paint_state paint=p->paint;
  double dashes[1024]; int exponent;
  if(paint.dash_count>1024) return exr_fail(e,EXR_LIMIT,"PDF dash array exceeds 1024 lengths");
  frexp(scale,&exponent);
  for(unsigned i=0;i<4;i++) paint.matrix[i]=ldexp(paint.matrix[i],-exponent);
  paint.line.width=ldexp(paint.line.width,exponent);
  paint.dash_phase=ldexp(paint.dash_phase,exponent);
  for(size_t i=0;i<paint.dash_count;i++) dashes[i]=ldexp(paint.dashes[i],exponent);
  if(paint.dash_count) paint.dashes=dashes;
  return geometry(r,p->segments,p->count,NULL,&paint,flags,p->rule,0,e);
}
static exr_status path_event(void *context,const exr_pdf_path_paint *p,exr_error *e) {
  /* A Form installs its transformed BBox immediately before visiting its
     stream. That CTM becomes the default user space of its own patterns. */
  if(p->flags&EXR_PDF_CLIP) memcpy(((pdf_painter *)context)->clip_matrix,p->paint.matrix,sizeof(p->paint.matrix));
  unsigned flags=exr_pdf_diag_skip(EXR_DIAG_PATH) ? p->flags&EXR_PDF_CLIP : p->flags;
  if(!flags) return EXR_OK;
  if(flags&EXR_PDF_STROKE) {
    const double *m=p->paint.matrix;
    double scale=fmax(fmax(fabs(m[0]),fabs(m[1])),fmax(fabs(m[2]),fabs(m[3])));
    if(scale>0 && scale<1 && needs_pen_rescale(p,scale)) return rescaled_pen(context,p,flags,scale,e);
  }
  return geometry(context,p->segments,p->count,NULL,&p->paint,flags,p->rule,0,e);
}
static exr_status state_event(void *context,exr_pdf_state_event event,exr_error *e) {
  pdf_painter *r=context;
  exr_draw_state state=event==EXR_PDF_SAVE ? EXR_DRAW_SAVE : event==EXR_PDF_RESTORE ? EXR_DRAW_RESTORE : event==EXR_PDF_BEGIN_TEXT ? EXR_DRAW_BEGIN_CLIP : EXR_DRAW_END_CLIP;
  return r->sink.base.state ? r->sink.base.state(r->sink.base.context,state,e) : EXR_OK;
}
/* Correct grayscale coverage for sRGB display. The canvas reduces each
   component to three bits before taking Rec. 709 luminance. Expand those
   levels to bytes so black and white are exact. */
static unsigned expand_level(unsigned level) { return (level*255+3)/7; }
static double linear_gray(double v) {
  return v<=.04045 ? v/12.92 : pow((v+.055)/1.055,2.4);
}
static const unsigned char *glyph_coverage(pdf_painter *r,uint32_t color) {
  unsigned level=(54*expand_level(color>>29)+183*expand_level((color>>21)&7)+19*expand_level((color>>13)&7))>>13;
  unsigned char *table=r->text_coverage[level];
  if(!table[255]) {
    /* Model the backdrop as the opposite gray. Apply half contrast
       (128 on a byte scale) in linear light to retain thin dark stems. */
    double fg=expand_level(level)/255.,bg=1-fg,src=linear_gray(fg),dst=linear_gray(bg);
    for(unsigned i=1;i<255;i++) {
      double a=i/255.;
      a+=(128./255)*dst*a*(1-a);
      double v=dst+(src-dst)*a;
      double gray=v<=.0031308 ? 12.92*v : 1.055*pow(v,1/2.4)-.055;
      table[i]=(unsigned char)floor(255*(gray-bg)/(fg-bg)+.5);
    }
    table[255]=255;
  }
  return table;
}
/* The mask path accepts opaque DeviceGray and DeviceRGB only. A zero
   packed colour is therefore an empty slot. Coverage belongs to this
   painter and is selected separately for every font. */
static uint32_t glyph_fill_color(pdf_painter *r,const exr_pdf_paint_state *paint,
                                 const unsigned char **out_cov,int geometric) {
  const exr_pdf_color *c=&paint->fill;
  if(!r->glyph_ink.color || r->glyph_ink.space!=c->space || r->glyph_ink.transfer!=paint->transfer ||
     r->glyph_ink.values[0]!=c->values[0] || (c->space!=EXR_PDF_DEVICE_GRAY &&
     (r->glyph_ink.values[1]!=c->values[1] || r->glyph_ink.values[2]!=c->values[2]))) {
    r->glyph_ink.transfer=paint->transfer;
    r->glyph_ink.color=transfer_rgba(paint->transfer,rgba(r,c,paint->intent));
    r->glyph_ink.space=c->space;
    r->glyph_ink.coverage=NULL;
    memcpy(r->glyph_ink.values,c->values,(c->space==EXR_PDF_DEVICE_GRAY ? 1 : 3)*sizeof(double));
  }
  if(!geometric && !r->glyph_ink.coverage)
    r->glyph_ink.coverage=glyph_coverage(r,r->glyph_ink.color);
  *out_cov=geometric ? NULL : r->glyph_ink.coverage;
  return r->glyph_ink.color;
}
typedef struct {
  exr_canvas *canvas;
  uint32_t color;
  const unsigned char *coverage;
  exr_error *error;
} pdf_direct_glyph_ctx;
static int pdf_direct_begin(void *context,int x,int y,unsigned w,unsigned h,
                            unsigned char **base,size_t *stride,const unsigned char **coverage,
                            int *curve_opaque,void **bitmap,int *dx,int *dy,exr_status *out_status) {
  pdf_direct_glyph_ctx *d=context;
  exr_glyph_direct_target t;
  int ok=exr_canvas_glyph_direct_begin(d->canvas,x,y,w,h,d->color,d->coverage,&t,out_status,d->error);
  if(ok<=0) return ok;
  *base=t.base; *stride=t.stride; *coverage=t.coverage; *curve_opaque=t.curve_opaque;
  *bitmap=t.bitmap; *dx=t.dx; *dy=t.dy;
  return 1;
}
static void pdf_direct_pixel(void *bitmap,int x,int y,unsigned alpha) {
  exr_pixel(bitmap,x,y,255,alpha);
}
static exr_status reserve_face(pdf_painter *r,const exr_pdf_font *font,const exr_pdf_font_info *info,size_t bytes,exr_error *e) {
  paint_face *f=&r->fonts[r->font_count++];
  f->key=font;
  f->geometric=(unsigned char)(info->program && (!info->program_type || strcmp(info->program_type,"Type1C")));
  if(bytes>(size_t)32*1024*1024-r->font_bytes) return exr_fail(e,EXR_LIMIT,"PDF paint CID indexes exceed 32 MiB");
  r->font_bytes+=bytes;
  return EXR_OK;
}
static exr_status glyph_event(void *context,const exr_pdf_text_glyph *g,exr_error *e) {
  pdf_painter *r=context; size_t i,count=0; exr_status status; exr_vector_segment *segments=NULL; unsigned flags=0,mode=g->rendering_mode;
  const exr_pdf_font_info *info=exr_pdf_font_description(g->font);
  /* Type3 CharProcs are interpreted by the content walker with the same
     graphics state, resources, recursion guard and operation budget. */
  if(info->kind==EXR_PDF_TYPE3) return EXR_OK;
  if(mode==3) return EXR_OK;
  if(mode==0 || mode==2 || mode==4 || mode==6) flags|=EXR_PDF_FILL;
  if(mode==1 || mode==2 || mode==5 || mode==6) flags|=EXR_PDF_STROKE;
  if(exr_pdf_diag_skip(EXR_DIAG_GLYPH)) flags=0;
  if(mode>=4) flags|=EXR_PDF_CLIP;
  if(!((flags&3) && r->sink.base.path) && !((flags&EXR_PDF_CLIP) && r->sink.base.clip)) return EXR_OK;
  /* Runs of digits usually use a single face. Keep the full identity
     check and the normal lookup on font changes. */
  i=r->last_font;
  if(i>=r->font_count || r->fonts[i].key!=g->font) {
    for(i=0;i<r->font_count;i++) if(r->fonts[i].key==g->font) break;
    r->last_font=i;
  }
  if(i==128) return exr_fail(e,EXR_LIMIT,"PDF paint face cache exceeds 128 fonts");
  paint_outline *entry=NULL;
  unsigned key=1+(unsigned)i*256u+g->character.cid;
  const double *transform=g->transform;
  int small_upright=!transform[1] && !transform[2] &&
    transform[0]>=.001 && transform[0]<=.016 && transform[3]<=-.001 && transform[3]>=-.016;
  int mask_candidate=r->bitmap_canvas && (!r->patterns || !r->patterns->current.fill.enabled) &&
    (!info->program || small_upright || (info->program_type && !strcmp(info->program_type,"Type1C"))) &&
    !info->vertical && flags==EXR_PDF_FILL &&
    g->paint.blend==EXR_BLEND_NORMAL && g->paint.fill.alpha==1 &&
    (g->paint.fill.space==EXR_PDF_DEVICE_GRAY || g->paint.fill.space==EXR_PDF_DEVICE_RGB) &&
    g->paint.smask==EXR_PDF_NONE &&
    !r->bitmap_canvas->gray_groups && !r->bitmap_canvas->cmyk_groups &&
    !r->bitmap_canvas->composite && !r->bitmap_canvas->soft_mask;
  /* Embedded simple-font glyphs that need vector outlines can reuse their
     segment lists across pages. A hit also defers opening the face until a
     glyph actually needs FreeType. Unembedded fallback outlines stay in the
     painter-local cache below, because the host callback can change between
     renders. */
  if(r->bitmap_canvas && !r->parent && info->program && !info->composite &&
     g->character.cid<256 && g->character.text.size && !mask_candidate &&
     (!r->control || (!r->control->cancelled && !r->control->progress))) {
    paint_outline *book=book_outline_cache(r);
    if(book) {
      key=1+g->character.cid;
      uint32_t hash=(info->dictionary*7919u+key)*2654435761u;
      uint32_t first=hash>>(32-BOOK_BITS);
      for(unsigned j=0;j<8;j++) {
        entry=book+((first+j)&(BOOK_OUTLINES-1));
        if(!entry->key || (entry->key==key && entry->dictionary==info->dictionary)) break;
      }
      if(entry->key==key && entry->dictionary==info->dictionary &&
         entry->width==g->character.width) {
        if(i==r->font_count) {
          status=reserve_face(r,g->font,info,entry->face_bytes,e);
          if(status!=EXR_OK) return status;
        }
        /* Near the work ceiling let the ordinary loader report the exact
           failing step, including charges for any completed segments. */
        if(exr_vector_work(r->work,entry->work))
          return geometry(r,entry->segments,entry->count,g->transform,&g->paint,flags,EXR_VECTOR_NONZERO,1,e);
      }
    }
  }
  if(!r->fonts[i].face) {
    exr_font_input fallback={0}; size_t j; const exr_pdf_face *shared=NULL;
    if(!info->program && r->program) { status=r->program(r->program_context,info,&fallback,e); if(status!=EXR_OK) return status; }
    for(j=0;j<r->font_count;j++) if(r->fonts[j].face && exr_pdf_face_matches(r->fonts[j].face,g->font,&fallback)) {
      shared=r->fonts[j].face;break;
    }
    FT_Library lib=(FT_Library)r->font_session.library;
    status=exr_pdf_face_open_lazy(&lib,g->font,&fallback,shared,&r->fonts[i].face,r->control,e,r->face_storage);
    r->font_session.library=lib;
    if(status!=EXR_OK) return status;
    /* A deferred Type 1 face has a fixed charge, independent of sharing.
       Only CID faces allocate a variable-size index. */
    if(i==r->font_count) {
      status=reserve_face(r,g->font,info,exr_pdf_face_memory(r->fonts[i].face),e);
      if(status!=EXR_OK) return status;
    }
  }
  /* Small upright embedded glyphs can share the unhinted mask renderer.
     Keep outlines for rotated text, clipping, stroking and vector consumers.
     CID fonts use the full glyph lookup and never enter the byte-key cache. */
  if(mask_candidate) {
    exr_bitmap mask; int x=0,y=0;
    /* As for display fallback text, cache quarter-pixel phases. Keep the
       exact pen for layout, text extraction and all vector consumers. */
    const double *m=g->transform;
    double snapped[6];
    int have_snapped=0,qx=0,qy=0;
    unsigned key=0;
    int ox=0,oy=0;
    small_glyph *slot=NULL;
    if(info->program && !info->composite && g->character.cid<256 && small_upright &&
       fabs(m[4])<9999700 && fabs(m[5])<9999700) {
      /* Dictionary IDs are stable within a file. The bitmap slots do
         not borrow page-local font, stream or FreeType allocations. */
      if(!r->glyphs) {
        void **cache=exr_pdf_glyph_cache_slot(r->file);
        if(!*cache) *cache=calloc(8192,sizeof(*r->glyphs));
        r->glyphs=*cache;
      }
      if(r->glyphs) {
        /* Quantise once, including negative positions. Reuse the row's
           integer origin and scale hash, never its horizontal phase. */
        qx=(int)floor(m[4]*4+.5);
        ox=qx>=0 ? (qx>>2) : -((-qx+3)>>2);
        unsigned px=(unsigned)(qx-ox*4);
        unsigned base_hash;
        if(r->glyph_run.valid && r->glyph_run.dictionary==info->dictionary &&
           r->glyph_run.sx==m[0] && r->glyph_run.sy==m[3] && r->glyph_run.y==m[5]) {
          qy=r->glyph_run.qy;
          oy=r->glyph_run.oy;
          key=1+g->character.cid*16+px+r->glyph_run.py4;
          base_hash=r->glyph_run.base_hash;
        } else {
          qy=(int)floor(m[5]*4+.5);
          oy=qy>=0 ? (qy>>2) : -((-qy+3)>>2);
          unsigned py4=(unsigned)(qy-oy*4)*4;
          /* Text fitting can alternate several widths for the same glyph.
             Mix scale into the bucket only; a hit still requires both exact
             transform scales and the original quarter-pixel phases. */
          unsigned scale=(unsigned)(m[0]*1048576.)+257u*(unsigned)(-m[3]*1048576.);
          base_hash=info->dictionary*7919u+scale*65537u;
          r->glyph_run.valid=1;
          r->glyph_run.dictionary=info->dictionary;
          r->glyph_run.sx=m[0]; r->glyph_run.sy=m[3]; r->glyph_run.y=m[5];
          r->glyph_run.qy=qy; r->glyph_run.oy=oy;
          r->glyph_run.py4=py4; r->glyph_run.base_hash=base_hash;
          key=1+g->character.cid*16+px+py4;
        }
        have_snapped=1;
        slot=r->glyphs+(((key+base_hash)*2654435761u)>>19);
      }
    }
    /* A host fallback can change between renders. Restrict reuse to the
       current painter and face; preserve both possible FreeType placements
       (hinted quarter x with integral y, or full 26.6 precision). */
    if(!r->parent && !info->program && !info->composite && g->character.cid<256 && small_upright &&
       fabs(m[4])<9999700 && fabs(m[5])<9999700) {
      if(!r->local_glyphs) r->local_glyphs=calloc(1024,sizeof(*r->local_glyphs));
      if(r->local_glyphs) {
        int fractional=exr_pdf_substitute_fractional(r->fonts[i].face,&g->character);
        /* Even a fractional face can return GID 0, which is grid fitted.
           Include its quarter position without changing the original pen. */
        ox=(int)floor(m[4]);oy=(int)floor(m[5]+.5);
        unsigned dx4=(unsigned)floor((m[4]-ox)*4+.5);
        unsigned dx64=fractional ? (unsigned)floor((m[4]-ox)*64+.5) : 0;
        unsigned dy=fractional ? (unsigned)(32+round((oy-m[5])*64)) : 65;
        key=1+((((unsigned)i*256+g->character.cid)*5+dx4)*65+dx64)*66+dy;
        slot=r->local_glyphs+((key*2654435761u)>>22);
      }
    }
    if(slot && slot->key==key && slot->dictionary==info->dictionary && slot->sx==m[0] && slot->sy==m[3]) {
      if(r->control && r->control->cancelled && (status=exr_control_cancel(r->control,e))!=EXR_OK) return status;
      if(!slot->w || !slot->h) {
        if(r->font_session.glyph_paint_only) ((exr_pdf_text_glyph *)g)->paint_empty=1;
        return EXR_OK;
      }
      mask=(exr_bitmap){slot->w,slot->h,slot->w,slot->pixels,1};
      x=ox+slot->left; y=oy+slot->top;
      const unsigned char *cov;
      uint32_t color=glyph_fill_color(r,&g->paint,&cov,r->fonts[i].geometric);
      return exr_canvas_glyph_mask(r->bitmap_canvas,&mask,x,y,color,cov,e);
    }
    if(have_snapped) {
      snapped[0]=m[0]; snapped[1]=m[1]; snapped[2]=m[2]; snapped[3]=m[3];
      snapped[4]=qx*.25; snapped[5]=qy*.25;
      m=snapped;
    }
    int painted=0;
    const unsigned char *cov;
    uint32_t color=glyph_fill_color(r,&g->paint,&cov,r->fonts[i].geometric);
    pdf_direct_glyph_ctx dctx={r->bitmap_canvas,color,cov,e};
    exr_pdf_glyph_direct direct={&dctx,pdf_direct_begin,pdf_direct_pixel,color};
    status=exr_pdf_face_mask_direct(r->fonts[i].face,&g->character,m,&mask,&x,&y,&painted,r->work,r->control,e,
                                    !r->parent && small_upright ? &r->shapes : NULL,
                                    (!slot && (color==255 || (!cov && (color&255)==255))) ? &direct : NULL);
    if(status==EXR_OK && painted) return EXR_OK;
    if(status==EXR_OK && slot && mask.channels==1 && mask.width<=16 && mask.height<=16) {
      slot->key=key;slot->dictionary=info->dictionary;slot->sx=m[0];slot->sy=m[3];
      slot->w=mask.width;slot->h=mask.height;slot->left=x-ox;slot->top=y-oy;
      for(unsigned j=0;j<mask.height;j++)
        memcpy(slot->pixels+j*mask.width,mask.pixels+j*mask.stride,mask.width);
    }
    if(status!=EXR_OK) return status;
    if(mask.channels) {
      if(!mask.width || !mask.height) {
        if(r->font_session.glyph_paint_only) ((exr_pdf_text_glyph *)g)->paint_empty=1;
        return EXR_OK;
      }
      return exr_canvas_glyph_mask(r->bitmap_canvas,&mask,x,y,color,cov,e);
    }
  }
  /* A host font can change between renders. Limit its outlines to one
     top-level painter and leave the embedded cache intact. Simple font
     byte codes have fixed glyphs and metrics within a resource.
     Exclude empty text, which hatch processing may have suppressed. */
  if(!entry && r->bitmap_canvas && !r->parent && !info->program && !info->composite &&
     g->character.cid<256 && g->character.text.size &&
     (!r->control || (!r->control->cancelled && !r->control->progress))) {
    if(!r->local_outlines) r->local_outlines=calloc(OUTLINE_SLOTS,sizeof(*r->local_outlines));
    if(r->local_outlines) {
      entry=r->local_outlines+((key+47u*(unsigned)i)%OUTLINE_SLOTS);
      if(entry->key==key && exr_vector_work(r->work,entry->work))
        return geometry(r,entry->segments,entry->count,g->transform,&g->paint,flags,EXR_VECTOR_NONZERO,1,e);
    }
  }
  if(!entry && r->bitmap_canvas && info->program && !info->composite && g->character.cid<256) {
    if(!r->outlines) r->outlines=calloc(OUTLINE_SLOTS,sizeof(*r->outlines));
    if(r->outlines) {
      entry=r->outlines+((key+47u*(unsigned)i)%OUTLINE_SLOTS);
      if(entry->key==key) {
        if(exr_control_cancel(r->control,e)!=EXR_OK) return EXR_CANCELLED;
        if(!exr_vector_work(r->work,entry->work)) return exr_fail(e,EXR_LIMIT,"PDF glyph outline exceeds work budget");
        return geometry(r,entry->segments,entry->count,g->transform,&g->paint,flags,EXR_VECTOR_NONZERO,1,e);
      }
    }
  }
  if(!entry && r->bitmap_canvas && !r->parent && info->program && info->composite && g->character.cid<=65535) {
    key=1u+(unsigned)g->character.cid;
    if(!r->outlines) r->outlines=calloc(OUTLINE_SLOTS,sizeof(*r->outlines));
    if(r->outlines) {
      unsigned slot=((info->dictionary*7919u ^ ((unsigned)g->character.cid*65537u))*2654435761u)%OUTLINE_SLOTS;
      paint_outline *candidate=r->outlines+slot;
      if(candidate->key==1u+(unsigned)g->character.cid && candidate->dictionary==info->dictionary &&
         candidate->width==g->character.width) {
        if(exr_control_cancel(r->control,e)!=EXR_OK) return EXR_CANCELLED;
        if(!exr_vector_work(r->work,candidate->work)) return exr_fail(e,EXR_LIMIT,"PDF glyph outline exceeds work budget");
        return geometry(r,candidate->segments,candidate->count,g->transform,&g->paint,flags,EXR_VECTOR_NONZERO,1,e);
      }
      entry=candidate;
    }
  }
  size_t before=r->work->used;
  status=exr_pdf_face_outline(r->fonts[i].face,&g->character,&segments,&count,r->work,r->control,e);
  /* Keep at most one 64-command allocation per slot. Empty outlines
     (notably spaces) are valid hits too. Raster work is charged on reuse. */
  if(status==EXR_OK && entry && count<=64) {
    /* The outline builder grows in chunks of at least 64 commands.
       Avoid retaining the unused tail across pages when possible. */
    if(r->book_outlines && count && count<64) {
      exr_vector_segment *shorter=realloc(segments,count*sizeof(*segments));
      if(shorter) segments=shorter;
    }
    free(entry->segments);
    *entry=(paint_outline){segments,count,r->work->used-before,key,info->dictionary,
      exr_pdf_face_memory(r->fonts[i].face),g->character.width};
    return geometry(r,segments,count,g->transform,&g->paint,flags,EXR_VECTOR_NONZERO,1,e);
  }
  if(status==EXR_OK) status=geometry(r,segments,count,g->transform,&g->paint,flags,EXR_VECTOR_NONZERO,1,e);
  free(segments); return status;
}
/* Skip image decoding only for a partial tile. A full page still visits
   every image. Both the clip and the active group use buffer coordinates,
   whereas the image matrix already includes the tile translation. */
static int outside_tile(const exr_canvas *c,const double m[6]) {
  const exr_clip_mask *clip=c->clip;
  double left=clip ? clip->dirty_left : 0,top=clip ? clip->dirty_top : 0;
  double right=clip ? clip->dirty_right : c->bitmap.width,bottom=clip ? clip->dirty_bottom : c->bitmap.height;
  for(unsigned i=0;i<6;i++) if(!isfinite(m[i]) || fabs(m[i])>1e7) return 0;
  if(left>=right || top>=bottom) return 1;
  double x=m[4]-c->offset_x,y=m[5]-c->offset_y;
  /* Leave a one-pixel fringe for grid-aligned previews and rounding. */
  return x+fmax(0,m[0])+fmax(0,m[2])<left-1 || x+fmin(0,m[0])+fmin(0,m[2])>right+1 ||
         y+fmax(0,m[1])+fmax(0,m[3])<top-1 || y+fmin(0,m[1])+fmin(0,m[3])>bottom+1;
}
/* Map a straight RGBA plane or four native inks. An isolated layer
   owns its surface and may be processed in-place before compositing. */
static exr_status transfer_bitmap(pdf_painter *r,const exr_pdf_transfer *map,const exr_bitmap *src,
                                  int inks,exr_bitmap *dst,exr_error *e) {
  size_t bytes=(size_t)src->stride*src->height;
  if(src->channels!=4 || bytes>EXR_MAX_INPUT || !exr_vector_work(r->work,bytes))
    return exr_fail(e,EXR_LIMIT,"PDF transfer bitmap exceeds work or size limit");
  if(dst!=src) {
    /* A decoded image can be shared with other graphics states and
       future renders. Make a temporary copy of its colour plane only. */
    *dst=*src;
    dst->pixels=exr_buffer_take(exr_pdf_buffer_pool(r->file),bytes,0);
    if(!dst->pixels) return exr_fail(e,EXR_MEMORY,"PDF transfer bitmap allocation failed");
  }
  for(size_t y=0;y<src->height;y++) {
    if(exr_control_cancel(r->control,e)!=EXR_OK) return EXR_CANCELLED;
    const unsigned char *p=src->pixels+y*src->stride;
    unsigned char *q=dst->pixels+y*dst->stride;
    for(unsigned x=0;x<src->width;x++,p+=4,q+=4) {
      if(inks) {
        for(unsigned k=0;k<4;k++) q[k]=(unsigned char)(255-map->channel[k][255-p[k]]);
      } else if(p[3]) {
        for(unsigned k=0;k<3;k++) q[k]=map->channel[k][p[k]];
        q[3]=p[3];
      } else if(dst!=src) memcpy(q,p,4);
    }
  }
  return EXR_OK;
}
static void drop_transfer_bitmap(pdf_painter *r,exr_bitmap *b) {
  if(b->pixels) exr_buffer_put(exr_pdf_buffer_pool(r->file),b->pixels,(size_t)b->stride*b->height);
}
static exr_status image_event(void *context,exr_pdf_file *file,uint32_t id,exr_pdf_file *resource_file,uint32_t resources,const exr_pdf_paint_state *paint,exr_error *e) {
  pdf_painter *r=context; exr_vector_texture *image=NULL; double matrix[6]; const double flip[6]={1,0,0,-1,0,1};
  exr_bitmap inks={0};int native=r->sink.image_cmyk && (!r->sink.image_space || r->sink.image_space(r->sink.base.context)==EXR_GROUP_CMYK);
  exr_pdf_paint_state image_paint=*paint;uint32_t own_mask;const exr_pdf_value *v;
  exr_status status; paint_mask mask={0}; if(!r->sink.base.image && !native) return EXR_OK;
  if(exr_pdf_diag_skip(EXR_DIAG_IMAGE)) return EXR_OK;
  /* Ablation split: "image-paint" performs the decode but skips drawing, so
     decode cost = t(image-paint) - t(image) and paint cost = t(full) - t(image-paint).
     "image-decode" (pdf_image.c) paints a same-shaped placeholder instead of decoding. */
  int ablation_paint=exr_pdf_diag_skip(EXR_DIAG_IMAGE_PAINT);
#ifdef EXR_ENABLE_DIAG_BENCH
  double started=exr_pdf_diag_ms();
#endif
  if(paint->fill.space==EXR_PDF_DEVICE_CMYK && !r->cmyk_profile) { status=painter_cmyk(r,e);if(status!=EXR_OK) return status; }
  const double *m=paint->matrix;
  multiply(paint->matrix,flip,matrix);
  exr_canvas *tile=r->bitmap_canvas && r->bitmap_canvas->partial_tile ? r->bitmap_canvas : NULL;
  double whole[6]={0};
  if(tile) {
    if(outside_tile(tile,matrix)) return exr_control_cancel(r->control,e);
    const double page[6]={m[0],m[1],m[2],m[3],paint->page[0],paint->page[1]};
    multiply(page,flip,whole);
  }
  /* A filtered preview replaces its matrix with one aligned to the page grid. */
  /* Use full RGBA for transfer so a packed matte is removed first. */
  if(!paint->transfer && !native && r->bitmap_canvas && exr_pdf_image_use_preview(file,id,m))
    status=exr_pdf_image_load_preview(file,id,resource_file,resources,rgba(r,&paint->fill,paint->intent),tile ? whole : matrix,paint->intent,&image,r->work,r->control,e);
  else if(!native && tile)
    status=exr_pdf_image_load_tile(file,id,resource_file,resources,rgba(r,&paint->fill,paint->intent),paint->intent,&image,r->work,r->control,e);
  else status=exr_pdf_image_load_inks(file,id,resource_file,resources,rgba(r,&paint->fill,paint->intent),paint->intent,&image,native ? &inks : NULL,r->work,r->control,e);
  if(ablation_paint) { exr_pdf_image_release(image);free(inks.pixels);return status; }
  if(status==EXR_OK) status=exr_sink_alpha_source(&r->sink,EXR_ALPHA_IMAGE_SHAPE|(paint->alpha_is_shape ? EXR_ALPHA_CONSTANT_SHAPE : 0),e);
  if(status==EXR_OK) status=blend_state(r,paint->blend,e);
  /* ISO 32000-1 11.6.4.3: either image mask overrides the graphics-state mask. */
  if(status==EXR_OK) {
    status=exr_pdf_resolve(file,exr_pdf_get(file,id,"SMask"),&own_mask,e);
    v=exr_pdf_value_at(file,own_mask);
    if(status==EXR_OK && v && v->kind==EXR_PDF_STREAM) image_paint.smask=EXR_PDF_NONE;
    else if(status==EXR_OK) {
      status=exr_pdf_resolve(file,exr_pdf_get(file,id,"Mask"),&own_mask,e);
      v=exr_pdf_value_at(file,own_mask);
      if(status==EXR_OK && v && (v->kind==EXR_PDF_STREAM || v->kind==EXR_PDF_ARRAY)) image_paint.smask=EXR_PDF_NONE;
    }
  }
  if(status==EXR_OK) status=mask_begin(r,&image_paint,&mask,e);
  int packed=status==EXR_OK && (image->bitmap.channels!=4 || (image->mask && image->mask->bitmap.channels!=4));
  if(tile) {
    memcpy(matrix,whole,sizeof(matrix));matrix[4]-=tile->tile_x;matrix[5]-=tile->tile_y;
    tile->page_matrix=whole;
  }
  exr_vector_texture mapped={0},*source=image;
  exr_bitmap mapped_inks={0};
  if(status==EXR_OK && paint->transfer) {
    mapped=*image;
    mapped.bitmap.pixels=NULL;
    status=transfer_bitmap(r,paint->transfer,&image->bitmap,0,&mapped.bitmap,e);
    if(status==EXR_OK && inks.pixels) status=transfer_bitmap(r,paint->transfer,&inks,1,&mapped_inks,e);
    source=&mapped;
  }
  if(status==EXR_OK && inks.pixels) status=r->sink.image_cmyk(r->sink.base.context,source,
    paint->transfer ? &mapped_inks : &inks,matrix,paint->fill.alpha,e);
  else if(status==EXR_OK && r->bitmap_canvas && (packed || (paint->image_cover && !mask.pixels)))
    status=exr_canvas_image_excluding(r->bitmap_canvas,source,matrix,paint->fill.alpha,
      mask.pixels ? NULL : paint->image_cover,packed,e);
  else if(status==EXR_OK && r->sink.base.image) status=r->sink.base.image(r->sink.base.context,source,matrix,paint->fill.alpha,e);
  else if(status==EXR_OK) status=exr_fail(e,EXR_UNSUPPORTED,"Drawing consumer lacks RGB image support");
  drop_transfer_bitmap(r,&mapped.bitmap);
  drop_transfer_bitmap(r,&mapped_inks);
  if(tile) tile->page_matrix=NULL;
  if(mask.pixels) status=mask_end(r,&mask,status,e);
  exr_pdf_image_release_painted(file,image);free(inks.pixels);
#ifdef EXR_ENABLE_DIAG_BENCH
  diag_image_ms+=exr_pdf_diag_ms()-started;
#endif
  return status;
}
static unsigned image_space(void *context) {
  pdf_painter *r=context;
  if(r->bitmap_canvas && r->bitmap_canvas->gray_groups) return EXR_GROUP_GRAY;
  return (r->sink.image_cmyk || r->sink.paint) && (r->sink.image_space ? r->sink.image_space(r->sink.base.context)==EXR_GROUP_CMYK : r->sink.image_cmyk!=NULL) ? EXR_GROUP_CMYK : EXR_GROUP_RGB;
}
static exr_status begin_group_event(void *context,const exr_pdf_paint_state *paint,unsigned flags,exr_error *e) {
  pdf_painter *r=context;paint_mask mask={0};exr_status status;
  if(exr_pdf_diag_skip(EXR_DIAG_GROUP)) return EXR_OK;
  if(r->group_depth==32) return exr_fail(e,EXR_LIMIT,"PDF paint group mask depth exceeds 32");
  status=exr_sink_alpha_source(&r->sink,paint->alpha_is_shape ? EXR_ALPHA_CONSTANT_SHAPE : 0,e);
  if(status==EXR_OK) status=mask_begin(r,paint,&mask,e);
  if(status==EXR_OK) status=exr_sink_begin_group(&r->sink,paint->fill.alpha,paint->blend,flags,e);
  if(status==EXR_OK) r->group_masks[r->group_depth++]=mask;
  else if(mask.pixels) status=mask_end(r,&mask,status,e);
  return status;
}
typedef struct { size_t first,last;double fraction; } ink_tap;
static ink_tap ink_axis(double u,unsigned size,size_t stride) {
  double t=u*size-.5;
  t=t<0 ? 0 : t>size-1 ? size-1 : t;
  unsigned i=(unsigned)t;
  return (ink_tap){i*stride,(i+1<size ? i+1 : i)*stride,t-i};
}
/* Unmasked, bilinear shading samples. The preview and ink planes have
   identical strides and the same alpha, so only sample the alpha once. */
static inline void sample_inks(const unsigned char *rgba,const unsigned char *inks,
                               ink_tap x,ink_tap y,double sums[5]) {
  const double u=x.fraction,v=y.fraction,weight[4]={(1-u)*(1-v),u*(1-v),(1-u)*v,u*v};
  const size_t offset[4]={x.first+y.first,x.last+y.first,x.first+y.last,x.last+y.last};
  double sample[5]={0};
  for(unsigned i=0;i<4;i++) {
    double a=weight[i]*rgba[offset[i]+3];
    for(unsigned k=0;k<4;k++) sample[k]+=a*inks[offset[i]+k];
    sample[4]+=a;
  }
  for(unsigned k=0;k<5;k++) sums[k]+=sample[k];
}
/* Four bilinear taps per subpixel often all see the same solid ink or
   the transparent exterior. Compare the actual texels, including alpha,
   so edges and gradients still go through the weighted sampler. */
static inline int flat_ink_pixel(const unsigned char *rgba,const unsigned char *inks,
                                 const ink_tap x[2],const ink_tap y[2],float *q) {
  const size_t col[4]={x[0].first,x[0].last,x[1].first,x[1].last};
  const size_t row[4]={y[0].first,y[0].last,y[1].first,y[1].last};
  const unsigned char *pixel=inks+row[0]+col[0];
  unsigned a=rgba[row[0]+col[0]+3];
  if(a!=0 && a!=255) return 0;
  for(int j=0;j<4;j++) {
    const unsigned char *alpha=rgba+row[j]+3;
    if(!a) {
      if(alpha[col[0]]|alpha[col[1]]|alpha[col[2]]|alpha[col[3]]) return 0;
    } else {
      if((alpha[col[0]]&alpha[col[1]]&alpha[col[2]]&alpha[col[3]])!=255) return 0;
      for(int i=0;i<4;i++) if(memcmp(pixel,inks+row[j]+col[i],4)) return 0;
    }
  }
  if(!a) return -1;
  for(int k=0;k<4;k++) q[k]=(float)(pixel[k]/255.);
  q[4]=q[5]=1;
  return 1;
}
/* An empty ink group and the whole pixels that an axis-aligned,
   integral rectangle covers in it. */
typedef struct { int x0,x1,y0,y1;double tx,ty,sx,sy;size_t cost; } ink_area;
static int ink_target(const exr_canvas *c,const double m[6],ink_area *a) {
  const exr_composite_state *s=c ? c->composite : NULL;
  if(!s || !s->cmyk_pixels || s->pixels || s->right || !s->isolated || s->knockout || s->shape ||
     c->control.cancelled || c->clip || c->soft_mask || c->blend!=EXR_BLEND_NORMAL ||
     m[1] || m[2] || !m[0] || !m[3]) return 0;
  double tx=m[4]-c->offset_x,ty=m[5]-c->offset_y;
  double left=tx+(m[0]<0 ? m[0] : 0),top=ty+(m[3]<0 ? m[3] : 0);
  double right=tx+(m[0]>0 ? m[0] : 0),bottom=ty+(m[3]>0 ? m[3] : 0);
  if(left!=floor(left) || right!=floor(right) || top!=floor(top) || bottom!=floor(bottom) ||
     left< -1e7 || right>1e7 || top< -1e7 || bottom>1e7) return 0;
  a->x0=(int)fmax(0,left);a->x1=(int)fmin(c->bitmap.width,right);
  a->y0=(int)fmax(0,top);a->y1=(int)fmin(c->bitmap.height,bottom);
  double det=m[0]*m[3];
  a->tx=tx;a->ty=ty;a->sx=m[3]/det;a->sy=m[0]/det;
  a->cost=a->x0<a->x1 && a->y0<a->y1 ? (size_t)(a->x1-a->x0)*(a->y1-a->y0)*(84+4*s->depth) : 0;
  return 1;
}
static void ink_store(float *q,const double sums[5]) {
  double a=sums[4]/(4*255);
  for(int k=0;k<4;k++) q[k]=(float)(a*(sums[k]/(255*sums[4])));
  q[4]=q[5]=(float)a;
}
static void ink_bounds(exr_composite_state *s,int first,int last,int y) {
  if(first>=last) return;
  if((unsigned)first<s->left) s->left=(unsigned)first;
  if((unsigned)last>s->right) s->right=(unsigned)last;
  if((unsigned)y<s->top) s->top=(unsigned)y;
  s->bottom=(unsigned)y+1;
}
/* A shading with constant opacity gets its own isolated group. In an
   empty ink buffer source-over is just premultiplication. Keep the four
   affine samples and work charge, including at the edges of a mesh. */
static int shade_empty_inks(exr_canvas *c,const exr_bitmap *bitmap,const exr_bitmap *inks,const double m[6]) {
  ink_area area;
  if(bitmap->stride!=inks->stride || !ink_target(c,m,&area)) return 0;
  exr_composite_state *s=c->composite;
  const int x0=area.x0,x1=area.x1,y0=area.y0,y1=area.y1;
  const double tx=area.tx,ty=area.ty,sx=area.sx,sy=area.sy;
  const size_t cost=area.cost;
  if(x0>=x1 || y0>=y1) return 1;
  if(!exr_vector_work_fits(&c->work,cost)) return 0;
  int solid=bitmap->width==1 && bitmap->height==1;
  ink_tap *cols=solid ? NULL : malloc(2*(size_t)(x1-x0)*sizeof(*cols));
  if(!solid && !cols) return 0;
  exr_vector_work(&c->work,cost);
  if(cols) for(int x=x0;x<x1;x++) for(int i=0;i<2;i++)
    cols[2*(x-x0)+i]=ink_axis(sx*(x+.25+.5*i)-sx*tx,bitmap->width,4);
  for(int y=y0;y<y1;y++) {
    float *q=s->cmyk_pixels+((size_t)y*c->bitmap.width+x0)*6;
    int first=x1,last=x0;
    if(solid) {
      double a=bitmap->pixels[3]/255.;
      if(!a) break;
      float pixel[6];
      for(int k=0;k<4;k++) pixel[k]=(float)(a*(inks->pixels[k]/255.));
      pixel[4]=pixel[5]=(float)a;
      for(int x=x0;x<x1;x++,q+=6) memcpy(q,pixel,sizeof(pixel));
      first=x0;last=x1;
    } else {
      ink_tap rows[2];
      for(int j=0;j<2;j++) rows[j]=ink_axis(sy*(y+.25+.5*j)-sy*ty,bitmap->height,bitmap->stride);
      for(int x=x0;x<x1;x++,q+=6) {
        const ink_tap *col=cols+2*(x-x0);
        int flat=flat_ink_pixel(bitmap->pixels,inks->pixels,col,rows,q);
        if(flat<0) continue;
        if(!flat) {
          double sums[5]={0};
          for(int j=0;j<2;j++) for(int i=0;i<2;i++)
            sample_inks(bitmap->pixels,inks->pixels,col[i],rows[j],sums);
          if(!sums[4]) continue;
          ink_store(q,sums);
        }
        if(x<first) first=x;
        last=x+1;
      }
    }
    ink_bounds(s,first,last,y);
  }
  free(cols);
  return 1;
}
/* The outline of a constant mesh in an empty ink group. This gives the same
   values as shade_empty_inks on the expanded planes. Combine the four
   texture rows per column first, because most samples are flat. */
static int shade_coverage(exr_canvas *c,const exr_bitmap *bitmap,const unsigned char inks[4],const double m[6]) {
  ink_area a;
  if(!ink_target(c,m,&a)) return 0;
  exr_composite_state *s=c->composite;
  if(a.x0>=a.x1 || a.y0>=a.y1) return 1;
  if(!exr_vector_work_fits(&c->work,a.cost)) return 0;
  size_t width=(size_t)(a.x1-a.x0);
  ink_tap *cols=malloc(2*width*sizeof(*cols)+2*(size_t)bitmap->width);
  if(!cols) return 0;
  unsigned char *all=(unsigned char *)(cols+2*width),*any=all+bitmap->width;
  exr_vector_work(&c->work,a.cost);
  for(size_t i=0;i<2*width;i++)
    cols[i]=ink_axis(a.sx*(a.x0+(int)(i>>1)+.25+.5*(i&1))-a.sx*a.tx,bitmap->width,1);
  float full[6]={0,0,0,0,1,1};
  for(int k=0;k<4;k++) full[k]=(float)(inks[k]/255.);
  for(int y=a.y0;y<a.y1;y++) {
    float *q=s->cmyk_pixels+((size_t)y*c->bitmap.width+a.x0)*6;
    int first=a.x1,last=a.x0;
    ink_tap rows[2];
    for(int j=0;j<2;j++) rows[j]=ink_axis(a.sy*(y+.25+.5*j)-a.sy*a.ty,bitmap->height,bitmap->stride);
    const unsigned char *p[4]={bitmap->pixels+rows[0].first,bitmap->pixels+rows[0].last,
                               bitmap->pixels+rows[1].first,bitmap->pixels+rows[1].last};
    for(unsigned i=0;i<bitmap->width;i++) {
      all[i]=p[0][i]&p[1][i]&p[2][i]&p[3][i];
      any[i]=p[0][i]|p[1][i]|p[2][i]|p[3][i];
    }
    for(int x=a.x0;x<a.x1;x++,q+=6) {
      const ink_tap *col=cols+2*(size_t)(x-a.x0);
      if(!(any[col[0].first]|any[col[0].last]|any[col[1].first]|any[col[1].last])) continue;
      if(all[col[0].first]&all[col[0].last]&all[col[1].first]&all[col[1].last]) memcpy(q,full,sizeof(full));
      else {
        double sums[5]={0};
        for(int j=0;j<2;j++) for(int i=0;i<2;i++) {
          const double u=col[i].fraction,v=rows[j].fraction,weight[4]={(1-u)*(1-v),u*(1-v),(1-u)*v,u*v};
          const unsigned char *tap=bitmap->pixels+rows[j].first,*next=bitmap->pixels+rows[j].last;
          const unsigned alpha[4]={tap[col[i].first],tap[col[i].last],next[col[i].first],next[col[i].last]};
          double sample[5]={0};
          for(int t=0;t<4;t++) {
            double w=weight[t]*alpha[t];
            for(int k=0;k<4;k++) sample[k]+=w*inks[k];
            sample[4]+=w;
          }
          for(int k=0;k<5;k++) sums[k]+=sample[k];
        }
        if(!sums[4]) continue;
        ink_store(q,sums);
      }
      if(x<first) first=x;
      last=x+1;
    }
    ink_bounds(s,first,last,y);
  }
  free(cols);
  return 1;
}
/* Consumers without that path get the usual pair of RGBA and ink planes. */
static exr_status expand_coverage(pdf_painter *r,const exr_bitmap *mask,const unsigned char pair[8],
                                  exr_bitmap *rgba,exr_bitmap *inks,exr_error *e) {
  exr_bitmap *out[2]={inks,rgba};
  for(unsigned k=0;k<2;k++) {
    *out[k]=(exr_bitmap){mask->width,mask->height,mask->width*4,NULL,4};
    out[k]->pixels=calloc(mask->height,(size_t)mask->width*4);
    if(!out[k]->pixels) return exr_fail(e,EXR_MEMORY,"PDF mesh colour allocation failed");
  }
  for(unsigned y=0;y<mask->height;y++) {
    if(exr_control_cancel(r->control,e)!=EXR_OK) return EXR_CANCELLED;
    const unsigned char *row=mask->pixels+(size_t)y*mask->stride;
    for(unsigned k=0;k<2;k++) {
      unsigned char *dst=out[k]->pixels+(size_t)y*out[k]->stride;
      for(unsigned x=0;x<mask->width;x++) if(row[x]) memcpy(dst+4*(size_t)x,pair+4*k,4);
    }
  }
  return EXR_OK;
}
static exr_status shading_event(void *context,const exr_bitmap *bitmap,const exr_bitmap *inks,const double matrix[6],
                               const exr_pdf_paint_state *paint,exr_error *e) {
  pdf_painter *r=context;
  exr_status status;paint_mask mask={0};int begun=0;
  if(!r->sink.shading && !(inks && r->sink.image_cmyk)) return exr_fail(e,EXR_UNSUPPORTED,"Drawing consumer does not support PDF shadings");
  status=exr_sink_alpha_source(&r->sink,EXR_ALPHA_IMAGE_SHAPE|(paint->alpha_is_shape ? EXR_ALPHA_CONSTANT_SHAPE : 0),e);
  if(status==EXR_OK) status=mask_begin(r,paint,&mask,e);
  if(status==EXR_OK && paint->fill.alpha!=1) {
    status=exr_sink_begin_group(&r->sink,paint->fill.alpha,paint->blend,EXR_GROUP_ISOLATED,e);
    if(status==EXR_OK) { begun=1;status=exr_sink_alpha_source(&r->sink,EXR_ALPHA_IMAGE_SHAPE,e); }
  }
  if(status==EXR_OK) status=blend_state(r,begun ? EXR_BLEND_NORMAL : paint->blend,e);
  exr_bitmap mapped={0},mapped_inks={0},expanded={0},expanded_inks={0};
  int painted=0;
  if(status==EXR_OK && bitmap->channels==1) {
    painted=begun && !paint->transfer && r->sink.image_cmyk &&
      shade_coverage(r->bitmap_canvas,bitmap,inks->pixels,matrix);
    if(!painted) {
      status=expand_coverage(r,bitmap,inks->pixels,&expanded,&expanded_inks,e);
      bitmap=&expanded;inks=&expanded_inks;
    }
  }
  if(status==EXR_OK && !painted && paint->transfer) {
    status=transfer_bitmap(r,paint->transfer,bitmap,0,&mapped,e);
    if(status==EXR_OK && inks) status=transfer_bitmap(r,paint->transfer,inks,1,&mapped_inks,e);
    bitmap=&mapped;
    if(inks) inks=&mapped_inks;
  }
  if(status==EXR_OK && !painted && inks && r->sink.image_cmyk) {
    if(!begun || !shade_empty_inks(r->bitmap_canvas,bitmap,inks,matrix)) {
      exr_image_layer layer={0};layer.bitmap=*bitmap;layer.interpolate=1;
      status=r->sink.image_cmyk(r->sink.base.context,&layer,inks,matrix,1,e);
    }
  } else if(status==EXR_OK && !painted) status=r->sink.shading(r->sink.base.context,bitmap,matrix,e);
  drop_transfer_bitmap(r,&mapped);
  drop_transfer_bitmap(r,&mapped_inks);
  free(expanded.pixels);free(expanded_inks.pixels);
  if(begun) { exr_error cleanup={0};exr_status closed=r->sink.end_layer(r->sink.base.context,status==EXR_OK,status==EXR_OK ? e : &cleanup);if(status==EXR_OK) status=closed; }
  if(mask.pixels) status=mask_end(r,&mask,status,e);
  return status;
}
/* A transfer inherited by a transparency group is applied once to
   the group's resolved colour. If the sink has no independent RGB surface,
   keep the inherited state on the individual drawing operations. */
static int defer_group_transfer(void *context,const exr_pdf_transfer *transfer) {
  pdf_painter *r=context;
  exr_canvas *canvas=r->bitmap_canvas ? r->bitmap_canvas : exr_canvas_sink_target(&r->sink);
  if(!canvas || !r->group_depth || !canvas->layer_depth || canvas->composite || canvas->gray_groups || canvas->cmyk_groups)
    return 0;
  r->group_transfer[r->group_depth-1]=transfer;
  return 1;
}
static exr_status end_layer_event(void *context,unsigned commit,exr_error *e) {
  pdf_painter *r=context;paint_mask mask;exr_status status;
  if(exr_pdf_diag_skip(EXR_DIAG_GROUP)) return EXR_OK;
  if(!r->group_depth) return exr_fail(e,EXR_FORMAT,"PDF paint group stack underflow");
  mask=r->group_masks[--r->group_depth];memset(r->group_masks+r->group_depth,0,sizeof(mask));
  const exr_pdf_transfer *transfer=r->group_transfer[r->group_depth];
  r->group_transfer[r->group_depth]=NULL;
  status=EXR_OK;
  if(commit && transfer) {
    exr_canvas *canvas=r->bitmap_canvas ? r->bitmap_canvas : exr_canvas_sink_target(&r->sink);
    exr_bitmap *surface=&canvas->bitmap;
    status=transfer_bitmap(r,transfer,surface,0,surface,e);
  }
  if(status==EXR_OK) status=r->sink.end_layer ? r->sink.end_layer(r->sink.base.context,commit,e) :
    exr_fail(e,EXR_FORMAT,"Drawing consumer lacks isolated layers");
  else {
    exr_error cleanup={0};
    r->sink.end_layer(r->sink.base.context,0,&cleanup);
  }
  return mask.pixels ? mask_end(r,&mask,status,e) : status;
}
typedef struct { const exr_paint_source *source; const exr_pdf_transfer *map; } transfer_source;
static exr_status transfer_sample(void *context,double x,double y,unsigned space,double color[4],
                                  double *shape,double *opacity,exr_error *e) {
  const transfer_source *mapped=context;
  const exr_paint_source *source=mapped->source;
  exr_status status=source->sample(source->context,x,y,space,color,shape,opacity,e);
  if(status==EXR_OK && *shape && *opacity) transfer_components(mapped->map,color,space);
  return status;
}
static exr_status source_event(void *context,const exr_paint_source *source,const double matrix[6],
                               const exr_pdf_paint_state *paint,exr_error *e) {
  pdf_painter *r=context;paint_mask mask={0};exr_status status;
  status=exr_sink_alpha_source(&r->sink,paint->alpha_is_shape ? EXR_ALPHA_CONSTANT_SHAPE : 0,e);
  if(status==EXR_OK) status=blend_state(r,paint->blend,e);
  if(status==EXR_OK) status=mask_begin(r,paint,&mask,e);
  if(status==EXR_OK) {
#ifdef EXR_ENABLE_DIAG_BENCH
    double started=exr_pdf_diag_ms();
#endif
    /* Apply nonlinear curves after evaluating gradients and pattern tints. */
    transfer_source mapped={source,paint->transfer};
    exr_paint_source adjusted={sizeof(adjusted),transfer_sample,&mapped};
    /* The page scope forwards paint to its private fixed bitmap. Other
       consumers must see the original, fully filtered sample source. */
    exr_canvas *canvas=paint->transfer ? r->bitmap_canvas : NULL;
    const exr_tile_source *tile=canvas && source->sample==exr_tile_sample ? source->context : NULL;
    if(canvas && source->sample==exr_axial_shading_sample) {
      status=exr_canvas_paint_axis(canvas,&adjusted,matrix,paint->fill.alpha,source->context,e);
    } else if(tile && tile->tint && !canvas->cmyk_groups && !canvas->gray_groups) {
      /* An uncoloured cell supplies shape only. In RGB, every nonempty
         sample has the same tint. Map that tint once and keep the native
         tile sampler, including its coverage and work accounting. */
      double tint[3];
      memcpy(tint,tile->tint,sizeof(tint));
      transfer_components(paint->transfer,tint,EXR_GROUP_RGB);
      exr_tile_source tinted=*tile;
      tinted.tint=tint;
      exr_paint_source cell={sizeof(cell),exr_tile_sample,&tinted};
      status=exr_canvas_paint(canvas,&cell,matrix,paint->fill.alpha,e);
    } else {
      status=r->sink.paint(r->sink.base.context,paint->transfer ? &adjusted : source,matrix,paint->fill.alpha,e);
    }
#ifdef EXR_ENABLE_DIAG_BENCH
    diag_source_ms+=exr_pdf_diag_ms()-started;diag_sources++;
#endif
  }
  if(status==EXR_OK && e && e->code!=EXR_OK) status=e->code;
  if(mask.pixels) status=mask_end(r,&mask,status,e);
  return status;
}

static exr_status pattern_array(pdf_painter *r,uint32_t id,double *out,unsigned n,exr_error *e) {
  const exr_pdf_value *v=exr_pdf_value_at(r->file,id);
  if(!v || v->kind!=EXR_PDF_ARRAY) return exr_fail(e,EXR_FORMAT,"Invalid PDF pattern array");
  uint32_t at=v->first;
  for(unsigned i=0;i<n;i++) {
    uint32_t value;
    if(at==EXR_PDF_NONE) return exr_fail(e,EXR_FORMAT,"Short PDF pattern array");
    exr_status status=exr_pdf_resolve(r->file,at,&value,e);
    if(status!=EXR_OK) return status;
    if(!pattern_number(r->file,value,out+i)) return exr_fail(e,EXR_FORMAT,"Invalid PDF pattern number");
    at=exr_pdf_value_at(r->file,at)->next;
  }
  return at==EXR_PDF_NONE ? EXR_OK : exr_fail(e,EXR_FORMAT,"Long PDF pattern array");
}
static exr_status pattern_box(pdf_painter *r,uint32_t id,double b[4],exr_error *e) {
  exr_status status=pattern_array(r,id,b,4,e);
  if(status==EXR_OK) for(unsigned i=0;i<2;i++) if(b[i]>b[i+2]) {
    double a=b[i];b[i]=b[i+2];b[i+2]=a;
  }
  return status;
}
static exr_status pattern_scalar(pdf_painter *r,uint32_t id,const char *key,double *out,exr_error *e) {
  uint32_t value;
  exr_status status=pattern_field(r->file,id,key,&value,e);
  if(status!=EXR_OK) return status;
  return pattern_number(r->file,value,out) ? EXR_OK : exr_fail(e,EXR_FORMAT,"Invalid PDF pattern %s",key);
}
/* Repetitions of a cell can have a large transparent tail. At phase zero
   the sampler reaches the smallest possible pixel index for each copy.
   Match its division and rounding exactly, including boundaries. */
static unsigned contributing_copies(unsigned count,double step,double extent,unsigned pixels,unsigned visible) {
  for(unsigned i=1;i<count;i++) {
    double p=i*step;
    if(!(p<extent) || (unsigned)fmin(pixels-1,p/extent*pixels)>=visible) return i;
  }
  return count;
}
static exr_status tiling_pattern(pdf_painter *r,const pattern_color *color,const double matrix[6],
                                  const exr_pdf_paint_state *paint,exr_error *e) {
  uint32_t id=color->id,box=EXR_PDF_NONE,resources=EXR_PDF_NONE;
  double b[4],type=0,tiling=1;
  const unsigned char *data;size_t size,active=0;unsigned depth=0;
  exr_tile_source tile={0};
  exr_pdf_raster_config config={0};
  exr_status status=pattern_scalar(r,id,"PaintType",&type,e);
  if(status==EXR_OK && exr_pdf_get(r->file,id,"TilingType")!=EXR_PDF_NONE)
    status=pattern_scalar(r,id,"TilingType",&tiling,e);
  if(status==EXR_OK) status=pattern_field(r->file,id,"BBox",&box,e);
  if(status==EXR_OK) status=pattern_box(r,box,b,e);
  if(status==EXR_OK) status=pattern_scalar(r,id,"XStep",&tile.dx,e);
  if(status==EXR_OK) status=pattern_scalar(r,id,"YStep",&tile.dy,e);
  if(status==EXR_OK) status=pattern_field(r->file,id,"Resources",&resources,e);
  if(status!=EXR_OK) return status;
  if(exr_pdf_value_at(r->file,id)->kind!=EXR_PDF_STREAM || !tile.dx || !tile.dy ||
     (tiling!=1 && tiling!=2 && tiling!=3) || type!=(color->base==EXR_PDF_NONE ? 1 : 2))
    return exr_fail(e,EXR_FORMAT,"Invalid PDF tiling pattern type, color or step");
  if(!r->sink.paint) return exr_fail(e,EXR_UNSUPPORTED,"PDF tiling requires a paint source sink");
  if(resources==EXR_PDF_NONE) resources=color->resources;
  else if(exr_pdf_value_at(r->file,resources)->kind!=EXR_PDF_DICT)
    return exr_fail(e,EXR_FORMAT,"Invalid PDF tiling resources");
  for(pdf_painter *parent=r;parent;parent=parent->parent) if(parent->tile!=EXR_PDF_NONE) {
    if(parent->file==r->file && parent->tile==id) return exr_fail(e,EXR_FORMAT,"Cyclic PDF tiling pattern");
    if(++depth>=8) return exr_fail(e,EXR_LIMIT,"PDF tiling pattern depth exceeds 8");
    active+=parent->tile_bytes;
  }
  tile.work=r->work;tile.tint=color->base!=EXR_PDF_NONE ? color->rgb : NULL;
  tile.x=b[0];tile.y=b[1];tile.width=b[2]-b[0];tile.height=b[3]-b[1];
  tile.dx=fabs(tile.dx);tile.dy=fabs(tile.dy);
  if(!tile.width || !tile.height) return EXR_OK;
  double nx=ceil(tile.width/tile.dx),ny=ceil(tile.height/tile.dy);
  /* Rasterize one clipped cell. Repetition is per sample, independent of
     the number of tiles intersecting the page or the sign of the steps. */
  config.width=(unsigned)fmax(1,fmin(2048,ceil(tile.width*hypot(matrix[0],matrix[1]))));
  config.height=(unsigned)fmax(1,fmin(2048,ceil(tile.height*hypot(matrix[2],matrix[3]))));
  size_t bytes=(size_t)config.width*config.height*4;
  if(bytes+active>32u*1024*1024 || !exr_vector_work(r->work,bytes))
    return exr_fail(e,EXR_LIMIT,"PDF tiling pattern cell budget exceeded");
  if(image_space(r)==EXR_GROUP_CMYK && !r->cmyk_profile) {
    status=painter_cmyk(r,e);
    if(status!=EXR_OK) return status;
  }
  status=exr_pdf_stream_data(r->file,id,&data,&size,e);
  if(status!=EXR_OK) return status;
  if(!exr_vector_work(r->work,size)) return exr_fail(e,EXR_LIMIT,"PDF tiling content exceeds work limit");
  double sx=config.width/tile.width,sy=config.height/tile.height;
  double local[6]={sx,0,0,sy,-tile.x*sx,-tile.y*sy};
  for(unsigned k=0;k<6;k++) if(!isfinite(local[k]) || fabs(local[k])>1e7)
    return exr_fail(e,EXR_LIMIT,"PDF tiling cell transform exceeds budget");
  config.channels=4;config.work=r->work;config.layer_budget=r->layer_budget;config.active_mask_bytes=r->mask_bytes;
  config.program=r->program;config.context=r->program_context;
  r->tile=id;r->tile_bytes=bytes;
  /* A subpixel hatch repeatedly paints the same cell with different
     tints. Only cache the untinted cell within its top-level painter. */
  /* A coloured cell can override TR within its own graphics state.
     Uncoloured cells receive the transfer later, on the caller's tint. */
  r->tile_transfer=type==1 ? paint->transfer : NULL;
  int dot=bytes==4 && !r->parent && !depth && !r->tile_transfer;
  unsigned slot=0;
  if(dot) for(;slot<r->dot_count;slot++)
    if(r->dots[slot].id==id && r->dots[slot].resources==resources) break;
  int hit=dot && slot<r->dot_count;
  if(hit) {
    tile.cell.width=tile.cell.height=1;
    tile.cell.stride=tile.cell.channels=4;
    tile.cell.pixels=r->dots[slot].rgba;
  } else {
    status=exr_pdf_raster_content(r->file,resources,data,size,local,&config,r->control,&tile.cell,e);
    if(status==EXR_OK && dot && slot<16) {
      r->dots[slot].id=id;r->dots[slot].resources=resources;
      memcpy(r->dots[slot].rgba,tile.cell.pixels,4);
      r->dot_count++;
    }
  }
  r->tile=EXR_PDF_NONE;r->tile_bytes=0;r->tile_transfer=NULL;
  int sparse=nx*ny>=8 && nx*ny<=256 && bytes<=65536;
  if(status==EXR_OK && (nx*ny>256 || sparse)) {
    /* Transparent trailing rows and columns cannot contribute to any
       repetition. Keep the full bitmap and its original sampling scale. */
    unsigned w=0,h=0;
    for(unsigned y=0;y<config.height;y++) {
      const unsigned char *row=tile.cell.pixels+y*tile.cell.stride;
      for(unsigned x=0;x<config.width;x++) if(row[x*4+3]) {
        if(x>=w) w=x+1;
        h=y+1;
      }
    }
    if(sparse) {
      tile.live_nx=contributing_copies((unsigned)nx,tile.dx,tile.width,config.width,w);
      tile.live_ny=contributing_copies((unsigned)ny,tile.dy,tile.height,config.height,h);
    } else if(w && h) {
      nx=fmin(nx,1+floor(tile.width*w/config.width/tile.dx));
      ny=fmin(ny,1+floor(tile.height*h/config.height/tile.dy));
    }
    if(nx*ny>256) status=exr_fail(e,EXR_LIMIT,"PDF tiling pattern overlap exceeds 256 cells");
  }
  if(status==EXR_OK) {
    tile.nx=(unsigned)nx;tile.ny=(unsigned)ny;
    if(!sparse) { tile.live_nx=tile.nx;tile.live_ny=tile.ny; }
    tile.profile=r->cmyk_profile;
    exr_paint_source source={sizeof(source),exr_tile_sample,&tile};
    exr_pdf_paint_state state=*paint;
    if(type==1) state.transfer=NULL;
    status=source_event(r,&source,matrix,&state,e);
  }
  if(!hit) exr_buffer_put(exr_pdf_buffer_pool(r->file),tile.cell.pixels,bytes);
  return status;
}

typedef struct { double rgb[3],inks[4]; } pattern_background;
static exr_status background_sample(void *context,double x,double y,unsigned space,double color[4],
                                    double *shape,double *opacity,exr_error *e) {
  const pattern_background *b=context;
  (void)x;(void)y;(void)e;
  if(space==EXR_GROUP_CMYK) memcpy(color,b->inks,sizeof(b->inks));
  else memcpy(color,b->rgb,sizeof(b->rgb));
  *shape=*opacity=1;
  return EXR_OK;
}
static exr_status shading_background(pdf_painter *r,uint32_t shading,uint32_t resources,uint32_t bg,
                                     const double matrix[6],const exr_pdf_paint_state *paint,exr_error *e) {
  uint32_t cs;exr_pdf_colorspace *space=NULL;
  double values[EXR_PDF_MAX_COLORANTS]={0};
  pattern_background b={0};
  exr_status status=pattern_field(r->file,shading,"ColorSpace",&cs,e);
  if(status==EXR_OK) status=exr_pdf_colorspace_open(r->file,cs,r->file,resources,r->control,&space,e);
  if(status==EXR_OK) status=pattern_array(r,bg,values,exr_pdf_colorspace_components(space),e);
  if(status==EXR_OK) status=exr_pdf_colorspace_rgb_intent(space,values,b.rgb,paint->intent,e);
  if(status==EXR_OK && image_space(r)==EXR_GROUP_CMYK) {
    if(exr_pdf_colorspace_device(space)==EXR_PDF_DEVICE_CMYK) {
      for(unsigned k=0;k<4;k++) b.inks[k]=fmin(1,fmax(0,values[k]));
    } else {
      if(!r->cmyk_profile) status=painter_cmyk(r,e);
      if(status==EXR_OK) exr_device_cmyk_from_rgb(r->cmyk_profile,b.rgb,b.inks);
    }
  }
  exr_pdf_colorspace_free(space);
  if(status!=EXR_OK) return status;
  exr_paint_source source={sizeof(source),background_sample,&b};
  return source_event(r,&source,matrix,paint,e);
}
static exr_status shading_pattern(pdf_painter *r,const pattern_color *color,const double matrix[6],
                                   const exr_pdf_paint_state *paint,exr_error *e) {
  uint32_t id,bbox=EXR_PDF_NONE,bg=EXR_PDF_NONE;int begun=0;
  exr_status status=pattern_field(r->file,color->id,"Shading",&id,e);
  if(status==EXR_OK) status=pattern_field(r->file,id,"BBox",&bbox,e);
  if(status==EXR_OK) status=pattern_field(r->file,id,"Background",&bg,e);
  if(status!=EXR_OK) return status;
  if(color->base!=EXR_PDF_NONE || id==EXR_PDF_NONE) return exr_fail(e,EXR_FORMAT,"Invalid PDF shading pattern");
  const exr_pdf_value *v=exr_pdf_value_at(r->file,bbox);
  if(v && v->kind!=EXR_PDF_NULL) {
    double b[4];
    status=pattern_box(r,bbox,b,e);if(status!=EXR_OK) return status;
    exr_path_segment rect[5]={
      {EXR_PATH_MOVE,{{b[0],b[1]}}},{EXR_PATH_LINE,{{b[2],b[1]}}},
      {EXR_PATH_LINE,{{b[2],b[3]}}},{EXR_PATH_LINE,{{b[0],b[3]}}},{.verb=EXR_PATH_CLOSE}};
    status=r->sink.base.clip(r->sink.base.context,rect,5,matrix,EXR_FILL_NONZERO,0,e);
    if(status!=EXR_OK || e->code!=EXR_OK) return status==EXR_OK ? e->code : status;
  }
  exr_pdf_paint_state inner=*paint;
  v=exr_pdf_value_at(r->file,bg);
  /* Table 78: only a pattern paints Background. Composite it and the
     shading as one object when the caller supplies an alpha or mask. */
  if(v && v->kind!=EXR_PDF_NULL) {
    if(!r->sink.paint) return exr_fail(e,EXR_UNSUPPORTED,"Shading background requires a paint source sink");
    if(paint->fill.alpha!=1 || paint->blend!=EXR_BLEND_NORMAL || paint->smask!=EXR_PDF_NONE) {
      status=begin_group_event(r,paint,EXR_GROUP_ISOLATED,e);
      if(status!=EXR_OK) return status;
      begun=1;inner.fill.alpha=1;inner.blend=EXR_BLEND_NORMAL;inner.smask=EXR_PDF_NONE;
    }
    status=shading_background(r,id,color->resources,bg,matrix,&inner,e);
  }
  if(status==EXR_OK) status=exr_pdf_shading_draw(r->file,r->file,color->resources,id,matrix,&inner,
    r->work,shading_event,r->sink.paint ? source_event : NULL,r,image_space(r)==EXR_GROUP_CMYK,r->control,e);
  if(begun) {
    exr_error cleanup={0};
    exr_status ended=end_layer_event(r,status==EXR_OK,status==EXR_OK ? e : &cleanup);
    if(status==EXR_OK) status=ended;
  }
  return status;
}

/* Pattern strokes use the same flatten/dash/stroke sequence and tolerances
   as the canvas. The union of its outline contours is a nonzero clip. */
static exr_status pattern_stroke_clip(pdf_painter *r,const exr_vector_segment *segments,size_t count,
                                      const double transform[6],const exr_pdf_paint_state *paint,exr_error *e) {
  const double *m=paint->matrix;
  double det=m[0]*m[3]-m[1]*m[2];
  if(!det) return exr_fail(e,EXR_FORMAT,"Singular PDF pattern stroke transform");
  double inv[6]={m[3]/det,-m[1]/det,-m[2]/det,m[0]/det,0,0},local[6];
  inv[4]=-inv[0]*m[4]-inv[2]*m[5];inv[5]=-inv[1]*m[4]-inv[3]*m[5];
  if(transform) multiply(inv,transform,local);
  else memcpy(local,inv,sizeof(inv));
  double scale=hypot(m[0],m[1])+hypot(m[2],m[3]);
  exr_vector_polyline flat={0},dash={0},outline={0};
  exr_status status=exr_vector_flatten(segments,count,local,.125/fmax(1,scale),&flat,r->work,r->control,e);
  if(status==EXR_OK && paint->dash_count)
    status=exr_vector_dash(&flat,paint->dashes,paint->dash_count,paint->dash_phase,&dash,r->work,r->control,e);
  if(status==EXR_OK)
    status=exr_vector_stroke(paint->dash_count ? &dash : &flat,&paint->line,m,.125,&outline,r->work,r->control,e);
  exr_vector_polyline_free(&flat);exr_vector_polyline_free(&dash);
  if(status==EXR_OK) {
    size_t n=outline.point_count+outline.contour_count,at=0;
    exr_path_segment *path=NULL;
    if(n>1048576 || !exr_vector_work(r->work,n)) status=exr_fail(e,EXR_LIMIT,"PDF pattern stroke clip limit");
    else if(n && !(path=calloc(n,sizeof(*path)))) status=exr_fail(e,EXR_MEMORY,"PDF pattern stroke clip allocation failed");
    for(size_t i=0;i<outline.contour_count && status==EXR_OK;i++) {
      const exr_vector_contour *c=outline.contours+i;
      if(!(i&255) && (status=exr_control_cancel(r->control,e))!=EXR_OK) break;
      for(size_t j=0;j<c->count;j++) {
        path[at].verb=j ? EXR_PATH_LINE : EXR_PATH_MOVE;path[at++].points[0]=outline.points[c->start+j];
      }
      path[at++].verb=EXR_PATH_CLOSE;
    }
    if(status==EXR_OK) status=r->sink.base.clip(r->sink.base.context,path,at,NULL,EXR_FILL_NONZERO,0,e);
    free(path);
  }
  exr_vector_polyline_free(&outline);
  return status;
}
static exr_status pattern_path(pdf_painter *r,const pattern_color *color,const exr_vector_segment *segments,
                                size_t count,const double transform[6],const exr_pdf_paint_state *paint,
                                unsigned stroke,exr_vector_rule rule,exr_error *e) {
  double type=0,local[6]={1,0,0,1,0,0},matrix[6];uint32_t id=EXR_PDF_NONE;
  if(!count || color->id==EXR_PDF_NONE) return EXR_OK;
  if(!r->sink.base.state || !r->sink.base.clip)
    return exr_fail(e,EXR_UNSUPPORTED,"PDF pattern requires scoped clipping");
  exr_status status=pattern_scalar(r,color->id,"PatternType",&type,e);
  if(status==EXR_OK) status=pattern_field(r->file,color->id,"Matrix",&id,e);
  if(status!=EXR_OK) return status;
  const exr_pdf_value *v=exr_pdf_value_at(r->file,id);
  if(v && v->kind!=EXR_PDF_NULL) {
    status=pattern_array(r,id,local,6,e);if(status!=EXR_OK) return status;
  }
  multiply(color->anchor,local,matrix);
  for(unsigned k=0;k<6;k++) if(!isfinite(matrix[k]) || fabs(matrix[k])>1e7)
    return exr_fail(e,EXR_LIMIT,"PDF pattern transform exceeds budget");
  if(matrix[0]*matrix[3]==matrix[1]*matrix[2]) return EXR_OK;
  void *ctx=r->sink.base.context;
  status=r->sink.base.state(ctx,EXR_DRAW_SAVE,e);
  if(status!=EXR_OK || e->code!=EXR_OK) return status==EXR_OK ? e->code : status;
  status=stroke ? pattern_stroke_clip(r,segments,count,transform,paint,e) :
                  r->sink.base.clip(ctx,segments,count,transform,rule,0,e);
  if(status==EXR_OK && e->code!=EXR_OK) status=e->code;
  if(status==EXR_OK) {
    exr_pdf_paint_state state=*paint;
    if(stroke) state.fill=state.stroke;
    if(type==1) status=tiling_pattern(r,color,matrix,&state,e);
    else if(type==2) status=shading_pattern(r,color,matrix,&state,e);
    else status=exr_fail(e,EXR_FORMAT,"Invalid PDF PatternType");
  }
  exr_error cleanup={0};
  exr_status restored=r->sink.base.state(ctx,EXR_DRAW_RESTORE,status==EXR_OK ? e : &cleanup);
  return status==EXR_OK ? restored : status;
}
static exr_status pattern_geometry(pdf_painter *r,const exr_vector_segment *segments,size_t count,const double transform[6],
                             const exr_pdf_paint_state *paint,unsigned flags,exr_vector_rule rule,int text_clip,exr_error *e) {
  for(unsigned flag=EXR_PDF_FILL;flag<=EXR_PDF_STROKE;flag<<=1) if(flags&flag) {
    const pattern_color *color=flag==EXR_PDF_FILL ? &r->patterns->current.fill : &r->patterns->current.stroke;
    exr_status status=color->enabled ? pattern_path(r,color,segments,count,transform,paint,flag==EXR_PDF_STROKE,rule,e) :
                                      geometry(r,segments,count,transform,paint,flag,rule,text_clip,e);
    if(status!=EXR_OK || e->code!=EXR_OK) return status==EXR_OK ? e->code : status;
  }
  return flags&EXR_PDF_CLIP ? geometry(r,segments,count,transform,paint,EXR_PDF_CLIP,rule,text_clip,e) : EXR_OK;
}
exr_status exr_pdf_paint_content_ex(exr_pdf_file *file,uint32_t resources,const void *content,size_t size,
                                  const double initial[6],const exr_draw_sink_ex *sink,exr_pdf_program_fn program,void *program_context,
                                  exr_raster_work *work,size_t layer_budget,size_t *mask_bytes,exr_canvas *bitmap_canvas,
                                  const exr_control *control,exr_error *e) {
  pdf_painter r={0}; exr_pdf_draw_callbacks callbacks={glyph_event,path_event,state_event,image_event,shading_event,begin_group_event,end_layer_event,image_space,NULL,NULL,0,NULL,NULL,defer_group_transfer}; size_t i,local_mask_bytes=0; exr_raster_work local_work={0}; exr_status status;
  if(!file) return exr_fail(e,EXR_ARGUMENT,"Missing PDF paint input");
  status=exr_draw_sink_snapshot(sink,&r.sink,e);if(status!=EXR_OK) return status;
  if(!r.sink.base.path && !r.sink.base.image && !r.sink.base.clip && !r.sink.base.state && !r.sink.image_cmyk && !r.sink.path_cmyk && !r.sink.shading && !r.sink.paint) return exr_fail(e,EXR_ARGUMENT,"Missing PDF paint consumer");
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  r.program=program; r.program_context=program_context; r.control=control; r.work=work ? work : &local_work; r.file=file;r.mask_bytes=mask_bytes ? mask_bytes : &local_mask_bytes;
  r.layer_budget=layer_budget;r.bitmap_canvas=bitmap_canvas;
  callbacks.image_coverage=bitmap_canvas && (!control || (!control->cancelled && !control->progress)) &&
    !exr_pdf_diag_skip(EXR_DIAG_PATH);
  callbacks.work=r.work;
  /* Only page content uses a bitmap canvas, with the page view as initial matrix. */
  if(bitmap_canvas && bitmap_canvas->partial_tile) callbacks.page=bitmap_canvas->page_view;
  callbacks.source=r.sink.paint ? source_event : NULL;
  r.initial[0]=r.initial[3]=1;
  if(initial) memcpy(r.initial,initial,sizeof(r.initial));
  memcpy(r.clip_matrix,r.initial,sizeof(r.initial));
  r.tile=EXR_PDF_NONE;r.parent=active_painter;active_painter=&r;
  if(r.parent && r.parent->file==file) callbacks.initial_transfer=r.parent->tile_transfer;
  if(bitmap_canvas && !r.parent && (!control || (!control->cancelled && !control->progress))) {
    r.face_storage=exr_pdf_face_cache_slot(file,exr_pdf_book_faces_free);
    void **shapes_slot=exr_pdf_shape_cache_slot(file,free);
    if(shapes_slot) { r.shapes=*shapes_slot; r.shapes_shared=1; }
  }
  exr_pdf_shape_cache_begin_page(r.shapes);
  r.font_session.book_storage=r.face_storage;
  r.font_session.book_prepare=exr_pdf_book_face_prepare;
  r.font_session.book_finish=exr_pdf_book_face_finish;
  r.font_session.retain_face=1;
  r.font_session.glyph_paint_only=1;
  status=exr_pdf_draw_ops_session(file,resources,content,size,initial,&callbacks,&r,&r.font_session,control,e);
  active_painter=r.parent;
  while(r.group_depth) { exr_error cleanup={0};exr_status closed=end_layer_event(&r,0,&cleanup);if(status==EXR_OK && closed!=EXR_OK) { status=closed;if(e) *e=cleanup; } }
  for(i=0;i<r.font_count;i++) exr_pdf_face_close(r.fonts[i].face);
  exr_pdf_end_book_faces(r.face_storage);
  free(r.local_glyphs);
  if(r.shapes_shared) {
    void **shapes_slot=exr_pdf_shape_cache_slot(file,free);
    if(shapes_slot) *shapes_slot=r.shapes;
  } else free(r.shapes);
  if(r.local_outlines) {
    for(i=0;i<OUTLINE_SLOTS;i++) free(r.local_outlines[i].segments);
    free(r.local_outlines);
  }
  if(r.outlines) {
    for(i=0;i<OUTLINE_SLOTS;i++) free(r.outlines[i].segments);
    free(r.outlines);
  }
  if(status==EXR_OK) status=exr_icc_deferred_status(r.cmyk_profile,e);
  drop_cached_mask(&r);
  if(r.borrowed_slot) *r.borrowed_slot=NULL;
  if(!r.bitmap_canvas) exr_icc_free(r.cmyk_profile);
  exr_pdf_font_session_clear(&r.font_session); return status;
}

exr_status exr_pdf_paint_content(exr_pdf_file *file,uint32_t resources,const void *content,size_t size,
  const double initial[6],const exr_draw_sink *sink,exr_pdf_program_fn program,void *context,exr_raster_work *work,const exr_control *control,exr_error *e) {
  exr_draw_sink_ex extended={0};if(!sink) return exr_fail(e,EXR_ARGUMENT,"Missing PDF paint consumer");
  extended.struct_size=sizeof(extended);extended.base=*sink;
  return exr_pdf_paint_content_ex(file,resources,content,size,initial,&extended,program,context,work,0,NULL,NULL,control,e);
}
