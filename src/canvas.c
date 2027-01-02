/* SPDX-License-Identifier: MIT */
#include "canvas_internal.h"
#if defined(__SSE2__) || defined(_M_X64)
#include <emmintrin.h>
#endif
#include "icc_internal.h"
#include "pixels_internal.h"
#include <float.h>
#include <stdio.h>
#if defined(__GNUC__) || defined(__clang__)
#define EXR_NOINLINE __attribute__((noinline))
#elif defined(_MSC_VER)
#define EXR_NOINLINE __declspec(noinline)
#else
#define EXR_NOINLINE
#endif
static exr_status finish(exr_canvas *c,exr_status status,exr_error *e) {
  if(c && status==EXR_OK) status=exr_icc_deferred_status(c->cmyk_profile,e);
  if(c && status!=EXR_OK && c->failure.code==EXR_OK) {
    if(e) c->failure=*e;
    c->failure.code=status;
    if(!c->failure.message[0]) snprintf(c->failure.message,sizeof(c->failure.message),"Canvas operation failed");
  }
  if(c && c->failure.code!=EXR_OK) { if(e) *e=c->failure; return c->failure.code; }
  return status==EXR_OK ? exr_fail(e,EXR_OK,"") : status;
}
static exr_status ready(exr_canvas *c,exr_error *e) {
  if(!c || !c->bitmap.pixels) return exr_fail(e,EXR_ARGUMENT,"Missing or consumed canvas");
  if(c->failure.code!=EXR_OK) { if(e) *e=c->failure; return c->failure.code; }
  return finish(c,exr_control_cancel(&c->control,e),e);
}
static void unref(exr_canvas *c,exr_clip_mask *mask) {
  size_t i;
  if(!mask || --mask->refs) return;
  if(c->quad.mask && c->quad.parent==mask) c->quad.mask=NULL;
  if(mask->full_span) {
    c->full_span_bytes-=(size_t)mask->bitmap.stride*mask->bitmap.height;
    c->mask_count--; free(mask); return;
  }
  c->mask_bytes-=(size_t)mask->bitmap.stride*mask->bitmap.height; c->mask_count--;
  /* Fresh masks start zeroed and come from large, page-faulting allocations;
     a released one is cheaper to clean, since only its written rows are dirty. */
  if(mask->compact_height) {
    for(i=0;i<4;i++) if(!c->spare_compact[i]) { c->spare_compact[i]=mask; return; }
  } else for(i=0;i<4;i++) if(!c->spare_masks[i]) { c->spare_masks[i]=mask; return; }
  if(c->quad.mask==mask) c->quad.mask=NULL;
  free(mask->solid_spans); free(mask->bitmap.pixels); free(mask);
}
static void free_spare_masks(exr_canvas *c) {
  size_t i;
  for(i=0;i<4;i++) if(c->spare_masks[i]) { free(c->spare_masks[i]->solid_spans); free(c->spare_masks[i]->bitmap.pixels); free(c->spare_masks[i]); c->spare_masks[i]=NULL; }
  for(i=0;i<4;i++) if(c->spare_compact[i]) { free(c->spare_compact[i]->solid_spans); free(c->spare_compact[i]->bitmap.pixels); free(c->spare_compact[i]); c->spare_compact[i]=NULL; }
}
static void composite_free(exr_composite_state *state) {
  if(state) { free(state->shape);free(state->cmyk_pixels);free(state->pixels);free(state); }
}
static void composite_recycle(exr_buffer_pool *pool,exr_composite_state *state,const exr_bitmap *source) {
  if(!state) return;
  size_t count=(size_t)source->width*source->height;
  exr_buffer_put(pool,state->pixels,count*5*sizeof(float));
  /* An isolated plane starts zeroed. While row zero represents the plane
     only that row has been touched. A general writer or child expands it
     and clears the flag before modifying any other row. */
  if(state->repeated_ink_rows) {
    memset(state->cmyk_pixels,0,(size_t)source->width*6*sizeof(float));
    exr_buffer_put_zeroed(pool,state->cmyk_pixels,count*6*sizeof(float));
  } else exr_buffer_put(pool,state->cmyk_pixels,count*6*sizeof(float));
  exr_buffer_put(pool,state->shape,count*sizeof(float));free(state);
}
static exr_status acquire_mask(exr_canvas *c,const exr_clip_mask *match,exr_clip_mask **out,exr_error *e) {
  size_t bytes=(size_t)c->bitmap.width*c->bitmap.height,i; exr_clip_mask *mask;
  *out=NULL;
  if(bytes>c->mask_budget-c->mask_bytes) return exr_fail(e,EXR_LIMIT,"Canvas clip masks exceed byte budget");
  for(i=0;i<4;i++) if((mask=c->spare_masks[i]) && mask->bitmap.width==c->bitmap.width && mask->bitmap.height==c->bitmap.height) {
    c->spare_masks[i]=NULL;
    if(mask==match) {
      mask->refs=1; c->mask_bytes+=bytes; c->mask_count++; *out=mask; return EXR_OK;
    }
    if(c->quad.mask==mask) c->quad.mask=NULL;
    if(mask->dirty_bottom>mask->dirty_top && mask->dirty_right>mask->dirty_left) {
      if(mask->dirty_left==0 && mask->dirty_right==mask->bitmap.stride)
        memset(mask->bitmap.pixels+(size_t)mask->dirty_top*mask->bitmap.stride,0,(size_t)(mask->dirty_bottom-mask->dirty_top)*mask->bitmap.stride);
      else {
        size_t len=mask->dirty_right-mask->dirty_left;
        for(uint32_t ry=mask->dirty_top;ry<mask->dirty_bottom;ry++)
          memset(mask->bitmap.pixels+(size_t)ry*mask->bitmap.stride+mask->dirty_left,0,len);
      }
    }
    mask->dirty_top=mask->bitmap.height; mask->dirty_bottom=0; mask->dirty_left=mask->bitmap.width; mask->dirty_right=0;
    mask->solid_top=mask->bitmap.height; mask->solid_bottom=0; mask->solid_is_rect=0;
    mask->refs=1; c->mask_bytes+=bytes; c->mask_count++; *out=mask; return EXR_OK;
  }
  mask=calloc(1,sizeof(*mask)); if(!mask) return exr_fail(e,EXR_MEMORY,"Canvas clip mask allocation failed");
  mask->bitmap=c->bitmap; mask->bitmap.channels=1; mask->bitmap.stride=c->bitmap.width; mask->bitmap.pixels=calloc(bytes,1);
  if(!mask->bitmap.pixels) { free(mask); return exr_fail(e,EXR_MEMORY,"Canvas clip pixel allocation failed"); }
  mask->dirty_top=mask->bitmap.height; mask->dirty_bottom=0; mask->dirty_left=mask->bitmap.width; mask->dirty_right=0;
  mask->solid_top=mask->bitmap.height; mask->solid_bottom=0; mask->solid_is_rect=0;
  mask->refs=1; c->mask_bytes+=bytes; c->mask_count++; *out=mask; return EXR_OK;
}
static exr_status new_mask(exr_canvas *c,exr_clip_mask **out,exr_error *e) {
  return acquire_mask(c,NULL,out,e);
}
static void expand_ink_rows(exr_canvas *c) { exr_expand_ink_rows(&c->bitmap,c->composite); }
/* The soft mask rides on the composite state so every pixel writer applies it. */
static exr_composite_state *paint_state(exr_canvas *c) {
  exr_composite_state *s=c->composite ? c->composite : ((c->soft_mask || c->gray_groups || (c->alpha_flags&EXR_ALPHA_CONSTANT_SHAPE)) ? &c->mask_state : NULL);
  if(!s) return NULL;
  s->gray=c->gray_groups!=0;s->alpha_flags=c->alpha_flags;
  s->soft_mask=c->soft_mask;s->soft_mask_width=c->soft_mask_width;s->soft_mask_height=c->soft_mask_height;
  return s;
}
static exr_composite_state *masked_state(exr_canvas *c) {
  expand_ink_rows(c);
  return paint_state(c);
}
static void clear_soft_mask(exr_canvas *c) {
  if(c->soft_mask_owned) {
    c->mask_bytes-=c->soft_mask_width*c->soft_mask_height;
    free(c->soft_mask_owned);c->soft_mask_owned=NULL;
  }
  c->soft_mask=NULL;c->soft_mask_width=c->soft_mask_height=0;
}
exr_status exr_canvas_soft_mask(exr_canvas *c,const unsigned char *mask,size_t width,size_t height,exr_error *e) {
  exr_status status=ready(c,e);if(status!=EXR_OK) return status;
  clear_soft_mask(c);
  if(mask && (width!=c->bitmap.width || height!=c->bitmap.height)) {
    /* A host builds the mask at the device extent; a region-sized working buffer
       needs the matching sub-rectangle. */
    size_t row,bw=c->bitmap.width,bh=c->bitmap.height;
    unsigned char *crop;
    if(width!=c->canvas_width || height!=c->canvas_height)
      return finish(c,exr_fail(e,EXR_ARGUMENT,"Soft mask size must match the canvas"),e);
    if(bw*bh>c->mask_budget-c->mask_bytes)
      return finish(c,exr_fail(e,EXR_LIMIT,"Canvas soft mask exceeds byte budget"),e);
    crop=malloc(bw*bh); if(!crop) return finish(c,exr_fail(e,EXR_MEMORY,"Soft mask crop allocation failed"),e);
    for(row=0;row<bh;row++)
      memcpy(crop+row*bw,mask+(row+(size_t)c->offset_y)*width+(size_t)c->offset_x,bw);
    c->mask_bytes+=bw*bh;c->soft_mask_owned=crop;c->soft_mask=crop;c->soft_mask_width=bw;c->soft_mask_height=bh;
    return EXR_OK;
  }
  c->soft_mask=mask;c->soft_mask_width=mask ? width : 0;c->soft_mask_height=mask ? height : 0;
  return EXR_OK;
}
static inline const exr_solid_clip *solid_clip_info(const exr_clip_mask *clip,exr_solid_clip *buf) {
  if(!clip || (!clip->solid_is_rect && !clip->solid_spans)) return NULL;
  buf->spans=clip->solid_is_rect ? NULL : clip->solid_spans;
  buf->top=clip->solid_top; buf->bottom=clip->solid_bottom;
  memcpy(buf->rect,clip->solid_rect,sizeof(buf->rect));
  buf->is_rect=clip->solid_is_rect;
  return buf;
}
static int clip_covers_box(const exr_clip_mask *clip,uint32_t x0,uint32_t y0,uint32_t x1,uint32_t y1) {
  if(!clip) return 1;
  if(x0>=x1 || y0>=y1) return 0;
  if(clip->solid_is_rect)
    return x0>=clip->solid_rect[0] && x1<=clip->solid_rect[2] && y0>=clip->solid_rect[1] && y1<=clip->solid_rect[3];
  if(!clip->solid_spans) return 0;
  if(y0<clip->solid_top || y1>clip->solid_bottom) return 0;
  for(uint32_t y=y0;y<y1;y++) if(x0<clip->solid_spans[2*y] || x1>clip->solid_spans[2*y+1]) return 0;
  return 1;
}
static exr_layer_damage *active_damage(const exr_canvas *c) {
  if(!c->layer_depth) return NULL;
  exr_layer_damage *d=&c->layers[c->layer_depth-1].damage;
  return d->band_height ? d : NULL;
}
static void mark_box(exr_canvas *c,int left,int top,int right,int bottom) {
  exr_layer_damage *d=active_damage(c);
  if(!d) return;
  if(left<0) left=0;
  if(top<0) top=0;
  if(right>(int)c->bitmap.width) right=(int)c->bitmap.width;
  if(bottom>(int)c->bitmap.height) bottom=(int)c->bitmap.height;
  if(c->clip) {
    if(left<(int)c->clip->dirty_left) left=(int)c->clip->dirty_left;
    if(top<(int)c->clip->dirty_top) top=(int)c->clip->dirty_top;
    if(right>(int)c->clip->dirty_right) right=(int)c->clip->dirty_right;
    if(bottom>(int)c->clip->dirty_bottom) bottom=(int)c->clip->dirty_bottom;
  }
  if(left>=right || top>=bottom) return;
  for(unsigned i=(unsigned)top/d->band_height;i<=(unsigned)(bottom-1)/d->band_height;i++) {
    if(!d->bands[i].right || left<d->bands[i].left) d->bands[i].left=(uint16_t)left;
    if(right>d->bands[i].right) d->bands[i].right=(uint16_t)right;
  }
}
static void mark_area(exr_canvas *c,double x0,double y0,double x1,double y1) {
  int left=(int)fmax(0,floor(x0)),right=(int)fmin(c->bitmap.width,ceil(x1));
  int top=(int)fmax(0,floor(y0)),bottom=(int)fmin(c->bitmap.height,ceil(y1));
  mark_box(c,left,top,right,bottom);
}
static void mark_path(exr_canvas *c,const exr_vector_polyline *path) {
  if(!active_damage(c) || !path->point_count) return;
  double left=path->points[0].x,right=left,top=path->points[0].y,bottom=top;
  for(size_t i=1;i<path->point_count;i++) {
    double x=path->points[i].x,y=path->points[i].y;
    if(x<left) left=x;
    if(x>right) right=x;
    if(y<top) top=y;
    if(y>bottom) bottom=y;
  }
  mark_area(c,left,top,right,bottom);
}
/* A flat rectangle often crosses many identical backdrop rows. Compare
   all inputs before changing the first row, then replicate the result,
   including the precision plane. More complex backdrops and shape
   tracking retain the ordinary rasterizer. */
static int repeat_rectangle(exr_canvas *c,const exr_vector_polyline *path,uint32_t color,
                            const double *inks,exr_composite_state *s) {
  double box[4],alpha=(color&255)/255.;
  exr_bitmap *b=&c->bitmap;
  if((!s && c->blend==EXR_BLEND_NORMAL && alpha==1) || c->control.cancelled || b->channels!=4 ||
     !alpha || path->point_count!=4 || (s && (s->shape || s->backdrop_state)) ||
     !exr_vector_rectangle_bounds(path,box)) return 0;
  int left=(int)fmax(0,floor(box[0])),right=(int)fmin(b->width,ceil(box[2]));
  int top=(int)fmax(0,floor(box[1])),bottom=(int)fmin(b->height,ceil(box[3]));
  if(right-left<8 || bottom-top<4 || !clip_covers_box(c->clip,left,top,right,bottom)) return 0;
  const exr_bitmap *back=s && !s->isolated && !s->backdrop_transparent && (s->pixels || s->cmyk_pixels) ? &s->backdrop : NULL;
  float *plane=s ? (s->cmyk_pixels ? s->cmyk_pixels : s->pixels) : NULL;
  unsigned components=s && s->cmyk_pixels ? 6 : 5;
  int preview=!(s && s->cmyk_pixels && !s->pixels);
  if(s && ((s->pixels && s->cmyk_pixels) || (plane && s->soft_mask) ||
     (s->soft_mask && (s->soft_mask_width!=b->width || s->soft_mask_height!=b->height)))) return 0;
  /* The same four-edge scan and blend charge as the vector rectangle.
     Leave a partial-budget draw to the original row-by-row loop. */
  size_t width=(size_t)(right-left);
  size_t cost=(s ? 20+s->depth*4 : 0)+(c->blend==EXR_BLEND_NORMAL ? 1 : c->blend<EXR_BLEND_HUE ? 24 : 64);
  if(!exr_vector_work(&c->work,4+(bottom-top)*(width*(4+cost)+32))) return 0;
  /* Horizontal coverage may vary, including fractional edges. Only
     postpone replication when the vertical coverage is exactly one
     and the existing rows are known to agree, including unpainted x. */
  int repeat_inks=!preview && s->isolated && !s->knockout && c->layer_depth && box[1]<=0 && box[3]>=b->height &&
    (!s->right || s->repeated_ink_rows);
  if(repeat_inks) bottom=1;
  else expand_ink_rows(c);
  double first=fmin(box[2],left+1)-fmax(box[0],left);
  double last=fmin(box[2],right)-fmax(box[0],right-1);
  for(int y=top,end;y<bottom;y=end) {
    size_t i=(size_t)y*b->width+left;
    unsigned char *row=b->pixels+(size_t)y*b->stride+left*4;
    const unsigned char *base=back ? back->pixels+(size_t)(y+s->origin_y)*back->stride+(left+s->origin_x)*back->channels : NULL;
    double height=fmin(box[3],y+1)-fmax(box[1],y);
    end=y+1;
    while(height==1 && end<bottom && end+1<=box[3]) {
      size_t dy=(size_t)(end-y),j=i+dy*b->width;
      if((preview && memcmp(row,row+dy*b->stride,width*4)) ||
         (plane && memcmp(plane+i*components,plane+j*components,width*components*sizeof(float))) ||
         (base && memcmp(base,base+dy*back->stride,width*back->channels)) ||
         (s && s->soft_mask && memcmp(s->soft_mask+i,s->soft_mask+j,width))) break;
      end++;
    }
    for(int x=left;x<right;x++) {
      double w=x==left ? first : x==right-1 ? last : 1;
      unsigned coverage=(unsigned)(w*height*255+.5);
      if(!coverage) continue;
      if(inks) exr_pixel_composite_cmyk(b,x,y,inks,alpha,coverage,c->blend,s);
      else exr_pixel_composite(b,x,y,color,coverage,c->blend,s);
    }
    for(int yy=y+1;yy<end;yy++) {
      size_t dy=(size_t)(yy-y),j=i+dy*b->width;
      if(preview) memcpy(row+dy*b->stride,row,width*4);
      if(plane) memcpy(plane+j*components,plane+i*components,width*components*sizeof(float));
    }
    if(plane && end>y+1 && s->bottom<(unsigned)end) s->bottom=(unsigned)end;
  }
  if(repeat_inks && s->right) { s->repeated_ink_rows=1;s->bottom=b->height; }
  return 1;
}
static exr_status fill(exr_canvas *c,const exr_vector_polyline *path,exr_fill_rule rule,uint32_t color,
                       const double *inks,exr_error *e) {
  exr_vector_edge small[64],*edges=NULL;size_t count=0;
  exr_status status=exr_vector_edges_buffered(path,1,&edges,&count,&c->work,&c->control,e,small,64);
  if(status!=EXR_OK) return status;
  mark_path(c,path);
  exr_solid_clip cs;
  exr_composite_state *state=paint_state(c);
  /* Convert the exact byte-quantized RGB used by exr_pixel_object once
     per solid path. Edge coverage affects opacity, never the source ink. */
  double converted[4];
  if(!inks && c->cmyk_groups) {
    double rgb[3];
    for(unsigned k=0;k<3;k++) rgb[k]=((color>>(24-8*k))&255)/255.;
    exr_device_cmyk_from_rgb(c->cmyk_profile,rgb,converted);
    inks=converted;
  }
  if(count!=4 || !repeat_rectangle(c,path,color,inks,state)) {
    expand_ink_rows(c);
    status=exr_vector_fill_blend_ex(&c->bitmap,edges,count,rule,color,inks,(color&255)/255.,c->clip,
      c->blend,state,&c->vector_scratch,NULL,solid_clip_info(c->clip,&cs),&c->work,&c->control,e);
  }
  if(edges!=small) free(edges);
  return status;
}
/* Coverage into a clip mask. Rasterized pixels lie within the path's extent;
   one extra pixel on each side keeps the dirty range conservative. */
static void extent(double low,double high,uint32_t size,uint32_t *first,uint32_t *last) {
  *first=0; *last=size;
  if(!isfinite(low) || !isfinite(high)) return;
  low=floor(low)-1; high=ceil(high)+1;
  *first=low<=0 ? 0 : low>=size ? size : (uint32_t)low;
  *last=high<=0 ? 0 : high>=size ? size : (uint32_t)high;
}
static exr_status mask_fill(exr_canvas *c,const exr_vector_polyline *path,exr_fill_rule rule,exr_clip_mask *mask,
                            const exr_clip_mask *clip,int track_solid,exr_error *e) {
  double low=INFINITY,high=-INFINITY,left=INFINITY,right=-INFINITY; uint32_t top,bottom,first,last; size_t i;
  exr_vector_edge *edges=NULL; size_t count=0; exr_status status;
  exr_solid_clip cs; const exr_solid_clip *cs_ptr=solid_clip_info(clip,&cs);
  exr_solid_out sout={0},*sout_ptr=NULL;
  /* Track the dirty extent once. A non-finite coordinate conservatively
     dirties the full mask before the normal edge validation. */
  for(i=0;i<path->point_count;i++) {
    double x=path->points[i].x,y=path->points[i].y;
    if(!isfinite(x) || !isfinite(y)) { low=left=-INFINITY;high=right=INFINITY;break; }
    if(y<low) low=y;
    if(y>high) high=y;
    if(x<left) left=x;
    if(x>right) right=x;
  }
  if(!path->point_count) top=bottom=first=last=0;
  else {
    extent(low,high,mask->bitmap.height,&top,&bottom);
    extent(left,right,mask->bitmap.width,&first,&last);
  }
  if(top<bottom) {
    if(top<mask->dirty_top) mask->dirty_top=top;
    if(bottom>mask->dirty_bottom) mask->dirty_bottom=bottom;
  }
  if(first<last) {
    if(first<mask->dirty_left) mask->dirty_left=first;
    if(last>mask->dirty_right) mask->dirty_right=last;
  }
  if(track_solid && (!clip || cs_ptr)) {
    sout.spans=&mask->solid_spans;
    sout_ptr=&sout;
  }
  status=exr_vector_edges(path,1,&edges,&count,&c->work,&c->control,e);
  if(status==EXR_OK) status=exr_vector_fill_blend_ex(&mask->bitmap,edges,count,rule,0xffffffff,NULL,0,clip,
    EXR_BLEND_NORMAL,NULL,&c->vector_scratch,sout_ptr,cs_ptr,&c->work,&c->control,e);
  free(edges);
  if(status==EXR_OK && sout_ptr) {
    if(sout.is_rect) {
      memcpy(mask->solid_rect,sout.rect,sizeof(mask->solid_rect));
      mask->solid_is_rect=1;
      mask->solid_top=sout.rect[1]; mask->solid_bottom=sout.rect[3];
    } else if(sout.used_spans && mask->solid_spans) {
      uint32_t st=mask->bitmap.height,sb=0;
      mask->solid_is_rect=0;
      for(uint32_t ry=mask->dirty_top;ry<mask->dirty_bottom;ry++) {
        if(mask->solid_spans[2*ry]<mask->solid_spans[2*ry+1]) {
          if(ry<st) st=ry;
          sb=ry+1;
        }
      }
      mask->solid_top=st; mask->solid_bottom=sb;
    } else {
      mask->solid_is_rect=0;
      mask->solid_top=mask->bitmap.height; mask->solid_bottom=0;
    }
  }
  return status;
}
static int inverse(const double *m,double out[6]) {
  double d; size_t i;
  for(i=0;i<6;i++) if(!isfinite(m[i]) || fabs(m[i])>1e7) return 0;
  d=m[0]*m[3]-m[1]*m[2]; if(!d || !isfinite(d)) return 0;
  out[0]=m[3]/d; out[1]=-m[1]/d; out[2]=-m[2]/d; out[3]=m[0]/d;
  out[4]=-(out[0]*m[4]+out[2]*m[5]); out[5]=-(out[1]*m[4]+out[3]*m[5]);
  for(i=0;i<6;i++) if(!isfinite(out[i]) || fabs(out[i])>1e7) return 0;
  return 1;
}
static void multiply(const double a[6],const double b[6],double out[6]) {
  out[0]=a[0]*b[0]+a[2]*b[1]; out[1]=a[1]*b[0]+a[3]*b[1];
  out[2]=a[0]*b[2]+a[2]*b[3]; out[3]=a[1]*b[2]+a[3]*b[3];
  out[4]=a[0]*b[4]+a[2]*b[5]+a[4]; out[5]=a[1]*b[4]+a[3]*b[5]+a[5];
}
/* DeviceGray groups blend luminance in linear light: sRGB -> linear, Rec.709
   weights, then the sRGB transfer back, which matches MuPDF's result. */
