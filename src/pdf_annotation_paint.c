/* SPDX-License-Identifier: MIT */
#include "pdf_raster_internal.h"
#include "canvas_internal.h"
#include "icc_internal.h"
#ifndef EXR_PDF_NO_EMBEDDED_ANNOTATION_FONT
#include "pdf_annotation_font.h"
#endif
typedef struct { const exr_draw_sink_ex *target; size_t depth; unsigned text; } paint_scope;
static exr_status scope_path(void *context,const exr_path_segment *path,size_t count,const double matrix[6],const exr_draw_style *style,exr_error *e) {
  paint_scope *s=context; return s->target->base.path(s->target->base.context,path,count,matrix,style,e);
}
static exr_status scope_path_cmyk(void *context,const exr_path_segment *path,size_t count,const double matrix[6],
  const exr_draw_style *style,const double fill[4],const double stroke[4],exr_error *e) {
  paint_scope *s=context; return s->target->path_cmyk(s->target->base.context,path,count,matrix,style,fill,stroke,e);
}
static exr_status scope_clip(void *context,const exr_path_segment *path,size_t count,const double matrix[6],exr_fill_rule rule,unsigned accumulate,exr_error *e) {
  paint_scope *s=context; return s->target->base.clip(s->target->base.context,path,count,matrix,rule,accumulate,e);
}
static exr_status scope_image(void *context,const exr_image_layer *image,const double matrix[6],double alpha,exr_error *e) {
  paint_scope *s=context; return s->target->base.image(s->target->base.context,image,matrix,alpha,e);
}
static exr_status scope_image_cmyk(void *context,const exr_image_layer *image,const exr_bitmap *inks,const double matrix[6],double alpha,exr_error *e) {
  paint_scope *s=context;return s->target->image_cmyk(s->target->base.context,image,inks,matrix,alpha,e);
}
static unsigned scope_image_space(void *context) {
  paint_scope *s=context;return s->target->image_space(s->target->base.context);
}
static exr_status scope_alpha_source(void *context,unsigned flags,exr_error *e) {
  paint_scope *s=context;return s->target->alpha_source(s->target->base.context,flags,e);
}
static exr_status scope_paint(void *context,const exr_paint_source *source,const double matrix[6],double alpha,exr_error *e) {
  paint_scope *s=context;return s->target->paint(s->target->base.context,source,matrix,alpha,e);
}
static exr_status scope_blend(void *context,exr_blend_mode mode,exr_error *e) {
  paint_scope *s=context;return s->target->blend(s->target->base.context,mode,e);
}
static exr_status scope_begin_layer(void *context,double opacity,exr_blend_mode mode,exr_error *e) {
  paint_scope *s=context;return s->target->begin_layer(s->target->base.context,opacity,mode,e);
}
static exr_status scope_begin_group(void *context,double opacity,exr_blend_mode mode,unsigned flags,exr_error *e) {
  paint_scope *s=context;return s->target->begin_group(s->target->base.context,opacity,mode,flags,e);
}
static exr_status scope_end_layer(void *context,unsigned commit,exr_error *e) {
  paint_scope *s=context;return s->target->end_layer(s->target->base.context,commit,e);
}
static exr_status scope_state(void *context,exr_draw_state state,exr_error *e) {
  paint_scope *s=context; exr_status status=s->target->base.state(s->target->base.context,state,e);
  if(status==EXR_OK) {
    if(state==EXR_DRAW_SAVE) s->depth++;
    else if(state==EXR_DRAW_RESTORE && s->depth) s->depth--;
    else if(state==EXR_DRAW_BEGIN_CLIP) s->text++;
    else if(state==EXR_DRAW_END_CLIP && s->text) s->text--;
  }
  return status;
}
/* A page's final clipping path must not affect its annotations. Unwind even a
   malformed stream's unmatched q/BT callbacks before leaving its outer scope. */
static exr_status scope_soft_mask(void *context,const unsigned char *mask,size_t width,size_t height,exr_error *e) {
  paint_scope *s=context;return s->target->soft_mask(s->target->base.context,mask,width,height,e);
}
static exr_status scope_extent(void *context,unsigned *width,unsigned *height,exr_error *e) {
  paint_scope *s=context;return s->target->extent(s->target->base.context,width,height,e);
}
/* The scope owns the sink context, so every optional callback needs a forwarder
   that unwraps it; copying the target's pointer directly would pass the scope as
   if it were the consumer. */
static exr_status scope_shading(void *context,const exr_bitmap *bitmap,const double matrix[6],exr_error *e) {
  paint_scope *s=context;return s->target->shading(s->target->base.context,bitmap,matrix,e);
}
static exr_status isolated(exr_pdf_file *file,uint32_t resources,const void *content,size_t size,const double matrix[6],
                             const double *box,unsigned layer,const exr_draw_sink_ex *sink,exr_pdf_program_fn program,void *context,
                             exr_raster_work *work,const exr_control *control,exr_error *e) {
  paint_scope scope={sink,0,0}; exr_draw_sink_ex consumer=*sink; exr_status status=EXR_OK;int begun=0;
  consumer.base.context=&scope; consumer.base.path=sink->base.path ? scope_path : NULL; consumer.base.clip=sink->base.clip ? scope_clip : NULL;
  consumer.base.image=sink->base.image ? scope_image : NULL; consumer.base.state=sink->base.state ? scope_state : NULL;
  consumer.blend=sink->blend ? scope_blend : NULL;
  consumer.begin_layer=sink->begin_layer ? scope_begin_layer : NULL;consumer.end_layer=sink->end_layer ? scope_end_layer : NULL;
  consumer.begin_group=sink->begin_group ? scope_begin_group : NULL;
  consumer.soft_mask=sink->soft_mask ? scope_soft_mask : NULL;consumer.extent=sink->extent ? scope_extent : NULL;
  consumer.shading=sink->shading ? scope_shading : NULL;
  consumer.path_cmyk=sink->path_cmyk ? scope_path_cmyk : NULL;
  consumer.image_cmyk=sink->image_cmyk ? scope_image_cmyk : NULL;
  consumer.image_space=sink->image_space ? scope_image_space : NULL;
  consumer.alpha_source=sink->alpha_source ? scope_alpha_source : NULL;
  consumer.paint=sink->paint ? scope_paint : NULL;
  if(sink->base.state) {
    status=sink->base.state(sink->base.context,EXR_DRAW_SAVE,e);
    if(status==EXR_OK && e && e->code!=EXR_OK) status=e->code;
    if(status!=EXR_OK) return status;
  }
  if(box && sink->base.clip) {
    exr_path_segment boundary[5]={0}; size_t i;
    const double x[4]={box[0],box[2],box[2],box[0]},y[4]={box[1],box[1],box[3],box[3]};
    for(i=0;i<4;i++) { boundary[i].verb=i ? EXR_PATH_LINE : EXR_PATH_MOVE; boundary[i].points[0]=(exr_path_point){x[i],y[i]}; }
    boundary[4].verb=EXR_PATH_CLOSE;
    status=sink->base.clip(sink->base.context,boundary,5,matrix,EXR_FILL_NONZERO,0,e);
    if(status==EXR_OK && e && e->code!=EXR_OK) status=e->code;
  }
  if(status==EXR_OK && layer) {
    status=exr_sink_begin_group(sink,1,EXR_BLEND_NORMAL,exr_pdf_group_flags(layer),e);
    if(status==EXR_OK) begun=1;
  }
  if(status==EXR_OK) {
    exr_canvas *canvas=exr_canvas_sink_target(sink);
    size_t layer_budget=canvas ? canvas->layer_limit : 0;
    /* A forwarding provider may keep the canvas but replace paint.
       Honor that callback without losing the canvas budget above. */
    exr_canvas *bitmap_canvas=canvas && canvas->fixed_bitmap && !box && !layer &&
                              exr_canvas_owns_paint(sink) ? canvas : NULL;
    status=exr_pdf_paint_content_ex(file,resources,content,size,matrix,&consumer,program,context,work,layer_budget,NULL,bitmap_canvas,control,e);
  }
  if(sink->base.state) {
    exr_error cleanup={0}; exr_status restored; size_t restore_count=scope.depth;
    while(scope.text--) {
      restored=sink->base.state(sink->base.context,EXR_DRAW_END_CLIP,&cleanup);
      if(restored==EXR_OK && cleanup.code!=EXR_OK) restored=cleanup.code;
      if(status==EXR_OK && restored!=EXR_OK) { status=restored; if(e) *e=cleanup; }
    }
    while(restore_count--) {
      memset(&cleanup,0,sizeof(cleanup));
      restored=sink->base.state(sink->base.context,EXR_DRAW_RESTORE,&cleanup);
      if(restored==EXR_OK && cleanup.code!=EXR_OK) restored=cleanup.code;
      if(status==EXR_OK && restored!=EXR_OK) { status=restored; if(e) *e=cleanup; }
    }
  }
  if(begun) {
    exr_error cleanup={0};exr_status ended=sink->end_layer(sink->base.context,status==EXR_OK,&cleanup);
    if(ended==EXR_OK && cleanup.code!=EXR_OK) ended=cleanup.code;
    if(status==EXR_OK && ended!=EXR_OK) { status=ended;if(e) *e=cleanup; }
  }
  if(sink->base.state) {
    exr_error cleanup={0};exr_status restored=sink->base.state(sink->base.context,EXR_DRAW_RESTORE,&cleanup);
    if(restored==EXR_OK && cleanup.code!=EXR_OK) restored=cleanup.code;
    if(status==EXR_OK && restored!=EXR_OK) { status=restored;if(e) *e=cleanup; }
  }
  return status;
}
static int missing(const exr_pdf_file *file,uint32_t id) {
  const exr_pdf_value *v=exr_pdf_value_at(file,id); return !v || v->kind==EXR_PDF_NULL;
}
static exr_status field(exr_pdf_file *file,uint32_t dict,const char *name,uint32_t *out,exr_error *e) {
  return exr_pdf_resolve(file,exr_pdf_get(file,dict,name),out,e);
}
#define name_is exr_pdf_name_is
static exr_status numbers(exr_pdf_file *file,uint32_t id,double *out,size_t count,exr_error *e) {
  const exr_pdf_value *v=exr_pdf_value_at(file,id); uint32_t at; size_t i;
  if(!v || v->kind!=EXR_PDF_ARRAY) return exr_fail(e,EXR_FORMAT,"PDF annotation rectangle/matrix is not an array");
  at=v->first;
  for(i=0;i<count;i++) {
    uint32_t number,next; exr_status status;
    if(at==EXR_PDF_NONE) break;
    next=exr_pdf_value_at(file,at)->next; status=exr_pdf_resolve(file,at,&number,e); if(status!=EXR_OK) return status;
    v=exr_pdf_value_at(file,number);
    if(!v || (v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL)) break;
    out[i]=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
    if(!isfinite(out[i]) || fabs(out[i])>1e7) return exr_fail(e,EXR_LIMIT,"PDF annotation coordinate exceeds budget");
    at=next;
  }
  return i==count && at==EXR_PDF_NONE ? EXR_OK : exr_fail(e,EXR_FORMAT,"Invalid PDF annotation rectangle/matrix coordinates");
}
static int multiply(double out[6],const double left[6],const double right[6]) {
  double m[6]; size_t i;
  m[0]=left[0]*right[0]+left[2]*right[1]; m[1]=left[1]*right[0]+left[3]*right[1];
  m[2]=left[0]*right[2]+left[2]*right[3]; m[3]=left[1]*right[2]+left[3]*right[3];
  m[4]=left[0]*right[4]+left[2]*right[5]+left[4]; m[5]=left[1]*right[4]+left[3]*right[5]+left[5];
  for(i=0;i<6;i++) if(!isfinite(m[i]) || fabs(m[i])>1e7) return 0;
  memcpy(out,m,sizeof(m)); return 1;
}
/* Missing normal appearances are drawn through the same sink as the page.
   Never execute /Contents or /DA as a content stream. IDs, unlike borrowed
   value pointers, stay valid across lazy indirect-object resolution. */