/* Region-sized groups draw with canvas coordinates shifted to the buffer origin. */
static const double *shifted(exr_canvas *c,const double transform[6],double out[6]) {
  const double t[6]={1,0,0,1,-(double)c->offset_x,-(double)c->offset_y};
  if(!c->offset_x && !c->offset_y) return transform;
  if(transform) { multiply(t,transform,out); return out; }
  memcpy(out,t,sizeof(t)); return out;
}
exr_draw_style exr_draw_style_defaults(void) {
  exr_draw_style style={0}; style.fill=style.stroke=0x000000ff; style.flags=EXR_DRAW_FILL; style.line.width=1; style.line.miter_limit=10; return style;
}
static exr_status canvas_create(const exr_canvas_config *config,exr_buffer_pool *pool,int output,exr_canvas **out,exr_error *e) {
  exr_canvas *c; unsigned channels; size_t bytes,i;
  if(!out) return exr_fail(e,EXR_ARGUMENT,"Missing canvas output");
  *out=NULL;
  if(!config || !config->width || !config->height || config->width>16384 || config->height>16384 ||
     (config->channels && config->channels!=1 && config->channels!=4)) return exr_fail(e,EXR_ARGUMENT,"Invalid canvas dimensions/channels");
  channels=config->channels ? config->channels : 4;
  if(config->width>(size_t)64*1024*1024/channels/config->height) return exr_fail(e,EXR_LIMIT,"Canvas bitmap exceeds 64 MiB");
  if(exr_control_cancel(&config->control,e)!=EXR_OK) return EXR_CANCELLED;
  c=calloc(1,sizeof(*c)); if(!c) return exr_fail(e,EXR_MEMORY,"Canvas allocation failed");
  c->output_bitmap=(unsigned)output;
  c->pool=pool ? pool : &c->local_pool;
  if(!pool) { const char *enabled=getenv("EXR_BUFFER_POOL");c->local_pool.disabled=enabled && !strcmp(enabled,"0"); }
  c->layer_budget=64*1024*1024;
  c->control=config->control; c->mask_budget=config->mask_budget ? config->mask_budget : (size_t)64*1024*1024;
  c->bitmap.width=config->width; c->bitmap.height=config->height;
  c->opaque_background=(config->background&255)==255;
  c->canvas_width=config->width; c->canvas_height=config->height; c->bitmap.channels=channels; c->bitmap.stride=config->width*channels;
  bytes=(size_t)c->bitmap.stride*c->bitmap.height;
  c->bitmap.pixels=output ? exr_output_bitmap_alloc(bytes) : exr_buffer_take(c->pool,bytes,0);
  if(!c->bitmap.pixels) { free(c); return exr_fail(e,EXR_MEMORY,"Canvas bitmap allocation failed"); }
  if(channels==1) {
    unsigned r=config->background>>24,g=(config->background>>16)&255,b=(config->background>>8)&255;
    memset(c->bitmap.pixels,(int)((r*77+g*150+b*29+128)>>8),bytes);
  } else if(config->background==(config->background&255u)*0x01010101u)
    memset(c->bitmap.pixels,(int)(config->background&255u),bytes);
  else {
    unsigned char px[4]={(unsigned char)(config->background>>24),(unsigned char)(config->background>>16),(unsigned char)(config->background>>8),(unsigned char)config->background};
    for(i=0;i<bytes;i+=4) memcpy(c->bitmap.pixels+i,px,4);
  }
  *out=c; return exr_fail(e,EXR_OK,"");
}
exr_status exr_canvas_create(const exr_canvas_config *config,exr_canvas **out,exr_error *e) {
  return canvas_create(config,NULL,0,out,e);
}
exr_status exr_canvas_create_pooled(const exr_canvas_config *config,exr_buffer_pool *pool,exr_canvas **out,exr_error *e) {
  return canvas_create(config,pool,0,out,e);
}
exr_status exr_canvas_create_fixed(const exr_canvas_config *config,exr_buffer_pool *pool,exr_canvas **out,exr_error *e) {
  return canvas_create(config,pool,1,out,e);
}
static void path_cache_clear(exr_canvas *c);
void exr_canvas_union_abort(exr_canvas *c) { if(c) { unref(c,c->group); c->group=NULL; } }
void exr_canvas_free(exr_canvas *c) {
  if(!c) return;
  unref(c,c->clip); exr_canvas_union_abort(c);
  while(c->group_depth) unref(c,c->groups[--c->group_depth]);
  while(c->depth) unref(c,c->saved[--c->depth]);
  while(c->layer_depth) {
    exr_canvas_layer *l=&c->layers[--c->layer_depth];size_t i;
    unref(c,l->clip);unref(c,l->pending);
    for(i=0;i<l->group_depth;i++) unref(c,l->pending_groups[i]);
    free(l->pending_groups);composite_free(l->composite);free(l->bitmap.pixels);
    free(l->soft_mask_owned);
  }
  path_cache_clear(c); free_spare_masks(c); exr_vector_scratch_free(&c->vector_scratch); exr_buffer_pool_clear(&c->local_pool);
  exr_vector_polyline_free(&c->spare_fill);
  exr_icc_free(c->cmyk_profile);free(c->soft_mask_owned);free(c->layers);composite_free(c->composite);
  if(c->bitmap.pixels && !(c->output_bitmap && exr_output_bitmap_release(c->bitmap.pixels))) free(c->bitmap.pixels);
  free(c);
}
static size_t composite_size(const exr_bitmap *b,const exr_composite_state *state) {
  size_t bytes=state && state->pixels ? (size_t)b->width*b->height*5*sizeof(float) : 0;
  return state ? bytes+(state->cmyk_pixels ? (size_t)b->width*b->height*6*sizeof(float) : 0)+
    (state->shape ? (size_t)b->width*b->height*sizeof(float) : 0) : 0;
}
size_t exr_canvas_memory_size(const exr_canvas *c) {
  size_t bytes,i;if(!c) return 0;
  bytes=exr_icc_memory(c->cmyk_profile)+sizeof(*c)+c->pool->bytes+c->path_cache_bytes+(c->composite ? sizeof(*c->composite) : 0)+composite_size(&c->bitmap,c->composite)+(c->bitmap.pixels ? (size_t)c->bitmap.stride*c->bitmap.height : 0)+c->mask_bytes+c->full_span_bytes+c->mask_count*sizeof(exr_clip_mask)+c->layer_capacity*sizeof(*c->layers);
  bytes+=c->spare_fill.point_capacity*sizeof(exr_vector_point)+c->spare_fill.contour_capacity*sizeof(exr_vector_contour);
  for(i=0;i<4;i++) if(c->spare_masks[i]) bytes+=sizeof(exr_clip_mask)+(size_t)c->spare_masks[i]->bitmap.stride*c->spare_masks[i]->bitmap.height;
  for(i=0;i<4;i++) if(c->spare_compact[i]) bytes+=sizeof(exr_clip_mask)+(size_t)c->spare_compact[i]->bitmap.stride*c->spare_compact[i]->bitmap.height;
  for(i=0;i<c->layer_depth;i++) bytes+=(size_t)c->layers[i].bitmap.stride*c->layers[i].bitmap.height+c->layers[i].group_depth*sizeof(exr_clip_mask *)+composite_size(&c->layers[i].bitmap,c->layers[i].composite)+(c->layers[i].composite ? sizeof(*c->layers[i].composite) : 0);
  return bytes;
}

const exr_bitmap *exr_canvas_bitmap(const exr_canvas *c) {
  if(!c || !c->bitmap.pixels || c->failure.code!=EXR_OK) return NULL;
  /* The returned pixel storage is writable outside the draw callbacks. */
  exr_layer_damage *d=active_damage(c);
  if(d) d->band_height=0;
  return &c->bitmap;
}
exr_status exr_canvas_take(exr_canvas *c,exr_bitmap *out,exr_error *e) {
  exr_status status;
  if(out) memset(out,0,sizeof(*out));
  if(!out) return finish(c,exr_fail(e,EXR_ARGUMENT,"Missing canvas bitmap output"),e);
  status=ready(c,e); if(status!=EXR_OK) return status;
  if(c->layer_depth) return finish(c,exr_fail(e,EXR_ARGUMENT,"Canvas has unfinished layers"),e);
  *out=c->bitmap; memset(&c->bitmap,0,sizeof(c->bitmap)); return exr_fail(e,EXR_OK,"");
}
exr_status exr_canvas_save(exr_canvas *c,exr_error *e) {
  exr_status status=ready(c,e); if(status!=EXR_OK) return status;
  if(c->depth==160) return finish(c,exr_fail(e,EXR_LIMIT,"Canvas clip stack exceeds 160"),e);
  c->saved_blend[c->depth]=c->blend;c->saved_alpha_flags[c->depth]=c->alpha_flags;
  if(c->partial_tile) memcpy(c->saved_page_clip[c->depth],c->page_clip,sizeof(c->page_clip));
  c->saved[c->depth++]=c->clip; if(c->clip) c->clip->refs++; return exr_fail(e,EXR_OK,"");
}
exr_status exr_canvas_restore(exr_canvas *c,exr_error *e) {
  exr_status status=ready(c,e); if(status!=EXR_OK) return status;
  if(!c->depth || (c->layer_depth && c->depth<=c->layers[c->layer_depth-1].depth)) return finish(c,exr_fail(e,EXR_ARGUMENT,"Canvas clip stack underflow"),e);
  if(c->partial_tile) memcpy(c->page_clip,c->saved_page_clip[c->depth-1],sizeof(c->page_clip));
  unref(c,c->clip); c->blend=c->saved_blend[c->depth-1];c->alpha_flags=c->saved_alpha_flags[c->depth-1];c->clip=c->saved[--c->depth]; c->saved[c->depth]=NULL; return exr_fail(e,EXR_OK,"");
}
#define EXR_PATH_CACHE_BUDGET (512u*1024u)
#define EXR_PATH_CACHE_MAX_ENTRY (128u*1024u)
#define EXR_PATH_CACHE_MAX_SEGS 64
#define EXR_PATH_CACHE_MAX_PTS 192
#define EXR_PATH_CACHE_MAX_DASHES 16
struct exr_path_cache_entry {
  uint64_t hash;
  unsigned last_used,flags;
  exr_fill_rule rule;
  exr_path_stroke line;
  double stroke_linear[4],dash_phase;
  size_t dash_count,seg_count,pt_count,work,bytes;
  double dashes[EXR_PATH_CACHE_MAX_DASHES];
  uint8_t verbs[EXR_PATH_CACHE_MAX_SEGS];
  exr_path_point *pts;
  int rel_x0,rel_y0;
  uint32_t w,h;
  unsigned char *fill_mask,*stroke_mask;
};
typedef struct {
  uint64_t hash;
  int ox,oy;
  unsigned flags;
  exr_fill_rule rule;
  exr_path_stroke line;
  double stroke_linear[4],dash_phase;
  size_t dash_count,seg_count,pt_count;
  double dashes[EXR_PATH_CACHE_MAX_DASHES];
  uint8_t verbs[EXR_PATH_CACHE_MAX_SEGS];
  exr_path_point pts[EXR_PATH_CACHE_MAX_PTS];
} path_cache_key;
static void path_cache_entry_free(exr_path_cache_entry *entry) {
  if(!entry) return;
  free(entry->pts); free(entry->fill_mask); free(entry->stroke_mask); free(entry);
}
static void path_cache_clear(exr_canvas *c) {
  for(size_t i=0;i<EXR_PATH_CACHE_SLOTS;i++) { path_cache_entry_free(c->path_cache[i]); c->path_cache[i]=NULL; }
  c->path_cache_bytes=0;
}
static inline uint64_t fnv_u64(uint64_t h,uint64_t v) { return (h^v)*1099511628211ULL; }
static inline uint64_t hash_q6(uint64_t h,double v) {
  double s=v*1e6; int64_t q=(int64_t)(s>=0 ? s+0.5 : s-0.5);
  return fnv_u64(h,(uint64_t)q);
}
static int build_path_key(const exr_canvas *c,const exr_path_segment *segments,size_t count,
                          const double *transform,const exr_draw_style *style,
                          const double *cmyk_fill,const double *cmyk_stroke,path_cache_key *key) {
  const double identity[6]={1,0,0,1,0,0},*m=transform ? transform : identity;
  uint64_t h=14695981039346656037ULL;
  size_t pt_count=0; double x0,y0; int ox,oy;
  if(c->control.cancelled || count<2 || count>EXR_PATH_CACHE_MAX_SEGS || !segments || !style->flags) return 0;
  if(style->flags==EXR_DRAW_FILL && count<=5) return 0;
  if(style->flags==EXR_DRAW_FILL && !cmyk_fill && !(style->fill&255)) return 0;
  if(style->flags==EXR_DRAW_STROKE && !cmyk_stroke && !(style->stroke&255)) return 0;
  if(segments[0].verb!=EXR_PATH_MOVE) return 0;
  if((style->flags&EXR_DRAW_STROKE)) {
    if(style->dash_count>EXR_PATH_CACHE_MAX_DASHES || (style->dash_count && !style->dashes)) return 0;
    if(!isfinite(style->line.width) || style->line.width<0 || style->line.width>1e7 ||
       !isfinite(style->line.miter_limit) || style->line.miter_limit<1 || style->line.miter_limit>1e7 ||
       !isfinite(style->dash_phase) || fabs(style->dash_phase)>1e12) return 0;
  }
  for(unsigned k=0;k<6;k++) if(!isfinite(m[k]) || fabs(m[k])>1e7) return 0;
  {
    exr_path_point p=segments[0].points[0];
    if(!isfinite(p.x) || !isfinite(p.y) || fabs(p.x)>1e7 || fabs(p.y)>1e7) return 0;
    x0=m[0]*p.x+m[2]*p.y+m[4]; y0=m[1]*p.x+m[3]*p.y+m[5];
    if(!isfinite(x0) || !isfinite(y0) || fabs(x0)>1e7 || fabs(y0)>1e7) return 0;
    double sx=x0+1e-9,sy=y0+1e-9;
    ox=(int)floor(sx); oy=(int)floor(sy);
  }
  key->ox=ox; key->oy=oy; key->flags=style->flags; key->rule=style->rule; key->seg_count=count;
  h=fnv_u64(h,style->flags);
  if(style->flags&EXR_DRAW_FILL) h=fnv_u64(h,(uint64_t)style->rule);
  h=fnv_u64(h,count);
  for(size_t i=0;i<count;i++) {
    unsigned verb=(unsigned)segments[i].verb;
    if(verb>EXR_PATH_CLOSE) return 0;
    key->verbs[i]=(uint8_t)verb;
    h=fnv_u64(h,verb);
    unsigned npts=verb==EXR_PATH_CLOSE ? 0 : verb==EXR_PATH_QUAD ? 2 : verb==EXR_PATH_CUBIC ? 3 : 1;
    for(unsigned k=0;k<npts;k++) {
      exr_path_point p=segments[i].points[k];
      if(!isfinite(p.x) || !isfinite(p.y) || fabs(p.x)>1e7 || fabs(p.y)>1e7) return 0;
      double px=m[0]*p.x+m[2]*p.y+m[4],py=m[1]*p.x+m[3]*p.y+m[5];
      if(!isfinite(px) || !isfinite(py) || fabs(px)>1e7 || fabs(py)>1e7) return 0;
      double rx=px-(double)ox,ry=py-(double)oy;
      key->pts[pt_count++]=(exr_path_point){rx,ry};
      h=hash_q6(h,rx); h=hash_q6(h,ry);
    }
  }
  key->pt_count=pt_count;
  if(style->flags&EXR_DRAW_STROKE) {
    /* A hit returns before path_impl's stroke validation, so a key exists only for input
       that validation accepts: the whole stroke matrix (translation included) inverts in
       range, inverse(stroke) x path is a valid flatten matrix, every stroke-space point
       (and, for hairlines, its device image) is in range, and dashes have positive length. */
    const double *sm=style->stroke_matrix ? style->stroke_matrix : m;
    double inv[6],local[6],period=0;
    if(!inverse(sm,inv)) return 0;
    if(transform) multiply(inv,transform,local); else memcpy(local,inv,sizeof(local));
    for(unsigned k=0;k<6;k++) if(!isfinite(local[k]) || fabs(local[k])>1e7) return 0;
    for(size_t i=0;i<count;i++) {
      unsigned verb=(unsigned)segments[i].verb;
      unsigned npts=verb==EXR_PATH_CLOSE ? 0 : verb==EXR_PATH_QUAD ? 2 : verb==EXR_PATH_CUBIC ? 3 : 1;
      for(unsigned k=0;k<npts;k++) {
        exr_path_point p=segments[i].points[k];
        double qx=local[0]*p.x+local[2]*p.y+local[4],qy=local[1]*p.x+local[3]*p.y+local[5];
        if(!isfinite(qx) || !isfinite(qy) || fabs(qx)>1e7 || fabs(qy)>1e7) return 0;
        if(!style->line.width) {
          double dx=sm[0]*qx+sm[2]*qy+sm[4],dy=sm[1]*qx+sm[3]*qy+sm[5];
          if(!isfinite(dx) || !isfinite(dy) || fabs(dx)>1e7 || fabs(dy)>1e7) return 0;
        }
      }
    }
    for(unsigned k=0;k<4;k++) {
      key->stroke_linear[k]=sm[k]; h=hash_q6(h,sm[k]);
    }
    key->line=style->line; key->dash_count=style->dash_count; key->dash_phase=style->dash_phase;
    h=hash_q6(h,style->line.width); h=hash_q6(h,style->line.miter_limit);
    h=fnv_u64(h,(uint64_t)style->line.cap); h=fnv_u64(h,(uint64_t)style->line.join);
    h=fnv_u64(h,style->dash_count); h=hash_q6(h,style->dash_phase);
    for(size_t i=0;i<style->dash_count;i++) {
      if(!isfinite(style->dashes[i]) || style->dashes[i]<0 || style->dashes[i]>1e7) return 0;
      key->dashes[i]=style->dashes[i]; h=hash_q6(h,style->dashes[i]); period+=style->dashes[i];
    }
    if(style->dash_count && !period) return 0;
  } else {
    memset(&key->line,0,sizeof(key->line)); memset(key->stroke_linear,0,sizeof(key->stroke_linear));
    key->dash_count=0; key->dash_phase=0;
  }
  key->hash=h ? h : 1;
  return 1;
}
static int path_key_matches(const exr_path_cache_entry *e,const path_cache_key *k) {
  if(e->hash!=k->hash || e->flags!=k->flags || e->seg_count!=k->seg_count || e->pt_count!=k->pt_count) return 0;
  if((e->flags&EXR_DRAW_FILL) && e->rule!=k->rule) return 0;
  if(memcmp(e->verbs,k->verbs,e->seg_count)) return 0;
  if(e->flags&EXR_DRAW_STROKE) {
    if(e->line.cap!=k->line.cap || e->line.join!=k->line.join || e->dash_count!=k->dash_count) return 0;
    /* Exact: a tolerance would let width 0 (a device hairline) alias a tiny positive width,
       or an all-zero dash pattern alias a valid one. */
    if(e->line.width!=k->line.width || e->line.miter_limit!=k->line.miter_limit || e->dash_phase!=k->dash_phase) return 0;
    for(unsigned i=0;i<4;i++) if(e->stroke_linear[i]!=k->stroke_linear[i]) return 0;
    for(size_t i=0;i<e->dash_count;i++) if(e->dashes[i]!=k->dashes[i]) return 0;
  }
  for(size_t i=0;i<e->pt_count;i++)
    if(fabs(e->pts[i].x-k->pts[i].x)>1e-9 || fabs(e->pts[i].y-k->pts[i].y)>1e-9) return 0;
  return 1;
}
static int path_seen_check(exr_canvas *c,uint64_t hash) {
  for(size_t i=0;i<EXR_PATH_CACHE_SEEN;i++) if(c->path_seen[i]==hash) return 1;
  c->path_seen[c->path_seen_pos++&(EXR_PATH_CACHE_SEEN-1)]=hash;
  return 0;
}
static void path_cache_insert(exr_canvas *c,const path_cache_key *key,int tx0,int ty0,uint32_t w,uint32_t h,
                              unsigned char *fill_mask,unsigned char *stroke_mask,size_t work) {
  size_t bytes=(size_t)w*h*(stroke_mask ? 2u : 1u);
  if(!fill_mask || !bytes || bytes>EXR_PATH_CACHE_MAX_ENTRY) { free(fill_mask); free(stroke_mask); return; }
  exr_path_cache_entry *entry=calloc(1,sizeof(*entry));
  if(!entry) { free(fill_mask); free(stroke_mask); return; }
  entry->pts=malloc(key->pt_count*sizeof(*entry->pts));
  if(!entry->pts) { free(entry); free(fill_mask); free(stroke_mask); return; }
  entry->hash=key->hash; entry->last_used=++c->path_cache_tick; entry->flags=key->flags; entry->rule=key->rule;
  entry->line=key->line; memcpy(entry->stroke_linear,key->stroke_linear,sizeof(entry->stroke_linear));
  entry->dash_phase=key->dash_phase; entry->dash_count=key->dash_count;
  if(key->dash_count) memcpy(entry->dashes,key->dashes,key->dash_count*sizeof(double));
  entry->seg_count=key->seg_count; entry->pt_count=key->pt_count;
  memcpy(entry->verbs,key->verbs,key->seg_count); memcpy(entry->pts,key->pts,key->pt_count*sizeof(*entry->pts));
  entry->rel_x0=tx0-key->ox; entry->rel_y0=ty0-key->oy; entry->w=w; entry->h=h;
  entry->fill_mask=fill_mask; entry->stroke_mask=stroke_mask; entry->work=work; entry->bytes=bytes;
  while(c->path_cache_bytes+bytes>EXR_PATH_CACHE_BUDGET) {
    size_t victim=EXR_PATH_CACHE_SLOTS;
    for(size_t i=0;i<EXR_PATH_CACHE_SLOTS;i++)
      if(c->path_cache[i] && (victim==EXR_PATH_CACHE_SLOTS || c->path_cache[i]->last_used<c->path_cache[victim]->last_used)) victim=i;
    if(victim==EXR_PATH_CACHE_SLOTS) break;
    c->path_cache_bytes-=c->path_cache[victim]->bytes; path_cache_entry_free(c->path_cache[victim]); c->path_cache[victim]=NULL;
  }
  size_t slot=EXR_PATH_CACHE_SLOTS;
  for(size_t i=0;i<EXR_PATH_CACHE_SLOTS;i++) if(!c->path_cache[i]) { slot=i; break; }
  if(slot==EXR_PATH_CACHE_SLOTS) {
    slot=0;
    for(size_t i=1;i<EXR_PATH_CACHE_SLOTS;i++) if(c->path_cache[i]->last_used<c->path_cache[slot]->last_used) slot=i;
    c->path_cache_bytes-=c->path_cache[slot]->bytes; path_cache_entry_free(c->path_cache[slot]); c->path_cache[slot]=NULL;
  }
  c->path_cache[slot]=entry; c->path_cache_bytes+=bytes;
}
static int polyline_in_canvas(const exr_canvas *c,const exr_vector_polyline *poly,double *minx,double *miny,double *maxx,double *maxy) {
  if(!poly->point_count) return 0;
  double lx=INFINITY,ly=INFINITY,hx=-INFINITY,hy=-INFINITY;
  for(size_t i=0;i<poly->point_count;i++) {
    double px=poly->points[i].x,py=poly->points[i].y;
    if(!isfinite(px) || !isfinite(py)) return 0;
    if(px<lx) lx=px;
    if(px>hx) hx=px;
    if(py<ly) ly=py;
    if(py>hy) hy=py;
  }
  if(lx<0 || ly<0 || hx>c->bitmap.width || hy>c->bitmap.height) return 0;
  if(minx) *minx=lx;
  if(miny) *miny=ly;
  if(maxx) *maxx=hx;
  if(maxy) *maxy=hy;
  return 1;
}
/* Opaque display masks premultiply each contribution separately at byte
   precision. Keep a flat color constant through repeated partial draws.
   Transparent destinations require the full straight-alpha calculation. */
static void display_pixel(exr_bitmap *bitmap,int x,int y,uint32_t color,unsigned a) {
  unsigned char *p=bitmap->pixels+(size_t)y*bitmap->stride+(size_t)x*bitmap->channels;
  if(bitmap->channels!=4 || p[3]!=255) { exr_pixel(bitmap,x,y,color,a); return; }
  for(unsigned k=0;k<3;k++) {
    unsigned src=(color>>(24-8*k))&255,dst=p[k];
    unsigned v=((src*(a+1))>>8)+((dst*(256-a))>>8);
    p[k]=(unsigned char)(v<src && v<dst ? (src<dst ? src : dst) : v);
  }
}
int exr_canvas_small_fill_direct(exr_canvas *c,const exr_path_segment *segments,size_t count,
                                 const double transform[6],uint32_t color,exr_status *out_status,exr_error *e) {
  if(!c || !c->fixed_bitmap || !c->bitmap.pixels || c->failure.code!=EXR_OK ||
     c->offset_x || c->offset_y || c->cmyk_groups || c->gray_groups ||
     c->composite || c->soft_mask || c->bitmap.channels!=4 || c->blend!=EXR_BLEND_NORMAL ||
     c->control.cancelled || c->control.progress || (color&255)!=255 || count>64 ||
     c->spare_fill.point_capacity<64 || c->spare_fill.contour_capacity<64)
    return 0;
  exr_vector_edge edges[64];
  double bounds[4];
  size_t work_before=c->work.used;
  int had_clip=c->clip!=NULL;
  size_t n=exr_vector_fill_edges_bounds(segments,count,transform,edges,bounds,&c->work);
  if(!n) return 0;
  int valid_bounds=bounds[0]<=bounds[2] && bounds[1]<=bounds[3];
  int left=0,top=0,right=0,bottom=0;
  if(valid_bounds) {
    left=bounds[0]>0 ? (int)bounds[0] : 0;
    top=bounds[1]>0 ? (int)bounds[1] : 0;
    right=bounds[2]>=(double)c->bitmap.width ? (int)c->bitmap.width :
      (int)bounds[2]+((int)bounds[2]<bounds[2]);
    bottom=bounds[3]>=(double)c->bitmap.height ? (int)c->bitmap.height :
      (int)bounds[3]+((int)bounds[3]<bounds[3]);
  }
  if(had_clip) {
    if(!valid_bounds || left>=right || top>=bottom ||
       !clip_covers_box(c->clip,(uint32_t)left,(uint32_t)top,(uint32_t)right,(uint32_t)bottom)) {
      c->work.used=work_before;
      return 0;
    }
  }
  c->alpha_flags=0;
  if(valid_bounds) mark_box(c,left,top,right,bottom);
  exr_status status=EXR_OK;
  if(!exr_vector_fill_small_direct(&c->bitmap,edges,n,bounds,color,&c->work,&c->control,e,&status)) {
    if(had_clip) c->work.used=work_before;
    exr_solid_clip cs;
    status=exr_vector_fill_blend_ex(&c->bitmap,edges,n,EXR_FILL_NONZERO,color,NULL,1.,
      NULL,EXR_BLEND_NORMAL,NULL,&c->vector_scratch,NULL,solid_clip_info(NULL,&cs),
      &c->work,&c->control,e);
  }
  *out_status=finish(c,status,e);
  return 1;
}
int exr_canvas_glyph_direct_begin(exr_canvas *c,int x,int y,unsigned w,unsigned h,
                                  uint32_t color,const unsigned char coverage[256],
                                  exr_glyph_direct_target *target,exr_status *out_status,exr_error *e) {
  if(!c || !c->bitmap.pixels || c->failure.code!=EXR_OK || c->control.cancelled) return 0;
  if((color&255)!=255 || c->bitmap.channels!=4 || (coverage && coverage[0])) return 0;
  int dx=x-c->offset_x,dy=y-c->offset_y;
  if(dx<0 || dy<0 || w==0 || h==0 || (unsigned)dx+w>c->bitmap.width || (unsigned)dy+h>c->bitmap.height) return 0;
  if(!clip_covers_box(c->clip,dx,dy,dx+(int)w,dy+(int)h)) return 0;
  if(!exr_vector_work(&c->work,(size_t)w*h*4)) {
    *out_status=finish(c,exr_fail(e,EXR_LIMIT,"Glyph mask exceeds work budget"),e);
    return -1;
  }
  mark_box(c,dx,dy,dx+(int)w,dy+(int)h);
  target->bitmap=&c->bitmap;
  target->base=c->bitmap.pixels+(size_t)dy*c->bitmap.stride+(size_t)dx*4;
  target->stride=c->bitmap.stride;
  target->coverage=coverage;
  target->curve_opaque=c->opaque_background!=0;
  target->dx=dx;
  target->dy=dy;
  target->h=(int)h;
  return 1;
}
exr_status exr_canvas_glyph_mask(exr_canvas *c,const exr_bitmap *mask,int x,int y,
                                 uint32_t color,const unsigned char coverage[256],exr_error *e) {
  /* A small text run can submit thousands of masks. If there is no
     cancellation callback or deferred colour error, the only remaining
     failure after ready() would be the work charge below. */
  int fast=c && c->bitmap.pixels && c->failure.code==EXR_OK && !c->cmyk_profile && !c->control.cancelled;
  exr_status status=EXR_OK;
  if(!fast) {
    status=ready(c,e);
    if(status!=EXR_OK) return status;
  } else if(e) {
    e->code=EXR_OK;
    e->message[0]=0;
  }
  x-=c->offset_x; y-=c->offset_y;
  int left=x<0 ? 0 : x,top=y<0 ? 0 : y;
  int right=x+(int)mask->width,bottom=y+(int)mask->height;
  if(right>(int)c->bitmap.width) right=(int)c->bitmap.width;
  if(bottom>(int)c->bitmap.height) bottom=(int)c->bitmap.height;
  if(right<=left || bottom<=top) return EXR_OK;
  if(!exr_vector_work(&c->work,(size_t)(right-left)*(bottom-top)*4))
    return finish(c,exr_fail(e,EXR_LIMIT,"Glyph mask exceeds work budget"),e);
  mark_box(c,left,top,right,bottom);
  int unclipped=clip_covers_box(c->clip,left,top,right,bottom);
  if(unclipped && color==255 && c->bitmap.channels==4 && (!coverage || !coverage[0])) {
    const unsigned char *curve=c->opaque_background ? coverage : NULL;
    for(int j=top;j<bottom;j++) {
      if(c->control.cancelled && (status=exr_control_cancel(&c->control,e))!=EXR_OK)
        return finish(c,status,e);
      const unsigned char *q=mask->pixels+(size_t)(j-y)*mask->stride+(left-x);
      unsigned char *dst=c->bitmap.pixels+(size_t)j*c->bitmap.stride+4*left;
      int k=0,width=right-left;
#if defined(__SSE2__) || defined(_M_X64)
      if(width>=4) {
        __m128i zero=_mm_setzero_si128();
        for(;k+4<=width;k+=4) {
          uint32_t m; memcpy(&m,q+k,4);
          if(!m) continue;
          __m128i old=_mm_loadu_si128((const __m128i *)(dst+4*k));
          if(_mm_movemask_epi8(_mm_cmpeq_epi8(old,zero))!=0xffff) break;
          /* Wide stores only touch cleared RGBA pixels. A curved mask
             uses the very same lookup as four individual alpha writes. */
          if(curve) m=(uint32_t)curve[q[k]]|((uint32_t)curve[q[k+1]]<<8)|
                       ((uint32_t)curve[q[k+2]]<<16)|((uint32_t)curve[q[k+3]]<<24);
          __m128i bytes=_mm_cvtsi32_si128((int)m);
          __m128i words=_mm_unpacklo_epi8(bytes,zero);
          __m128i alpha=_mm_slli_epi32(_mm_unpacklo_epi16(words,zero),24);
          _mm_storeu_si128((__m128i *)(dst+4*k),alpha);
        }
      }
#endif
      for(;k<width;k++) {
        unsigned a=q[k];
        if(!a) continue;
        unsigned char *p=dst+4*k;
        uint32_t old;
        memcpy(&old,p,4);
        if(!old) {
          /* Black RGB is already present in a cleared RGBA pixel. */
          p[3]=curve ? curve[a] : (unsigned char)a;
          continue;
        }
        if(coverage && (curve || p[3]==255)) a=coverage[a];
        if(old==UINT32_MAX) {
          p[0]=p[1]=p[2]=(unsigned char)(255-a);
          continue;
        }
        if(p[3]==255) {
          unsigned t=256-a;
          p[0]=(unsigned char)((p[0]*t)>>8);
          p[1]=(unsigned char)((p[1]*t)>>8);
          p[2]=(unsigned char)((p[2]*t)>>8);
        } else if(a && !p[3]) {
          p[0]=p[1]=p[2]=0;p[3]=(unsigned char)a;
        } else if(a) exr_pixel(&c->bitmap,left+k,j,color,a);
      }
    }
    return fast ? EXR_OK : finish(c,EXR_OK,e);
  }
  int black=color==255 && c->bitmap.channels==4;
  for(int j=top;j<bottom;j++) {
    const unsigned char *clip=unclipped ? NULL : exr_clip_row(c->clip,j);
    const unsigned char *row=mask->pixels+(size_t)(j-y)*mask->stride;
    unsigned char *dst=c->bitmap.pixels+(size_t)j*c->bitmap.stride;
    if(c->control.cancelled && (status=exr_control_cancel(&c->control,e))!=EXR_OK)
      return finish(c,status,e);
    for(int i=left;i<right;i++) {
      unsigned a=row[i-x];
      if(!a) continue;
      /* The isolated PDF page is transparent even on a white canvas.
         Keep geometric alpha when exporting a transparent background. */
      if(coverage && (c->opaque_background || (c->bitmap.channels==4 && dst[4*i+3]==255))) a=coverage[a];
      if(clip) a=(a*clip[i]+127)/255;
      if(black && dst[4*i+3]==255) {
        /* For black ink the source contribution and lower clamp are zero.
           Use the same byte truncation as display_pixel on each channel. */
        unsigned char *p=dst+4*i;
        unsigned t=256-a;
        p[0]=(unsigned char)((p[0]*t)>>8);
        p[1]=(unsigned char)((p[1]*t)>>8);
        p[2]=(unsigned char)((p[2]*t)>>8);
      } else if(a) display_pixel(&c->bitmap,i,j,color,a);
    }
  }
  return fast ? EXR_OK : finish(c,EXR_OK,e);
}
static void blit_coverage_mask(exr_canvas *c,const unsigned char *mask,uint32_t w,uint32_t h,
                               uint32_t dx0,uint32_t dy0,uint32_t color) {
  const exr_clip_mask *clip=(c->clip && !clip_covers_box(c->clip,dx0,dy0,dx0+w,dy0+h)) ? c->clip : NULL;
  if(c->bitmap.channels==4 && (color&255)==255 && !clip) {
    unsigned r=color>>24,g=(color>>16)&255,b=(color>>8)&255;
    const unsigned char rgba[4]={(unsigned char)r,(unsigned char)g,(unsigned char)b,255};
    uint32_t packed; memcpy(&packed,rgba,4);
    for(uint32_t ry=0;ry<h;ry++) {
      const unsigned char *mrow=mask+(size_t)ry*w;
      unsigned char *dst=c->bitmap.pixels+(size_t)(dy0+ry)*c->bitmap.stride+(size_t)dx0*4;
      for(uint32_t rx=0;rx<w;) {
        unsigned alpha=mrow[rx];
        if(!alpha) {
          rx++;
          while(rx+8<=w) {
            uint64_t m64; memcpy(&m64,mrow+rx,8);
            if(m64) break;
            rx+=8;
          }
          continue;
        }
        if(alpha==255u) {
          uint32_t end=rx+1;
          while(end+8<=w) {
            uint64_t m64; memcpy(&m64,mrow+end,8);
            if(m64!=UINT64_MAX) break;
            end+=8;
          }
          while(end<w && mrow[end]==255u) end++;
          unsigned char *p=dst+(size_t)rx*4;
          size_t n=end-rx;
          for(size_t k=0;k<n;k++) memcpy(p+k*4,&packed,4);
          rx=end; continue;
        }
        unsigned char *p=dst+(size_t)rx*4;
        if(p[3]==255u) {
          unsigned inv=255u-alpha;
          p[0]=(unsigned char)((p[0]*inv+r*alpha+127)/255);
          p[1]=(unsigned char)((p[1]*inv+g*alpha+127)/255);
          p[2]=(unsigned char)((p[2]*inv+b*alpha+127)/255);
        } else exr_pixel(&c->bitmap,(int)(dx0+rx),(int)(dy0+ry),color,alpha);
        rx++;
      }
    }
    return;
  }
  for(uint32_t ry=0;ry<h;ry++) {
    uint32_t y=dy0+ry;
    const unsigned char *mrow=mask+(size_t)ry*w;
    const unsigned char *crow=clip && (!clip->full_span || !clip_covers_box(clip,dx0,y,dx0+w,y+1)) ?
      exr_clip_row(clip,y)+dx0 : NULL;
    for(uint32_t rx=0;rx<w;) {
      unsigned alpha=mrow[rx];
      if(!alpha) {
        rx++;
        while(rx+8<=w) {
          uint64_t m64; memcpy(&m64,mrow+rx,8);
          if(m64) break;
          rx+=8;
        }
        continue;
      }
      if(crow) { alpha=(alpha*crow[rx]+127)/255; if(!alpha) { rx++; continue; } }
      exr_pixel(&c->bitmap,(int)(dx0+rx),(int)y,color,alpha);
      rx++;
    }
  }
}

static EXR_NOINLINE exr_status path_impl_cached(exr_canvas *c,const exr_path_segment *segments,size_t count,const double *transform,
                                                const exr_draw_style *style,const double *cmyk_fill,const double *cmyk_stroke,exr_error *e) {
  const double identity[6]={1,0,0,1,0,0};
  exr_vector_polyline flat={0},local={0},dashed={0},outline={0}; exr_status status=EXR_OK;
  path_cache_key key; int have_key=0,want_cache=0; size_t work_start=c->work.used;
  if(build_path_key(c,segments,count,transform,style,cmyk_fill,cmyk_stroke,&key)) {
    have_key=1;
    for(size_t i=0;i<EXR_PATH_CACHE_SLOTS;i++) {
      exr_path_cache_entry *entry=c->path_cache[i];
      if(entry && path_key_matches(entry,&key)) {
        int dx0=key.ox+entry->rel_x0,dy0=key.oy+entry->rel_y0;
        int dx1=dx0+(int)entry->w,dy1=dy0+(int)entry->h;
        size_t mask_need=(size_t)c->bitmap.width*c->bitmap.height;
        int budget_ok=entry->work<=SIZE_MAX-4096 && exr_vector_work_fits(&c->work,entry->work+4096);
        if(entry->stroke_mask) budget_ok=budget_ok && mask_need<=c->mask_budget-c->mask_bytes && mask_need<=c->mask_budget-c->mask_bytes-mask_need;
        if(dx0>=0 && dy0>=0 && dx1<=(int)c->bitmap.width && dy1<=(int)c->bitmap.height && budget_ok) {
          entry->last_used=++c->path_cache_tick;
          c->work.used+=entry->work;
          if(entry->stroke_mask) {
            uint32_t bounds[4]={(uint32_t)dx0,(uint32_t)dy0,(uint32_t)dx1,(uint32_t)dy1};
            const exr_bitmap fm_bm={entry->w,entry->h,entry->w,entry->fill_mask,1};
            const exr_bitmap sm_bm={entry->w,entry->h,entry->w,entry->stroke_mask,1};
            const exr_clip_mask *clip_bm=(c->clip && !clip_covers_box(c->clip,bounds[0],bounds[1],bounds[2],bounds[3])) ? c->clip : NULL;
            mark_area(c,bounds[0],bounds[1],bounds[2],bounds[3]);
            if(c->cmyk_groups) {
              double fc[4],sc[4],frgb[3],srgb[3];unsigned k;
              if(cmyk_fill) memcpy(fc,cmyk_fill,sizeof(fc));else { for(k=0;k<3;k++) frgb[k]=((style->fill>>(24-8*k))&255)/255.;exr_device_cmyk_from_rgb(c->cmyk_profile,frgb,fc); }
              if(cmyk_stroke) memcpy(sc,cmyk_stroke,sizeof(sc));else { for(k=0;k<3;k++) srgb[k]=((style->stroke>>(24-8*k))&255)/255.;exr_device_cmyk_from_rgb(c->cmyk_profile,srgb,sc); }
              status=exr_composite_compound_cmyk_at(&c->bitmap,&fm_bm,&sm_bm,(uint32_t)dx0,(uint32_t)dy0,bounds,fc,sc,
                (style->fill&255)/255.,(style->stroke&255)/255.,c->blend,clip_bm,masked_state(c),&c->work,&c->control,e);
            } else {
              status=exr_composite_compound_at(&c->bitmap,&fm_bm,&sm_bm,(uint32_t)dx0,(uint32_t)dy0,bounds,
                style->fill,style->stroke,c->blend,clip_bm,masked_state(c),&c->work,&c->control,e);
            }
            return finish(c,status,e);
          }
          mark_area(c,dx0,dy0,dx1,dy1);
          blit_coverage_mask(c,entry->fill_mask,entry->w,entry->h,(uint32_t)dx0,(uint32_t)dy0,
                             (style->flags&EXR_DRAW_STROKE) ? style->stroke : style->fill);
          return finish(c,EXR_OK,e);
        }
        break;
      }
    }
    want_cache=path_seen_check(c,key.hash);
  }
  if(style->flags&EXR_DRAW_FILL) status=exr_vector_flatten(segments,count,transform,.125,&flat,&c->work,&c->control,e);
  if(status==EXR_OK && (style->flags&EXR_DRAW_STROKE)) {
    const double *stroke=style->stroke_matrix ? style->stroke_matrix : transform ? transform : identity;
    double inv[6],matrix[6],scale=hypot(stroke[0],stroke[1])+hypot(stroke[2],stroke[3]);
    if(!inverse(stroke,inv)) { status=exr_fail(e,EXR_ARGUMENT,"Invalid or singular canvas stroke matrix"); goto done; }
    if(transform) multiply(inv,transform,matrix); else memcpy(matrix,inv,sizeof(matrix));
    status=exr_vector_flatten(segments,count,matrix,.125/fmax(1,scale),&local,&c->work,&c->control,e);
    if(status==EXR_OK && style->dash_count) status=exr_vector_dash(&local,style->dashes,style->dash_count,style->dash_phase,&dashed,&c->work,&c->control,e);
    if(status==EXR_OK) status=exr_vector_stroke(style->dash_count ? &dashed : &local,&style->line,stroke,.125,&outline,&c->work,&c->control,e);
  }
  if(status==EXR_OK && style->flags==(EXR_DRAW_FILL|EXR_DRAW_STROKE)) {
    exr_clip_mask *fm=NULL,*sm=NULL;uint32_t bounds[4];status=new_mask(c,&fm,e);
    if(status==EXR_OK) status=new_mask(c,&sm,e);
    if(status==EXR_OK) status=mask_fill(c,&flat,style->rule,fm,NULL,0,e);
    if(status==EXR_OK) status=mask_fill(c,&outline,EXR_FILL_NONZERO,sm,NULL,0,e);
    size_t mask_work=c->work.used-work_start;
    if(status==EXR_OK) {
      bounds[0]=fm->dirty_left<sm->dirty_left ? fm->dirty_left : sm->dirty_left;
      bounds[1]=fm->dirty_top<sm->dirty_top ? fm->dirty_top : sm->dirty_top;
      bounds[2]=fm->dirty_right>sm->dirty_right ? fm->dirty_right : sm->dirty_right;
      bounds[3]=fm->dirty_bottom>sm->dirty_bottom ? fm->dirty_bottom : sm->dirty_bottom;
    }
    if(status==EXR_OK && have_key && want_cache && bounds[2]>bounds[0] && bounds[3]>bounds[1] &&
       polyline_in_canvas(c,&flat,NULL,NULL,NULL,NULL) && polyline_in_canvas(c,&outline,NULL,NULL,NULL,NULL)) {
      uint32_t w=bounds[2]-bounds[0],h=bounds[3]-bounds[1];
      if((size_t)w*h*2<=EXR_PATH_CACHE_MAX_ENTRY) {
        unsigned char *fc=malloc((size_t)w*h),*sc=malloc((size_t)w*h);
        if(fc && sc) {
          for(uint32_t ry=0;ry<h;ry++) {
            memcpy(fc+(size_t)ry*w,fm->bitmap.pixels+(size_t)(bounds[1]+ry)*fm->bitmap.stride+bounds[0],w);
            memcpy(sc+(size_t)ry*w,sm->bitmap.pixels+(size_t)(bounds[1]+ry)*sm->bitmap.stride+bounds[0],w);
          }
          path_cache_insert(c,&key,(int)bounds[0],(int)bounds[1],w,h,fc,sc,mask_work);
        } else { free(fc); free(sc); }
      }
    }
    const exr_clip_mask *clip_bm=(status==EXR_OK && c->clip && !clip_covers_box(c->clip,bounds[0],bounds[1],bounds[2],bounds[3])) ? c->clip : NULL;
    if(status==EXR_OK) mark_area(c,bounds[0],bounds[1],bounds[2],bounds[3]);
    if(status==EXR_OK && c->cmyk_groups) {
      double fc[4],sc[4],frgb[3],srgb[3];unsigned k;
      if(cmyk_fill) memcpy(fc,cmyk_fill,sizeof(fc));else { for(k=0;k<3;k++) frgb[k]=((style->fill>>(24-8*k))&255)/255.;exr_device_cmyk_from_rgb(c->cmyk_profile,frgb,fc); }
      if(cmyk_stroke) memcpy(sc,cmyk_stroke,sizeof(sc));else { for(k=0;k<3;k++) srgb[k]=((style->stroke>>(24-8*k))&255)/255.;exr_device_cmyk_from_rgb(c->cmyk_profile,srgb,sc); }
      status=exr_composite_compound_cmyk(&c->bitmap,&fm->bitmap,&sm->bitmap,bounds,fc,sc,
        (style->fill&255)/255.,(style->stroke&255)/255.,c->blend,clip_bm,
        masked_state(c),&c->work,&c->control,e);
    }
    else if(status==EXR_OK) status=exr_composite_compound(&c->bitmap,&fm->bitmap,&sm->bitmap,bounds,style->fill,style->stroke,c->blend,clip_bm,masked_state(c),&c->work,&c->control,e);
    unref(c,fm);unref(c,sm);
  } else if(status==EXR_OK && ((style->flags&EXR_DRAW_FILL) || (style->flags&EXR_DRAW_STROKE))) {
    int is_stroke=(style->flags&EXR_DRAW_STROKE)!=0;
    const exr_vector_polyline *poly=is_stroke ? &outline : &flat;
    exr_fill_rule rule=is_stroke ? EXR_FILL_NONZERO : style->rule;
    uint32_t color=is_stroke ? style->stroke : style->fill;
    const double *cmyk=is_stroke ? cmyk_stroke : cmyk_fill;
    double minx,miny,maxx,maxy;
    int cached_now=0;
    if(have_key && want_cache && !cmyk && polyline_in_canvas(c,poly,&minx,&miny,&maxx,&maxy)) {
      int tx0=(int)floor(minx),ty0=(int)floor(miny),tx1=(int)ceil(maxx),ty1=(int)ceil(maxy);
      uint32_t w=tx1>tx0 ? (uint32_t)(tx1-tx0) : 0,h=ty1>ty0 ? (uint32_t)(ty1-ty0) : 0;
      if(w && h && (size_t)w*h<=EXR_PATH_CACHE_MAX_ENTRY) {
        exr_vector_edge *edges=NULL; size_t ecount=0;
        status=exr_vector_edges(poly,1,&edges,&ecount,&c->work,&c->control,e);
        if(status==EXR_OK) {
          for(size_t i=0;i<ecount;i++) {
            edges[i].x0-=tx0; edges[i].x1-=tx0;
            edges[i].y0-=ty0; edges[i].y1-=ty0;
          }
          unsigned char *mp=calloc((size_t)w*h,1);
          if(mp) {
            exr_bitmap mb={w,h,w,mp,1};
            status=exr_vector_fill_blend_ex(&mb,edges,ecount,rule,0xffffffffu,NULL,0,NULL,EXR_BLEND_NORMAL,NULL,
              &c->vector_scratch,NULL,NULL,&c->work,&c->control,e);
            if(status==EXR_OK) {
              mark_area(c,tx0,ty0,tx1,ty1);
              blit_coverage_mask(c,mp,w,h,(uint32_t)tx0,(uint32_t)ty0,color);
              path_cache_insert(c,&key,tx0,ty0,w,h,mp,NULL,c->work.used-work_start);
              cached_now=1;
            } else free(mp);
          }
        }
        free(edges);
      }
    }
    if(status==EXR_OK && !cached_now) {
      status=fill(c,poly,rule,color,cmyk,e);
    }
  }
done:
  exr_vector_polyline_free(&flat); exr_vector_polyline_free(&local); exr_vector_polyline_free(&dashed); exr_vector_polyline_free(&outline); return finish(c,status,e);
}