typedef enum {
  AP_HIGHLIGHT,AP_UNDERLINE,AP_STRIKE,AP_SQUIGGLY,AP_INK,AP_LINE,AP_SQUARE,
  AP_CIRCLE,AP_POLYGON,AP_POLYLINE,AP_FREETEXT,AP_STAMP,AP_WIDGET
} ap_kind;
static int ap_subtype(const exr_pdf_file *file,uint32_t name) {
  /* The prefix follows ap_kind. The other standard subtypes can still
     provide their own normal appearances, even with the Invisible flag. */
  static const char *const names[]={
    "Highlight","Underline","StrikeOut","Squiggly","Ink","Line","Square",
    "Circle","Polygon","PolyLine","FreeText","Stamp","Widget",
    "Text","Link","Caret","Popup","FileAttachment","Sound","Movie","Screen",
    "PrinterMark","TrapNet","Watermark","3D","Redact"
  };
  for(size_t i=0;i<sizeof(names)/sizeof(*names);i++)
    if(name_is(file,name,names[i])) return (int)i;
  return -1;
}
typedef struct {
  exr_pdf_file *file;
  const exr_draw_sink_ex *sink;
  const exr_control *control;
  exr_raster_work *work;
  exr_pdf_program_fn program;
  void *context;
  exr_font *fallback,*host;
  exr_icc *profile;
  size_t bytes;
} ap_page;
typedef struct {
  ap_page *page;
  exr_pdf_file *file;
  uint32_t id;
  ap_kind kind;
  exr_status status;
  exr_error *error;
  double rect[4],matrix[6],opacity,dashes[64];
  exr_draw_style style;
  exr_path_segment *segments;
  size_t count,capacity;
  unsigned underline,border_set,bevel;
} ap_painter;

static void ap_error(ap_painter *p,exr_status code,const char *message) {
  if(p->status==EXR_OK) p->status=exr_fail(p->error,code,"%s",message);
}
static void ap_result(ap_painter *p,exr_status status) {
  p->status=status==EXR_OK && p->error ? p->error->code : status;
}
static int ap_charge(ap_painter *p,size_t bytes) {
  if(p->status!=EXR_OK) return 0;
  if(bytes>(size_t)64*1024*1024-p->page->bytes || !exr_vector_work(p->page->work,1)) {
    ap_error(p,EXR_LIMIT,"PDF annotation work budget exceeded");
    return 0;
  }
  p->page->bytes+=bytes;
  return 1;
}
static uint32_t ap_get(ap_painter *p,uint32_t dict,const char *name) {
  uint32_t id=EXR_PDF_NONE;
  if(p->status==EXR_OK) p->status=field(p->file,dict,name,&id,p->error);
  return missing(p->file,id) ? EXR_PDF_NONE : id;
}
static uint32_t ap_array(ap_painter *p,uint32_t id) {
  const exr_pdf_value *v=exr_pdf_value_at(p->file,id);
  if(v && v->kind==EXR_PDF_ARRAY) return v->first;
  ap_error(p,EXR_FORMAT,"Expected PDF annotation array");
  return EXR_PDF_NONE;
}
static uint32_t ap_next(ap_painter *p,uint32_t *at) {
  uint32_t id=EXR_PDF_NONE,raw=*at;
  if(p->status!=EXR_OK) return id;
  if(raw==EXR_PDF_NONE) ap_error(p,EXR_FORMAT,"Incomplete PDF annotation array");
  else {
    *at=exr_pdf_value_at(p->file,raw)->next;
    p->status=exr_pdf_resolve(p->file,raw,&id,p->error);
  }
  return id;
}
static double ap_number(ap_painter *p,uint32_t id) {
  const exr_pdf_value *v=exr_pdf_value_at(p->file,id);
  if(v && (v->kind==EXR_PDF_INT || v->kind==EXR_PDF_REAL)) {
    double x=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
    if(isfinite(x) && fabs(x)<=1e7) return x;
    ap_error(p,EXR_LIMIT,"PDF annotation number exceeds budget");
  } else ap_error(p,EXR_FORMAT,"Expected PDF annotation number");
  return 0;
}
static double ap_unit(double x) { return fmin(1,fmax(0,x)); }
uint32_t exr_pdf_opaque_device_rgb(const double rgb[3]);
static uint32_t ap_color(ap_painter *p,const double *c,size_t n) {
  double rgb[3]={0};
  if(n==0) return 0; /* An empty colour array means transparent. */
  if(n==1) rgb[0]=rgb[1]=rgb[2]=c[0];
  else if(n==3) memcpy(rgb,c,sizeof(rgb));
  else if(n==4) {
    if(!p->page->profile && p->status==EXR_OK)
      p->status=exr_icc_default_cmyk(p->page->control,&p->page->profile,p->error);
    if(p->status!=EXR_OK) return 0;
    exr_device_cmyk_rgb(p->page->profile,c,rgb,1);
    p->status=exr_icc_deferred_status(p->page->profile,p->error);
  } else { ap_error(p,EXR_FORMAT,"Invalid PDF annotation colour length");return 0; }
  if(n!=4) return exr_pdf_opaque_device_rgb(rgb);
  uint32_t color=255;
  for(unsigned i=0;i<3;i++) color|=(uint32_t)floor(255*ap_unit(rgb[i])+.5)<<(24-i*8);
  return color;
}
static uint32_t ap_read_color(ap_painter *p,uint32_t dict,const char *key,uint32_t fallback) {
  uint32_t id=ap_get(p,dict,key);
  if(id==EXR_PDF_NONE) return fallback;
  uint32_t at=ap_array(p,id);
  double c[4];size_t n=0;
  while(at!=EXR_PDF_NONE && n<4 && p->status==EXR_OK)
    c[n++]=ap_unit(ap_number(p,ap_next(p,&at)));
  if(at!=EXR_PDF_NONE) ap_error(p,EXR_FORMAT,"Invalid PDF annotation colour");
  return ap_color(p,c,n);
}
static void ap_style(ap_painter *p) {
  uint32_t bs=ap_get(p,p->id,"BS"),dash=EXR_PDF_NONE,id;
  uint32_t color=p->kind==AP_HIGHLIGHT ? 0xffff00ffu : p->kind==AP_STAMP ? 0xb42b32ffu : 0x000000ffu;
  p->style=exr_draw_style_defaults();
  p->style.stroke=ap_read_color(p,p->id,"C",color);
  p->style.fill=ap_read_color(p,p->id,"IC",0);
  id=ap_get(p,p->id,"CA");
  p->opacity=id!=EXR_PDF_NONE ? ap_unit(ap_number(p,id)) : p->kind==AP_HIGHLIGHT ? .5 : 1;
  if(bs!=EXR_PDF_NONE) {
    if(exr_pdf_value_at(p->file,bs)->kind!=EXR_PDF_DICT) ap_error(p,EXR_FORMAT,"Invalid PDF annotation border style");
    p->border_set=1;
    id=ap_get(p,bs,"W");
    if(id!=EXR_PDF_NONE) p->style.line.width=ap_number(p,id);
    id=ap_get(p,bs,"S");
    p->underline=name_is(p->file,id,"U");
    p->bevel=name_is(p->file,id,"B") ? 1 : name_is(p->file,id,"I") ? 2 : 0;
    if(name_is(p->file,id,"D") || id==EXR_PDF_NONE) {
      dash=ap_get(p,bs,"D");
      if(dash==EXR_PDF_NONE && id!=EXR_PDF_NONE) {
        p->dashes[0]=3;p->style.dash_count=1;
      }
    }
  } else if((id=ap_get(p,p->id,"Border"))!=EXR_PDF_NONE) {
    uint32_t at=ap_array(p,id);
    p->border_set=1;
    for(unsigned i=0;i<3;i++) p->style.line.width=ap_number(p,ap_next(p,&at));
    if(at!=EXR_PDF_NONE) dash=ap_next(p,&at);
    if(at!=EXR_PDF_NONE) ap_error(p,EXR_FORMAT,"Invalid PDF annotation Border array");
  }
  if(p->style.line.width<0) ap_error(p,EXR_FORMAT,"Negative PDF annotation border width");
  if(dash!=EXR_PDF_NONE) {
    uint32_t at=ap_array(p,dash);double sum=0;
    while(at!=EXR_PDF_NONE && p->status==EXR_OK) {
      if(p->style.dash_count==64) { ap_error(p,EXR_LIMIT,"PDF annotation dash limit");break; }
      double d=ap_number(p,ap_next(p,&at));
      if(d<0) ap_error(p,EXR_FORMAT,"Negative PDF annotation dash");
      p->dashes[p->style.dash_count++]=d;sum+=d;
    }
    if(p->style.dash_count && !sum) ap_error(p,EXR_FORMAT,"Empty PDF annotation dash cycle");
  }
  if(p->style.dash_count) p->style.dashes=p->dashes;
}