/* Antialiased device hairlines use one pixel of coverage along the major
   axis. A stroked polygon would give oblique segments a heavier footprint.
   Split each sample between the two adjacent pixel centres (Wu's line). */
static void hairline_pixel(exr_canvas *c,int x,int y,uint32_t color,unsigned a) {
  if(!a || (unsigned)x>=c->bitmap.width || (unsigned)y>=c->bitmap.height) return;
  if(c->clip) a=(a*exr_clip_row(c->clip,y)[x]+127)/255;
  if(a) display_pixel(&c->bitmap,x,y,color,a);
}
static exr_status try_hairline(exr_canvas *c,const exr_path_segment *segments,size_t count,
                               const exr_draw_style *style,int *handled,exr_error *e) {
  double inv[6];
  *handled=0;
  /* Accept a single open polyline, already in device coordinates. Let
     the general stroker validate other paths and handle joins and dots. */
  if(count<2 || count>1048576 || !style->stroke_matrix || !inverse(style->stroke_matrix,inv) ||
     !isfinite(style->line.miter_limit) || style->line.miter_limit<1 || style->line.miter_limit>1e7 ||
     (unsigned)style->line.join>EXR_JOIN_BEVEL || (unsigned)style->line.cap>EXR_CAP_SQUARE) return EXR_OK;
  if(count>2 && (style->line.cap!=EXR_CAP_BUTT || style->line.join!=EXR_JOIN_MITER)) return EXR_OK;
  for(size_t i=0;i<count;i++) {
    if(segments[i].verb!=(i ? EXR_PATH_LINE : EXR_PATH_MOVE)) return EXR_OK;
    exr_path_point p=segments[i].points[0];
    if(!isfinite(p.x) || !isfinite(p.y) || fabs(p.x)>1e7 || fabs(p.y)>1e7) return EXR_OK;
    if(!(i&255) && exr_control_cancel(&c->control,e)!=EXR_OK) return EXR_CANCELLED;
  }
  if(style->line.cap!=EXR_CAP_BUTT && segments[0].points[0].x==segments[1].points[0].x &&
     segments[0].points[0].y==segments[1].points[0].y) return EXR_OK;
  *handled=1;
  if(!exr_vector_work(&c->work,count*8))
    return exr_fail(e,EXR_LIMIT,"Hairline path exceeds work budget");
  for(size_t i=1;i<count;i++) {
    exr_path_point a=segments[i-1].points[0],b=segments[i].points[0];
    /* For one straight rule, extend the ends by the area of a half disk
       (round) or half square (square) at unit device width. */
    if(style->line.cap!=EXR_CAP_BUTT) {
      double dx=b.x-a.x,dy=b.y-a.y;
      double extent=style->line.cap==EXR_CAP_ROUND ? 3.141592653589793/8 : .5;
      double length=hypot(dx,dy);
      dx=extent*(dx/length); dy=extent*(dy/length);
      a.x-=dx; a.y-=dy; b.x+=dx; b.y+=dy;
    }
    /* Quantize endpoints before clipping, so every tile samples the same
       line and partial end spans use the original segment length. */
    int ax=(int)floor(a.x*64)-64*c->offset_x,ay=(int)floor(a.y*64)-64*c->offset_y;
    int bx=(int)floor(b.x*64)-64*c->offset_x,by=(int)floor(b.y*64)-64*c->offset_y;
    int vertical=abs(by-ay)>abs(bx-ax);
    int u0=vertical ? ay : ax,u1=vertical ? by : bx;
    int v0=vertical ? ax : ay,v1=vertical ? bx : by;
    int limit=vertical ? (int)c->bitmap.height : (int)c->bitmap.width;
    if(!(i&255) && exr_control_cancel(&c->control,e)!=EXR_OK) return EXR_CANCELLED;
    if(u0>u1) { int t=u0; u0=u1; u1=t; t=v0; v0=v1; v1=t; }
    int first=u0>0 ? u0/64 : 0,last=u1<limit*64 ? (u1+63)/64 : limit;
    if(first>=last || u0==u1) continue;
    if(!exr_vector_work(&c->work,(size_t)(last-first)*8))
      return exr_fail(e,EXR_LIMIT,"Hairline scan exceeds work budget");
    mark_area(c,fmin(ax,bx)/64-1,fmin(ay,by)/64-1,fmax(ax,bx)/64+1,fmax(ay,by)/64+1);
    double slope=(double)(v1-v0)/(u1-u0);
    /* Use a 16.16 step only while its cumulative error stays below one
       coverage level (1/256 pixel). Keep full precision for long rules. */
    if(u1-u0<=256*64) slope=trunc(slope*65536)/65536;
    for(int u=first;u<last;u++) {
      if(!(u&511) && exr_control_cancel(&c->control,e)!=EXR_OK) return EXR_CANCELLED;
      int start=u*64,end=start+64;
      unsigned span=(unsigned)((end<u1 ? end : u1)-(start>u0 ? start : u0));
      double center=(v0+(start+32-u0)*slope)/64+.5;
      int v=(int)floor(center);
      unsigned f=(unsigned)((center-v)*256);
      hairline_pixel(c,vertical ? v-1 : u,vertical ? u : v-1,style->stroke,(255-f)*span/64);
      hairline_pixel(c,vertical ? v : u,vertical ? u : v,style->stroke,f*span/64);
    }
  }
  return EXR_OK;
}
/* Small circular data markers: verify all eight Beziers, including both
   tangent handles. Integrate the three disk boundaries on four subrows
   directly into the two local coverage masks. */
static exr_status circle_mark(exr_canvas *c,const exr_path_segment *s,const exr_draw_style *style,
                              int *handled,exr_error *e) {
  const double *m=style->stroke_matrix;
  double inv[6];
  if(!m || m[1] || m[2] || !inverse(m,inv) || fabs(m[0])!=fabs(m[3]) ||
     style->line.join!=EXR_JOIN_ROUND || s[0].verb!=EXR_PATH_MOVE || s[9].verb!=EXR_PATH_CLOSE) return EXR_OK;
  double cx=m[4],cy=m[5],r=cy-s[0].points[0].y;
  double half=style->line.width ? style->line.width*fabs(m[0])*.5 : .5;
  if(!(fabs(cx)<=9999990 && fabs(cy)<=9999990 && fabs(s[0].points[0].x-cx)<1e-5 &&
       fabs(r)>.01 && fabs(r)+half<=5 && half>0)) return EXR_OK;
  const double a=.7071067811865475,b=.2652,d=.5196,f=.894634;
  const double vx[7]={0,b,d,a,f,1,1},vy[7]={-1,-1,-f,-a,-d,-b,0};
  double rx=m[0]*r/m[3],ry=r;
  for(unsigned q=0;q<4;q++) for(unsigned k=1;k<=6;k++) {
    const exr_path_segment *seg=s+1+q*2+(k-1)/3;
    if(seg->verb!=EXR_PATH_CUBIC) return EXR_OK;
    exr_path_point p=seg->points[(k-1)%3];
    double u=vx[k],v=vy[k];
    if(q&1) { double t=u;u=-v;v=t; }
    if(q>=2) { u=-u;v=-v; }
    if(!(fabs(p.x-cx-u*rx)<.0001 && fabs(p.y-cy-v*ry)<.0001)) return EXR_OK;
  }
  *handled=1;
  r=fabs(r);
  double radii[]={r,r+half,fmax(0,r-half)};
  int x0=(int)fmax(0,floor(cx-r-half)),y0=(int)fmax(0,floor(cy-r-half));
  int x1=(int)fmin(c->bitmap.width,ceil(cx+r+half)),y1=(int)fmin(c->bitmap.height,ceil(cy+r+half));
  if(x1<=x0 || y1<=y0) return EXR_OK;
  unsigned w=(unsigned)(x1-x0),h=(unsigned)(y1-y0);
  if(!exr_vector_work(&c->work,25+h*(12+4*w))) return exr_fail(e,EXR_LIMIT,"Marker coverage exceeds budget");
  unsigned char fm[121],sm[121];
  for(unsigned y=0;y<h;y++) {
    double cover[3][11]={{0}};
    for(unsigned j=0;j<4;j++) {
      double dy=y0+y+(j+.5)/4-cy;
      for(unsigned k=0;k<3;k++) {
        double t=radii[k]*radii[k]-dy*dy;
        if(t<=0) continue;
        double span=sqrt(t),left=cx-span-x0,right=cx+span-x0;
        /* Bounds above ensure finite inputs. Keep subrows in the same
           order and intersect each span with a unit-width pixel. */
        for(unsigned x=0;x<w;x++) {
          double part=(right<x+1 ? right : x+1)-(left>x ? left : x);
          cover[k][x]+=part>0 ? part : 0;
        }
      }
    }
    for(unsigned x=0;x<w;x++) {
      fm[y*w+x]=(unsigned char)(cover[0][x]*63.75+.5);
      sm[y*w+x]=(unsigned char)((cover[1][x]-cover[2][x])*63.75+.5);
    }
  }
  uint32_t bounds[4]={(unsigned)x0,(unsigned)y0,(unsigned)x1,(unsigned)y1};
  exr_bitmap fill={w,h,w,fm,1},stroke={w,h,w,sm,1};
  mark_area(c,x0,y0,x1,y1);
  return exr_composite_compound_at(&c->bitmap,&fill,&stroke,x0,y0,bounds,style->fill,style->stroke,
                                   c->blend,c->clip,masked_state(c),&c->work,&c->control,e);
}
static exr_status path_impl(exr_canvas *c,const exr_path_segment *segments,size_t count,const double transform_arg[6],
                            const exr_draw_style *style,const double *cmyk_fill,const double *cmyk_stroke,exr_error *e) {
  const double identity[6]={1,0,0,1,0,0}; exr_draw_style defaults=exr_draw_style_defaults();
  double offset_matrix[6];const double *transform=transform_arg;exr_draw_style gray_style;
  exr_vector_polyline flat={0},local={0},dashed={0},outline={0}; exr_status status=ready(c,e);
  if(status!=EXR_OK) return status;
  if(!style) style=&defaults;
  if((cmyk_fill || cmyk_stroke) && c->gray_groups)
    return finish(c,exr_fail(e,EXR_UNSUPPORTED,"CMYK paints inside a DeviceGray group are not supported"),e);
  if(c->gray_groups) {
    /* A DeviceGray group blends luminance: reduce both paints before rasterising. */
    exr_draw_style gray=*style; unsigned k;
    const uint32_t colors[2]={gray.fill,gray.stroke};
    uint32_t *targets[2]={&gray.fill,&gray.stroke};
    for(k=0;k<2;k++) {
      *targets[k]=exr_gray_color(colors[k]);
    }
    gray_style=gray;style=&gray_style;
  }
  transform=shifted(c,transform_arg,offset_matrix);
  if((style->flags&~3u) || (style->rule!=EXR_FILL_NONZERO && style->rule!=EXR_FILL_EVENODD) || (count && !segments))
    return finish(c,exr_fail(e,EXR_ARGUMENT,"Invalid canvas path flags/rule/input"),e);
  if(c->fixed_bitmap && !transform_arg && style->flags==EXR_DRAW_STROKE && style->line.width==0 &&
     !style->dash_count && !cmyk_stroke && (style->stroke&255)==255 && c->bitmap.channels==4 &&
     c->blend==EXR_BLEND_NORMAL && !masked_state(c)) {
    int handled;
    status=try_hairline(c,segments,count,style,&handled,e);
    if(status!=EXR_OK || handled) return finish(c,status,e);
  }
  if(!transform && count==10 && !style->dash_count && !cmyk_fill && !cmyk_stroke && !c->cmyk_groups &&
     style->flags==(EXR_DRAW_FILL|EXR_DRAW_STROKE)) {
    int handled=0;
    status=circle_mark(c,segments,style,&handled,e);
    if(handled) return finish(c,status,e);
  }
  if(!c->control.cancelled && count>=2 && count<=EXR_PATH_CACHE_MAX_SEGS &&
     (style->flags==(EXR_DRAW_FILL|EXR_DRAW_STROKE) ||
      (((style->flags&EXR_DRAW_STROKE) || (!transform_arg && count>5)) &&
       !cmyk_fill && !cmyk_stroke && !c->cmyk_groups && c->blend==EXR_BLEND_NORMAL && !masked_state(c)))) {
    return path_impl_cached(c,segments,count,transform,style,cmyk_fill,cmyk_stroke,e);
  }
  /* Warm fixed-page canvases already have room for these points and
     contours. Neither path can grow the retained buffers in this case. */
  if(transform_arg && c->fixed_bitmap && style->flags==EXR_DRAW_FILL && !cmyk_fill &&
     !c->cmyk_groups && !c->control.cancelled && !c->control.progress && count<=64 &&
     c->spare_fill.point_capacity>=64 && c->spare_fill.contour_capacity>=64) {
    exr_vector_edge edges[64];
    double bounds[4];
    size_t n=exr_vector_fill_edges_bounds(segments,count,transform,edges,bounds,&c->work);
    if(n) {
      if(active_damage(c) && bounds[0]<=bounds[2] && bounds[1]<=bounds[3])
        mark_area(c,bounds[0],bounds[1],bounds[2],bounds[3]);
      if(!c->clip && c->bitmap.channels==4 && (style->fill&255)==255 &&
         c->blend==EXR_BLEND_NORMAL && style->rule==EXR_FILL_NONZERO && !masked_state(c) &&
         exr_vector_fill_small_direct(&c->bitmap,edges,n,bounds,style->fill,&c->work,&c->control,e,&status))
        return finish(c,status,e);
      exr_solid_clip cs;
      status=exr_vector_fill_blend_ex(&c->bitmap,edges,n,style->rule,style->fill,NULL,(style->fill&255)/255.,
        c->clip,c->blend,masked_state(c),&c->vector_scratch,NULL,solid_clip_info(c->clip,&cs),
        &c->work,&c->control,e);
      return finish(c,status,e);
    }
  }
  if(style->flags&EXR_DRAW_FILL)
    status=exr_vector_flatten_spare(segments,count,transform,.125,&flat,&c->work,&c->control,e,
                                    c->fixed_bitmap && count<=128 ? &c->spare_fill : NULL);

  if(status==EXR_OK && (style->flags&EXR_DRAW_STROKE)) {
    const double *stroke=style->stroke_matrix ? style->stroke_matrix : transform ? transform : identity;
    double inv[6],matrix[6],scale=hypot(stroke[0],stroke[1])+hypot(stroke[2],stroke[3]);
    if(!inverse(stroke,inv)) { status=exr_fail(e,EXR_ARGUMENT,"Invalid or singular canvas stroke matrix"); goto done; }
    if(transform) multiply(inv,transform,matrix); else memcpy(matrix,inv,sizeof(matrix));
    status=exr_vector_flatten(segments,count,matrix,.125/fmax(1,scale),&local,&c->work,&c->control,e);
    if(status==EXR_OK && style->dash_count) status=exr_vector_dash(&local,style->dashes,style->dash_count,style->dash_phase,&dashed,&c->work,&c->control,e);
    if(status==EXR_OK) status=exr_vector_stroke(style->dash_count ? &dashed : &local,&style->line,stroke,.125,&outline,&c->work,&c->control,e);

  }
  if(status==EXR_OK && style->flags==(EXR_DRAW_FILL|EXR_DRAW_STROKE)) {
    exr_clip_mask *fm=NULL,*sm=NULL;uint32_t bounds[4];status=new_mask(c,&fm,e);
    if(status==EXR_OK) status=new_mask(c,&sm,e);
    if(status==EXR_OK) status=mask_fill(c,&flat,style->rule,fm,NULL,0,e);
    if(status==EXR_OK) status=mask_fill(c,&outline,EXR_FILL_NONZERO,sm,NULL,0,e);
    if(status==EXR_OK) {
      bounds[0]=fm->dirty_left<sm->dirty_left ? fm->dirty_left : sm->dirty_left;
      bounds[1]=fm->dirty_top<sm->dirty_top ? fm->dirty_top : sm->dirty_top;
      bounds[2]=fm->dirty_right>sm->dirty_right ? fm->dirty_right : sm->dirty_right;
      bounds[3]=fm->dirty_bottom>sm->dirty_bottom ? fm->dirty_bottom : sm->dirty_bottom;
    }
    const exr_clip_mask *clip_bm=(status==EXR_OK && c->clip && !clip_covers_box(c->clip,bounds[0],bounds[1],bounds[2],bounds[3])) ? c->clip : NULL;
    if(status==EXR_OK) mark_area(c,bounds[0],bounds[1],bounds[2],bounds[3]);
    if(status==EXR_OK && c->cmyk_groups) {
      double fc[4],sc[4],frgb[3],srgb[3];unsigned k;
      if(cmyk_fill) memcpy(fc,cmyk_fill,sizeof(fc));else { for(k=0;k<3;k++) frgb[k]=((style->fill>>(24-8*k))&255)/255.;exr_device_cmyk_from_rgb(c->cmyk_profile,frgb,fc); }
      if(cmyk_stroke) memcpy(sc,cmyk_stroke,sizeof(sc));else { for(k=0;k<3;k++) srgb[k]=((style->stroke>>(24-8*k))&255)/255.;exr_device_cmyk_from_rgb(c->cmyk_profile,srgb,sc); }
      status=exr_composite_compound_cmyk(&c->bitmap,&fm->bitmap,&sm->bitmap,bounds,fc,sc,
        (style->fill&255)/255.,(style->stroke&255)/255.,c->blend,clip_bm,
        masked_state(c),&c->work,&c->control,e);
    }
    else if(status==EXR_OK) status=exr_composite_compound(&c->bitmap,&fm->bitmap,&sm->bitmap,bounds,style->fill,style->stroke,c->blend,clip_bm,masked_state(c),&c->work,&c->control,e);
    unref(c,fm);unref(c,sm);
  } else if(status==EXR_OK && (style->flags&EXR_DRAW_FILL)) {
    status=fill(c,&flat,style->rule,style->fill,cmyk_fill,e);
  } else if(status==EXR_OK && (style->flags&EXR_DRAW_STROKE)) {
    status=fill(c,&outline,EXR_FILL_NONZERO,style->stroke,cmyk_stroke,e);
  }

done:
  /* exr_grow starts both arrays at 64. Keep at most one small pair
     per fixed-page canvas, after all callbacks and fills return. */
  if(c->fixed_bitmap && status==EXR_OK && flat.points && flat.point_capacity<=256 &&
     flat.contour_capacity<=64 && !c->spare_fill.points && !c->spare_fill.contours)
    c->spare_fill=flat;
  else exr_vector_polyline_free(&flat);
  exr_vector_polyline_free(&local); exr_vector_polyline_free(&dashed); exr_vector_polyline_free(&outline); return finish(c,status,e);
}
exr_status exr_canvas_path(exr_canvas *c,const exr_path_segment *segments,size_t count,const double transform_arg[6],const exr_draw_style *style,exr_error *e) {
  return path_impl(c,segments,count,transform_arg,style,NULL,NULL,e);
}
exr_status exr_canvas_path_cmyk(exr_canvas *c,const exr_path_segment *segments,size_t count,const double matrix[6],
                                  const exr_draw_style *style,const double fill[4],const double stroke[4],exr_error *e) {
  exr_draw_style converted=exr_draw_style_defaults();unsigned k,target;
  exr_status status=ready(c,e);if(status!=EXR_OK) return status;
  if(!fill || !stroke) return finish(c,exr_fail(e,EXR_ARGUMENT,"Missing CMYK paint components"),e);
  for(k=0;k<8;k++) { const double *v=k<4?fill:stroke; if(!isfinite(v[k&3]) || v[k&3]<0 || v[k&3]>1)
    return finish(c,exr_fail(e,EXR_ARGUMENT,"CMYK components must be finite and between 0 and 1"),e); }
  if(!c->cmyk_profile) { status=exr_icc_default_cmyk(&c->control,&c->cmyk_profile,e);if(status!=EXR_OK) return finish(c,status,e); }
  if(!c->cmyk_groups) {
    /* Outside a CMYK group the device model converts the colours first. */
    exr_draw_style s=style?*style:converted;double rgb[3];
    for(target=0;target<2;target++) {
      const double *v=target?stroke:fill;uint32_t color=0;
      exr_device_cmyk_rgb(c->cmyk_profile,v,rgb,1);
      for(k=0;k<3;k++) color|=(uint32_t)fmin(255,floor(rgb[k]*255+.5))<<(24-8*k);
      if(target) s.stroke=(s.stroke&0xffu)|color; else s.fill=(s.fill&0xffu)|color;
    }
    return path_impl(c,segments,count,matrix,&s,NULL,NULL,e);
  }
  return path_impl(c,segments,count,matrix,style,fill,stroke,e);
}
/* A clip that covers the whole canvas is the identity: keeping it as a mask makes
   every later draw read a full-page coverage buffer and disables the unmasked fast
   paths, which is what a plain fixed-page render used to pay for. */
static int covers_canvas(const exr_canvas *c,const exr_vector_polyline *path) {
  const exr_vector_contour *contour; const exr_vector_point *p; double minx,miny,maxx,maxy,eps; size_t i;
  if(!path || path->contour_count!=1 || !path->contours || !path->points) return 0;
  contour=&path->contours[0];
  if(contour->count<4 || contour->count>8 || contour->start>=path->point_count ||
     contour->start+contour->count>path->point_count) return 0;
  eps=1e-6*fmax(1.0,fmax((double)c->bitmap.width,(double)c->bitmap.height));
  minx=maxx=path->points[contour->start].x; miny=maxy=path->points[contour->start].y;
  for(i=0;i<contour->count;i++) {
    p=&path->points[contour->start+i];
    if(!isfinite(p->x) || !isfinite(p->y)) return 0;
    if(p->x<minx) { minx=p->x; }
    if(p->x>maxx) { maxx=p->x; }
    if(p->y<miny) { miny=p->y; }
    if(p->y>maxy) { maxy=p->y; }
  }
  if(fabs(minx)>eps || fabs(miny)>eps) return 0;
  if(fabs(maxx-(double)c->bitmap.width)>eps || fabs(maxy-(double)c->bitmap.height)>eps) return 0;
  for(i=0;i<contour->count;i++) {
    p=&path->points[contour->start+i];
    if((fabs(p->x-minx)>eps && fabs(p->x-maxx)>eps) || (fabs(p->y-miny)>eps && fabs(p->y-maxy)>eps)) return 0;
  }
  return 1;
}
/* Rectangles have at most three nonzero row patterns. The intersection can
   only change at the first or last row common to both masks. Multiply the
   rasterized bytes there, including when both clips meet in a single pixel. */