typedef exr_path_point ap_point;
static ap_point ap_lerp(ap_point a,ap_point b,double f) {
  return (ap_point){a.x+f*(b.x-a.x),a.y+f*(b.y-a.y)};
}
static double ap_distance(ap_point a,ap_point b) { return hypot(b.x-a.x,b.y-a.y); }
static ap_point ap_read_point(ap_painter *p,uint32_t *at) {
  double x=ap_number(p,ap_next(p,at));
  double y=ap_number(p,ap_next(p,at));
  return (ap_point){x,y};
}
static void ap_add(ap_painter *p,exr_path_segment segment) {
  if(!ap_charge(p,sizeof(segment))) return;
  if(p->count==65536) { ap_error(p,EXR_LIMIT,"PDF annotation exceeds 65536 path segments");return; }
  if(!(p->count&255) && (p->status=exr_control_cancel(p->page->control,p->error))!=EXR_OK) return;
  if(!exr_grow((void **)&p->segments,&p->capacity,p->count+1,sizeof(segment))) {
    ap_error(p,EXR_MEMORY,"PDF annotation path allocation failed");return;
  }
  p->segments[p->count++]=segment;
}
static void ap_move(ap_painter *p,ap_point a) { ap_add(p,(exr_path_segment){EXR_PATH_MOVE,{a}}); }
static void ap_line(ap_painter *p,ap_point a) { ap_add(p,(exr_path_segment){EXR_PATH_LINE,{a}}); }
static void ap_cubic(ap_painter *p,ap_point a,ap_point b,ap_point c) { ap_add(p,(exr_path_segment){EXR_PATH_CUBIC,{a,b,c}}); }
static void ap_close(ap_painter *p) { ap_add(p,(exr_path_segment){.verb=EXR_PATH_CLOSE}); }
static void ap_rectangle(ap_painter *p,double x,double y,double w,double h) {
  ap_move(p,(ap_point){x,y});ap_line(p,(ap_point){x+w,y});
  ap_line(p,(ap_point){x+w,y+h});ap_line(p,(ap_point){x,y+h});ap_close(p);
}
static void ap_ellipse(ap_painter *p,double x,double y,double rx,double ry) {
  const double k=.5522847498307936;
  double a=rx*k,b=ry*k;
  ap_move(p,(ap_point){x+rx,y});
  ap_cubic(p,(ap_point){x+rx,y+b},(ap_point){x+a,y+ry},(ap_point){x,y+ry});
  ap_cubic(p,(ap_point){x-a,y+ry},(ap_point){x-rx,y+b},(ap_point){x-rx,y});
  ap_cubic(p,(ap_point){x-rx,y-b},(ap_point){x-a,y-ry},(ap_point){x,y-ry});
  ap_cubic(p,(ap_point){x+a,y-ry},(ap_point){x+rx,y-b},(ap_point){x+rx,y});ap_close(p);
}
static void ap_draw(ap_painter *p,const exr_path_segment *segments,size_t count,
                    const double matrix[6],exr_draw_style style,unsigned flags) {
  const exr_draw_sink_ex *sink=p->page->sink;
  if(!style.fill) flags&=~EXR_DRAW_FILL;
  if(!style.stroke || !style.line.width) flags&=~EXR_DRAW_STROKE;
  if(!flags || !count || p->status!=EXR_OK) return;
  style.flags=flags;
  style.fill=(style.fill&0xffffff00u)|(unsigned)floor(p->opacity*255+.5);
  style.stroke=(style.stroke&0xffffff00u)|(unsigned)floor(p->opacity*255+.5);
  if(sink->base.path) ap_result(p,sink->base.path(sink->base.context,segments,count,matrix,&style,p->error));
  else if(sink->path_cmyk) {
    double inks[2][4];
    if(!p->page->profile)
      p->status=exr_icc_default_cmyk(p->page->control,&p->page->profile,p->error);
    if(p->status!=EXR_OK) return;
    for(unsigned j=0;j<2;j++) {
      uint32_t color=j ? style.stroke : style.fill;
      double rgb[3]={ (color>>24)/255., ((color>>16)&255)/255., ((color>>8)&255)/255. };
      exr_device_cmyk_from_rgb(p->page->profile,rgb,inks[j]);
    }
    p->status=exr_icc_deferred_status(p->page->profile,p->error);
    if(p->status==EXR_OK)
      ap_result(p,sink->path_cmyk(sink->base.context,segments,count,matrix,&style,inks[0],inks[1],p->error));
  }
}
static void ap_flush(ap_painter *p,unsigned flags) {
  ap_draw(p,p->segments,p->count,p->matrix,p->style,flags);
  p->count=0;
}
static void ap_box(ap_painter *p,int ellipse) {
  double x=p->rect[0],y=p->rect[1],w=p->rect[2]-x,h=p->rect[3]-y;
  double d=p->style.stroke ? fmin(p->style.line.width,fmin(w,h))*.5 : 0;
  if(ellipse) ap_ellipse(p,x+w*.5,y+h*.5,w*.5-d,h*.5-d);
  else if(p->underline) {
    ap_rectangle(p,x,y,w,h);ap_flush(p,EXR_DRAW_FILL);
    ap_move(p,(ap_point){x,y+d});ap_line(p,(ap_point){x+w,y+d});
    ap_flush(p,EXR_DRAW_STROKE);return;
  } else ap_rectangle(p,x+d,y+d,w-2*d,h-2*d);
  ap_flush(p,EXR_DRAW_FILL|EXR_DRAW_STROKE);
  /* An inset reverses the light and shadow of a beveled frame. Keep the
     two faces inside the solid edge, out of the text's padding. */
  if(!ellipse && p->bevel && p->style.stroke && d>0 && fmin(w,h)>8*d) {
    uint32_t fill=p->style.fill;
    for(unsigned i=0;i<2;i++) {
      double a=i ? x+w-2*d : x+2*d,b=i ? y+h-2*d : y+2*d;
      double c=2*x+w-a,f=2*y+h-b,k=i ? -2*d : 2*d;
      p->style.fill=(p->bevel==1)==(i==0) ? 0xffffffffu : 0x808080ffu;
      ap_move(p,(ap_point){a,b});ap_line(p,(ap_point){a,f});ap_line(p,(ap_point){c,f});
      ap_line(p,(ap_point){c-k,f-k});ap_line(p,(ap_point){a+k,f-k});
      ap_line(p,(ap_point){a+k,b+k});ap_close(p);ap_flush(p,EXR_DRAW_FILL);
    }
    p->style.fill=fill;
  }
}