static exr_status rectangle_mask(exr_canvas *c,const double box[4],int full_span,int sampled,exr_clip_mask **out,exr_error *e) {
  uint32_t w=c->bitmap.width,h=c->bitmap.height;
  size_t bytes=(size_t)w*4;
  exr_clip_mask *parent=c->clip,*mask;
  int left=(int)fmax(0,floor(box[0])),right=(int)fmin(w,ceil(box[2]));
  int top=(int)fmax(0,floor(box[1])),bottom=(int)fmin(h,ceil(box[3]));
  if(!full_span) {
    if(bytes>c->mask_budget-c->mask_bytes) return exr_fail(e,EXR_LIMIT,"Canvas clip masks exceed byte budget");
    /* There are at most three distinct coverage rows. The full bitmap
       height is logical and never materialized for a compact mask. */
    if(!exr_vector_work(&c->work,9)) return exr_fail(e,EXR_LIMIT,"Vector edge work budget exceeded");
    if(left<right && top<bottom) {
      size_t row_work=5*(size_t)(right-left)+32;
      for(int y=top;y<bottom && y<top+3;y++) {
        if(exr_control_cancel(&c->control,e)!=EXR_OK) return EXR_CANCELLED;
        if(!exr_vector_work(&c->work,row_work)) return exr_fail(e,EXR_LIMIT,"Vector raster work budget exceeded");
      }
    }
  }
  mask=NULL;
  if(!full_span) for(size_t i=0;i<4;i++) if(c->spare_compact[i] && c->spare_compact[i]->bitmap.stride==w) {
    mask=c->spare_compact[i]; c->spare_compact[i]=NULL; break;
  }
  if(mask) {
    unsigned char *pixels=mask->bitmap.pixels;
    memset(mask,0,sizeof(*mask));
    memset(pixels,0,bytes);
    mask->bitmap=c->bitmap; mask->bitmap.channels=1; mask->bitmap.stride=w; mask->bitmap.height=4;
    mask->bitmap.pixels=pixels;
  } else {
    mask=calloc(1,sizeof(*mask)+(full_span ? bytes : 0));
    if(!mask) return exr_fail(e,EXR_MEMORY,"Canvas clip mask allocation failed");
    mask->bitmap=c->bitmap; mask->bitmap.channels=1; mask->bitmap.stride=w; mask->bitmap.height=4;
    mask->bitmap.pixels=full_span ? (unsigned char *)(mask+1) : calloc(bytes,1);
    if(!mask->bitmap.pixels) { free(mask); return exr_fail(e,EXR_MEMORY,"Canvas clip pixel allocation failed"); }
  }
  mask->compact_height=h; mask->full_span=(uint8_t)full_span; mask->refs=1;
  if(full_span) c->full_span_bytes+=bytes; else c->mask_bytes+=bytes;
  c->mask_count++; *out=mask;
  if(parent) {
    if(left<(int)parent->dirty_left) left=(int)parent->dirty_left;
    if(right>(int)parent->dirty_right) right=(int)parent->dirty_right;
    if(top<(int)parent->dirty_top) top=(int)parent->dirty_top;
    if(bottom>(int)parent->dirty_bottom) bottom=(int)parent->dirty_bottom;
  }
  if(left>=right || top>=bottom) return EXR_OK;
  mask->dirty_left=(uint32_t)left; mask->dirty_right=(uint32_t)right;
  mask->dirty_top=(uint32_t)top; mask->dirty_bottom=(uint32_t)bottom;
  /* Both rectangles have constant coverage between their outer columns.
     Fill the common interior as one run and round each fringe separately. */
  const int columns[4]={left,left+1,left+1<right ? right-1 : right,right};
  int solid_left=left,solid_right=right,solid_top=bottom,solid_bottom=top;
  for(unsigned slot=1;slot<=3;slot++) {
    int y=slot==1 ? top : slot==2 ? top+1 : bottom-1;
    if((slot==2 && y>=bottom-1) || (slot==3 && y==top)) continue;
    double height=fmin(box[3],y+1)-fmax(box[1],y);
    const unsigned char *prior=exr_clip_row(parent,(size_t)y);
    unsigned char *row=mask->bitmap.pixels+(size_t)slot*w;
    int x0=right,x1=left;
    for(unsigned run=0;run<3;run++) {
      int x=columns[run],end=columns[run+1];
      if(x==end) continue;
      double width=fmin(box[2],x+1)-fmax(box[0],x);
      unsigned a=(unsigned)floor(width*height*255+.5);
      if(sampled) {
        /* A five-point path previously used the general scan converter.
           Keep its four half-open vertical samples and float rounding
           while storing just the three distinct coverage rows. */
        float coverage=0;
        for(unsigned j=0;j<4;j++) {
          double sy=y+.125+.25*j;
          if(sy>=box[1] && sy<box[3]) coverage+=(float)width;
        }
        a=(unsigned)(coverage*255/4+.5);
      }
      if(prior) a=(a*prior[x]+127)/255;
      memset(row+x,(int)a,(size_t)(end-x));
      if(a==255) {
        if(x<x0) x0=x;
        x1=end;
      }
    }
    if(x0<x1) {
      if(x0>solid_left) solid_left=x0;
      if(x1<solid_right) solid_right=x1;
      if(y<solid_top) solid_top=y;
      solid_bottom=slot==2 ? bottom-1 : y+1;
    }
  }
  if(solid_left<solid_right && solid_top<solid_bottom) {
    mask->solid_is_rect=1;
    mask->solid_rect[0]=(uint16_t)solid_left; mask->solid_rect[1]=(uint16_t)solid_top;
    mask->solid_rect[2]=(uint16_t)solid_right; mask->solid_rect[3]=(uint16_t)solid_bottom;
  }
  return EXR_OK;
}
/* Table exporters often repeat the same slightly rotated clip after each
   restore. Reuse the exact coverage, including its intersection with the
   still-live parent. A cancellation callback must see the normal scanlines. */
static exr_status dense_clip(exr_canvas *c,const exr_vector_polyline *flat,exr_fill_rule rule,
                             exr_clip_mask **out,exr_error *e) {
  int quad=!c->control.cancelled && flat->point_count==4 && flat->contour_count==1 &&
    flat->contours[0].start==0 && flat->contours[0].count==4;
  exr_clip_mask *match=NULL;
  if(quad && c->quad.mask && c->quad.parent==c->clip && c->quad.rule==rule &&
     !memcmp(flat->points,c->quad.points,sizeof(c->quad.points)) && exr_vector_work_fits(&c->work,c->quad.work))
    match=c->quad.mask;
  exr_status status=acquire_mask(c,match,out,e);
  if(status!=EXR_OK) return status;
  if(*out==match) {
    c->work.used+=c->quad.work;
    return EXR_OK;
  }
  size_t before=c->work.used;
  status=mask_fill(c,flat,rule,*out,c->clip,1,e);
  if(status==EXR_OK && quad) {
    c->quad.mask=*out;c->quad.parent=c->clip;c->quad.rule=rule;
    memcpy(c->quad.points,flat->points,sizeof(c->quad.points));
    c->quad.work=c->work.used-before;
  }
  return status;
}
/* Intersect the page clip of a partial tile with the bounds of a clip path.
   Coverage below half a byte is zero, so a thinner edge column is outside. */
static void narrow_page_clip(exr_canvas *c,const exr_vector_polyline *path) {
  double low[2]={INFINITY,INFINITY},high[2]={-INFINITY,-INFINITY};
  const double origin[2]={(double)c->tile_x+c->offset_x,(double)c->tile_y+c->offset_y};
  for(size_t i=0;i<path->point_count;i++) {
    const double p[2]={path->points[i].x,path->points[i].y};
    for(unsigned k=0;k<2;k++) { low[k]=fmin(low[k],p[k]);high[k]=fmax(high[k],p[k]); }
  }
  for(unsigned k=0;k<2;k++) {
    int *first=c->page_clip+k,*last=first+2;
    *first=(int)fmin(*last,fmax(*first,floor(low[k]+1./510)+origin[k]));
    *last=(int)fmax(*first,fmin(*last,ceil(high[k]-1./510)+origin[k]));
  }
}
static exr_status clip_path(exr_canvas *c,const exr_path_segment *segments,size_t count,const double matrix[6],exr_fill_rule rule,int group,exr_error *e) {
  exr_vector_polyline flat={0}; exr_clip_mask *mask=NULL; exr_status status=ready(c,e);
  if(status!=EXR_OK) return status;
  if(rule!=EXR_FILL_NONZERO && rule!=EXR_FILL_EVENODD)
    return finish(c,exr_fail(e,EXR_ARGUMENT,"Invalid clip fill rule"),e);
  { double local[6]; const double *use=shifted(c,matrix,local);
    status=exr_vector_flatten_spare(segments,count,use,.125,&flat,&c->work,&c->control,e,&c->spare_fill); }
  double box[4]; int rectangular=0,full_span=0,identity=0;
  if(status==EXR_OK && !group) {
    if(c->partial_tile) narrow_page_clip(c,&flat);
    double w=c->bitmap.width,h=c->bitmap.height;
    rectangular=exr_vector_rectangle_bounds(&flat,box);
    if(rectangular && flat.point_count==4) {
      full_span=box[0]<1 && box[1]<1 && box[2]>w-1 && box[3]>h-1;
      if(full_span) {
        double width=fmin(fmin(box[2],1)-fmax(box[0],0),fmin(box[2],w)-fmax(box[0],w-1));
        double height=fmin(fmin(box[3],1)-fmax(box[1],0),fmin(box[3],h)-fmax(box[1],h-1));
        identity=width*height*255+.5>=255;
      }
    } else identity=covers_canvas(c,&flat);
  }
  if(identity) {
    if(flat.points || flat.contours) { c->spare_fill=flat; flat=(exr_vector_polyline){0}; }
    exr_vector_polyline_free(&flat); return finish(c,EXR_OK,e);
  }
  if(status==EXR_OK && group) {
    if(!c->group) status=new_mask(c,&c->group,e);
    if(status==EXR_OK) status=mask_fill(c,&flat,rule,c->group,NULL,0,e);
  } else if(status==EXR_OK) {
    if(rectangular && (!c->clip || c->clip->compact_height) &&
       (full_span || (c->bitmap.height>4 && (size_t)c->bitmap.width*c->bitmap.height>=4096)))
      status=rectangle_mask(c,box,full_span && (!c->clip || c->clip->full_span),flat.point_count==5,&mask,e);
    else status=dense_clip(c,&flat,rule,&mask,e);
    if(status==EXR_OK) { unref(c,c->clip); c->clip=mask; mask=NULL; }
  }
  unref(c,mask);
  if(flat.points || flat.contours) { c->spare_fill=flat; flat=(exr_vector_polyline){0}; }
  exr_vector_polyline_free(&flat); return finish(c,status,e);
}
exr_status exr_canvas_clip(exr_canvas *c,const exr_path_segment *segments,size_t count,const double matrix[6],exr_fill_rule rule,exr_error *e) {
  return clip_path(c,segments,count,matrix,rule,0,e);
}
exr_status exr_canvas_union_add(exr_canvas *c,const exr_path_segment *segments,size_t count,const double matrix[6],exr_fill_rule rule,exr_error *e) {
  return clip_path(c,segments,count,matrix,rule,1,e);
}
exr_status exr_canvas_union_commit(exr_canvas *c,exr_error *e) {
  exr_status status=ready(c,e); uint32_t x,y;
  if(status!=EXR_OK) return status;
  if(c->group && c->clip) for(y=0;y<c->bitmap.height;y++) {
    if(!(y&63) && (status=exr_control_cancel(&c->control,e))!=EXR_OK) return finish(c,status,e);
    if(!exr_vector_work(&c->work,c->bitmap.width)) return finish(c,exr_fail(e,EXR_LIMIT,"Canvas clip union work exceeds budget"),e);
    if(c->clip->compact_height && clip_covers_box(c->clip,0,y,c->bitmap.width,y+1)) continue;
    const unsigned char *row=exr_clip_row(c->clip,y);
    for(x=0;x<c->bitmap.width;x++) {
      unsigned char *p=c->group->bitmap.pixels+(size_t)y*c->group->bitmap.stride+x;
      *p=(unsigned char)(((unsigned)*p*row[x]+127)/255);
    }
  }
  if(c->group) { unref(c,c->clip); c->clip=c->group; c->group=NULL; }
  return exr_fail(e,EXR_OK,"");
}
/* An image maps the unit square into local layer coordinates. Use the
   same corner evaluation order as the affine rasterizer. */
static void mark_image(exr_canvas *c,const double m[6]) {
  if(!active_damage(c)) return;
  double left=m[4],right=left,top=m[5],bottom=top;
  for(int i=1;i<4;i++) {
    double x=m[4]+(i&1 ? m[0] : 0)+(i&2 ? m[2] : 0);
    double y=m[5]+(i&1 ? m[1] : 0)+(i&2 ? m[3] : 0);
    left=fmin(left,x);right=fmax(right,x);top=fmin(top,y);bottom=fmax(bottom,y);
  }
  mark_area(c,left,top,right,bottom);
}
/* Sample a cropped tile at the same coordinates as the whole page. Without
   the painter's page matrix, undo the integer translation. */
static const exr_image_grid *image_grid(const exr_canvas *c,const double m[6],exr_image_grid *grid) {
  if(!c->partial_tile || !m) return NULL;
  double x=c->tile_x,y=c->tile_y;
  grid->x=(c->page_matrix ? c->page_matrix[4] : m[4]+x)-c->page_grid[0];
  grid->y=(c->page_matrix ? c->page_matrix[5] : m[5]+y)-c->page_grid[1];
  grid->left=x+c->offset_x-c->page_grid[0];grid->top=y+c->offset_y-c->page_grid[1];
  return grid;
}
exr_status exr_canvas_image_excluding(exr_canvas *c,const exr_image_layer *image,const double matrix[6],
                                     double alpha,const int cover[4],int packed,exr_error *e) {
  const double *use;double local[6];exr_image_grid grid;
  exr_status status=ready(c,e);if(status!=EXR_OK) return status;
  use=shifted(c,matrix,local);
  /* The following Q restores the inherited clip. Any uncertain backdrop or
     clip falls back to the same draw without exclusion. */
  if(cover && (!c->fixed_bitmap || !c->depth || c->saved[c->depth-1] ||
     c->composite || c->soft_mask || c->gray_groups || c->cmyk_groups ||
     c->group || c->group_depth || c->offset_x || c->offset_y || c->bitmap.channels!=4))
    cover=NULL;
  status=exr_vector_texture_blend_inks(&c->bitmap,image,NULL,use,alpha,c->clip,
    c->blend,masked_state(c),cover,packed,image_grid(c,matrix,&grid),&c->work,&c->control,e);
  if(status==EXR_OK) mark_image(c,use);
  return finish(c,status,e);
}
exr_status exr_canvas_image(exr_canvas *c,const exr_image_layer *image,const double matrix[6],double alpha,exr_error *e) {
  return exr_canvas_image_excluding(c,image,matrix,alpha,NULL,0,e);
}
exr_status exr_canvas_image_cmyk(exr_canvas *c,const exr_image_layer *image,const exr_bitmap *inks,const double matrix[6],double alpha,exr_error *e) {
  const double *use;double local[6];exr_image_grid grid;exr_status status=ready(c,e);if(status!=EXR_OK) return status;
  if(!inks) return finish(c,exr_fail(e,EXR_ARGUMENT,"Missing native CMYK image samples"),e);
  use=shifted(c,matrix,local);
  status=exr_vector_texture_blend_inks(&c->bitmap,image,inks,use,alpha,c->clip,
    c->blend,paint_state(c),NULL,0,image_grid(c,matrix,&grid),&c->work,&c->control,e);
  if(status==EXR_OK) mark_image(c,use);
  return finish(c,status,e);
}
exr_status exr_tile_sample(void *context,double x,double y,unsigned space,double color[4],
                           double *shape,double *opacity,exr_error *e) {
  const exr_tile_source *t=context;
  double a=0,rgb[3]={0};
  if(!exr_vector_work(t->work,t->nx*t->ny))
    return exr_fail(e,EXR_LIMIT,"PDF pattern sampling work limit");
  /* A step need not equal the cell extent. The positive remainder also
     handles mirrored matrices, negative steps and nonzero BBox origins. */
  double u=fmod(x-t->x,t->dx),v=fmod(y-t->y,t->dy);
  if(u<0) u+=t->dx;
  if(v<0) v+=t->dy;
  for(unsigned j=0;j<t->live_ny;j++) {
    double sy=v+j*t->dy;
    if(!(sy<t->height)) break;
    unsigned iy=(unsigned)fmin(t->cell.height-1,sy/t->height*t->cell.height);
    for(unsigned i=0;i<t->live_nx;i++) {
      double sx=u+i*t->dx;
      if(!(sx<t->width)) break;
      unsigned ix=(unsigned)fmin(t->cell.width-1,sx/t->width*t->cell.width);
      const unsigned char *p=t->cell.pixels+iy*t->cell.stride+ix*4;
      double alpha=p[3]/255.;
      for(unsigned k=0;k<3;k++) rgb[k]=rgb[k]*(1-alpha)+(p[k]/255.)*alpha;
      a=a*(1-alpha)+alpha;
    }
  }
  *shape=a;*opacity=1;
  if(!a) return EXR_OK;
  for(unsigned k=0;k<3;k++) rgb[k]=t->tint ? t->tint[k] : fmin(1,rgb[k]/a);
  if(space==EXR_GROUP_CMYK) {
    if(!exr_vector_work(t->work,exr_icc_cost(t->profile)))
      return exr_fail(e,EXR_LIMIT,"PDF pattern conversion work limit");
    exr_device_cmyk_from_rgb(t->profile,rgb,color);
  } else memcpy(color,rgb,sizeof(rgb));
  return EXR_OK;
}
/* With integral steps and a bounded quotient the product of a cell
   number and its step is exact. Preserve the general fmod path outside
   that range, including inputs at a rounded quotient boundary. */
static double tile_phase(double x,double step,double reciprocal) {
  double phase;
  if(reciprocal && fabs(x)<1073741824.) {
    phase=x-(int)(x*reciprocal)*step;
    if(fabs(phase)>=step || (phase<0 && x>0) || (phase>0 && x<0)) phase=fmod(x,step);
  } else phase=fmod(x,step);
  return phase<0 ? phase+step : phase;
}
/* For small non-overlapping cells, use wrapping increments of a
   whole turn to advance both phases. The low 32 bits guard the sum
   along a scanline. Multiplying the high word by a 12.20 pitch gives
   a texel coordinate with 52 fractional bits. */
typedef struct {
  double map[3];
  uint64_t tap[4],step,origin;
  uint32_t pitch;
} tile_axis;
static uint64_t tile_turn(double value) {
  return (uint64_t)((value-floor(value))*4503599627370496.)<<12;
}
typedef struct {
  tile_axis axis[2];
  unsigned char solid[4096],tint[4];
} tile_interiors;
static int tile_setup(tile_interiors *s,const exr_tile_source *t,const double inv[6],const exr_canvas *c) {
  unsigned w=t->cell.width,h=t->cell.height;
  double mx=fabs((double)c->offset_x)+c->bitmap.width,my=fabs((double)c->offset_y)+c->bitmap.height;
  if((size_t)w*h>sizeof(s->solid) || (size_t)w*h*8>(size_t)c->bitmap.width*c->bitmap.height) return 0;
  for(unsigned k=0;k<2;k++) {
    double d=k ? t->dy : t->dx,origin=k ? t->y : t->x;
    double scale=k ? h/t->height : w/t->width;
    tile_axis *axis=s->axis+k;
    double *v=axis->map;
    double bound=fabs(inv[k])*mx+fabs(inv[k+2])*my+fabs(inv[k+4])+fabs(origin)+d;
    if(!(scale>0 && d>=1e-6 && d<=1e6 && bound*scale<1e8 && d*scale<4095 &&
         (fabs(inv[k])+fabs(inv[k+2]))*scale<3.9375)) return 0;
    v[0]=inv[k]/d;v[1]=inv[k+2]/d;v[2]=(inv[k+4]-origin)/d;
    axis->pitch=(uint32_t)(d*scale*1048576+.5);
    axis->step=tile_turn(v[0]);
    for(unsigned j=0;j<4;j++)
      axis->tap[j]=tile_turn((j&1 ? .25 : -.25)*v[0]+(j&2 ? .25 : -.25)*v[1]);
  }
  if(t->tint) {
    for(unsigned k=0;k<3;k++) s->tint[k]=(unsigned char)(t->tint[k]*255+.5);
    s->tint[3]=255;
  }
  for(unsigned y=0;y<h;y++) for(unsigned x=0;x<w;x++) {
    unsigned char *flag=s->solid+y*w+x;
    const unsigned char *p=t->cell.pixels+y*t->cell.stride+x*4;
    *flag=0;
    if(!x || !y || x+1==w || y+1==h || (p[3] && p[3]!=255)) continue;
    *flag=p[3] ? 2 : 1;
    for(unsigned j=y-1;j<=y+1 && *flag;j++) {
      const unsigned char *q=t->cell.pixels+j*t->cell.stride+(x-1)*4;
      for(unsigned i=0;i<3;i++,q+=4)
        if(p[3]!=q[3] || (p[3] && !t->tint && memcmp(p,q,4))) { *flag=0;break; }
    }
  }
  return 1;
}
static int tile_mix(const exr_tile_source *t,const unsigned char *samples[4],
                    unsigned char *dst,double colors[4],double *alpha) {
  if(!(samples[0][3] | samples[1][3] | samples[2][3] | samples[3][3])) return 0;
  if(samples[0][3]==255 && !memcmp(samples[0],samples[1],4) &&
     !memcmp(samples[0],samples[2],4) && !memcmp(samples[0],samples[3],4)) {
    if(!t->tint) memcpy(dst,samples[0],4);
    else {
      for(unsigned k=0;k<3;k++) dst[k]=(unsigned char)(t->tint[k]*255+.5);
      dst[3]=255;
    }
    return 0;
  }
  /* For normal paint over a clear pixel the straight RGB bytes
     already are the result. Accumulate integer alpha-weighted channels.
     An exact half can round either way in the original float sequence,
     so leave those channels to the general calculation. */
  if(!dst[3]) {
    unsigned weight=0,rgb[3]={0};double a=0;
    for(unsigned i=0;i<4;i++) {
      const unsigned char *p=samples[i];
      weight+=p[3];a+=p[3]/255.;
      if(!t->tint) for(unsigned k=0;k<3;k++) rgb[k]+=p[k]*p[3];
    }
    unsigned opacity=(unsigned)(a*(255./4)+.5);
    if(!opacity) return 0;
    unsigned char pixel[4];
    for(unsigned k=0;k<3;k++) {
      if(t->tint) {
        double c=t->tint[k]*255+.5;
        if(fabs(c-floor(c+.5))<1e-8) goto precise;
        pixel[k]=(unsigned char)c;
      } else {
        unsigned value=(rgb[k]+weight/2)/weight;
        if(2*rgb[k]+weight==2*weight*value) goto precise;
        pixel[k]=(unsigned char)value;
      }
    }
    pixel[3]=(unsigned char)opacity;
    memcpy(dst,pixel,4);return 0;
  }
precise:
  /* Preserve the original order of premultiplication at cell edges. */
  for(unsigned i=0;i<4;i++) if(samples[i][3]) {
    double a=samples[i][3]/255.;
    for(unsigned k=0;k<3;k++) {
      double value=t->tint ? t->tint[k] : fmin(1,(samples[i][k]/255.*a)/a);
      colors[k]+=a*value;
    }
    *alpha+=a;
  }
  for(unsigned k=0;k<3;k++) colors[k]/=*alpha;
  *alpha*=.25;
  return 1;
}
static int tile_pixel(const exr_tile_source *t,const double inv[6],double rx,double ry,
                      double x,double y,unsigned char *dst,double colors[4],double *alpha) {
  static const unsigned char empty[4]={0};
  const unsigned char *samples[4];
  for(unsigned i=0;i<4;i++) {
    double px=x+(i&1 ? .5 : 0),py=y+(i&2 ? .5 : 0);
    double u=inv[0]*px+inv[2]*py+inv[4]-t->x,v=inv[1]*px+inv[3]*py+inv[5]-t->y;
    if(!isfinite(u) || !isfinite(v)) return -1;
    u=tile_phase(u,t->dx,rx);v=tile_phase(v,t->dy,ry);
    if(u>=t->width || v>=t->height) samples[i]=empty;
    else {
      unsigned ix=(unsigned)(u/t->width*t->cell.width),iy=(unsigned)(v/t->height*t->cell.height);
      if(ix>=t->cell.width) ix=t->cell.width-1;
      if(iy>=t->cell.height) iy=t->cell.height-1;
      samples[i]=t->cell.pixels+(size_t)iy*t->cell.stride+ix*4;
    }
  }
  return tile_mix(t,samples,dst,colors,alpha);
}
static int tile_fixed(const tile_interiors *s,const exr_tile_source *t,unsigned x,
                      unsigned char *dst,double colors[4],double *alpha) {
  static const unsigned char empty[4]={0};
  const tile_axis *a=s->axis,*b=s->axis+1;
  uint64_t u=a->origin+x*a->step,v=b->origin+x*b->step;
  unsigned ix=(unsigned)(((u>>32)*a->pitch)>>52),iy=(unsigned)(((v>>32)*b->pitch)>>52);
  if(ix<t->cell.width && iy<t->cell.height) {
    unsigned flag=s->solid[iy*t->cell.width+ix];
    if(flag==2) memcpy(dst,t->tint ? s->tint : t->cell.pixels+iy*t->cell.stride+ix*4,4);
    if(flag) return 0;
  } else if((ix>t->cell.width && ix+2<=(a->pitch>>20)) ||
            (iy>t->cell.height && iy+2<=(b->pitch>>20))) return 0;
  /* The footprint is under 63/64 texel in either axis. For mixed
     cells, keep the original evaluation within 1/32768 texel of a
     sample boundary or phase wrap. This covers pitch rounding, the
     truncated low word, and transform error under the setup bounds. */
  const uint64_t one=UINT64_C(1)<<52,guard=one>>15;
  const unsigned char *samples[4];
  for(unsigned j=0;j<4;j++) {
    uint64_t p=((u+a->tap[j])>>32)*a->pitch,q=((v+b->tap[j])>>32)*b->pitch;
    if(((p-guard)&(one-1))>=one-2*guard || ((q-guard)&(one-1))>=one-2*guard ||
       p>=((uint64_t)a->pitch<<32)-guard || q>=((uint64_t)b->pitch<<32)-guard) return -1;
    unsigned col=(unsigned)(p>>52),row=(unsigned)(q>>52);
    samples[j]=col<t->cell.width && row<t->cell.height ?
      t->cell.pixels+(size_t)row*t->cell.stride+col*4 : empty;
  }
  return tile_mix(t,samples,dst,colors,alpha);
}
/* Quantize shallow display gradients with an 8x8 Bayer screen. All three
   channels share a threshold so a neutral ramp stays neutral. The phase
   belongs to page pixels, independent of the current tile or group. */