static double ap_cross(ap_point a,ap_point b,ap_point c) {
  return (b.x-a.x)*(c.y-a.y)-(b.y-a.y)*(c.x-a.x);
}
static void ap_swap(ap_point *a,ap_point *b) { ap_point t=*a;*a=*b;*b=t; }
static void ap_quad(ap_painter *p,ap_point a,ap_point b,ap_point c,ap_point d) {
  /* The first edge follows the text. Pair adjacent ends for both Acrobat's
     Z order and perimeter order. Preserve the baseline of vertical text. */
  if((b.x-a.x)*(d.x-c.x)+(b.y-a.y)*(d.y-c.y)<0) ap_swap(&c,&d);
  if(fabs(b.x-a.x)>=fabs(b.y-a.y) && a.y+b.y<c.y+d.y) {
    ap_swap(&a,&c);ap_swap(&b,&d);
  }
  if(ap_cross(a,b,c)>0) { ap_swap(&a,&b);ap_swap(&c,&d); }
  if(ap_cross(a,b,c)>=0 || ap_cross(a,b,d)>=0 || ap_cross(c,d,a)<=0 || ap_cross(c,d,b)<=0) {
    ap_error(p,EXR_FORMAT,"Invalid PDF markup quadrilateral");return;
  }
  double width=ap_distance(c,d),height=.5*(ap_distance(a,c)+ap_distance(b,d));
  if(p->kind==AP_HIGHLIGHT) {
    /* A single nonzero fill keeps overlapping runs at the requested opacity. */
    double dx=(d.x-c.x)/width,dy=(d.y-c.y)/width;
    double radius=fmin(height*.22,width*.25);
    ap_move(p,a);ap_line(p,b);
    ap_cubic(p,(ap_point){b.x+radius*dx,b.y+radius*dy},(ap_point){d.x+radius*dx,d.y+radius*dy},d);
    ap_line(p,c);
    ap_cubic(p,(ap_point){c.x-radius*dx,c.y-radius*dy},(ap_point){a.x-radius*dx,a.y-radius*dy},a);
    ap_close(p);
  } else if(p->kind==AP_SQUIGGLY) {
    double steps=ceil(width/fmax(.5,height*.16));
    if(steps>16384) { ap_error(p,EXR_LIMIT,"PDF squiggly exceeds 16384 intervals");return; }
    ap_move(p,ap_lerp(c,a,.065));
    for(unsigned j=1;j<=(unsigned)steps && p->status==EXR_OK;j++) {
      double f=j/steps;
      ap_line(p,ap_lerp(ap_lerp(c,d,f),ap_lerp(a,b,f),j&1 ? .19 : .065));
    }
  } else {
    /* Sit just inside the baseline and leave room for a thick pen. */
    double pos=p->kind==AP_STRIKE ? .5 : fmin(.5,fmax(1./16.,p->style.line.width/(2*height)));
    ap_move(p,ap_lerp(c,a,pos));ap_line(p,ap_lerp(d,b,pos));
  }
}
static void ap_markup(ap_painter *p) {
  uint32_t id=ap_get(p,p->id,"QuadPoints");
  if(id==EXR_PDF_NONE) {
    const double *b=p->rect;
    ap_quad(p,(ap_point){b[0],b[3]},(ap_point){b[2],b[3]},(ap_point){b[0],b[1]},(ap_point){b[2],b[1]});
  } else {
    uint32_t at=ap_array(p,id);
    if(at==EXR_PDF_NONE) ap_error(p,EXR_FORMAT,"Empty PDF markup QuadPoints");
    while(at!=EXR_PDF_NONE && p->status==EXR_OK) {
      ap_point q[4];
      for(unsigned j=0;j<4;j++) q[j]=ap_read_point(p,&at);
      if(p->status==EXR_OK) ap_quad(p,q[0],q[1],q[2],q[3]);
    }
  }
  p->style.line.join=EXR_JOIN_ROUND;
  p->style.fill=p->style.stroke;
  ap_flush(p,p->kind==AP_HIGHLIGHT ? EXR_DRAW_FILL : EXR_DRAW_STROKE);
}
static void ap_ink(ap_painter *p) {
  uint32_t strokes=ap_array(p,ap_get(p,p->id,"InkList"));
  size_t n=0;
  p->style.line.cap=EXR_CAP_ROUND;p->style.line.join=EXR_JOIN_ROUND;
  while(strokes!=EXR_PDF_NONE && p->status==EXR_OK) {
    if(++n>16384) { ap_error(p,EXR_LIMIT,"PDF ink stroke limit exceeded");break; }
    uint32_t at=ap_array(p,ap_next(p,&strokes));
    ap_point first=ap_read_point(p,&at);
    ap_move(p,first);
    if(at==EXR_PDF_NONE) ap_line(p,first); /* Round-capped zero-length dot. */
    while(at!=EXR_PDF_NONE && p->status==EXR_OK) ap_line(p,ap_read_point(p,&at));
  }
  ap_flush(p,EXR_DRAW_STROKE);
}
static void ap_ending(ap_painter *p,uint32_t id,ap_point tip,ap_point next) {
  double len=ap_distance(tip,next);
  if(p->status!=EXR_OK || !len || !p->style.line.width || id==EXR_PDF_NONE || name_is(p->file,id,"None")) return;
  double size=fmin(len*.45,fmax(5,4*p->style.line.width));
  double dx=(next.x-tip.x)*size/len,dy=(next.y-tip.y)*size/len;
  int reverse=name_is(p->file,id,"ROpenArrow") || name_is(p->file,id,"RClosedArrow");
  int closed=name_is(p->file,id,"ClosedArrow") || name_is(p->file,id,"RClosedArrow");
  if(reverse) { dx=-dx;dy=-dy; }
  if(reverse || closed || name_is(p->file,id,"OpenArrow")) {
    ap_move(p,(ap_point){tip.x+dx-.5*dy,tip.y+dy+.5*dx});ap_line(p,tip);
    ap_line(p,(ap_point){tip.x+dx+.5*dy,tip.y+dy-.5*dx});
    if(closed) ap_close(p);
  } else if(name_is(p->file,id,"Circle")) ap_ellipse(p,tip.x,tip.y,size*.5,size*.5);
  else if(name_is(p->file,id,"Square")) ap_rectangle(p,tip.x-size*.5,tip.y-size*.5,size,size);
  else if(name_is(p->file,id,"Diamond")) {
    ap_move(p,(ap_point){tip.x-dx*.5,tip.y-dy*.5});ap_line(p,(ap_point){tip.x-dy*.5,tip.y+dx*.5});
    ap_line(p,(ap_point){tip.x+dx*.5,tip.y+dy*.5});ap_line(p,(ap_point){tip.x+dy*.5,tip.y-dx*.5});ap_close(p);
  } else if(name_is(p->file,id,"Butt") || name_is(p->file,id,"Slash")) {
    double slant=name_is(p->file,id,"Slash") ? .25 : 0;
    ap_move(p,(ap_point){tip.x-dy*.5+dx*slant,tip.y+dx*.5+dy*slant});
    ap_line(p,(ap_point){tip.x+dy*.5-dx*slant,tip.y-dx*.5-dy*slant});
  } else return;
  uint32_t interior=p->style.fill;
  if(closed && exr_pdf_get(p->file,p->id,"IC")==EXR_PDF_NONE) p->style.fill=p->style.stroke;
  if(p->count) ap_flush(p,EXR_DRAW_STROKE|(p->segments[p->count-1].verb==EXR_PATH_CLOSE ? EXR_DRAW_FILL : 0));
  p->style.fill=interior;
}
static void ap_vertices(ap_painter *p) {
  int polygon=p->kind==AP_POLYGON;
  uint32_t at=ap_array(p,ap_get(p,p->id,p->kind==AP_LINE ? "L" : "Vertices"));
  ap_point first=ap_read_point(p,&at);
  ap_point second=ap_read_point(p,&at);
  ap_point prev=first,last=second;
  ap_move(p,first);ap_line(p,second);
  if(p->kind==AP_LINE && at!=EXR_PDF_NONE) ap_error(p,EXR_FORMAT,"Invalid PDF line coordinates");
  if(polygon && at==EXR_PDF_NONE) ap_error(p,EXR_FORMAT,"PDF polygon needs three vertices");
  while(at!=EXR_PDF_NONE && p->status==EXR_OK) {
    prev=last;last=ap_read_point(p,&at);ap_line(p,last);
  }
  if(polygon) ap_close(p);
  ap_flush(p,EXR_DRAW_STROKE|(polygon ? EXR_DRAW_FILL : 0));
  uint32_t le=ap_get(p,p->id,"LE");
  if(!polygon && le!=EXR_PDF_NONE) {
    at=ap_array(p,le);
    uint32_t start=ap_next(p,&at);
    uint32_t end=ap_next(p,&at);
    if(at!=EXR_PDF_NONE) ap_error(p,EXR_FORMAT,"Invalid PDF line endings");
    p->style.dashes=NULL;p->style.dash_count=0;p->style.line.join=EXR_JOIN_ROUND;
    ap_ending(p,start,first,second);ap_ending(p,end,last,prev);
  }
}

/* A field may be a merged widget or inherit its value and appearance from
   several non-terminal fields. Only DA and Q fall back to AcroForm. */
typedef struct { uint32_t ids[32],acroform;size_t count; } ap_fields;
static void ap_parents(ap_painter *p,ap_fields *f) {
  uint32_t id=p->id;
  while(id!=EXR_PDF_NONE && p->status==EXR_OK) {
    if(exr_pdf_value_at(p->file,id)->kind!=EXR_PDF_DICT) { ap_error(p,EXR_FORMAT,"Invalid PDF widget parent");return; }
    for(size_t i=0;i<f->count;i++) if(id==f->ids[i]) { ap_error(p,EXR_FORMAT,"Cyclic PDF widget parent");return; }
    if(f->count==32) { ap_error(p,EXR_LIMIT,"PDF widget parent depth exceeds 32");return; }
    f->ids[f->count++]=id;
    id=ap_get(p,id,"Parent");
  }
  f->acroform=ap_get(p,exr_pdf_root(p->file),"AcroForm");
}
static uint32_t ap_inherit(ap_painter *p,const ap_fields *f,const char *name) {
  for(size_t i=0;i<f->count;i++) {
    uint32_t id=ap_get(p,f->ids[i],name);
    if(id!=EXR_PDF_NONE) return id;
  }
  if(!strcmp(name,"DA") || !strcmp(name,"Q")) return ap_get(p,f->acroform,name);
  return EXR_PDF_NONE;
}
static unsigned ap_unsigned(ap_painter *p,uint32_t id) {
  if(id==EXR_PDF_NONE) return 0;
  const exr_pdf_value *v=exr_pdf_value_at(p->file,id);
  if(!v || v->kind!=EXR_PDF_INT || v->u.integer<0 || (uint64_t)v->u.integer>UINT32_MAX) {
    ap_error(p,EXR_FORMAT,"Invalid PDF widget integer");return 0;
  }
  return (unsigned)v->u.integer;
}
static int ap_equal(ap_painter *p,uint32_t a,uint32_t b) {
  size_t n=0,m=0;
  const unsigned char *x=exr_pdf_bytes(p->file,a,&n),*y=exr_pdf_bytes(p->file,b,&m);
  return x && y && n==m && !memcmp(x,y,n);
}
static uint32_t ap_choice(ap_painter *p,const ap_fields *f,uint32_t value) {
  uint32_t opt=ap_inherit(p,f,"Opt"),indices=ap_inherit(p,f,"I");
  const exr_pdf_value *v=exr_pdf_value_at(p->file,value);
  if(v && v->kind==EXR_PDF_ARRAY) {
    uint32_t items=v->first;
    value=items==EXR_PDF_NONE ? EXR_PDF_NONE : ap_next(p,&items);
  }
  if(opt==EXR_PDF_NONE) return value;
  uint32_t at=ap_array(p,opt);
  unsigned selected=UINT32_MAX,index=0;
  if(indices!=EXR_PDF_NONE && value==EXR_PDF_NONE) {
    uint32_t items=ap_array(p,indices);
    if(items!=EXR_PDF_NONE) selected=ap_unsigned(p,ap_next(p,&items));
  }
  while(at!=EXR_PDF_NONE && p->status==EXR_OK) {
    if(index==16384 || !ap_charge(p,16)) { ap_error(p,EXR_LIMIT,"PDF widget option limit exceeded");break; }
    uint32_t key=ap_next(p,&at),label=key;
    v=exr_pdf_value_at(p->file,key);
    if(v && v->kind==EXR_PDF_ARRAY) {
      uint32_t pair=v->first;
      key=ap_next(p,&pair);label=ap_next(p,&pair);
    }
    if(selected==index++ || ap_equal(p,key,value)) return label;
  }
  return value;
}
static char *ap_string(ap_painter *p,uint32_t id) {
  char *s=NULL;
  if(p->status!=EXR_OK || id==EXR_PDF_NONE) return NULL;
  const exr_pdf_value *v=exr_pdf_value_at(p->file,id);
  if(v && v->kind==EXR_PDF_NAME) {
    size_t n;const unsigned char *data=exr_pdf_bytes(p->file,id,&n);
    if(n>4096) ap_error(p,EXR_LIMIT,"PDF annotation label exceeds 4 KiB");
    else if(!(s=exr_copy((const char *)data,n))) ap_error(p,EXR_MEMORY,"PDF annotation name allocation failed");
  } else p->status=exr_pdf_metadata_string(p->file,id,&s,p->error);
  if(s) ap_charge(p,strlen(s));
  return s;
}
typedef struct { ap_painter *p;double size;uint32_t color;unsigned align,multiline,cells; } ap_text;
/* Read just the style operands. Strings, comments and escaped names follow
   the normal PDF lexer, with no evaluation of arbitrary drawing operators. */
static exr_status ap_da_op(void *context,exr_pdf_file *arena,const char *op,const uint32_t *args,size_t n,exr_error *e) {
  ap_text *t=context;
  size_t count=!strcmp(op,"g") ? 1 : !strcmp(op,"rg") ? 3 : !strcmp(op,"k") ? 4 : 0;
  double c[4]={0};int font=!strcmp(op,"Tf");
  if(!font && !count) return EXR_OK;
  if(n!=(font ? 2 : count)) return EXR_OK;
  for(size_t i=font ? 1 : 0;i<n;i++) {
    const exr_pdf_value *v=exr_pdf_value_at(arena,args[i]);
    if(!v || (v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL)) return EXR_OK;
    double x=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
    if(!isfinite(x) || fabs(x)>1e7) return exr_fail(e,EXR_LIMIT,"PDF annotation style operand exceeds budget");
    if(font) t->size=fabs(x);
    else c[i]=ap_unit(x);
  }
  if(!font) t->color=ap_color(t->p,c,n);
  return t->p->status;
}
static void ap_da(ap_text *t,uint32_t id) {
  ap_painter *p=t->p;
  if(id==EXR_PDF_NONE || p->status!=EXR_OK) return;
  if(exr_pdf_value_at(p->file,id)->kind!=EXR_PDF_STRING) { ap_error(p,EXR_FORMAT,"Invalid PDF default appearance");return; }
  size_t n;const unsigned char *data=exr_pdf_bytes(p->file,id,&n);
  if(n>65536) { ap_error(p,EXR_LIMIT,"PDF default appearance exceeds 64 KiB");return; }
  if(ap_charge(p,n)) p->status=exr_pdf_syntax_ops(data,n,ap_da_op,t,32,p->page->control,p->error);
}
exr_status exr_pdf_annotation_default_font(exr_font **out,exr_error *error) {
#ifndef EXR_PDF_NO_EMBEDDED_ANNOTATION_FONT
  exr_font_input built_in={annotation_font,sizeof(annotation_font),0};
  return exr_font_create(&built_in,1,out,error);
#else
  (void)error; *out=NULL; return EXR_OK;
#endif
}
static exr_font *ap_font(ap_painter *p,const char *text) {
  ap_page *page=p->page;
  if(!page->fallback && !page->host) {
    p->status=exr_pdf_annotation_default_font(&page->fallback,p->error);
    if(p->status!=EXR_OK) return NULL;
    if(page->program) {
      exr_error probe={0};exr_pdf_font_info info={0};exr_font_input source={0};
      info.kind=EXR_PDF_TYPE1;info.base_name="Helvetica";
      exr_status status=page->program(page->context,&info,&source,&probe);
      if(status==EXR_OK && source.data) status=exr_font_create(&source,1,&page->host,&probe);
      if(status==EXR_MEMORY || status==EXR_CANCELLED || status==EXR_LIMIT) {
        p->status=status;if(p->error) *p->error=probe;return NULL;
      }
    }
  }
  if(page->host && page->fallback) {
    size_t at=0,n=strlen(text);uint32_t cp;
    while(at<n && exr_next(text,n,&at,&cp))
      if(cp>=32 && !exr_font_has_glyph(page->host,0,cp)) return page->fallback;
  }
  return page->host ? page->host : page->fallback;
}
static void ap_text_line(ap_text *t,exr_font *font,const exr_shaped_glyph *glyphs,size_t n,
                         double size,double x,double y) {
  ap_painter *p=t->p;
  exr_draw_style style=exr_draw_style_defaults();style.fill=t->color;
  for(size_t i=0;i<n && p->status==EXR_OK;i++) {
    const exr_shaped_glyph *g=glyphs+i;
    if(g->flags&EXR_GLYPH_HIDDEN) continue;
    exr_path_segment *path=NULL;size_t count=0;
    double local[6]={size/1000,0,0,size/1000,x+g->offset_x*size/100,y+g->offset_y*size/100},matrix[6];
    if(!multiply(matrix,p->matrix,local)) { ap_error(p,EXR_LIMIT,"PDF annotation glyph transform exceeds budget");break; }
    p->status=exr_font_glyph_outline(font,0,g->glyph,&path,&count,p->page->control,p->error);
    if(ap_charge(p,count*sizeof(*path))) ap_draw(p,path,count,matrix,style,EXR_DRAW_FILL);
    free(path);x+=g->advance_x*size/100;
  }
}
/* A comb field distributes characters over the entire rectangle. Shape
   each character separately so ligatures cannot join adjacent cells. */