static double gradient_threshold(unsigned x,unsigned y) {
  unsigned a=x^y;
  unsigned rank=((a&1)<<5)|((x&1)<<4)|((a&2)<<2)|((x&2)<<1)|((a&4)>>1)|((x&4)>>2);
  return (rank+.5)/64;
}
/* Prove that every quarter-pixel tap is beyond the same endpoint.
   For horizontal or vertical axes test only the varying coordinate.
   For concentric circles one separating direction puts the entire
   footprint outside both disks, including the segment between corners.
   Besides the two coordinates try the normal of the scanline, which
   separates a skewed row that passes beside the disks. */
static int gradient_exterior(const exr_shading_paint_source *s,const double inv[6],
                             double x0,double x1,double y0) {
  const double *p=s->coords;
  double r;
  if(s->type==2) {
    if(s->axial_scale>1e54 || (p[0]!=p[2] && p[1]!=p[3])) return 0;
    r=fabs(p[2]-p[0])+fabs(p[3]-p[1]);
  } else if(s->type==3 && p[0]==p[3] && p[1]==p[4]) {
    r=fmax(p[2],p[5]);
    if(fabs(p[5]-p[2])<.25*r) return 0;
  } else return 0;
  if(!(r>=1e-50 && r<=1e50)) return 0;
  /* Bound both coordinates even when only one separates. The affine
     sums and normalized differences each round fewer than 16 operations
     on terms bounded by 4097*r in source units (error below 1e-10*r).
     Outside the larger disk the discriminant adds like-signed terms,
     and the radius change is at least r/4. Leave 1e-6*r for both the
     projection and the stable root tests, including fused rounding. */
  int outside=0;
  for(unsigned k=0;k<2;k++) {
    double a=inv[k]*x0,b=inv[k]*x1,c=inv[k+2]*y0,d=inv[k+2]*(y0+.5);
    if(fmax(fabs(a),fabs(b))+fmax(fabs(c),fabs(d))+fabs(inv[k+4])+fabs(p[k])>4096*r) return 0;
    if(s->type==2 && p[k]==p[k+2]) continue;
    double lo=fmin(a,b)+fmin(c,d)+inv[k+4]-p[k];
    double hi=fmax(a,b)+fmax(c,d)+inv[k+4]-p[k];
    if(lo>1.000001*r || hi< -1.000001*r) outside=1;
  }
  if(!outside && s->type==3) {
    double n=hypot(inv[0],inv[1]);
    if(n>0) {
      double ux=inv[1]/n,uy=-inv[0]/n;
      double step=ux*inv[2]+uy*inv[3],base=ux*(inv[4]-p[0])+uy*(inv[5]-p[1]);
      double a=step*y0+base,b=step*(y0+.5)+base;
      outside=fmin(a,b)>1.000001*r || fmax(a,b)< -1.000001*r;
    }
  }
  return outside;
}
static uint32_t paint_rgb(const double colors[4],double threshold) {
  uint32_t color=0;
  for(unsigned k=0;k<3;k++) color|=(uint32_t)fmin(255,floor(colors[k]*255+threshold))<<(24-8*k);
  return color;
}
typedef struct {
  uint32_t color;
  unsigned char rgba[4];
  float group[5];
} axial_pixel;
static void axial_palette(axial_pixel *row,const double colors[4],const double *threshold,unsigned mask) {
  for(unsigned i=0;i<=mask;i++) {
    row[i].color=paint_rgb(colors,threshold[i]);
    for(unsigned k=0;k<3;k++) {
      row[i].rgba[k]=(unsigned char)(row[i].color>>(24-8*k));
      row[i].group[k]=(float)(row[i].rgba[k]/255.);
    }
    row[i].rgba[3]=255;
    row[i].group[3]=row[i].group[4]=1;
  }
}
static int axial_columns_in_scale(double multiplier,double translation,int offset,unsigned x,double scale) {
  double px0=(double)x+offset+.25,px1=px0+.5;
  return fabs(multiplier*px0+translation)<=scale && fabs(multiplier*px1+translation)<=scale;
}
/* When a ramp varies only between rows, changing the normalization
   within a row only perturbs the parameter through rounding.
   Skip per-column renormalization when that bound cannot cross a colour-byte
   quantization boundary on this row. */
static int axial_row_scale_safe(const exr_shading_paint_source *axial,double v0,double v1,
                                double u_max,const double colors[4],unsigned dither,int turned) {
  const unsigned samples=EXR_GRADIENT_SLOTS;
  double s=axial->axial_scale,ratio,max_dc[3]={0,0,0};
  if(u_max<=s) return 1;
  if(!isfinite(u_max) || s<=0 || axial->axial_length<=0 || !axial->rgb || u_max/s>1e6) return 0;
  ratio=u_max/s;
  for(unsigned sy=0;sy<2;sy++) {
    double v=sy ? v1 : v0;
    double origin=turned ? axial->axial_x : axial->axial_y;
    double direction=turned ? axial->axial_ux : axial->axial_uy;
    double t=((v/s-origin)*direction)/axial->axial_length;
    double dt,u_t,frac,du;unsigned idx;
    if(!isfinite(t)) return 0;
    /* For a quarter turn even the first sample can be outside the
       original scale. Allow error in both the seed and the later taps. */
    dt=(turned ? 128.0 : 64.0)*DBL_EPSILON*ratio/axial->axial_length*(1.0+fabs(t));
    if(dt>=1e-6) return 0;
    if(t<=-dt) { if(axial->extend0) continue; return 0; }
    if(t>=1.0+dt) { if(axial->extend1) continue; return 0; }
    if(t<=dt || t>=1.0-dt) return 0;
    u_t=t*(samples-1u);idx=(unsigned)u_t;frac=u_t-idx;
    if(idx>=samples-1u) { idx=samples-2u;frac=1.0; }
    du=dt*(samples-1u);
    for(unsigned k=0;k<3;k++) {
      double slope=fabs(axial->rgb[(idx+1u)*3u+k]-axial->rgb[idx*3u+k]);
      if(frac<=du*4.0 && idx>0) {
        double prev=fabs(axial->rgb[idx*3u+k]-axial->rgb[(idx-1u)*3u+k]);
        if(prev>slope) slope=prev;
      }
      if(frac>=1.0-du*4.0 && idx+2u<samples) {
        double next=fabs(axial->rgb[(idx+2u)*3u+k]-axial->rgb[(idx+1u)*3u+k]);
        if(next>slope) slope=next;
      }
      max_dc[k]+=0.5*slope*du;
    }
  }
  for(unsigned k=0;k<3;k++) {
    /* With ordered dithering, any of the 64 thresholds can occur. */
    double steps=dither ? 64 : 1;
    double scaled=colors[k]*255.0*steps+0.5;
    double dist=fabs(scaled-floor(scaled+0.5))/steps;
    double margin=fmax(1e-7,255.0*max_dc[k]*16.0);
    if(!(dist>margin)) return 0;
  }
  return 1;
}
/* A quarter turn makes u constant per subrow. Check the actual endpoints
   for equal y before rescaling, since normalization can hide a small
   difference. A short budget must still fail at the original subpixel. */
static int quarter_row_safe(const exr_shading_paint_source *axial,const double inv[6],
                            double py,int offset,unsigned first,unsigned last,
                            const double colors[4],unsigned dither) {
  double s=axial->axial_scale;
  if(first>=last || inv[0] || inv[3] || axial->axial_uy || axial->coords[1]!=axial->coords[3] ||
     axial->radial || !axial->unit_rgb || !(s>=1e-100 && s<=1e100) ||
     !exr_vector_work_fits(axial->work,4*(size_t)(last-first-1))) return 0;
  double u0=inv[2]*py+inv[4],u1=inv[2]*(py+.5)+inv[4];
  double v0=inv[1]*((double)first+offset+.25)+inv[5];
  double v1=inv[1]*((double)last+offset-.25)+inv[5];
  if(!(fabs(u0)<=s && fabs(u1)<=s && isfinite(v0) && isfinite(v1))) return 0;
  return axial_row_scale_safe(axial,u0,u1,fmax(fabs(v0),fabs(v1)),colors,dither,1);
}
/* For a disk (zero inner radius, common center), an affine sample
   parallelogram lies inside iff its extreme corners do. Keep a margin
   for transform and quadratic roundoff and avoid large cancellation. */