static void ap_comb(ap_text *t,const char *s,exr_font *font,const exr_shape_options *options,double size) {
  ap_painter *p=t->p;
  size_t bytes=strlen(s),at=0;
  unsigned used=0;uint32_t cp;
  while(used<t->cells && at<bytes && exr_next(s,bytes,&at,&cp)) {
    if(used==16384) { ap_error(p,EXR_LIMIT,"PDF comb text exceeds 16384 characters");return; }
    used++;
  }
  unsigned first=t->align==2 ? t->cells-used : t->align==1 ? (t->cells-used)/2 : 0;
  double step=(p->rect[2]-p->rect[0])/t->cells;
  if(!t->size) size=fmin(size,step*.9);
  double y=(p->rect[1]+p->rect[3])*.5-size*.34;
  at=0;
  for(unsigned i=0;i<used && p->status==EXR_OK;i++) {
    size_t start=at,n=0;
    exr_shaped_glyph *glyphs=NULL;
    if(!exr_next(s,bytes,&at,&cp) || !ap_charge(p,sizeof(*glyphs))) break;
    p->status=exr_shape(font,0,s+start,at-start,options,&glyphs,&n,p->error);
    if(p->status==EXR_OK) {
      double x=p->rect[0]+(first+i+.5)*step;
      for(size_t j=0;j<n;j++) if(!(glyphs[j].flags&EXR_GLYPH_HIDDEN)) x-=glyphs[j].advance_x*size/200;
      ap_text_line(t,font,glyphs,n,size,x,y);
    }
    free(glyphs);
  }
}
static void ap_label(ap_text *t,char *s) {
  ap_painter *p=t->p;
  if(!s || !*s || p->status!=EXR_OK || !t->color) return;
  double inset=fmax(2,p->style.line.width*(p->bevel ? 2 : 1)+1);
  double horizontal=inset;
  if(p->kind==AP_STAMP) horizontal=fmax(inset,(p->rect[2]-p->rect[0])*.08);
  double w=p->rect[2]-p->rect[0]-2*horizontal,h=p->rect[3]-p->rect[1]-2*inset;
  if(w<=0 || h<=0) return;
  exr_font *font=ap_font(p,s);
  if(!font) return;
  exr_shape_options options=exr_shape_defaults();
  options.font_size=100;
  if(p->page->control) options.control=*p->page->control;
  if(!t->multiline) for(char *c=s;*c;c++) if(*c=='\n' || *c=='\r') *c=' ';
  double size=t->size ? t->size : fmin(p->kind==AP_STAMP ? h*.8 : 14,h*.8);
  if(t->cells) { ap_comb(t,s,font,&options,size);return; }
  double y=p->rect[3]-inset-size*.83;
  while(*s && p->status==EXR_OK && (!t->multiline || y+size>p->rect[1])) {
    size_t len=strcspn(s,"\r\n"),n=0,first=0;
    exr_shaped_glyph *glyphs=NULL;
    if(!len) y-=1.2*size;
    else p->status=exr_shape(font,0,s,len,&options,&glyphs,&n,p->error);
    while(first<n && p->status==EXR_OK) {
      size_t end=first,space=first;double advance=0,at_space=0;
      while(end<n) {
        const exr_shaped_glyph *g=glyphs+end;
        double a=g->flags&EXR_GLYPH_HIDDEN ? 0 : g->advance_x/100.;
        if(t->multiline && end>first && g->start!=glyphs[end-1].start && (advance+a)*size>w) {
          if(space>first) { end=space;advance=at_space; }
          break;
        }
        end++;advance+=a;
        if(g->start<len && s[g->start]==' ') { space=end;at_space=advance; }
      }
      if(!t->multiline) {
        if(!t->size && advance*size>w) size=w/advance;
        y=(p->rect[1]+p->rect[3])*.5-size*.34;
      }
      double x=p->rect[0]+horizontal;
      if(t->align==1 || t->align==2) x+=fmax(0,w-advance*size)*t->align*.5;
      ap_text_line(t,font,glyphs+first,end-first,size,x,y);
      first=end;y-=1.2*size;
      if(y+size<=p->rect[1]) break;
    }
    free(glyphs);s+=len;
    if(*s=='\r') { s++;if(*s=='\n') s++; }
    else if(*s=='\n') s++;
  }
}

static int ap_checked(ap_painter *p,const ap_fields *f,uint32_t value,int radio) {
  uint32_t state=ap_get(p,p->id,"AS");
  /* A form saved with NeedAppearances may have an old checkbox /AS.
     The field value controls the replacement for that missing stream.
     A radio group's individual /AS still distinguishes its children. */
  if(!radio && state!=EXR_PDF_NONE && value!=EXR_PDF_NONE) {
    uint32_t id=ap_get(p,f->acroform,"NeedAppearances");
    const exr_pdf_value *need=exr_pdf_value_at(p->file,id);
    if(need && need->kind==EXR_PDF_BOOL && need->u.integer) state=EXR_PDF_NONE;
  }
  size_t n=0;
  const unsigned char *s=exr_pdf_bytes(p->file,state!=EXR_PDF_NONE ? state : value,&n);
  if(!s || !n || (n==3 && !memcmp(s,"Off",3))) return 0;
  if(state!=EXR_PDF_NONE || !radio || f->count<2) return 1;
  /* Without individual /AS states a radio group's /V is shared by every
     kid. Match the selected export value or zero-based on-state name. */
  unsigned index=0,number=0;
  int numeric=n<=5;
  for(size_t i=0;numeric && i<n;i++) {
    numeric=s[i]>='0' && s[i]<='9';
    if(numeric) number=number*10+s[i]-'0';
  }
  uint32_t kids=ap_get(p,f->ids[1],"Kids");
  if(kids==EXR_PDF_NONE) return 1;
  uint32_t at=ap_array(p,kids),options=ap_inherit(p,f,"Opt");
  uint32_t option=options==EXR_PDF_NONE ? EXR_PDF_NONE : ap_array(p,options);
  while(at!=EXR_PDF_NONE && p->status==EXR_OK) {
    if(index==16384 || !ap_charge(p,16)) { ap_error(p,EXR_LIMIT,"PDF radio group limit exceeded");return 0; }
    uint32_t kid=ap_next(p,&at);
    uint32_t export_value=option==EXR_PDF_NONE ? EXR_PDF_NONE : ap_next(p,&option);
    if(kid==p->id) {
      if(numeric) return index==number;
      if(export_value!=EXR_PDF_NONE) return ap_equal(p,export_value,value);
      return !index && at==EXR_PDF_NONE;
    }
    index++;
  }
  return 0;
}
static void ap_button(ap_painter *p,int radio,int checked,uint32_t mark) {
  double w=p->rect[2]-p->rect[0],h=p->rect[3]-p->rect[1],side=fmin(w,h);
  double x=p->rect[0]+w*.5,y=p->rect[1]+h*.5;
  if(radio) {
    double radius=fmax(0,side-(p->style.stroke ? p->style.line.width : 0))*.5;
    ap_ellipse(p,x,y,radius,radius);
    ap_flush(p,EXR_DRAW_FILL|EXR_DRAW_STROKE);
  } else ap_box(p,0);
  if(!checked) return;
  if(radio) {
    ap_ellipse(p,x,y,side*.25,side*.25);
    p->style.fill=mark;ap_flush(p,EXR_DRAW_FILL);
  } else {
    p->style=exr_draw_style_defaults();p->style.stroke=mark;
    p->style.line.width=side*.115;p->style.line.cap=EXR_CAP_ROUND;p->style.line.join=EXR_JOIN_ROUND;
    ap_move(p,(ap_point){x-.28*side,y});ap_line(p,(ap_point){x-.08*side,y-.22*side});
    ap_line(p,(ap_point){x+.28*side,y+.25*side});ap_flush(p,EXR_DRAW_STROKE);
  }
}
static void ap_widget(ap_painter *p) {
  ap_fields f={0};ap_parents(p,&f);
  uint32_t type=ap_inherit(p,&f,"FT");
  int button=name_is(p->file,type,"Btn"),choice=name_is(p->file,type,"Ch");
  if(!button && !choice && !name_is(p->file,type,"Tx")) return;
  unsigned flags=ap_unsigned(p,ap_inherit(p,&f,"Ff"));
  uint32_t value=ap_inherit(p,&f,"V"),mk=ap_get(p,p->id,"MK");
  if(mk!=EXR_PDF_NONE) {
    /* A producer may supply an empty appearance characteristics dictionary
       for a field over a preprinted rule. Omitted BC requests no border. */
    uint32_t edge=p->border_set || exr_pdf_get(p->file,p->id,"C")!=EXR_PDF_NONE ? p->style.stroke : 0;
    p->style.stroke=ap_read_color(p,mk,"BC",edge);
    p->style.fill=ap_read_color(p,mk,"BG",p->style.fill);
  }
  ap_text text={p,0,0x000000ffu,0,0,0};
  if(button && !(flags&65536)) {
    int radio=(flags&32768)!=0;
    int checked=ap_checked(p,&f,value,radio);
    ap_button(p,radio,checked,p->style.stroke ? p->style.stroke : text.color);
    return;
  }
  if(p->style.fill || p->style.stroke) ap_box(p,0);
  ap_da(&text,ap_inherit(p,&f,"DA"));
  text.align=button ? 1 : ap_unsigned(p,ap_inherit(p,&f,"Q"));
  text.multiline=!choice && !button && (flags&4096);
  if(!choice && !button && (flags&(1u<<24)) && !(flags&(4096u|8192u|(1u<<20))))
    text.cells=ap_unsigned(p,ap_inherit(p,&f,"MaxLen"));
  if(choice) value=ap_choice(p,&f,value);
  if(button) value=ap_get(p,mk,"CA");
  char *s=ap_string(p,value);
  if(s && !choice && !button && (flags&8192)) {
    size_t at=0,n=strlen(s),count=0;uint32_t cp;
    while(at<n && exr_next(s,n,&at,&cp)) s[count++]='*';
    s[count]=0;
  }
  ap_label(&text,s);free(s);
}
static void ap_note(ap_painter *p) {
  ap_text text={p,12,0x000000ffu,0,1,0};
  if(p->kind==AP_STAMP) {
    uint32_t id=ap_get(p,p->id,"Name");
    char *s=ap_string(p,id);
    if(!p->border_set) p->style.line.width=fmin(3,(p->rect[3]-p->rect[1])*.065);
    text.align=1;text.multiline=0;text.size=0;text.color=p->style.stroke;
    p->style.line.join=EXR_JOIN_ROUND;
    ap_box(p,0);
    char standard[]="Draft";
    ap_label(&text,s && *s ? s : standard);
    free(s);
  } else {
    if(!p->border_set) p->style.line.width=0;
    if(!p->style.line.width && exr_pdf_get(p->file,p->id,"IC")==EXR_PDF_NONE &&
       exr_pdf_get(p->file,p->id,"C")!=EXR_PDF_NONE) p->style.fill=p->style.stroke;
    ap_box(p,0);
    ap_da(&text,ap_get(p,p->id,"DA"));
    text.align=ap_unsigned(p,ap_get(p,p->id,"Q"));
    char *s=ap_string(p,ap_get(p,p->id,"Contents"));
    ap_label(&text,s);free(s);
  }
}