static int flat_disk_row(const double *coords,const double *inv,double x0,double x1,double y0) {
  double r=coords[5],mx=fmax(fabs(x0),fabs(x1)),my=fmax(fabs(y0),fabs(y0+.5));
  if(coords[0]!=coords[3] || coords[1]!=coords[4] || coords[2]!=0 || !(r>=1e-50 && r<=1e50)) return 0;
  for(unsigned k=0;k<2;k++)
    if(fabs(inv[k])*mx+fabs(inv[k+2])*my+fabs(inv[k+4])+fabs(coords[k])>1024*r) return 0;
  for(unsigned i=0;i<4;i++) {
    double x=(i&1) ? x1 : x0,y=y0+(i>>1)*.5;
    double dx=(inv[0]*x+inv[2]*y+inv[4]-coords[0])/r;
    double dy=(inv[1]*x+inv[3]*y+inv[5]-coords[1])/r;
    if(!(dx*dx+dy*dy<.999999)) return 0;
  }
  return 1;
}
exr_status exr_canvas_paint_axis(exr_canvas *c,const exr_paint_source *input,const double transform[6],
                                  double alpha,const exr_shading_paint_source *filtered,exr_error *e) {
  const double identity[6]={1,0,0,1,0,0},*m=transform ? transform : identity;double inv[6],det,scale=0;
  exr_paint_source source;exr_composite_state *state;size_t cost;unsigned components,space;exr_error local={0};exr_status status;
  unsigned axial_right=0;
  if(!e) e=&local;
  status=ready(c,e);if(status!=EXR_OK) return status;
  if(!input || input->struct_size<sizeof(source) || input->struct_size>4096 || !isfinite(alpha) || alpha<0 || alpha>1)
    return finish(c,exr_fail(e,EXR_ARGUMENT,"Invalid paint source size or alpha"),e);
  for(size_t i=sizeof(source);i<input->struct_size;i++) if(((const unsigned char *)input)[i])
    return finish(c,exr_fail(e,EXR_ARGUMENT,"Unsupported paint source extension"),e);
  source=*input;if(!source.sample) return finish(c,exr_fail(e,EXR_ARGUMENT,"Missing paint source sampler"),e);
  for(unsigned k=0;k<6;k++) if(!isfinite(m[k]) || fabs(m[k])>1e7) return finish(c,exr_fail(e,EXR_ARGUMENT,"Invalid paint source transform"),e);
  mark_area(c,0,0,c->bitmap.width,c->bitmap.height);
  /* masked_state expands a shared private plane before any row writes. */
  int same_inks=c->composite && c->composite->repeated_ink_rows;
  state=masked_state(c);
  for(unsigned k=0;k<4;k++) scale=fmax(scale,fabs(m[k]));
  if(!scale) return finish(c,EXR_OK,e);
  det=(m[0]/scale)*(m[3]/scale)-(m[1]/scale)*(m[2]/scale);
  if(!det || (!alpha && (!state || !(state->knockout || state->shape) || (state->alpha_flags&EXR_ALPHA_CONSTANT_SHAPE)))) return EXR_OK;
  inv[0]=(m[3]/scale)/det/scale;inv[1]=-(m[1]/scale)/det/scale;
  inv[2]=-(m[2]/scale)/det/scale;inv[3]=(m[0]/scale)/det/scale;
  inv[4]=-(inv[0]*m[4]+inv[2]*m[5]);inv[5]=-(inv[1]*m[4]+inv[3]*m[5]);
  for(unsigned k=0;k<6;k++) if(!isfinite(inv[k])) return finish(c,exr_fail(e,EXR_LIMIT,"Paint source inverse exceeds precision"),e);
  space=c->cmyk_groups ? EXR_GROUP_CMYK : EXR_GROUP_RGB;components=c->cmyk_groups ? 4 : 3;
  const exr_shading_paint_source *axial=source.sample==exr_axial_shading_sample ? source.context : NULL;
  /* For a horizontal axis the four samples, including any missed ends,
     repeat vertically. Equal private ink backdrops then give identical
     six-float results. Require a full-height dirty range so copying the
     result never changes the bounds charged at group commit. */
  int ink_rows=space==EXR_GROUP_CMYK && axial && axial->type==2 && axial->inks &&
    axial->axial_length>0 && !inv[1] && !inv[2] && !axial->axial_uy && axial->coords[1]==axial->coords[3] &&
    state && state->isolated && state->cmyk_pixels && !state->pixels && !state->shape &&
    !state->knockout && !state->soft_mask && !state->top && state->bottom==c->bitmap.height;
  const exr_shading_paint_source *axis=ink_rows ? axial : filtered;
  /* A pointwise colour filter leaves a fully extended axis invariant
     along its perpendicular. Require that direction to be parallel to
     the device's columns. Filtered RGB needs an opaque overwrite. */
  int perpendicular=ink_rows ? 1 : -1;
  if(filtered && filtered->type==2 && filtered->axial_length>0 && filtered->extend0 && filtered->extend1 &&
     !state && alpha==1 && c->bitmap.channels==4 && space==EXR_GROUP_RGB && c->blend==EXR_BLEND_NORMAL) {
    if(!inv[1] && !inv[2] && filtered->coords[1]==filtered->coords[3]) perpendicular=1;
    else if(!inv[0] && !inv[3] && filtered->coords[0]==filtered->coords[2]) perpendicular=0;
  }
  unsigned next_row=0,prior_first=0,prior_last=0;
  const exr_tile_source *tile=source.sample==exr_tile_sample ? source.context : NULL;
  if(tile && (tile->nx!=1 || tile->ny!=1 || state || alpha!=1 || c->bitmap.channels!=4 ||
              space!=EXR_GROUP_RGB || c->blend!=EXR_BLEND_NORMAL)) tile=NULL;
  double rx=tile && tile->dx>=1 && tile->dx<=1048576 && tile->dx==floor(tile->dx) ? 1/tile->dx : 0;
  double ry=tile && tile->dy>=1 && tile->dy<=1048576 && tile->dy==floor(tile->dy) ? 1/tile->dy : 0;
  tile_interiors interiors;
  int uniform=tile && tile_setup(&interiors,tile,inv,c);
  exr_gradient_steps steps={0};
  if(axial && axial->rgb_setup && !state && alpha==1 && c->bitmap.channels==4 &&
     space==EXR_GROUP_RGB && c->blend==EXR_BLEND_NORMAL)
    axial->rgb_setup(source.context,inv,fabs((double)c->offset_x)+c->bitmap.width,
                     fabs((double)c->offset_y)+c->bitmap.height,&steps);
  unsigned phase_mask=0;
  if(axial && c->fixed_bitmap && space==EXR_GROUP_RGB && axial->axial_length>0) {
    /* Banding is visible when a full-range ramp spans more pixels than
       the 255 intervals available in an 8-bit component. Measure along
       the normal to the colour bands, including scale, rotation and skew. */
    double dx=inv[0]*axial->axial_ux+inv[1]*axial->axial_uy;
    double dy=inv[2]*axial->axial_ux+inv[3]*axial->axial_uy;
    if(255*hypot(dx,dy)<axial->axial_length*axial->axial_scale) phase_mask=7;
  }
  cost=32+(state ? 20+state->depth*4 : 0)+(c->blend==EXR_BLEND_NORMAL ? 16 : c->blend<EXR_BLEND_HUE ? 40 : 80);
  unsigned top=0,bottom=c->bitmap.height;
  if(c->clip && !c->control.cancelled) { top=c->clip->dirty_top;bottom=c->clip->dirty_bottom; }
  for(unsigned y=top;y<bottom;y++) {
    const unsigned char *clip_row=NULL;
    double threshold[8]={.5};
    if(phase_mask) for(unsigned i=0;i<8;i++)
      threshold[i]=gradient_threshold(i+c->tile_x+c->offset_x,y+c->tile_y+c->offset_y);
    unsigned first=0,last=c->bitmap.width;size_t active=c->bitmap.width;
    status=exr_control_cancel(&c->control,e);if(status!=EXR_OK) return finish(c,status,e);
    if(c->clip) {
      if(y<c->clip->dirty_top || y>=c->clip->dirty_bottom) continue;
      clip_row=exr_clip_row(c->clip,y);
      first=c->clip->dirty_left;last=c->clip->dirty_right;
      if(first>=last) continue;
      if(!exr_vector_work(&c->work,last-first)) return finish(c,exr_fail(e,EXR_LIMIT,"Paint source clip scan exceeds work budget"),e);
      while(first<last && !clip_row[first]) first++;
      if(first>=last) continue;
      while(!clip_row[last-1]) last--;
      active=last-first;
      if(clip_covers_box(c->clip,first,y,last,y+1)) clip_row=NULL;
      else if(!c->clip->compact_height && memchr(clip_row+first,0,active)) {
        active=0;
        for(unsigned x=first;x<last;x++) active+=clip_row[x]!=0;
      }
    }
    if(!exr_vector_work(&c->work,active*cost+(c->clip ? last-first : 0))) return finish(c,exr_fail(e,EXR_LIMIT,"Paint source work budget exceeded"),e);
    if(perpendicular>=0 && !clip_row) {
      /* Outside the original normalization range, the other coordinate
         can change rounding even on an axis-aligned gradient. Reuse the
         completed row only while both sample rows stay within range. */
      double py=(double)y+c->offset_y+.25;
      double step=inv[2+perpendicular],origin=inv[4+perpendicular];
      /* The generic transform may fuse a different multiply-add. */
      double bound=fabs(step)*fmax(fabs(py),fabs(py+.5))+fabs(origin);
      double safe=axis->axial_scale-(8*DBL_EPSILON*bound+DBL_MIN);
      if(fabs(step*py+origin)<safe && fabs(step*(py+.5)+origin)<safe) {
        int repeat=y==next_row && first==prior_first && last==prior_last;
        next_row=y+1;prior_first=first;prior_last=last;
        /* Keep the four original sample charges. A short budget must
           fail at the same pixel through the ordinary sampler below. */
        if(ink_rows) {
          size_t stride=(size_t)c->bitmap.width*6,bytes=active*6*sizeof(float);
          float *row=state->cmyk_pixels+(size_t)y*stride+6*first;
          /* Compare before overwriting either backdrop. In particular,
             a cancellation callback disables rectangle row sharing. */
          if(!same_inks && y+1<bottom && memcmp(row,row+stride,bytes)) next_row=0;
          if(repeat && exr_vector_work(axis->work,4*active)) {
            memcpy(row,row-stride,bytes);
            continue;
          }
        } else if(repeat && exr_vector_work(filtered->work,4*active)) {
          unsigned char *row=c->bitmap.pixels+(size_t)y*c->bitmap.stride+4*first;
          memcpy(row,row-c->bitmap.stride,4*active);
          continue;
        }
      }
    }
    if(axial) {
      if(axial->type==2 && axial->axial_length>0 && !(space==EXR_GROUP_CMYK && !axial->inks) &&
         ((!inv[1] && !axial->axial_ux) || (!inv[0] && !axial->axial_uy))) {
        double py0=(double)y+c->offset_y+.25,py1=py0+.5,s=axial->axial_scale;
        double v_row0=inv[3]*py0+inv[5],v_row1=inv[3]*py1+inv[5];
        int aligned=!inv[1] && !inv[2] && !axial->axial_ux;
        int v_ok=aligned && fabs(v_row0)<=s && fabs(v_row1)<=s;
        double u_max=aligned && first<last ? fmax(fabs(inv[0]*((double)first+c->offset_x+.25)+inv[4]),
                                                  fabs(inv[0]*((double)(last-1)+c->offset_x+.75)+inv[4])) : INFINITY;
        int fast_group=space!=EXR_GROUP_CMYK && state && state->pixels && !state->cmyk_pixels &&
          !state->knockout && !state->shape && !state->soft_mask && !state->gray &&
          c->blend==EXR_BLEND_NORMAL && c->bitmap.channels==4;
        int fast_mask=space!=EXR_GROUP_CMYK && state && !state->pixels && !state->cmyk_pixels &&
          !state->knockout && !state->shape && state->soft_mask && !state->gray &&
          c->blend==EXR_BLEND_NORMAL && c->bitmap.channels==4 && (size_t)y<state->soft_mask_height;
        int fast_opaque=space!=EXR_GROUP_CMYK && !state &&
          c->blend==EXR_BLEND_NORMAL && c->bitmap.channels==4;
        double in_colors[4]={0},in_alpha=0,in_shape=0;int have_in=0,row_scale_safe=0;
        axial_pixel row[8];
        for(unsigned x=first;x<last;x++) {
          unsigned coverage=clip_row ? clip_row[x] : 255;
          double px0=(double)x+c->offset_x+.25,px1=px0+.5;
          int in_scale;
          double colors[4]={0},row_alpha,row_shape,object_alpha,object_shape;uint32_t pixel_color=0;
          if(!coverage) continue;
          if(row_scale_safe) in_scale=1;
          else if(aligned) {
            in_scale=v_ok && fabs(inv[0]*px0+inv[4])<=s && fabs(inv[0]*px1+inv[4])<=s;
          } else {
            double u00=inv[0]*px0+inv[2]*py0+inv[4],v00=inv[1]*px0+v_row0;
            double u10=inv[0]*px1+inv[2]*py0+inv[4],v10=inv[1]*px1+v_row0;
            double u01=inv[0]*px0+inv[2]*py1+inv[4],v01=inv[1]*px0+v_row1;
            double u11=inv[0]*px1+inv[2]*py1+inv[4],v11=inv[1]*px1+v_row1;
            in_scale=fabs(u00)<=s && fabs(v00)<=s && fabs(u10)<=s && fabs(v10)<=s &&
                     fabs(u01)<=s && fabs(v01)<=s && fabs(u11)<=s && fabs(v11)<=s;
          }
          /* The aligned column transform is monotone and independent of y.
             When row_scale_safe holds, out-of-scale columns cannot change the
             quantized row colour; otherwise stop at axial_right. */
          if((aligned || row_scale_safe) && in_scale && have_in && coverage==255 && in_alpha*alpha==1 &&
             (((fast_group || fast_opaque) && in_shape==1) ||
              (fast_mask && in_shape>0 && (size_t)x<state->soft_mask_width))) {
            exr_raster_work budget=*axial->work;unsigned end;int over=0;
            unsigned limit=(fast_group || fast_opaque) ? last : (unsigned)(state->soft_mask_width<last ? state->soft_mask_width : last);
            if(!row_scale_safe) {
              if(!axial_right) {
                unsigned lo=x+1,hi=c->bitmap.width;
                while(lo<hi) {
                  unsigned middle=lo+(hi-lo)/2;
                  if(axial_columns_in_scale(inv[0],inv[4],c->offset_x,middle,s)) lo=middle+1;
                  else hi=middle;
                }
                axial_right=lo;
              }
              if(limit>axial_right) limit=axial_right;
            }
            end=limit;
            if(clip_row && c->clip->compact_height && c->clip->solid_is_rect &&
               y>=c->clip->solid_rect[1] && y<c->clip->solid_rect[3] &&
               x>=c->clip->solid_rect[0] && x<c->clip->solid_rect[2]) {
              if(end>c->clip->solid_rect[2]) end=c->clip->solid_rect[2];
            } else if(clip_row) {
              end=x+1;
              while(limit-end>=sizeof(uint64_t)) {
                uint64_t coverage_word;
                memcpy(&coverage_word,clip_row+end,sizeof(coverage_word));
                if(coverage_word!=UINT64_MAX) break;
                end+=sizeof(coverage_word);
              }
              while(end<limit && clip_row[end]==255) end++;
            }
            if(!exr_vector_work(&budget,(size_t)(end-x)*4)) {
              /* Preserve the prefix writes and the original failure point. */
              unsigned bound=end;
              end=x;
              while(end<bound && exr_vector_work(&budget,4)) end++;
              over=1;
            }
            if(fast_group) {
              float *q=state->pixels+((size_t)y*c->bitmap.width+x)*5;
              unsigned char *p=c->bitmap.pixels+(size_t)y*c->bitmap.stride+(size_t)x*4;
              for(unsigned i=x;i<end;i++,q+=5,p+=4) {
                const axial_pixel *v=&row[i&phase_mask];
                memcpy(q,v->group,sizeof(v->group));memcpy(p,v->rgba,4);
              }
              if(end>x) {
                if(x<state->left) state->left=x;
                if(y<state->top) state->top=y;
                if(end>state->right) state->right=end;
                if(y>=state->bottom) state->bottom=y+1;
              }
            } else if(fast_opaque) {
              unsigned char *p=c->bitmap.pixels+(size_t)y*c->bitmap.stride+(size_t)x*4;
              for(unsigned i=x;i<end;i++,p+=4) memcpy(p,row[i&phase_mask].rgba,4);
            } else {
              exr_bitmap target=c->bitmap;
              const unsigned char *mask_row=state->soft_mask+(size_t)y*state->soft_mask_width;
              for(unsigned i=x;i<end;i++) if(mask_row[i]) exr_pixel(&target,(int)i,(int)y,row[i&phase_mask].color|mask_row[i],255);
            }
            *axial->work=budget;
            if(over) return finish(c,exr_fail(e,EXR_LIMIT,"PDF shading scan exceeds work budget"),e);
            x=end-1;continue;
          }
          if(in_scale && have_in) {
            const axial_pixel *v=&row[x&phase_mask];
            if(!exr_vector_work(axial->work,4)) return finish(c,exr_fail(e,EXR_LIMIT,"PDF shading scan exceeds work budget"),e);
            if(fast_group && coverage==255 && in_alpha*alpha==1 && in_shape==1) {
              float *q=state->pixels+((size_t)y*c->bitmap.width+x)*5;
              unsigned char *p=c->bitmap.pixels+(size_t)y*c->bitmap.stride+x*4;
              memcpy(q,v->group,sizeof(v->group));memcpy(p,v->rgba,4);
              if(x<state->left) state->left=x;
              if(y<state->top) state->top=y;
              if(x>=state->right) state->right=x+1;
              if(y>=state->bottom) state->bottom=y+1;
              continue;
            }
            if(fast_mask && coverage==255 && in_alpha*alpha==1 && in_shape>0 && (size_t)x<state->soft_mask_width) {
              unsigned opacity=state->soft_mask[(size_t)y*state->soft_mask_width+x];
              if(opacity) exr_pixel(&c->bitmap,(int)x,(int)y,v->color|opacity,255);
              continue;
            }
            for(unsigned k=0;k<components;k++) colors[k]=in_colors[k];
            row_alpha=in_alpha;row_shape=in_shape;
            if(space!=EXR_GROUP_CMYK) pixel_color=v->color;
          } else {
            double sum_alpha=0,sum_shape=0;
            for(unsigned sy=0;sy<2;sy++) for(unsigned sx=0;sx<2;sx++) {
              double px=sx ? px1 : px0,py=sy ? py1 : py0;
              double u=aligned ? inv[0]*px+inv[4] : inv[0]*px+inv[2]*py+inv[4];
              double v=aligned ? (sy ? v_row1 : v_row0) : inv[1]*px+inv[3]*py+inv[5];
              double color[4]={0},shape=0,opacity=0,a;
              if(!isfinite(u) || !isfinite(v)) return finish(c,exr_fail(e,EXR_LIMIT,"Paint source sample exceeds precision"),e);
              e->code=EXR_OK;e->message[0]=0;status=source.sample(source.context,u,v,space,color,&shape,&opacity,e);
              if(status!=EXR_OK || e->code!=EXR_OK) return finish(c,status!=EXR_OK ? status : e->code,e);
              a=shape*opacity;sum_alpha+=a;sum_shape+=shape;
              for(unsigned k=0;k<components;k++) colors[k]+=a*color[k];
            }
            if(sum_alpha) for(unsigned k=0;k<components;k++) colors[k]/=sum_alpha;
            row_alpha=sum_alpha/4;row_shape=sum_shape/4;
            /* A row beyond one end repeats its first pixel, whose four
               samples have already run with the original checks. */
            if(x==first && last-first>=8 && exr_vector_work_fits(axial->work,4*(size_t)(last-first-1)) &&
               gradient_exterior(axial,inv,px0,(double)last+c->offset_x-.25,py0)) {
              if(!row_shape) { axial->work->used+=4*(active-1);break; }
              if(row_alpha==1 && row_shape==1 && space==EXR_GROUP_RGB) row_scale_safe=in_scale=1;
            }
            if(!row_scale_safe && !aligned && x==first && row_alpha==1 && row_shape==1 && space==EXR_GROUP_RGB &&
               quarter_row_safe(axial,inv,py0,c->offset_x,first,last,colors,phase_mask))
              row_scale_safe=in_scale=1;
            if(in_scale) {
              for(unsigned k=0;k<components;k++) in_colors[k]=colors[k];
              if(space!=EXR_GROUP_CMYK) {
                axial_palette(row,colors,threshold,phase_mask);
                pixel_color=row[x&phase_mask].color;
              }
              in_alpha=row_alpha;in_shape=row_shape;have_in=1;
              if(!row_scale_safe && aligned && v_ok && space!=EXR_GROUP_CMYK && in_shape==1)
                row_scale_safe=axial_row_scale_safe(axial,v_row0,v_row1,u_max,in_colors,phase_mask,0);
            } else if(space!=EXR_GROUP_CMYK) pixel_color=paint_rgb(colors,threshold[x&phase_mask]);
          }
          exr_pixel_alpha_shape(state,x,y,row_alpha,row_shape,alpha,coverage,&object_alpha,&object_shape);
          if(!object_shape) continue;
          if(space==EXR_GROUP_CMYK) exr_pixel_object_cmyk(&c->bitmap,(int)x,(int)y,colors,object_alpha,object_shape,c->blend,state);
          else exr_pixel_object(&c->bitmap,(int)x,(int)y,pixel_color,object_alpha,object_shape,c->blend,state);
        }
        continue;
      }
    }
    if(axial && axial->type==3 && axial->flat_inks && axial->inks && space==EXR_GROUP_CMYK &&
       !clip_row && exr_vector_work_fits(axial->work,active*8) &&
       flat_disk_row(axial->coords,inv,(double)first+c->offset_x+.25,(double)last+c->offset_x-.25,
                     (double)y+c->offset_y+.25) &&
       exr_flat_ink_run(&c->bitmap,first,last,y,axial->inks,alpha,c->blend,state)) {
      axial->work->used+=active*8;
      continue;
    }
    /* Only internally generated gradients can supply a fused sampler.
       Keep complex compositing, ink planes and user callbacks on the
       validated path. Charge the original four samples per active pixel. */
    unsigned sample_cost=axial && axial->type==3 ? 8 : 4;
    int tile_fast=tile && exr_vector_work_fits(tile->work,4*(size_t)(last-first));
    if(uniform && tile_fast) for(unsigned k=0;k<2;k++) {
      tile_axis *a=interiors.axis+k;
      const double *v=a->map;
      a->origin=tile_turn(v[0]*(c->offset_x+.5)+v[1]*(y+.5+c->offset_y)+v[2]);
    }
    unsigned run_end=first;
    int previous_hits=0;
    unsigned probe=first,gap=8;
    int fast=axial && axial->rgb_pixel && !state && alpha==1 && c->bitmap.channels==4 &&
      space==EXR_GROUP_RGB && c->blend==EXR_BLEND_NORMAL &&
      exr_vector_work_fits(axial->work,(size_t)(last-first)*sample_cost);
    for(unsigned x=first;x<last;x++) {
      unsigned coverage=clip_row ? clip_row[x] : 255;
      double colors[4]={0},sum_alpha=0,sum_shape=0,object_alpha,object_shape;
      if(tile_fast && coverage==255) {
        unsigned char *dst=c->bitmap.pixels+(size_t)y*c->bitmap.stride+4*x;
        int draw=uniform ? tile_fixed(&interiors,tile,x,dst,colors,&sum_alpha) : -1;
        if(draw<0) draw=tile_pixel(tile,inv,rx,ry,(double)x+c->offset_x+.25,(double)y+c->offset_y+.25,
                                   dst,colors,&sum_alpha);
        if(draw>=0) {
          tile->work->used+=4;
          if(draw) exr_pixel_object(&c->bitmap,(int)x,(int)y,paint_rgb(colors,.5),sum_alpha,sum_alpha,c->blend,NULL);
          continue;
        }
      }
      if(fast && coverage==255) {
        /* A whole row beyond one end needs only its first pixel. */
        int outside=steps.enabled && x==first && last-first>=8 && !clip_row && !phase_mask &&
          gradient_exterior(axial,inv,(double)x+c->offset_x+.25,(double)last+c->offset_x-.25,
                            (double)y+c->offset_y+.25);
        if(!outside && steps.enabled==2 && axial->rgb_run) {
          if(!clip_row) run_end=last;
          else if(c->clip->solid_is_rect && y>=c->clip->solid_rect[1] && y<c->clip->solid_rect[3] &&
                  x>=c->clip->solid_rect[0] && x<c->clip->solid_rect[2]) {
            run_end=last<c->clip->solid_rect[2] ? last : c->clip->solid_rect[2];
          }
          else if(run_end<=x) {
            run_end=x+1;
            while(run_end<last && clip_row[run_end]==255) run_end++;
          }
          unsigned stop=axial->rgb_run(source.context,&steps,(double)c->offset_x+.5,(double)y+c->offset_y+.5,
                                      x,run_end,threshold,phase_mask,c->bitmap.pixels+(size_t)y*c->bitmap.stride);
          axial->work->used+=(size_t)(stop-x)*sample_cost;
          if(stop==run_end) { x=stop-1;continue; }
          x=stop;
        }
        int hits=axial->rgb_pixel(source.context,&steps,(double)x+c->offset_x+.25,(double)y+c->offset_y+.25,inv,
                                  threshold[x&phase_mask],colors);
        if(hits>=0) {
          axial->work->used+=sample_cost;
          if(hits==4) {
            unsigned char *dst=c->bitmap.pixels+(size_t)y*c->bitmap.stride+4*x;
            for(unsigned k=0;k<3;k++) {
              double v=colors[k]*255+threshold[x&phase_mask];
              dst[k]=(unsigned char)(v<255 ? v : 255);
            }
            dst[3]=255;
          } else if(hits) {
            double a=hits*.25;
            exr_pixel_object(&c->bitmap,(int)x,(int)y,paint_rgb(colors,threshold[x&phase_mask]),a,a,c->blend,NULL);
          }
          /* Check the first pixel and the first empty pixel following a
             painted one. Unless the next eight pixels are beyond one end,
             wait twice as long after each failure. Then find a longer
             span. The full row already fits its work budget. */
          if((x>=probe || (!hits && previous_hits)) && last-x>=8 && !clip_row && !phase_mask &&
             (!steps.enabled || outside) && (hits==0 || hits==4)) {
            double px=(double)x+c->offset_x+.25,py=(double)y+c->offset_y+.25;
            unsigned count=last-x;
            if(outside || gradient_exterior(axial,inv,px,px+7.5,py)) {
              while(!outside && count>8 && !gradient_exterior(axial,inv,px,px+count-.5,py)) count/=2;
              if(count<8) count=8;
              if(hits) {
                unsigned char *p=c->bitmap.pixels+(size_t)y*c->bitmap.stride+4*x;
                for(unsigned i=1;i<count;i++) memcpy(p+4*i,p,4);
              }
              axial->work->used+=(size_t)(count-1)*sample_cost;
              x+=count-1;probe=x+1;gap=8;
            } else { probe=x+gap;gap*=2; }
          }
          previous_hits=hits;
          continue;
        }
        fast=0;memset(colors,0,sizeof(colors));
      }
      if(!coverage) continue;
      for(unsigned sy=0;sy<2;sy++) for(unsigned sx=0;sx<2;sx++) {
        double px=(double)x+c->offset_x+.25+.5*sx,py=(double)y+c->offset_y+.25+.5*sy;
        double u=inv[0]*px+inv[2]*py+inv[4],v=inv[1]*px+inv[3]*py+inv[5],color[4]={0},shape=0,opacity=0,a;
        if(!isfinite(u) || !isfinite(v)) return finish(c,exr_fail(e,EXR_LIMIT,"Paint source sample exceeds precision"),e);
        e->code=EXR_OK;e->message[0]=0;status=source.sample(source.context,u,v,space,color,&shape,&opacity,e);
        if(status!=EXR_OK || e->code!=EXR_OK) return finish(c,status!=EXR_OK ? status : e->code,e);
        if(!isfinite(shape) || shape<0 || shape>1 || !isfinite(opacity) || opacity<0 || opacity>1)
          return finish(c,exr_fail(e,EXR_ARGUMENT,"Invalid paint source shape or opacity"),e);
        a=shape*opacity;sum_alpha+=a;sum_shape+=shape;
        for(unsigned k=0;k<components;k++) {
          if(!isfinite(color[k]) || color[k]<0 || color[k]>1) return finish(c,exr_fail(e,EXR_ARGUMENT,"Invalid paint source component"),e);
          colors[k]+=a*color[k];
        }
      }
      /* Reuse only the source colour. A mask, knockout group or varying
         backdrop still needs the original per-pixel compositing. */
      if(!fast && x==first && axial && space==EXR_GROUP_RGB && last-first>=8 &&
         !clip_row && !phase_mask && sum_alpha==4 && sum_shape==4 &&
         gradient_exterior(axial,inv,(double)x+c->offset_x+.25,
           (double)last+c->offset_x-.25,(double)y+c->offset_y+.25) &&
         exr_vector_work(axial->work,(size_t)(last-first-1)*sample_cost)) {
        for(unsigned k=0;k<3;k++) colors[k]/=sum_alpha;
        uint32_t color=paint_rgb(colors,.5);
        for(unsigned i=x;i<last;i++) {
          exr_pixel_alpha_shape(state,i,y,1,1,alpha,255,&object_alpha,&object_shape);
          if(object_shape) exr_pixel_object(&c->bitmap,(int)i,(int)y,color,object_alpha,object_shape,c->blend,state);
        }
        break;
      }
      exr_pixel_alpha_shape(state,x,y,sum_alpha/4,sum_shape/4,alpha,coverage,&object_alpha,&object_shape);
      if(!object_shape) continue;
      if(sum_alpha) for(unsigned k=0;k<components;k++) colors[k]/=sum_alpha;
      if(space==EXR_GROUP_CMYK) exr_pixel_object_cmyk(&c->bitmap,(int)x,(int)y,colors,object_alpha,object_shape,c->blend,state);
      else {
        uint32_t color=paint_rgb(colors,threshold[x&phase_mask]);
        exr_pixel_object(&c->bitmap,(int)x,(int)y,color,object_alpha,object_shape,c->blend,state);
      }
    }
  }
  return finish(c,EXR_OK,e);
}
exr_status exr_canvas_paint(exr_canvas *c,const exr_paint_source *input,const double transform[6],double alpha,exr_error *e) {
  return exr_canvas_paint_axis(c,input,transform,alpha,NULL,e);
}
static exr_status sink_paint(void *context,const exr_paint_source *source,const double matrix[6],double alpha,exr_error *e) {
  return exr_canvas_paint(context,source,matrix,alpha,e);
}
static exr_status sink_image_cmyk(void *context,const exr_image_layer *image,const exr_bitmap *inks,const double matrix[6],double alpha,exr_error *e) {
  return exr_canvas_image_cmyk(context,image,inks,matrix,alpha,e);
}
static unsigned sink_image_space(void *context) {
  const exr_canvas *c=context;return c && c->cmyk_groups ? EXR_GROUP_CMYK : EXR_GROUP_RGB;
}

static exr_status sink_path(void *context,const exr_path_segment *segments,size_t count,const double matrix[6],const exr_draw_style *style,exr_error *e) {
  return exr_canvas_path(context,segments,count,matrix,style,e);
}
static exr_status sink_path_cmyk(void *context,const exr_path_segment *segments,size_t count,const double matrix[6],
  const exr_draw_style *style,const double fill[4],const double stroke[4],exr_error *e) {
  exr_canvas *c=context;
  if(!c || !c->cmyk_groups) return exr_canvas_path(c,segments,count,matrix,style,e);
  return exr_canvas_path_cmyk(c,segments,count,matrix,style,fill,stroke,e);
}
static exr_status sink_image(void *context,const exr_image_layer *image,const double matrix[6],double alpha,exr_error *e) {
  return exr_canvas_image(context,image,matrix,alpha,e);
}
static exr_status sink_clip(void *context,const exr_path_segment *segments,size_t count,const double matrix[6],exr_fill_rule rule,unsigned accumulate,exr_error *e) {
  if(accumulate>1) return finish(context,exr_fail(e,EXR_ARGUMENT,"Invalid clip union operation"),e);
  return clip_path(context,segments,count,matrix,rule,accumulate!=0,e);
}
static exr_status sink_state(void *context,exr_draw_state state,exr_error *e) {
  exr_canvas *c=context; exr_status status;
  if(state==EXR_DRAW_SAVE) return exr_canvas_save(c,e);
  if(state==EXR_DRAW_RESTORE) return exr_canvas_restore(c,e);
  if(state==EXR_DRAW_END_CLIP) {
    status=exr_canvas_union_commit(c,e); if(status!=EXR_OK) return status;
    if(c->group_depth && --c->group_depth) { c->group=c->groups[c->group_depth-1]; c->groups[c->group_depth-1]=NULL; }
    return exr_fail(e,EXR_OK,"");
  }
  status=ready(c,e); if(status!=EXR_OK) return status;
  if(state!=EXR_DRAW_BEGIN_CLIP) return finish(c,exr_fail(e,EXR_ARGUMENT,"Unknown canvas drawing state"),e);
  if(c->group_depth==64) return finish(c,exr_fail(e,EXR_LIMIT,"Canvas nested clip unions exceed 64"),e);
  if(c->group_depth) { c->groups[c->group_depth-1]=c->group; c->group=NULL; }
  else exr_canvas_union_abort(c);
  c->group_depth++; return exr_fail(e,EXR_OK,"");
}
exr_status exr_canvas_get_sink(exr_canvas *c,exr_draw_sink *out,exr_error *e) {
  exr_status status;
  if(out) memset(out,0,sizeof(*out));
  if(!out) return exr_fail(e,EXR_ARGUMENT,"Missing canvas draw sink output");
  status=ready(c,e); if(status!=EXR_OK) return status;
  out->path=sink_path; out->image=sink_image; out->clip=sink_clip; out->state=sink_state; out->context=c; return exr_fail(e,EXR_OK,"");
}