/* NoZoom and NoRotate pivot at the annotation's upper left in default user
   space. Keep the transformed anchor, including crop and tile translations. */
static void ap_transform(const double initial[6],const double rect[4],unsigned flags,unsigned rotation,double out[6]) {
  static const double identity[6]={1,0,0,1,0,0};
  if(!initial) initial=identity;
  double x=rect[0],y=rect[3];
  memcpy(out,initial,6*sizeof(double));
  if(flags&16u) {
    for(unsigned n=rotation/90;n;n--) {
      double a=out[0],b=out[1];
      out[0]=out[2];out[1]=out[3];out[2]=-a;out[3]=-b;
    }
  }
  if(flags&8u) {
    double sx=hypot(out[0],out[1]),sy=hypot(out[2],out[3]);
    if(sx) { out[0]/=sx;out[1]/=sx; }
    if(sy) { out[2]/=sy;out[3]/=sy; }
  }
  out[4]+=(initial[0]-out[0])*x+(initial[2]-out[2])*y;
  out[5]+=(initial[1]-out[1])*x+(initial[3]-out[3])*y;
}
static exr_status synthesize(ap_page *page,uint32_t id,unsigned flags,unsigned rotation,
                             const double initial[6],exr_error *e) {
  const exr_draw_sink_ex *sink=page->sink;
  ap_painter p={0};p.page=page;p.file=page->file;p.id=id;p.error=e;
  uint32_t type=ap_get(&p,id,"Subtype");
  int subtype=ap_subtype(p.file,type);
  if(subtype<0 || subtype>AP_WIDGET) return p.status;
  p.kind=(ap_kind)subtype;
  uint32_t rect=ap_get(&p,id,"Rect");
  if(p.status==EXR_OK) p.status=numbers(p.file,rect,p.rect,4,e);
  if(p.status!=EXR_OK) return p.status;
  for(unsigned i=0;i<2;i++) if(p.rect[i]>p.rect[i+2]) { double v=p.rect[i];p.rect[i]=p.rect[i+2];p.rect[i+2]=v; }
  if(p.rect[0]==p.rect[2] || p.rect[1]==p.rect[3]) return EXR_OK;
  ap_transform(initial,p.rect,flags,rotation,p.matrix);
  ap_style(&p);
  if(p.status!=EXR_OK || !p.opacity) return p.status;
  void *ctx=sink->base.context;int saved=0,begun=0;
  exr_blend_mode blend=p.kind==AP_HIGHLIGHT ? EXR_BLEND_MULTIPLY : EXR_BLEND_NORMAL;
  if(sink->base.state) {
    ap_result(&p,sink->base.state(ctx,EXR_DRAW_SAVE,e));
    if(p.status!=EXR_OK) return p.status;
    saved=1;
  }
  if(saved && sink->base.clip) {
    ap_rectangle(&p,p.rect[0],p.rect[1],p.rect[2]-p.rect[0],p.rect[3]-p.rect[1]);
    if(p.status==EXR_OK) ap_result(&p,sink->base.clip(ctx,p.segments,p.count,p.matrix,EXR_FILL_NONZERO,0,e));
    p.count=0;
  }
  if(p.status==EXR_OK) p.status=exr_sink_alpha_source(sink,0,e);
  /* For compound translucent appearances composite once, including the
     overlap of the border, interior, arrowheads and text. */
  if(p.status==EXR_OK && p.opacity<1 && p.kind>=AP_LINE && sink->end_layer) {
    p.status=exr_sink_begin_group(sink,p.opacity,blend,EXR_GROUP_ISOLATED,e);
    if(p.status==EXR_OK) { begun=1;p.opacity=1; }
  }
  if(p.status==EXR_OK && sink->blend) ap_result(&p,sink->blend(ctx,blend,e));
  if(p.status==EXR_OK) {
    switch(p.kind) {
      case AP_HIGHLIGHT:case AP_UNDERLINE:case AP_STRIKE:case AP_SQUIGGLY:ap_markup(&p);break;
      case AP_INK:ap_ink(&p);break;
      case AP_LINE:case AP_POLYGON:case AP_POLYLINE:ap_vertices(&p);break;
      case AP_CIRCLE:case AP_SQUARE:ap_box(&p,p.kind==AP_CIRCLE);break;
      case AP_FREETEXT:case AP_STAMP:ap_note(&p);break;
      case AP_WIDGET:ap_widget(&p);break;
    }
  }
  free(p.segments);
  if(begun) {
    exr_error cleanup={0};
    exr_status ended=sink->end_layer(ctx,p.status==EXR_OK,p.status==EXR_OK ? e : &cleanup);
    if(p.status==EXR_OK) ap_result(&p,ended);
  }
  if(saved || (blend!=EXR_BLEND_NORMAL && sink->blend)) {
    exr_error cleanup={0};exr_error *detail=p.status==EXR_OK ? e : &cleanup;
    exr_status restored=saved ? sink->base.state(ctx,EXR_DRAW_RESTORE,detail) : sink->blend(ctx,EXR_BLEND_NORMAL,detail);
    if(p.status==EXR_OK) ap_result(&p,restored);
  }
  return p.status;
}