exr_status exr_canvas_blend(exr_canvas *c,exr_blend_mode mode,exr_error *e) {
  exr_status status=ready(c,e);if(status!=EXR_OK) return status;
  if(mode<EXR_BLEND_NORMAL || mode>EXR_BLEND_LUMINOSITY) return finish(c,exr_fail(e,EXR_ARGUMENT,"Invalid canvas blend mode"),e);
  c->blend=mode;return exr_fail(e,EXR_OK,"");
}
static exr_status sink_blend(void *context,exr_blend_mode mode,exr_error *e) { return exr_canvas_blend(context,mode,e); }
exr_status exr_draw_sink_snapshot(const exr_draw_sink_ex *input,exr_draw_sink_ex *out,exr_error *e) {
  size_t i,j,size,offsets[]={offsetof(exr_draw_sink_ex,blend),offsetof(exr_draw_sink_ex,begin_layer),offsetof(exr_draw_sink_ex,end_layer),offsetof(exr_draw_sink_ex,begin_group),offsetof(exr_draw_sink_ex,soft_mask),offsetof(exr_draw_sink_ex,extent),offsetof(exr_draw_sink_ex,shading),offsetof(exr_draw_sink_ex,path_cmyk),offsetof(exr_draw_sink_ex,image_cmyk),offsetof(exr_draw_sink_ex,image_space),offsetof(exr_draw_sink_ex,alpha_source),offsetof(exr_draw_sink_ex,paint)};
  size_t sizes[]={sizeof(out->blend),sizeof(out->begin_layer),sizeof(out->end_layer),sizeof(out->begin_group),sizeof(out->soft_mask),sizeof(out->extent),sizeof(out->shading),sizeof(out->path_cmyk),sizeof(out->image_cmyk),sizeof(out->image_space),sizeof(out->alpha_source),sizeof(out->paint)};
  if(!input || input->struct_size<offsets[0] || input->struct_size>4096) return exr_fail(e,EXR_ARGUMENT,"Invalid extended drawing sink size");
  size=input->struct_size;
  for(i=sizeof(*out);i<size;i++) if(((const unsigned char *)input)[i]) return exr_fail(e,EXR_ARGUMENT,"Unsupported drawing sink extension");
  memset(out,0,sizeof(*out));memcpy(out,input,size<sizeof(*out) ? size : sizeof(*out));
  for(j=0;j<sizeof(offsets)/sizeof(*offsets);j++) if(size>offsets[j] && size<offsets[j]+sizes[j]) {
    for(i=offsets[j];i<size;i++) if(((const unsigned char *)input)[i]) return exr_fail(e,EXR_ARGUMENT,"Truncated drawing effect callback");
    memset((unsigned char *)out+offsets[j],0,sizes[j]);
  }
  if(!!(out->begin_layer || out->begin_group)!=!!out->end_layer) return exr_fail(e,EXR_ARGUMENT,"Drawing layer callbacks require a pair");
  out->struct_size=sizeof(*out);return EXR_OK;
}
static exr_status sink_begin_layer(void *context,double opacity,exr_blend_mode mode,exr_error *e) { return exr_canvas_begin_layer(context,opacity,mode,e); }
exr_status exr_sink_begin_group(const exr_draw_sink_ex *sink,double opacity,exr_blend_mode mode,unsigned flags,exr_error *e) {
  exr_status status;
  if(sink->begin_group) status=sink->begin_group(sink->base.context,opacity,mode,flags,e);
  else if((flags==EXR_GROUP_ISOLATED || flags==(EXR_GROUP_ISOLATED|EXR_GROUP_RGB)) && sink->begin_layer)
    status=sink->begin_layer(sink->base.context,opacity,mode,e);
  else return exr_fail(e,flags==EXR_GROUP_ISOLATED ? EXR_FORMAT : EXR_UNSUPPORTED,"Drawing consumer lacks requested group support");
  return status==EXR_OK && e && e->code!=EXR_OK ? e->code : status;
}
static exr_status sink_begin_group(void *context,double opacity,exr_blend_mode mode,unsigned flags,exr_error *e) { return exr_canvas_begin_group(context,opacity,mode,flags,e); }
exr_status exr_sink_soft_mask(const exr_draw_sink_ex *sink,const unsigned char *mask,size_t width,size_t height,exr_error *e) {
  if(!sink->soft_mask) return mask ? exr_fail(e,EXR_UNSUPPORTED,"Drawing consumer lacks soft-mask support") : EXR_OK;
  return sink->soft_mask(sink->base.context,mask,width,height,e);
}
static exr_status sink_soft_mask(void *context,const unsigned char *mask,size_t width,size_t height,exr_error *e) { return exr_canvas_soft_mask(context,mask,width,height,e); }
exr_status exr_sink_extent(const exr_draw_sink_ex *sink,unsigned *width,unsigned *height,exr_error *e) {
  if(!sink->extent) return exr_fail(e,EXR_UNSUPPORTED,"Drawing consumer lacks a device extent");
  return sink->extent(sink->base.context,width,height,e);
}
static exr_status sink_shading(void *context,const exr_bitmap *bitmap,const double matrix[6],exr_error *e) {
  exr_image_layer layer={0};
  if(!bitmap || !bitmap->pixels) return exr_fail(e,EXR_ARGUMENT,"Missing shading bitmap");
  layer.bitmap=*bitmap;layer.interpolate=1;
  return exr_canvas_image(context,&layer,matrix,1.0,e);
}
static exr_status sink_extent(void *context,unsigned *width,unsigned *height,exr_error *e) {
  const exr_canvas *c=context;
  if(!c || !c->bitmap.pixels) return exr_fail(e,EXR_ARGUMENT,"Canvas has no bitmap");
  /* Hosts and appearance painters need the device extent, not the size of a
     region-sized working buffer that happens to be active. */
  *width=(unsigned)c->canvas_width;*height=(unsigned)c->canvas_height;return EXR_OK;
}
exr_status exr_sink_alpha_source(const exr_draw_sink_ex *sink,unsigned flags,exr_error *e) {
  if(sink->alpha_source) {
    exr_status status=sink->alpha_source(sink->base.context,flags,e);
    return status==EXR_OK && e && e->code!=EXR_OK ? e->code : status;
  }
  return flags&EXR_ALPHA_CONSTANT_SHAPE ? exr_fail(e,EXR_UNSUPPORTED,"Drawing consumer lacks shape alpha support") : EXR_OK;
}
static exr_status sink_alpha_source(void *context,unsigned flags,exr_error *e) {
  exr_canvas *c=context;exr_status status=ready(c,e);if(status!=EXR_OK) return status;
  if(flags&~(EXR_ALPHA_CONSTANT_SHAPE|EXR_ALPHA_IMAGE_SHAPE)) return finish(c,exr_fail(e,EXR_ARGUMENT,"Invalid alpha source flags"),e);
  c->alpha_flags=flags;return EXR_OK;
}
static exr_status sink_end_layer(void *context,unsigned commit,exr_error *e) { return exr_canvas_end_layer(context,commit,e); }
exr_status exr_canvas_get_sink_ex(exr_canvas *c,exr_draw_sink_ex *out,exr_error *e) {
  exr_draw_sink_ex sink={0};size_t size;exr_status status;
  if(!out || out->struct_size<offsetof(exr_draw_sink_ex,blend) || out->struct_size>4096) return exr_fail(e,EXR_ARGUMENT,"Invalid extended sink output size");
  size=out->struct_size<sizeof(sink) ? out->struct_size : sizeof(sink);
  if(size>offsetof(exr_draw_sink_ex,paint) && size<offsetof(exr_draw_sink_ex,paint)+sizeof(sink.paint)) size=offsetof(exr_draw_sink_ex,paint);
  if(size>offsetof(exr_draw_sink_ex,alpha_source) && size<offsetof(exr_draw_sink_ex,alpha_source)+sizeof(sink.alpha_source)) size=offsetof(exr_draw_sink_ex,alpha_source);
  if(size>offsetof(exr_draw_sink_ex,image_space) && size<offsetof(exr_draw_sink_ex,image_space)+sizeof(sink.image_space)) size=offsetof(exr_draw_sink_ex,image_space);
  if(size>offsetof(exr_draw_sink_ex,image_cmyk) && size<offsetof(exr_draw_sink_ex,image_cmyk)+sizeof(sink.image_cmyk)) size=offsetof(exr_draw_sink_ex,image_cmyk);
  if(size>offsetof(exr_draw_sink_ex,path_cmyk) && size<offsetof(exr_draw_sink_ex,path_cmyk)+sizeof(sink.path_cmyk)) size=offsetof(exr_draw_sink_ex,path_cmyk);
  if(size>offsetof(exr_draw_sink_ex,shading) && size<offsetof(exr_draw_sink_ex,shading)+sizeof(sink.shading)) size=offsetof(exr_draw_sink_ex,shading);
  if(size>offsetof(exr_draw_sink_ex,extent) && size<offsetof(exr_draw_sink_ex,extent)+sizeof(sink.extent)) size=offsetof(exr_draw_sink_ex,extent);
  if(size>offsetof(exr_draw_sink_ex,soft_mask) && size<offsetof(exr_draw_sink_ex,soft_mask)+sizeof(sink.soft_mask)) size=offsetof(exr_draw_sink_ex,soft_mask);
  if(size>offsetof(exr_draw_sink_ex,begin_group) && size<offsetof(exr_draw_sink_ex,begin_group)+sizeof(sink.begin_group)) size=offsetof(exr_draw_sink_ex,begin_group);
  if(size>offsetof(exr_draw_sink_ex,begin_layer) && size<offsetof(exr_draw_sink_ex,end_layer)+sizeof(sink.end_layer)) size=offsetof(exr_draw_sink_ex,begin_layer);
  if(size>offsetof(exr_draw_sink_ex,blend) && size<offsetof(exr_draw_sink_ex,begin_layer)) size=offsetof(exr_draw_sink_ex,blend);
  status=exr_canvas_get_sink(c,&sink.base,e);if(status!=EXR_OK) return status;
  sink.struct_size=size;sink.blend=sink_blend;sink.begin_layer=sink_begin_layer;sink.end_layer=sink_end_layer;sink.begin_group=sink_begin_group;sink.soft_mask=sink_soft_mask;sink.extent=sink_extent;sink.shading=sink_shading;sink.path_cmyk=sink_path_cmyk;
  sink.image_cmyk=sink_image_cmyk;sink.image_space=sink_image_space;sink.alpha_source=sink_alpha_source;sink.paint=sink_paint;
  memset(out,0,out->struct_size);memcpy(out,&sink,size);return EXR_OK;
}
exr_canvas *exr_canvas_sink_target(const exr_draw_sink_ex *sink) {
  return sink->begin_group==sink_begin_group ? sink->base.context : NULL;
}
int exr_canvas_owns_paint(const exr_draw_sink_ex *sink) {
  return sink->paint==sink_paint;
}
void exr_canvas_render_limits(exr_canvas *c,size_t layer_budget,size_t work_budget) {
  if(layer_budget) c->layer_limit=c->layer_budget=layer_budget;
  c->work.limit=work_budget;
}
exr_status exr_canvas_set_layer_budget(exr_canvas *c,size_t bytes,exr_error *e) {
  exr_status status=ready(c,e);if(status!=EXR_OK) return status;
  if(c->layer_depth) return finish(c,exr_fail(e,EXR_ARGUMENT,"Cannot change an active layer budget"),e);
  c->layer_budget=bytes ? bytes : 64*1024*1024;return EXR_OK;
}
exr_status exr_canvas_begin_layer(exr_canvas *c,double opacity,exr_blend_mode mode,exr_error *e) {
  return exr_canvas_begin_group(c,opacity,mode,EXR_GROUP_ISOLATED|EXR_GROUP_RGB,e);
}
/* Follow the whole page's choice of a group buffer. exr_canvas_begin_group
   crops to the clip when it covers at most half of the parent's pixels. */
static void begin_page_group(exr_canvas *c,unsigned flags) {
  int *clip=c->page_clip,*grid=c->page_grid;
  double area=(double)(clip[2]-clip[0])*(clip[3]-clip[1]);
  double parent=(double)(grid[2]-grid[0])*(grid[3]-grid[1]);
  if(!(flags&EXR_GROUP_WHOLE_BUFFER) && area && area<=floor(parent/2)) memcpy(grid,clip,sizeof(c->page_grid));
  else memcpy(clip,grid,sizeof(c->page_clip));
}
exr_status exr_canvas_begin_group(exr_canvas *c,double opacity,exr_blend_mode mode,unsigned flags,exr_error *e) {
  exr_status status=ready(c,e);exr_canvas_layer layer={0};exr_bitmap next;exr_composite_state *state=NULL;unsigned char *pixels;size_t bytes,count;
  size_t region_width,region_height;int region_x=0,region_y=0;
  if(status!=EXR_OK) return status;
  unsigned needs_state,cmyk,gray,track_shape=c->composite && (c->composite->knockout || c->composite->shape),space=flags&(EXR_GROUP_RGB|EXR_GROUP_GRAY|EXR_GROUP_CMYK);
  if(!isfinite(opacity) || opacity<0 || opacity>1 || mode<EXR_BLEND_NORMAL || mode>EXR_BLEND_LUMINOSITY ||
     (flags&~(EXR_GROUP_ISOLATED|EXR_GROUP_KNOCKOUT|EXR_GROUP_WHOLE_BUFFER|EXR_GROUP_GRAY|EXR_GROUP_CMYK|EXR_GROUP_RGB)) ||
     (space && (space&(space-1)))) return finish(c,exr_fail(e,EXR_ARGUMENT,"Invalid group parameters"),e);
  if((flags&EXR_GROUP_RGB) && !(flags&EXR_GROUP_ISOLATED) && (c->cmyk_groups || c->gray_groups))
    return finish(c,exr_fail(e,EXR_UNSUPPORTED,"Changing to RGB requires an isolated group"),e);
  /* A specified space replaces the parent space. Only isolated children
     can switch between an ink buffer and a luminance buffer. */
  cmyk=space ? space==EXR_GROUP_CMYK : c->cmyk_groups;
  gray=space ? space==EXR_GROUP_GRAY : c->gray_groups;
  if(!(flags&EXR_GROUP_ISOLATED) && ((c->cmyk_groups && gray) || (c->gray_groups && cmyk)))
    return finish(c,exr_fail(e,EXR_UNSUPPORTED,"Changing between Gray and CMYK requires isolation"),e);
  if(cmyk && !c->cmyk_profile) { status=exr_icc_default_cmyk(&c->control,&c->cmyk_profile,e);if(status!=EXR_OK) return finish(c,status,e); }
  needs_state=!(flags&EXR_GROUP_ISOLATED) || (flags&EXR_GROUP_KNOCKOUT) || cmyk || track_shape;
  region_width=c->bitmap.width;region_height=c->bitmap.height;
  if(c->clip && !(flags&EXR_GROUP_WHOLE_BUFFER)) {
    size_t x0=region_width,y0=region_height,x1=0,y1=0;
    const exr_clip_mask *clip=c->clip;
    for(size_t y=0,end;y<region_height;y=end) {
      end=y+1;
      if(exr_control_cancel(&c->control,e)!=EXR_OK) return finish(c,EXR_CANCELLED,e);
      /* Compact rectangles repeat the same middle row. Skip it and
         empty bands while preserving the scan charge and cancel points. */
      if(!c->control.cancelled) {
        if(y<clip->dirty_top) end=clip->dirty_top;
        else if(y>=clip->dirty_bottom) end=region_height;
        else if(clip->compact_height && y>clip->dirty_top && end<clip->dirty_bottom)
          end=clip->dirty_bottom-1;
      }
      if(!exr_vector_work(&c->work,region_width*(end-y)))
        return finish(c,exr_fail(e,EXR_LIMIT,"Group clip scan exceeds work budget"),e);
      if(y<clip->dirty_top || y>=clip->dirty_bottom) continue;
      const unsigned char *row=exr_clip_row(clip,y);
      size_t first=clip->dirty_left,last=clip->dirty_right;
      while(first<last && !row[first]) first++;
      if(first>=last) continue;
      while(!row[last-1]) last--;
      if(first<x0) x0=first;
      if(last>x1) x1=last;
      if(y<y0) y0=y;
      y1=end;
    }
    if(x1>x0 && y1>y0 && (x1-x0)*(y1-y0)<=region_width*region_height/2) {
      region_x=(int)x0;region_y=(int)y0;region_width=x1-x0;region_height=y1-y0;
    }
    else if(x1==0 || y1==0) region_width=region_height=1;
  }
  /* A private CMYK buffer is consumed as inks. Public canvas_bitmap
     observers still get the full, immediately updated RGBA preview. */
  unsigned preview=needs_state && (!cmyk || !c->fixed_bitmap);
  count=region_width*region_height;bytes=count*(preview ? 4+5*sizeof(float) : 4)+(cmyk ? count*6*sizeof(float) : 0)+
    (track_shape ? count*sizeof(float) : 0);
  size_t layer_limit=c->layer_limit ? c->layer_limit : (size_t)64*1024*1024;
  if(c->layer_depth==32 || bytes>layer_limit || bytes>c->layer_budget-c->layer_bytes) return finish(c,exr_fail(e,EXR_LIMIT,"Group depth/byte budget exceeded"),e);
  if(!exr_grow((void **)&c->layers,&c->layer_capacity,c->layer_depth+1,sizeof(*c->layers))) return finish(c,exr_fail(e,EXR_MEMORY,"Layer stack allocation failed"),e);
  if(c->group_depth) {
    layer.pending_groups=malloc(c->group_depth*sizeof(*layer.pending_groups));
    if(!layer.pending_groups) return finish(c,exr_fail(e,EXR_MEMORY,"Layer clip state allocation failed"),e);
    memcpy(layer.pending_groups,c->groups,c->group_depth*sizeof(*c->groups));
  }
  pixels=exr_buffer_take(c->pool,count*4,!cmyk || preview);
  if(needs_state) {
    state=calloc(1,sizeof(*state));
    if(state && preview) state->pixels=exr_buffer_take(c->pool,count*5*sizeof(float),1);
    if(state && cmyk) state->cmyk_pixels=exr_buffer_take(c->pool,count*6*sizeof(float),1);
    if(state && track_shape) state->shape=exr_buffer_take(c->pool,count*sizeof(float),1);
  }
  if(!pixels || (needs_state && (!state || (preview && !state->pixels) || (cmyk && !state->cmyk_pixels) || (track_shape && !state->shape)))) {
    free(pixels);composite_free(state);free(layer.pending_groups);return finish(c,exr_fail(e,EXR_MEMORY,"Group working buffer allocation failed"),e);
  }
  /* An isolated child reads nothing from its parent before the commit. */
  if(!(flags&EXR_GROUP_ISOLATED)) expand_ink_rows(c);
  next=c->bitmap;next.channels=4;next.width=(uint32_t)region_width;next.height=(uint32_t)region_height;next.stride=(uint32_t)(region_width*4);next.pixels=pixels;
  if(state) {
    state->cmyk_profile=c->cmyk_profile;
    state->gray=gray;
    state->knockout=!!(flags&EXR_GROUP_KNOCKOUT);state->isolated=!!(flags&EXR_GROUP_ISOLATED);
    state->origin_x=region_x;state->origin_y=region_y;
    /* Isolated groups start transparent, so the parent backdrop is not copied in.
       Inside a knockout group every element, including a nested group, composites
       with that group's initial backdrop rather than with the accumulated result. */
    if(!state->isolated) {
      const exr_bitmap *parent=&c->bitmap;const exr_composite_state *parent_state=c->composite;
      int backdrop_x=region_x,backdrop_y=region_y;
      if(c->composite && c->composite->knockout) {
        if(c->composite->isolated || c->composite->backdrop_transparent) state->backdrop_transparent=1;
        else {
          parent=&c->composite->backdrop;parent_state=c->composite->backdrop_state;
          backdrop_x+=c->composite->origin_x;backdrop_y+=c->composite->origin_y;
        }
      }
      status=exr_composite_initialize(&next,state,parent,parent_state,backdrop_x,backdrop_y,&c->work,&c->control,e);
    }
    else { state->left=next.width;state->top=next.height;state->depth=1; }
  }
  if(status!=EXR_OK) { free(pixels);composite_free(state);free(layer.pending_groups);return finish(c,status,e); }
  if(!needs_state && count>=4096) layer.damage.band_height=(uint32_t)((region_height+31)/32);
  layer.bitmap=c->bitmap;layer.composite=c->composite;layer.clip=c->clip;layer.pending=c->group;layer.group_depth=c->group_depth;layer.depth=c->depth;
  layer.origin_x=region_x;layer.origin_y=region_y;layer.parent_offset_x=c->offset_x;layer.parent_offset_y=c->offset_y;
  if(c->partial_tile) {
    memcpy(layer.page_grid,c->page_grid,sizeof(layer.page_grid));memcpy(layer.page_clip,c->page_clip,sizeof(layer.page_clip));
    begin_page_group(c,flags);
  }
  layer.parent_gray_groups=c->gray_groups;
  layer.parent_cmyk_groups=c->cmyk_groups;layer.parent_alpha_flags=c->alpha_flags;
  layer.soft_mask=c->soft_mask;layer.soft_mask_owned=c->soft_mask_owned;
  layer.soft_mask_width=c->soft_mask_width;layer.soft_mask_height=c->soft_mask_height;
  c->gray_groups=gray;c->alpha_flags=0;
  c->cmyk_groups=cmyk;
  layer.opacity=opacity;layer.blend=mode;layer.parent_blend=c->blend;c->layers[c->layer_depth++]=layer;c->layer_bytes+=bytes;
  c->bitmap=next;c->composite=state;c->clip=c->group=NULL;c->group_depth=0;c->blend=EXR_BLEND_NORMAL;memset(c->groups,0,sizeof(c->groups));
  c->soft_mask=c->soft_mask_owned=NULL;c->soft_mask_width=c->soft_mask_height=0;
  c->offset_x=layer.parent_offset_x+region_x;c->offset_y=layer.parent_offset_y+region_y;
  /* Keep the inherited clip on the parent; group commit applies it once. */
  return EXR_OK;
}
exr_status exr_canvas_end_layer(exr_canvas *c,unsigned commit,exr_error *e) {
  exr_canvas_layer layer;exr_bitmap source;exr_composite_state *source_state;exr_status status;size_t i;
  if(!c || !c->bitmap.pixels || !c->layer_depth) return finish(c,exr_fail(e,EXR_ARGUMENT,"Missing isolated layer"),e);
  if(commit>1) return finish(c,exr_fail(e,EXR_ARGUMENT,"Invalid layer commit flag"),e);
  layer=c->layers[c->layer_depth-1];source=c->bitmap;source_state=c->composite;status=c->failure.code;
  int only_layer=c->layer_depth==1;
  if(commit && status==EXR_OK && (c->depth!=layer.depth || c->group_depth || c->group)) status=exr_fail(e,EXR_ARGUMENT,"Unbalanced isolated layer scopes");
  unref(c,c->clip);exr_canvas_union_abort(c);while(c->group_depth) unref(c,c->groups[--c->group_depth]);
  while(c->depth>layer.depth) { unref(c,c->saved[--c->depth]);c->saved[c->depth]=NULL; }
  clear_soft_mask(c);
  c->bitmap=layer.bitmap;c->composite=layer.composite;c->clip=layer.clip;c->group=layer.pending;c->group_depth=layer.group_depth;c->blend=layer.parent_blend;
  c->offset_x=layer.parent_offset_x;c->offset_y=layer.parent_offset_y;
  if(c->partial_tile) {
    memcpy(c->page_grid,layer.page_grid,sizeof(c->page_grid));memcpy(c->page_clip,layer.page_clip,sizeof(c->page_clip));
  }
  c->gray_groups=layer.parent_gray_groups;
  c->cmyk_groups=layer.parent_cmyk_groups;c->alpha_flags=layer.parent_alpha_flags;
  c->soft_mask=layer.soft_mask;c->soft_mask_owned=layer.soft_mask_owned;
  c->soft_mask_width=layer.soft_mask_width;c->soft_mask_height=layer.soft_mask_height;
  memset(c->groups,0,sizeof(c->groups));if(layer.group_depth) memcpy(c->groups,layer.pending_groups,layer.group_depth*sizeof(*c->groups));free(layer.pending_groups);
  c->layer_depth--;c->layer_bytes-=(size_t)source.stride*source.height+composite_size(&source,source_state);memset(c->layers+c->layer_depth,0,sizeof(*c->layers));
  if(commit && status==EXR_OK && active_damage(c)) {
    /* Propagate only the child marks, in the parent's coordinate system.
       Reading the mutable bitmap disables band tracking for that layer. */
    int x=layer.origin_x,y=layer.origin_y;
    if(source_state)
      mark_area(c,x+source_state->left,y+source_state->top,x+source_state->right,y+source_state->bottom);
    else if(layer.damage.band_height) {
      unsigned h=layer.damage.band_height;
      for(unsigned band=0;band*h<source.height;band++) if(layer.damage.bands[band].right) {
        unsigned bottom=(band+1)*h;
        mark_area(c,x+layer.damage.bands[band].left,y+band*h,x+layer.damage.bands[band].right,
                  y+(bottom<source.height ? bottom : source.height));
      }
    } else mark_area(c,x,y,x+source.width,y+source.height);
  }
  int recycle_zeroed=0;
  int recycle_clean=commit && status==EXR_OK && only_layer && !source_state &&
    !masked_state(c) && !c->composite && !c->soft_mask && !c->gray_groups && !c->cmyk_groups &&
    layer.opacity==1 && layer.blend==EXR_BLEND_NORMAL && source.channels==4 &&
    c->bitmap.channels==4 && layer.damage.band_height;
  if(commit && status==EXR_OK) {
    if(recycle_clean) {
      status=exr_composite_frame_zeroed(&c->bitmap,&source,layer.opacity,layer.blend,c->clip,masked_state(c),
        source_state,&layer.damage,layer.origin_x,layer.origin_y,&c->work,&c->control,e,&recycle_zeroed);
    } else {
      status=exr_composite_frame(&c->bitmap,&source,layer.opacity,layer.blend,c->clip,paint_state(c),
        source_state,&layer.damage,layer.origin_x,layer.origin_y,&c->work,&c->control,e);
    }
  }
  composite_recycle(c->pool,source_state,&source);
  if(status==EXR_OK && recycle_zeroed)
    exr_buffer_put_zeroed(c->pool,source.pixels,(size_t)source.stride*source.height);
  else
    exr_buffer_put(c->pool,source.pixels,(size_t)source.stride*source.height);
  for(i=c->depth;i<160;i++) c->saved_blend[i]=EXR_BLEND_NORMAL;
  return finish(c,status,e);
}