static exr_status appearance(ap_page *paint,uint32_t annotation,const exr_pdf_page_info *page,const double initial[6],exr_error *e) {
  exr_pdf_file *file=paint->file;uint32_t resources=page->resources;
  const exr_control *control=paint->control;
  uint32_t id,normal,value,state; const exr_pdf_value *v; exr_status status; unsigned flags=0; size_t i,size;int layer=0;
  double rect[4],box[4],matrix[6]={1,0,0,1,0,0},bounds[4]={0},fit[6]={0},transform[6]; const unsigned char *data;
  status=field(file,annotation,"F",&id,e); if(status!=EXR_OK) return status;
  if(!missing(file,id)) {
    v=exr_pdf_value_at(file,id);
    if(v->kind!=EXR_PDF_INT || v->u.integer<0 || (uint64_t)v->u.integer>UINT32_MAX) return exr_fail(e,EXR_FORMAT,"Invalid PDF annotation flags");
    flags=(unsigned)v->u.integer;
  }
  if(flags&(2u|32u)) return EXR_OK; /* Hidden or NoView. */
  if(flags&1u) {
    /* ISO 32000-1 Table 165 only suppresses unrecognized annotations
       without a handler. A standard subtype remains visible. */
    status=field(file,annotation,"Subtype",&value,e);
    if(status!=EXR_OK || ap_subtype(file,value)<0) return status;
  }
  status=field(file,annotation,"AP",&id,e); if(status!=EXR_OK) return status;
  if(missing(file,id)) goto fallback;
  if(exr_pdf_value_at(file,id)->kind!=EXR_PDF_DICT) return exr_fail(e,EXR_FORMAT,"PDF annotation AP is not a dictionary");
  status=field(file,id,"N",&normal,e); if(status!=EXR_OK) return status;
  if(missing(file,normal)) goto fallback;
  if(exr_pdf_value_at(file,normal)->kind==EXR_PDF_DICT) {
    uint32_t at,selected=EXR_PDF_NONE; const unsigned char *name; size_t n,states=0;
    status=field(file,annotation,"AS",&state,e); if(status!=EXR_OK) return status;
    if(missing(file,state)) {
      status=field(file,annotation,"Subtype",&value,e);if(status!=EXR_OK) return status;
      if(!name_is(file,value,"Widget")) goto fallback;
      ap_painter p={0};ap_fields f={0};p.file=file;p.id=annotation;p.error=e;
      ap_parents(&p,&f);state=ap_inherit(&p,&f,"V");
      if(p.status!=EXR_OK) return p.status;
      if(missing(file,state) || exr_pdf_value_at(file,state)->kind!=EXR_PDF_NAME) goto fallback;
    }
    if(exr_pdf_value_at(file,state)->kind!=EXR_PDF_NAME) return exr_fail(e,EXR_FORMAT,"PDF annotation AS is not a name");
    name=exr_pdf_bytes(file,state,&n); at=exr_pdf_value_at(file,normal)->first;
    while(at!=EXR_PDF_NONE) {
      uint32_t target=exr_pdf_value_at(file,at)->next; size_t length; const unsigned char *key=exr_pdf_bytes(file,at,&length);
      if(!(states++&255) && exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
      if(target==EXR_PDF_NONE) return exr_fail(e,EXR_FORMAT,"Invalid PDF appearance state dictionary");
      if(key && length==n && !memcmp(key,name,n)) { selected=target; break; }
      at=exr_pdf_value_at(file,target)->next;
    }
    status=exr_pdf_resolve(file,selected,&normal,e); if(status!=EXR_OK) return status;
    if(missing(file,normal)) goto fallback;
  }
  if(exr_pdf_value_at(file,normal)->kind!=EXR_PDF_STREAM) return exr_fail(e,EXR_FORMAT,"PDF normal appearance is not a Form stream");
  status=field(file,normal,"Subtype",&value,e); if(status!=EXR_OK) return status;
  if(!missing(file,value) && !name_is(file,value,"Form")) return exr_fail(e,EXR_FORMAT,"PDF appearance subtype is not Form");
  status=field(file,normal,"FormType",&value,e); if(status!=EXR_OK) return status;
  if(!missing(file,value) && (exr_pdf_value_at(file,value)->kind!=EXR_PDF_INT || exr_pdf_value_at(file,value)->u.integer!=1)) return exr_fail(e,EXR_FORMAT,"Invalid PDF appearance FormType");
  status=field(file,normal,"Group",&value,e); if(status!=EXR_OK) return status;
  status=exr_pdf_group_rgb(file,value,0,&layer,e);if(status!=EXR_OK) return status;
  status=field(file,annotation,"Rect",&value,e); if(status==EXR_OK) status=numbers(file,value,rect,4,e); if(status!=EXR_OK) return status;
  for(i=0;i<2;i++) { double a=fmin(rect[i],rect[i+2]),b=fmax(rect[i],rect[i+2]); rect[i]=a; rect[i+2]=b; }
  if(rect[0]==rect[2] || rect[1]==rect[3]) return EXR_OK;
  status=field(file,normal,"BBox",&value,e); if(status==EXR_OK) status=numbers(file,value,box,4,e); if(status!=EXR_OK) return status;
  status=field(file,normal,"Matrix",&value,e); if(status!=EXR_OK) return status;
  if(!missing(file,value)) { status=numbers(file,value,matrix,6,e); if(status!=EXR_OK) return status; }
  for(i=0;i<4;i++) {
    double x=box[i&1 ? 2 : 0],y=box[i&2 ? 3 : 1],a=matrix[0]*x+matrix[2]*y+matrix[4],b=matrix[1]*x+matrix[3]*y+matrix[5];
    if(!isfinite(a) || !isfinite(b) || fabs(a)>1e7 || fabs(b)>1e7) return exr_fail(e,EXR_LIMIT,"PDF appearance transformed bounds exceed budget");
    if(!i) { bounds[0]=bounds[2]=a; bounds[1]=bounds[3]=b; }
    else { bounds[0]=fmin(bounds[0],a); bounds[1]=fmin(bounds[1],b); bounds[2]=fmax(bounds[2],a); bounds[3]=fmax(bounds[3],b); }
  }
  if(bounds[0]==bounds[2] || bounds[1]==bounds[3]) {
    /* A zero-area link appearance can explicitly request no paint. Only
       accept an empty stream or a balanced save/restore without marks. */
    if(box[0]==box[2] && box[1]==box[3]) {
      status=exr_pdf_stream_data(file,normal,&data,&size,e); if(status!=EXR_OK) return status;
      if(size>(size_t)64*1024*1024-paint->bytes) return exr_fail(e,EXR_LIMIT,"PDF page appearance streams exceed 64 MiB");
      paint->bytes+=size;
      if(!size || (size==3 && !memcmp(data,"q Q",3))) return EXR_OK;
    }
    return exr_fail(e,EXR_FORMAT,"PDF appearance has a degenerate bounding box");
  }
  fit[0]=(rect[2]-rect[0])/(bounds[2]-bounds[0]); fit[3]=(rect[3]-rect[1])/(bounds[3]-bounds[1]);
  fit[4]=rect[0]-fit[0]*bounds[0]; fit[5]=rect[1]-fit[3]*bounds[1];
  double view[6];ap_transform(initial,rect,flags,page->rotation,view);
  if(!multiply(transform,fit,matrix) || !multiply(transform,view,transform)) return exr_fail(e,EXR_LIMIT,"PDF appearance transform exceeds budget");
  status=field(file,normal,"Resources",&value,e); if(status!=EXR_OK) return status;
  if(!missing(file,value)) {
    if(exr_pdf_value_at(file,value)->kind!=EXR_PDF_DICT) return exr_fail(e,EXR_FORMAT,"PDF appearance Resources is not a dictionary");
    resources=value;
  }
  status=exr_pdf_stream_data(file,normal,&data,&size,e); if(status!=EXR_OK) return status;
  if(size>(size_t)64*1024*1024-paint->bytes) return exr_fail(e,EXR_LIMIT,"PDF page appearance streams exceed 64 MiB");
  paint->bytes+=size;
  return isolated(file,resources,data,size,transform,box,(unsigned)layer,paint->sink,paint->program,paint->context,paint->work,control,e);
fallback:
  return synthesize(paint,annotation,flags,page->rotation,initial,e);
}
exr_status exr_pdf_paint_page_ex(exr_pdf_file *file,const exr_pdf_page_info *page,const void *content,size_t size,
                               const double initial[6],const exr_draw_sink_ex *sink,exr_pdf_program_fn program,void *context,
                               exr_raster_work *work,const exr_control *control,exr_error *e) {
  const exr_pdf_value *v; uint32_t id,at; size_t count=0; exr_raster_work local_work={0}; exr_status status;
  exr_draw_sink_ex consumer;status=exr_draw_sink_snapshot(sink,&consumer,e);if(status!=EXR_OK) return status;sink=&consumer;
  if(!work) {
    const exr_canvas *canvas=exr_canvas_sink_target(sink);
    if(canvas) local_work.limit=canvas->work.limit;
    work=&local_work;
  }
  unsigned page_flags=EXR_GROUP_ISOLATED;
  { int present=0;uint32_t group;
    status=exr_pdf_resolve(file,exr_pdf_get(file,page->object,"Group"),&group,e);
    if(status==EXR_OK) status=exr_pdf_group_rgb(file,group,1,&present,e);
    if(status!=EXR_OK) return status;
    page_flags|=exr_pdf_group_flags(present);
  }
  if(sink->blend && !sink->begin_layer && !sink->begin_group) return exr_fail(e,EXR_FORMAT,"PDF blend consumer requires page layer support");
  if(sink->begin_layer || sink->begin_group) {
    status=exr_sink_begin_group(sink,1,EXR_BLEND_NORMAL,page_flags,e);
    if(status==EXR_OK && e && e->code!=EXR_OK) status=e->code;
    if(status!=EXR_OK) return status;
  }
  status=isolated(file,page->resources,content,size,initial,NULL,0,sink,program,context,work,control,e);
  if(sink->end_layer) {
    exr_error cleanup={0};exr_status ended=sink->end_layer(sink->base.context,status==EXR_OK,&cleanup);
    if(ended==EXR_OK && cleanup.code!=EXR_OK) ended=cleanup.code;
    if(status==EXR_OK && ended!=EXR_OK) { status=ended;if(e) *e=cleanup; }
  }
  if(status!=EXR_OK) return status;
  status=exr_pdf_resolve(file,page->annotations,&id,e); if(status!=EXR_OK || missing(file,id)) return status;
  v=exr_pdf_value_at(file,id); if(v->kind!=EXR_PDF_ARRAY) return exr_fail(e,EXR_FORMAT,"PDF Annots is not an array");
  ap_page paint={.file=file,.sink=sink,.control=control,.work=work,.program=program,.context=context};
  size_t visibility_steps=0;
  at=v->first;
  while(at!=EXR_PDF_NONE && status==EXR_OK) {
    uint32_t next=exr_pdf_value_at(file,at)->next,annotation;
    if(count++==4096) { status=exr_fail(e,EXR_LIMIT,"PDF page exceeds 4096 annotations");break; }
    status=exr_control_poll(control,EXR_STAGE_RENDER,count,0,e); if(status!=EXR_OK) break;
    status=exr_pdf_resolve(file,at,&annotation,e); if(status!=EXR_OK) break;
    if(!missing(file,annotation)) {
      if(exr_pdf_value_at(file,annotation)->kind!=EXR_PDF_DICT) { status=exr_fail(e,EXR_FORMAT,"PDF annotation is not a dictionary");break; }
      unsigned hidden;
      status=exr_pdf_layer_hidden(file,exr_pdf_get(file,annotation,"OC"),control,&visibility_steps,&hidden,e);
      if(status==EXR_OK && !hidden) status=appearance(&paint,annotation,page,initial,e);
    }
    at=next;
  }
  exr_icc_free(paint.profile);exr_font_free(paint.host);exr_font_free(paint.fallback);
  return status;
}

exr_status exr_pdf_paint_page(exr_pdf_file *file,const exr_pdf_page_info *page,const void *content,size_t size,
  const double initial[6],const exr_draw_sink *sink,exr_pdf_program_fn program,void *context,exr_raster_work *work,const exr_control *control,exr_error *e) {
  exr_draw_sink_ex extended={0};if(!sink) return exr_fail(e,EXR_ARGUMENT,"Missing PDF page consumer");
  extended.struct_size=sizeof(extended);extended.base=*sink;
  return exr_pdf_paint_page_ex(file,page,content,size,initial,&extended,program,context,work,control,e);
}
