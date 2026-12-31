/* SPDX-License-Identifier: MIT */
#include "pdf_internal.h"
#include "pdf_function_internal.h"
#include <float.h>
#if (defined(__x86_64__) || defined(_M_X64)) && (defined(__SSE2__) || defined(_M_X64)) && \
    defined(FLT_EVAL_METHOD) && FLT_EVAL_METHOD==0 && !defined(__FMA__) && !defined(__FMA4__) && \
    !defined(__FAST_MATH__) && !defined(_M_FP_FAST) && !defined(__AVX2__)
#define EXR_TEXT_SSE2 1
#include <emmintrin.h>
#endif
typedef struct {
  const exr_pdf_colorspace *space;
  double values[EXR_PDF_MAX_COLORANTS];
} content_color;
typedef struct {
  double ctm[6],size,char_space,word_space,scale,leading,rise;
  exr_pdf_font *font; unsigned mode; exr_pdf_paint_state paint;
  unsigned fill_dirty,stroke_dirty;
  content_color fill,stroke;
} content_state;
static void copy_content_color(content_color *dst,const content_color *src) {
  dst->space=src->space;
  if(src->space) {
    size_t count=exr_pdf_colorspace_components(src->space);
    if(count>EXR_PDF_MAX_COLORANTS) count=EXR_PDF_MAX_COLORANTS;
    memcpy(dst->values,src->values,count*sizeof(double));
  }
}
static void copy_content_state(content_state *dst,const content_state *src) {
  if(dst==src) return;
  memcpy(dst,src,offsetof(content_state,fill));
  copy_content_color(&dst->fill,&src->fill);
  copy_content_color(&dst->stroke,&src->stroke);
}
typedef struct { uint32_t id; exr_pdf_font *font; } cached_font;
typedef struct { uint32_t id,resources; exr_pdf_colorspace *space;exr_pdf_color_space device; } cached_color;
typedef struct dash_profile { struct dash_profile *next; size_t count; double phase; double values[]; } dash_profile;
typedef struct {
  exr_vector_segment *segments; size_t count,capacity;
  exr_vector_point current,start; unsigned has_point,pending_clip; exr_vector_rule clip_rule;
} content_path;
enum { STREAM_DEPTH=64, TEXT_VISITOR_DEPTH=32 };
/* Keep the graphics snapshot and pen off the recursive call stack. Reuse
   a frame across sibling Forms and successive Type 3 characters. */
typedef struct {
  content_state state;
  content_path path;
  double matrix[6],line[6],previous[6];
  uint32_t id;
  /* At most one nested invocation, with its trailing scope closers. */
  enum { CHILD_NONE, CHILD_FORM, CHILD_GLYPH } child;
  uint32_t child_id,object,resources;
  double ctm[6];
  double form_ctm[6],bounds[4];
  unsigned bounded,cover_clip;
  unsigned end_text,restores;
} stream_frame;
/* Marked content is independent of q/Q and BT/ET. Store indices so growth
   cannot invalidate open scopes. A Form cannot close its caller's marks. */
typedef struct {
  exr_pdf_mcid_range *ranges;
  const exr_pdf_text_cursor *cursor;
  size_t count,capacity,depth,floor,stack[64];
  size_t space_depth,space_stack[64];
  uint32_t stream;
} marked_content;
typedef struct {
  unsigned char bytes[96];
  size_t length;
  unsigned intent;
  content_color source;
  exr_pdf_color color;
  exr_vector_join join;
  exr_vector_cap cap;
  double xy[4];
} compiled_line;
/* A resource-free closed curve can be replayed after the normal parser
   has validated its entire stream. Keep coordinates in local space. */
typedef struct { uint32_t id; unsigned step; double xy[50]; } curve_form;
typedef struct {
  exr_pdf_file *file; uint32_t resources; const exr_control *control;
  curve_form curve;
  compiled_line lines[16],candidate;
  size_t line_start,line_next,line_comparisons;
  unsigned line_step;
  marked_content *marks;
  exr_pdf_draw_callbacks callbacks; void *context; unsigned graphics;
  const exr_pdf_layer_table *layers;
  unsigned hidden;
  content_path path; dash_profile *profiles; size_t profile_bytes,path_bytes,inline_work;
  content_state state,stack[128]; size_t depth,floor,sequence,font_count,font_bytes,operations,form_depth;
  stream_frame *forms[STREAM_DEPTH];
  exr_pdf_text_glyph glyph,space;
  exr_pdf_paint_state event_paint;
  exr_error cleanup;
  double matrix[6],line[6],previous[6]; unsigned inside,compatibility,positioned;
  double page_next[2]; /* page translation of the next stream scope */
  unsigned type3,declared,uncolored;
  enum { META_NONE, META_FONT, META_STRING, META_END } metadata;
  cached_font fonts[128]; size_t font_comparisons;
  exr_pdf_font_session *font_session;
  exr_pdf_last_resource last_resource;
  struct { const exr_pdf_font *font; exr_pdf_character ch; } simple[256];
  struct { const exr_pdf_font *font; double sx,sy; uint32_t cid; unsigned char valid; } empty_glyph[128];
  cached_color colors[128]; size_t color_count,color_bytes;exr_raster_work local_color_work,*color_work;
  struct { uint32_t id; exr_pdf_transfer *map; } transfers[128];
  size_t transfer_count;
  uint32_t default_resources;unsigned checked_defaults;
  const exr_pdf_colorspace *defaults[5];
} content_reader;
static exr_status sync_colors(content_reader *r,exr_error *error);
static exr_status sync_stroke(content_reader *r,exr_error *error);
static void identity(double matrix[6]) { memset(matrix,0,6*sizeof(double)); matrix[0]=matrix[3]=1; }
#ifdef EXR_TEXT_SSE2
/* Process the x and y rows together in the original arithmetic order.
   Either input may alias out. Validate all three columns before storing. */
static int multiply(double out[6],const double left[6],const double right[6]) {
  __m128d a=_mm_loadu_pd(left),b=_mm_loadu_pd(left+2);
  __m128d x=_mm_add_pd(_mm_mul_pd(a,_mm_set1_pd(right[0])),_mm_mul_pd(b,_mm_set1_pd(right[1])));
  __m128d y=_mm_add_pd(_mm_mul_pd(a,_mm_set1_pd(right[2])),_mm_mul_pd(b,_mm_set1_pd(right[3])));
  __m128d t=_mm_add_pd(_mm_add_pd(_mm_mul_pd(a,_mm_set1_pd(right[4])),
                                  _mm_mul_pd(b,_mm_set1_pd(right[5]))),_mm_loadu_pd(left+4));
  __m128d sign=_mm_set1_pd(-0.),limit=_mm_set1_pd(1e12);
  __m128d valid=_mm_and_pd(_mm_cmple_pd(_mm_andnot_pd(sign,x),limit),
                           _mm_cmple_pd(_mm_andnot_pd(sign,y),limit));
  if(_mm_movemask_pd(_mm_and_pd(valid,_mm_cmple_pd(_mm_andnot_pd(sign,t),limit)))!=3) return 0;
  _mm_storeu_pd(out,x);_mm_storeu_pd(out+2,y);_mm_storeu_pd(out+4,t);return 1;
}
#else
static int multiply(double out[6],const double left[6],const double right[6]) {
  double m[6]; size_t i;
  m[0]=left[0]*right[0]+left[2]*right[1]; m[1]=left[1]*right[0]+left[3]*right[1];
  m[2]=left[0]*right[2]+left[2]*right[3]; m[3]=left[1]*right[2]+left[3]*right[3];
  m[4]=left[0]*right[4]+left[2]*right[5]+left[4]; m[5]=left[1]*right[4]+left[3]*right[5]+left[5];
  for(i=0;i<6;i++) if(!isfinite(m[i]) || fabs(m[i])>1e12) return 0;
  memcpy(out,m,sizeof(m)); return 1;
}
#endif
/* Subtracting a tile origin can round the translation of a later product.
   Repeat it with the page translation; the linear part is the same. */
static void page_translation(const double left[6],const double page[2],const double right[6],double out[2]) {
  double m[6];
  memcpy(m,left,4*sizeof(*m)); memcpy(m+4,page,2*sizeof(*m));
  if(multiply(m,m,right)) memcpy(out,m+4,2*sizeof(*out));
}
static int translate(double matrix[6],double x,double y) { const double move[6]={1,0,0,1,x,y}; return multiply(matrix,matrix,move); }
static int bounded_number(exr_pdf_file *arena,uint32_t id,double *out,double bound) {
  const exr_pdf_value *v=exr_pdf_value_at(arena,id);
  if(!v || (v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL)) return 0;
  *out=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
  return isfinite(*out) && fabs(*out)<=bound;
}
static int numeric(exr_pdf_file *arena,uint32_t id,double *out) {
  return bounded_number(arena,id,out,1e7);
}
static exr_status resolved(exr_pdf_file *file,uint32_t id,uint32_t *out,exr_error *error) { return exr_pdf_resolve(file,id,out,error); }
static exr_status lookup_resource(content_reader *r,exr_pdf_file *arena,uint32_t name,const char *kind,
  uint32_t *out,uint32_t *object,int optional,exr_error *error) {
  const unsigned char *data; size_t n; char key[128]; uint32_t dictionary,raw;
  data=exr_pdf_bytes(arena,name,&n);
  *out=EXR_PDF_NONE;
  if(!data || exr_pdf_value_at(arena,name)->kind!=EXR_PDF_NAME || !n || n>127 || memchr(data,0,n))
    return optional ? EXR_OK : exr_fail(error,EXR_FORMAT,"Invalid PDF text resource name");
  memcpy(key,data,n); key[n]=0;
  if(resolved(r->file,exr_pdf_get(r->file,r->resources,kind),&dictionary,error)!=EXR_OK) return error->code;
  raw=exr_pdf_resource_get(r->file,dictionary,key,&r->last_resource);
  if(object) {
    const exr_pdf_value *v=exr_pdf_value_at(r->file,raw);
    *object=v && v->kind==EXR_PDF_REF ? v->u.ref.object : 0;
  }
  if(resolved(r->file,raw,out,error)!=EXR_OK) return error->code;
  if(!optional && *out==EXR_PDF_NONE) return exr_fail(error,EXR_FORMAT,"Missing PDF text resource");
  return EXR_OK;
}
static exr_status resource(content_reader *r,exr_pdf_file *arena,uint32_t name,const char *kind,uint32_t *out,exr_error *error) {
  return lookup_resource(r,arena,name,kind,out,NULL,0,error);
}
static exr_status begin_mark(content_reader *r,exr_pdf_file *arena,uint32_t props,exr_error *error) {
  marked_content *m=r->marks;
  if(m->depth==64) return exr_fail(error,EXR_LIMIT,"PDF marked content exceeds 64 levels");
  m->stack[m->depth++]=SIZE_MAX;
  const exr_pdf_value *v=exr_pdf_value_at(arena,props);
  if(!v) return EXR_OK;
  uint32_t id;
  if(v->kind==EXR_PDF_NAME) {
    uint32_t dict;
    if(lookup_resource(r,arena,props,"Properties",&dict,NULL,1,error)!=EXR_OK) return error->code;
    if(resolved(r->file,exr_pdf_get(r->file,dict,"MCID"),&id,error)!=EXR_OK) return error->code;
    v=exr_pdf_value_at(r->file,id);
  } else {
    id=exr_pdf_get(arena,props,"MCID");
    v=exr_pdf_value_at(arena,id);
  }
  if(!v || v->kind!=EXR_PDF_INT || v->u.integer<0 || v->u.integer>UINT32_MAX) return EXR_OK;
  if(m->count==65536) return exr_fail(error,EXR_LIMIT,"PDF page MCID limit");
  if(!exr_grow((void **)&m->ranges,&m->capacity,m->count+1,sizeof(*m->ranges)))
    return exr_fail(error,EXR_MEMORY,"PDF page MCID allocation failed");
  m->stack[m->depth-1]=m->count;
  m->ranges[m->count++]=(exr_pdf_mcid_range){SIZE_MAX,0,(uint32_t)v->u.integer,m->stream};
  return EXR_OK;
}
/* A subset may be copied into many Forms with a new object number and
   a byte-identical ToUnicode stream. Avoid evicting fonts still referenced
   by saved graphics states, pending glyphs or the painter's face cache. */
static int same_subset(exr_pdf_file *file,uint32_t a,uint32_t b,exr_error *error) {
  const exr_pdf_value *x=exr_pdf_value_at(file,a),*y=exr_pdf_value_at(file,b);
  if(!x || !y || x->kind!=EXR_PDF_DICT || y->kind!=EXR_PDF_DICT) return 0;
  uint32_t left=x->first,right=y->first,ta=EXR_PDF_NONE,tb=EXR_PDF_NONE;
  for(unsigned i=0;left!=EXR_PDF_NONE && right!=EXR_PDF_NONE;i++) {
    if(i==16) return 0;
    size_t n,m;
    const unsigned char *ka=exr_pdf_bytes(file,left,&n),*kb=exr_pdf_bytes(file,right,&m);
    if(!ka || !kb || n!=m || n>64 || memcmp(ka,kb,n)) return 0;
    uint32_t va=exr_pdf_value_at(file,left)->next,vb=exr_pdf_value_at(file,right)->next;
    x=exr_pdf_value_at(file,va); y=exr_pdf_value_at(file,vb);
    if(!x || !y || x->kind!=y->kind) return 0;
    left=x->next;right=y->next;
    if(n==9 && !memcmp(ka,"ToUnicode",9)) {
      if(ta!=EXR_PDF_NONE || x->kind!=EXR_PDF_REF) return 0;
      ta=va;tb=vb;
    } else if(x->kind==EXR_PDF_REF) {
      if(x->u.ref.object!=y->u.ref.object || x->u.ref.generation!=y->u.ref.generation) return 0;
    } else if(x->kind==EXR_PDF_NAME) {
      ka=exr_pdf_bytes(file,va,&n);kb=exr_pdf_bytes(file,vb,&m);
      if(!ka || !kb || n!=m || n>256 || memcmp(ka,kb,n)) return 0;
    } else {
      if(x->kind==EXR_PDF_ARRAY) {
        x=exr_pdf_value_at(file,x->first);y=exr_pdf_value_at(file,y->first);
        if(!x || !y || x->next!=EXR_PDF_NONE || y->next!=EXR_PDF_NONE) return 0;
      }
      if(x->kind!=EXR_PDF_INT || y->kind!=EXR_PDF_INT || x->u.integer!=y->u.integer) return 0;
    }
  }
  if(left!=right || ta==EXR_PDF_NONE) return 0;
  const unsigned char *first,*second; size_t n,m;
  if(exr_pdf_stream_data(file,ta,&first,&n,error)!=EXR_OK || n>4096 ||
     exr_pdf_stream_data(file,tb,&second,&m,error)!=EXR_OK) return 0;
  return n==m && n && !memcmp(first,second,n);
}
static exr_status select_font(content_reader *r,uint32_t id,double size,exr_error *error) {
  size_t i,bytes; exr_pdf_font *font=NULL;
  for(i=0;i<r->font_count;i++) if(r->fonts[i].id==id) { r->state.font=r->fonts[i].font; r->state.size=size; return EXR_OK; }
  if(r->font_count>=64 && exr_pdf_get(r->file,id,"ToUnicode")!=EXR_PDF_NONE &&
     exr_pdf_name_is(r->file,exr_pdf_get(r->file,id,"Subtype"),"TrueType")) {
    for(i=0;i<r->font_count && r->font_comparisons<16384;i++) {
      r->font_comparisons++;
      if(same_subset(r->file,r->fonts[i].id,id,error)) {
        r->state.font=r->fonts[i].font; r->state.size=size; return EXR_OK;
      }
      if(error->code!=EXR_OK) return error->code;
    }
  }
  if(exr_pdf_font_open_session(r->file,id,r->font_session,r->control,&font,error)!=EXR_OK) return error->code;
  if(exr_pdf_font_description(font)->kind==EXR_PDF_TRUETYPE &&
     exr_pdf_font_description(font)->encoding_name &&
     !strcmp(exr_pdf_font_description(font)->encoding_name,"MacRomanEncoding")) {
    for(i=0;i<r->font_count && r->font_comparisons<16384;i++) {
      r->font_comparisons++;
      if(exr_pdf_same_roman_subset(r->fonts[i].font,font)) {
        exr_pdf_font_close(font);
        r->state.font=r->fonts[i].font;r->state.size=size;return EXR_OK;
      }
    }
  }
  if(r->font_count==128) { exr_pdf_font_close(font);return exr_fail(error,EXR_LIMIT,"PDF page font cache exceeds 128 fonts"); }
  bytes=exr_pdf_font_memory(font);
  if(bytes>EXR_MAX_INPUT-r->font_bytes) { exr_pdf_font_close(font); return exr_fail(error,EXR_LIMIT,"PDF page font cache exceeds 128 MiB"); }
  r->fonts[r->font_count++]=(cached_font){id,font}; r->font_bytes+=bytes; r->state.font=font; r->state.size=size; return EXR_OK;
}
static void paint_state(const content_reader *r,exr_pdf_paint_state *paint) {
  *paint=r->state.paint; memcpy(paint->matrix,r->state.ctm,sizeof(paint->matrix));
  if(exr_pdf_colorspace_no_paint(r->state.fill.space)) paint->fill.alpha=0;
  if(exr_pdf_colorspace_no_paint(r->state.stroke.space)) paint->stroke.alpha=0;
}
/* These temporaries live only for one consumer callback. The interpreter
   never descends into another stream while the callback is active. */
static exr_error *cleanup_error(content_reader *r) {
  memset(&r->cleanup,0,sizeof(r->cleanup)); return &r->cleanup;
}
static exr_status event(content_reader *r,exr_pdf_state_event kind,exr_error *error) {
  exr_status status=r->callbacks.state ? r->callbacks.state(r->context,kind,error) : EXR_OK;
  return status==EXR_OK && error->code!=EXR_OK ? error->code : status;
}
static exr_status type3(content_reader *r,const exr_pdf_text_glyph *glyph,int last,exr_error *error);
/* Compare the new pen position to the previous advance in its own text
   basis. This undoes rotation, skew and scaling. Use the text matrix origin
   without rise so superscripts do not move the baseline. */
static char text_separator(content_reader *r,const exr_pdf_text_glyph *g,const exr_pdf_font_info *font,double advance) {
  const double *m=g->transform,*t=r->matrix,*c=r->state.ctm;
  double *p=r->previous;
  double x=c[0]*t[4]+c[2]*t[5]+c[4],y=c[1]*t[4]+c[3]*t[5]+c[5];
  char separator=0;
  /* Type 3 widths already include the horizontal FontMatrix scale. */
  if(!g->character.text.size || font->vertical ||
     g->rendering_mode==3 || g->rendering_mode==7 || g->character.width<=0) {
    memset(p,0,sizeof(r->previous));
    return 0;
  }
  if(r->positioned) {
    double alignment=p[0]*m[0]+p[1]*m[1],det=p[0]*p[3]-p[1]*p[2];
    if(det && alignment>0 && fabs(p[0]*m[1]-p[1]*m[0])<=.01*alignment) {
      double dx=x-p[4],dy=y-p[5];
      double gap=(dx*p[3]-dy*p[2])/(1000*det),offset=fabs((dy*p[0]-dx*p[1])/(1000*det));
      /* PDF.js allows .102 em tracking. A returning pen needs only
         half an em of perpendicular motion to start a new line. */
      if(isfinite(gap) && isfinite(offset)) {
        if(offset>1 || (gap<-.2 && offset>.5)) separator='\n';
        else if(gap>.102) separator=' ';
      }
    }
  }
  /* Include the character and word spacing already applied by the PDF.
     Only movement beyond that pen position can imply another space. */
  memcpy(p,m,4*sizeof(double));
  p[4]=x+(c[0]*t[0]+c[2]*t[1])*advance*r->state.scale;
  p[5]=y+(c[1]*t[0]+c[3]*t[1])*advance*r->state.scale;
  return separator;
}
static exr_status emit_glyph(content_reader *r,const exr_pdf_text_glyph *g,exr_error *error) {
  exr_status status=r->callbacks.glyph && !r->hidden ? r->callbacks.glyph(r->context,g,error) : EXR_OK;
  if(status!=EXR_OK) return status;
  if(error->code!=EXR_OK) return error->code;
  if(r->marks && !r->hidden && g->character.text.size) {
    marked_content *m=r->marks;
    /* An inferred separator precedes the span. Font recovery may change
       its UTF-8 length, so use the collector's actual glyph offsets. */
    size_t start=m->cursor->start,end=m->cursor->end;
    int deferred=g==&r->space;
    size_t depth=deferred ? m->space_depth : m->depth;
    for(size_t k=0;k<depth;k++) {
      size_t idx=deferred ? m->space_stack[k] : m->stack[k];
      if(idx==SIZE_MAX) continue;
      if(m->ranges[idx].start==SIZE_MAX) m->ranges[idx].start=start;
      /* Its original mark may have closed before the next glyph. */
      if(deferred && (k>=m->depth || m->stack[k]!=idx)) m->ranges[idx].end=end;
    }
  }
  return EXR_OK;
}
/* Some producers show a space before a tab stop, then put the next glyph
   back at the space's origin. Defer that one region until positioning is
   known. The space belongs to the marks active when it was shown. */
static exr_status flush_space(content_reader *r,const exr_pdf_text_glyph *next,exr_error *error) {
  exr_status status=EXR_OK;
  if(next && r->positioned && !next->separator && next->character.text.size &&
     next->character.text.utf8[0]!=' ' && next->rendering_mode==r->space.rendering_mode &&
     !exr_pdf_font_description(next->font)->vertical) {
    const double *p=r->space.transform,*m=next->transform;
    double det=p[0]*p[3]-p[1]*p[2],dx=m[4]-p[4],dy=m[5]-p[5];
    /* Within .03 em along both axes in the space's own text basis. */
    if(det && p[0]*m[0]+p[1]*m[1]>0 && fabs(dx*p[3]-dy*p[2])<=30*fabs(det) &&
       fabs(dy*p[0]-dx*p[1])<=30*fabs(det)) {
      r->space.font=NULL;
      return EXR_OK;
    }
  }
  status=emit_glyph(r,&r->space,error);
  r->space.font=NULL;
  return status;
}
/* Some chart exporters tile a diagonal hatch with long runs of a
   one-slot Type 3 font. Verify the decoded mask's cyclic row pattern
   and the entire CharProc before classifying the run as artwork. */
static exr_status hatch_op(void *context,exr_pdf_file *a,const char *op,const uint32_t *args,
                           size_t n,exr_error *e) {
  static const char *const ops[]={"d1","cm","q","cm","BI","Q"};
  unsigned *step=context;
  if(*step>=6 || strcmp(op,ops[*step])) return EXR_FORMAT;
  if(*step==4) {
    const unsigned char *p;size_t size;
    exr_pdf_stream_codec codec;uint32_t parms;
    if(n!=1) return EXR_FORMAT;
    const exr_pdf_value *mask=exr_pdf_value_at(a,exr_pdf_get(a,args[0],"ImageMask"));
    const exr_pdf_value *width=exr_pdf_value_at(a,exr_pdf_get(a,args[0],"Width"));
    const exr_pdf_value *height=exr_pdf_value_at(a,exr_pdf_get(a,args[0],"Height"));
    const exr_pdf_value *bits=exr_pdf_value_at(a,exr_pdf_get(a,args[0],"BitsPerComponent"));
    if(!mask || !width || !height || mask->kind!=EXR_PDF_BOOL || !mask->u.integer ||
       height->kind!=EXR_PDF_INT || height->u.integer<24 || height->u.integer>1024 ||
       (bits && (bits->kind!=EXR_PDF_INT || bits->u.integer!=1)) ||
       width->kind!=EXR_PDF_INT || width->u.integer!=8 ||
       exr_pdf_image_payload(a,args[0],&p,&size,&codec,&parms,e)!=EXR_OK ||
       codec!=EXR_PDF_STREAM_RAW || size!=(size_t)height->u.integer || size%8 || !p[0] || p[0]==255)
      return EXR_FORMAT;
    int left=1,right=1;
    for(size_t i=1;i<size;i++) {
      unsigned prev=p[i-1];
      left&=p[i]==(unsigned char)((prev<<1)|(prev>>7));
      right&=p[i]==(unsigned char)((prev>>1)|(prev<<7));
    }
    if(!left && !right) return EXR_FORMAT;
  } else if(n!=((*step==2 || *step==5) ? 0u : 6u)) return EXR_FORMAT;
  (*step)++;return EXR_OK;
}
static int hatch_run(content_reader *r,const exr_pdf_font_info *font,const unsigned char *data,size_t n) {
  if(!r->marks || r->graphics || font->kind!=EXR_PDF_TYPE3 || font->base_name ||
     font->first_char || font->width_count!=1 || n<32 || data[0] || memcmp(data,data+1,n-1)) return 0;
  exr_error ignored={0};uint32_t id,res;double matrix[6];const unsigned char *p;size_t size;
  unsigned step=0;
  if(exr_pdf_font_type3(r->file,r->state.font,0,&id,&res,matrix,&ignored)!=EXR_OK ||
     id==EXR_PDF_NONE || exr_pdf_stream_data(r->file,id,&p,&size,&ignored)!=EXR_OK ||
     size>1024 || matrix[0]!=1000 || matrix[3]!=1000 || matrix[1] || matrix[2]) return 0;
  return exr_pdf_content_ops_resources(r->file,res,p,size,hatch_op,&step,&r->inline_work,r->control,&ignored)==EXR_OK && step==6;
}
/* One Tj string or TJ array. Numeric TJ entries move the pen but
   cannot change the font, paint, rise or linear part of the matrix. */
typedef struct { double offset,baseline; int placed,painted; } text_run;
static exr_status show(content_reader *r,exr_pdf_file *arena,uint32_t string,int last,
                       text_run *run,exr_error *error) {
  size_t n,at=0; const unsigned char *data=exr_pdf_bytes(arena,string,&n); const exr_pdf_font_info *font;
  int paint_only=r->graphics && !r->marks && r->font_session && r->font_session->glyph_paint_only;
  if(!data || exr_pdf_value_at(arena,string)->kind!=EXR_PDF_STRING || !r->state.font) return exr_fail(error,EXR_FORMAT,"PDF text needs a string and selected font");
  font=exr_pdf_font_description(r->state.font);
  int hatch=hatch_run(r,font,data,n);
  /* Only an upright text matrix with a stable nonzero y translation
     can retain its first four entries and baseline, including zero signs. */
#ifdef EXR_TEXT_SSE2
  const double *t=r->matrix;
  int steady=r->graphics && !r->marks && !r->space.font && !font->vertical && font->kind!=EXR_PDF_TYPE3 &&
    (!r->control || (!r->control->progress && !r->control->cancelled)) &&
    t[0]!=0 && fabs(t[0])<=1e12 && t[3]!=0 && fabs(t[3])<=1e12 && t[1]==0 && t[2]==0 &&
    !signbit(t[1]) && !signbit(t[2]) && fabs(t[5])>=1e-12 && fabs(t[5])<=1e12 &&
    !(_mm_getcsr()&0xe040u);
#else
  int steady=0;
#endif
  if(!steady) run->placed=0;
  while(at<n) {
    exr_pdf_text_glyph *g=&r->glyph;
    double scale[6]={0},matrix[6],advance,spacing;
    exr_status status;
    if(r->sequence==EXR_MAX_ITEMS) return exr_fail(error,EXR_LIMIT,"PDF page glyph budget exceeded");
    if(!(r->sequence&255) && exr_control_cancel(r->control,error)!=EXR_OK) return error->code;
    unsigned byte=data[at];
    int skip_empty=0;
    if(!font->composite && r->simple[byte].font==r->state.font) {
      g->character=r->simple[byte].ch;
      at++;
    } else {
      exr_status glyph_status=paint_only
        ? exr_pdf_font_next_paint(r->state.font,data,n,&at,&g->character,error)
        : exr_pdf_font_next(r->state.font,data,n,&at,&g->character,error);
      if(glyph_status!=EXR_OK) return error->code;
      if(!font->composite) {
        r->simple[byte].font=r->state.font;
        r->simple[byte].ch=g->character;
      }
    }
    if(hatch && !g->character.unicode_mapped && g->character.text.size==3 &&
       !memcmp(g->character.text.utf8,"\xef\xbf\xbd",3)) g->character.text.size=0;
    if(run->placed) {
      /* The next pen has already passed the translation limit. Repeat
         just the translation column using the same multiply/add order. */
      const double *c=r->state.ctm;
      double x=run->offset+r->matrix[4],baseline=run->baseline;
      double tx=c[0]*x+c[2]*baseline+c[4],ty=c[1]*x+c[3]*baseline+c[5];
      if(!(fabs(tx)<=1e12 && fabs(ty)<=1e12))
        return exr_fail(error,EXR_LIMIT,"PDF glyph transform exceeds coordinate budget");
      g->transform[4]=tx;g->transform[5]=ty;
    } else {
      scale[0]=r->state.size*r->state.scale/1000; scale[3]=r->state.size/1000; scale[5]=r->state.rise;
      if(font->vertical) { scale[4]=-g->character.vertical_x*scale[0]; scale[5]-=g->character.vertical_y*scale[3]; }
      if(!multiply(matrix,r->matrix,scale) || !multiply(g->transform,r->state.ctm,matrix)) return exr_fail(error,EXR_LIMIT,"PDF glyph transform exceeds coordinate budget");
      if(r->callbacks.page && font->kind==EXR_PDF_TYPE3) page_translation(r->state.ctm,r->state.paint.page,matrix,r->page_next);
      if(steady) {
        run->placed=1;run->baseline=matrix[5];
        run->offset=r->matrix[0]*scale[4]+r->matrix[2]*scale[5];
      }
    }
    g->font=r->state.font; g->sequence=r->sequence++; g->rendering_mode=r->state.mode;
    if(!run->painted) {
      /* The paint is constant within a run unless a CharProc can
         borrow the glyph scratch. The callback sees it read-only. */
      status=sync_colors(r,error); if(status!=EXR_OK) return status;
      paint_state(r,&g->paint);
      run->painted=r->graphics && !r->marks && !r->space.font && font->kind!=EXR_PDF_TYPE3;
    }
    int empty_eligible=paint_only && (font->composite || r->state.mode==0);
    if(empty_eligible) {
      uint32_t slot=((g->character.cid*2654435761u)^(uint32_t)((uintptr_t)r->state.font>>4))&127u;
      if(r->empty_glyph[slot].valid && r->empty_glyph[slot].font==r->state.font &&
         r->empty_glyph[slot].cid==g->character.cid &&
         r->empty_glyph[slot].sx==g->transform[0] && r->empty_glyph[slot].sy==g->transform[3]) skip_empty=1;
    }
    g->paint_empty=0;
    spacing=r->state.char_space+(g->character.text.code_bytes==1 && g->character.text.code==32 ? r->state.word_space : 0);
    advance=(font->vertical ? g->character.vertical_advance : g->character.width)*r->state.size/1000+spacing;
    g->separator=r->graphics ? 0 : text_separator(r,g,font,advance);
    if(r->space.font && (status=flush_space(r,g,error))!=EXR_OK) return status;
    r->positioned=0;
    if(r->marks && !font->vertical && font->kind!=EXR_PDF_TYPE3 && !g->separator &&
       g->rendering_mode!=3 && g->rendering_mode!=7 && g->character.width>30 &&
       g->character.text.code_bytes==1 && g->character.text.code==32 &&
       g->character.text.size==1 && g->character.text.utf8[0]==' ') {
      marked_content *m=r->marks;
      r->space=*g; m->space_depth=m->depth;
      memcpy(m->space_stack,m->stack,m->depth*sizeof(*m->stack));
    } else if(!skip_empty) {
      status=emit_glyph(r,g,error); if(status!=EXR_OK) return status;
      if(empty_eligible && g->paint_empty) {
        uint32_t slot=((g->character.cid*2654435761u)^(uint32_t)((uintptr_t)r->state.font>>4))&127u;
        r->empty_glyph[slot].font=r->state.font; r->empty_glyph[slot].cid=g->character.cid;
        r->empty_glyph[slot].sx=g->transform[0]; r->empty_glyph[slot].sy=g->transform[3];
        r->empty_glyph[slot].valid=1;
      }
    } else {
      if(r->callbacks.work && !exr_vector_work(r->callbacks.work,1))
        return exr_fail(error,EXR_LIMIT,"PDF glyph mask exceeds work budget");
    }
    /* A CharProc can reuse the glyph scratch once its CTM is computed. */
    if(r->graphics && !r->hidden && font->kind==EXR_PDF_TYPE3 && r->state.mode!=3 && r->state.mode!=7) {
      if((status=type3(r,g,last && at==n,error))!=EXR_OK) return status;
    }
    if(steady) {
      double dx=advance*r->state.scale;
      double next=r->matrix[0]*dx+r->matrix[2]*0+r->matrix[4];
      if(!(fabs(next)<=1e12)) return exr_fail(error,EXR_LIMIT,"PDF text position exceeds coordinate budget");
      r->matrix[4]=next;
    } else if(!translate(r->matrix,font->vertical ? 0 : advance*r->state.scale,font->vertical ? advance : 0)) return exr_fail(error,EXR_LIMIT,"PDF text position exceeds coordinate budget");
  }
  return EXR_OK;
}
static int new_line(content_reader *r,double x,double y) {
  if(!translate(r->line,x,y)) return 0;
  r->positioned=1;
  memcpy(r->matrix,r->line,sizeof(r->matrix)); return 1;
}
#define name_is exr_pdf_name_is
static int device_space(exr_pdf_file *arena,uint32_t id,exr_pdf_color_space *space) {
  if(name_is(arena,id,"DeviceGray")) *space=EXR_PDF_DEVICE_GRAY;
  else if(name_is(arena,id,"DeviceRGB")) *space=EXR_PDF_DEVICE_RGB;
  else if(name_is(arena,id,"DeviceCMYK")) *space=EXR_PDF_DEVICE_CMYK;
  else return 0;
  return 1;
}
static exr_status color_model(content_reader *r,uint32_t id,exr_pdf_color_space device,
                              const exr_pdf_colorspace **out,exr_error *error) {
  size_t i,bytes; exr_pdf_colorspace *model=NULL;
  for(i=0;i<r->color_count;i++) {
    const cached_color *entry=r->colors+i;
    if(entry->id!=id || entry->device!=device) continue;
    /* Forms can bind the same resolved ICC array in distinct resources.
       Reuse only a loaded transform independent of local substitutions. */
    if(entry->resources!=r->resources && (device || !exr_pdf_colorspace_cacheable(entry->space) ||
       !exr_pdf_colorspace_can_batch(entry->space) || exr_pdf_colorspace_device(entry->space) ||
       exr_pdf_value_at(r->file,id)->kind!=EXR_PDF_ARRAY)) continue;
    *out=entry->space; return EXR_OK;
  }
  if(device) {
    if(exr_pdf_colorspace_default(r->file,r->resources,device,r->control,&model,error)!=EXR_OK) return error->code;
    if(!model) { *out=NULL;return EXR_OK; }
  } else if(exr_pdf_colorspace_open(r->file,id,r->file,r->resources,r->control,&model,error)!=EXR_OK) return error->code;
  if(i==128) {
    exr_pdf_colorspace_free(model);
    return exr_fail(error,EXR_LIMIT,"PDF color space cache exceeds 128 entries");
  }
  bytes=exr_pdf_colorspace_memory(model);
  if(bytes>(size_t)32*1024*1024-r->color_bytes) { exr_pdf_colorspace_free(model); return exr_fail(error,EXR_LIMIT,"PDF color space cache exceeds 32 MiB"); }
  r->colors[r->color_count++]=(cached_color){id,r->resources,model,device}; r->color_bytes+=bytes; *out=model; return EXR_OK;
}
static exr_status select_device(content_reader *r,exr_pdf_color_space device,content_color *source,exr_error *error) {
  /* Resource dictionaries change on entry to a Form and on return.
     Cache absent defaults too, without consuming a colour model slot. */
  if(r->default_resources!=r->resources) {
    r->default_resources=r->resources;r->checked_defaults=0;
  }
  if(!(r->checked_defaults&(1u<<device))) {
    if(color_model(r,EXR_PDF_NONE,device,r->defaults+device,error)!=EXR_OK) return error->code;
    r->checked_defaults|=1u<<device;
  }
  source->space=r->defaults[device];
  return EXR_OK;
}
static exr_status set_dash(content_reader *r,exr_pdf_file *arena,uint32_t array,uint32_t phase_id,exr_error *error) {
  double values[1024],phase,total=0; size_t count=0,bytes; uint32_t at,id; const exr_pdf_value *v; dash_profile *profile;
  if(resolved(arena,array,&array,error)!=EXR_OK || resolved(arena,phase_id,&phase_id,error)!=EXR_OK) return error->code;
  v=exr_pdf_value_at(arena,array);
  if(!v || v->kind!=EXR_PDF_ARRAY || !numeric(arena,phase_id,&phase) || phase<0) goto invalid;
  at=v->first;
  while(at!=EXR_PDF_NONE) {
    uint32_t next=exr_pdf_value_at(arena,at)->next;
    if(count==1024) return exr_fail(error,EXR_LIMIT,"PDF dash array exceeds 1024 lengths");
    if(resolved(arena,at,&id,error)!=EXR_OK || !numeric(arena,id,&values[count]) || values[count]<0) goto invalid;
    total+=values[count++]; at=next;
  }
  if(count && !total) goto invalid;
  if(!count) { r->state.paint.dashes=NULL; r->state.paint.dash_count=0; r->state.paint.dash_phase=0; return EXR_OK; }
  if(count==r->state.paint.dash_count && phase==r->state.paint.dash_phase && !memcmp(values,r->state.paint.dashes,count*sizeof(double))) return EXR_OK;
  bytes=sizeof(*profile)+count*sizeof(double);
  if(bytes>(size_t)32*1024*1024-r->profile_bytes) return exr_fail(error,EXR_LIMIT,"PDF dash profile cache exceeds 32 MiB");
  profile=malloc(bytes); if(!profile) return exr_fail(error,EXR_MEMORY,"PDF dash profile allocation failed");
  profile->next=r->profiles; profile->count=count; profile->phase=phase; memcpy(profile->values,values,count*sizeof(double));
  r->profiles=profile; r->profile_bytes+=bytes; r->state.paint.dashes=profile->values; r->state.paint.dash_count=count; r->state.paint.dash_phase=phase; return EXR_OK;
invalid:
  if(error->code!=EXR_OK) return error->code;
  return exr_fail(error,EXR_FORMAT,"Invalid PDF dash array or phase");
}
static int line_parameter(content_reader *r,const char *name,double value) {
  if(!strcmp(name,"w") || !strcmp(name,"LW")) { if(value<0) return 0; r->state.paint.line.width=value; }
  else if(!strcmp(name,"M") || !strcmp(name,"ML")) { if(value<1) return 0; r->state.paint.line.miter_limit=value; }
  else {
    if(value<0 || value>2 || floor(value)!=value) return 0;
    if(!strcmp(name,"J") || !strcmp(name,"LC")) r->state.paint.line.cap=(exr_vector_cap)(unsigned)value;
    else r->state.paint.line.join=(exr_vector_join)(unsigned)value;
  }
  return 1;
}
static exr_status group_space(exr_pdf_file *file,uint32_t group,int page,unsigned parent_space,int *present,double *backdrop,exr_error *e) {
  uint32_t id;const exr_pdf_value *v;int isolated=0,knockout=0;exr_status status;const char *keys[]={"I","K"};size_t i;
  *present=0;status=resolved(file,group,&group,e);if(status!=EXR_OK) return status;
  v=exr_pdf_value_at(file,group);if(!v || v->kind==EXR_PDF_NULL) return EXR_OK;
  if(v->kind!=EXR_PDF_DICT) return exr_fail(e,EXR_FORMAT,"PDF transparency group is not a dictionary");
  if(resolved(file,exr_pdf_get(file,group,"S"),&id,e)!=EXR_OK) return e->code;
  if(!name_is(file,id,"Transparency")) return exr_fail(e,EXR_FORMAT,"Invalid PDF transparency group subtype");
  for(i=0;i<2;i++) {
    if(resolved(file,exr_pdf_get(file,group,keys[i]),&id,e)!=EXR_OK) return e->code;
    v=exr_pdf_value_at(file,id);if(!v || v->kind==EXR_PDF_NULL) continue;
    if(v->kind!=EXR_PDF_BOOL) return exr_fail(e,EXR_FORMAT,"PDF group flag is not boolean");
    if(!i) isolated=v->u.integer!=0;else knockout=v->u.integer!=0;
  }
  if(resolved(file,exr_pdf_get(file,group,"CS"),&id,e)!=EXR_OK) return e->code;
  v=exr_pdf_value_at(file,id);
  /* ICC RGB groups composite in display RGB. Nonisolated forms can
     inherit that representation only when the parent already uses it. */
  int inherit_rgb=!isolated && page==EXR_PDF_GROUP_FORM_CONTEXT && parent_space==EXR_GROUP_RGB;
  if((isolated || page==EXR_PDF_GROUP_PAGE_CONTEXT || page==EXR_PDF_GROUP_MASK_CONTEXT || inherit_rgb) &&
     v && v->kind==EXR_PDF_ARRAY) {
    uint32_t family;
    if(resolved(file,v->first,&family,e)!=EXR_OK) return e->code;
    int calibrated=page==EXR_PDF_GROUP_MASK_CONTEXT && name_is(file,family,"CalRGB");
    if(calibrated || name_is(file,family,"ICCBased")) {
      exr_pdf_colorspace *model=NULL;
      if(exr_pdf_colorspace_open(file,id,file,EXR_PDF_NONE,NULL,&model,e)!=EXR_OK) return e->code;
      unsigned components=exr_pdf_colorspace_components(model);
      /* The mask painter already converts its sources to display RGB. Only
         BC is specified directly in the group's calibrated coordinates. */
      if(calibrated && backdrop) status=exr_pdf_colorspace_rgb(model,backdrop,backdrop,e);
      exr_pdf_colorspace_free(model);
      if(status!=EXR_OK) return status;
      if(components==3) {
        *present=(inherit_rgb || (calibrated && !isolated) ? EXR_PDF_GROUP_NONISOLATED : EXR_PDF_GROUP_ISOLATED)|
          EXR_PDF_GROUP_RGB|(knockout ? EXR_PDF_GROUP_KNOCKOUT : 0);
        return EXR_OK;
      }
      /* Group compositing supports native inks. Use that representation
         only when the four-channel profile explicitly declares DeviceCMYK
         as its alternate and the group is isolated. */
      if(components==4 && isolated && page==EXR_PDF_GROUP_FORM_CONTEXT) {
        const exr_pdf_value *array=exr_pdf_value_at(file,id);
        uint32_t profile,alternate,second=exr_pdf_value_at(file,array->first)->next;
        if(resolved(file,second,&profile,e)!=EXR_OK ||
           resolved(file,exr_pdf_get(file,profile,"Alternate"),&alternate,e)!=EXR_OK) return e->code;
        if(name_is(file,alternate,"DeviceCMYK")) {
          *present=EXR_PDF_GROUP_ISOLATED|EXR_PDF_GROUP_CMYK|(knockout ? EXR_PDF_GROUP_KNOCKOUT : 0);
          return EXR_OK;
        }
      }
    }
    v=exr_pdf_value_at(file,id);
  }
  if(v && v->kind!=EXR_PDF_NULL && !name_is(file,id,"DeviceRGB") && !name_is(file,id,"DeviceGray") &&
     !name_is(file,id,"G") && !name_is(file,id,"DeviceCMYK") && !name_is(file,id,"CMYK"))
    return exr_fail(e,EXR_UNSUPPORTED,"PDF group blending space must be a device space");
  /* Context 2 is a soft-mask root, which has no parent to inherit CS from
     (ISO 32000-1 table 147). Only actual pages force isolation. */
  /* Nonisolated groups inherit. Some producers repeat the parent's
     device space explicitly. A real change still requires isolation. */
  if(!page && !isolated && v && v->kind!=EXR_PDF_NULL) {
    unsigned space=name_is(file,id,"DeviceRGB") ? EXR_GROUP_RGB :
      (name_is(file,id,"DeviceGray") || name_is(file,id,"G")) ? EXR_GROUP_GRAY : EXR_GROUP_CMYK;
    /* Some exported knockout forms retain the print document's CMYK
       setting. A nonisolated knockout must use its parent's backdrop
       color space, including when restoring siblings. */
    if(knockout && space==EXR_GROUP_CMYK && parent_space==EXR_GROUP_RGB) {
      *present=EXR_PDF_GROUP_NONISOLATED|EXR_PDF_GROUP_KNOCKOUT|EXR_PDF_GROUP_RGB;
      return EXR_OK;
    }
    if(space!=parent_space)
      return exr_fail(e,EXR_FORMAT,"Only isolated PDF groups may specify a different blending space");
  }
  *present=(page==EXR_PDF_GROUP_PAGE_CONTEXT || isolated ? EXR_PDF_GROUP_ISOLATED : EXR_PDF_GROUP_NONISOLATED) | (knockout ? EXR_PDF_GROUP_KNOCKOUT : 0);
  if(v && v->kind!=EXR_PDF_NULL && (name_is(file,id,"DeviceGray") || name_is(file,id,"G"))) *present|=EXR_PDF_GROUP_GRAY;
  if(v && v->kind!=EXR_PDF_NULL && (name_is(file,id,"DeviceCMYK") || name_is(file,id,"CMYK"))) *present|=EXR_PDF_GROUP_CMYK;
  if(v && v->kind!=EXR_PDF_NULL && name_is(file,id,"DeviceRGB")) *present|=EXR_PDF_GROUP_RGB;
  return EXR_OK;
}
exr_status exr_pdf_group_rgb(exr_pdf_file *file,uint32_t group,int page,int *present,exr_error *e) {
  return group_space(file,group,page,0,present,NULL,e);
}
exr_status exr_pdf_mask_group(exr_pdf_file *file,uint32_t group,int *flags,double *backdrop,exr_error *e) {
  return group_space(file,group,EXR_PDF_GROUP_MASK_CONTEXT,0,flags,backdrop,e);
}
static int blend_name(exr_pdf_file *file,uint32_t id,exr_blend_mode *mode) {
  static const char *names[]={"Normal","Multiply","Screen","Overlay","Darken","Lighten","ColorDodge","ColorBurn",
    "HardLight","SoftLight","Difference","Exclusion","Hue","Saturation","Color","Luminosity"};size_t i;
  if(name_is(file,id,"Compatible")) { *mode=EXR_BLEND_NORMAL;return 1; }
  for(i=0;i<sizeof(names)/sizeof(*names);i++) if(name_is(file,id,names[i])) { *mode=(exr_blend_mode)i;return 1; }
  return 0;
}
static exr_status blend_mode(content_reader *r,uint32_t id,exr_error *error) {
  const exr_pdf_value *v=exr_pdf_value_at(r->file,id);uint32_t at;int chosen=0;
  r->state.paint.blend=EXR_BLEND_NORMAL;
  if(v->kind==EXR_PDF_NAME) { (void)blend_name(r->file,id,&r->state.paint.blend);return EXR_OK; }
  if(v->kind!=EXR_PDF_ARRAY) return exr_fail(error,EXR_FORMAT,"PDF BM must be a name or name array");
  for(at=v->first;at!=EXR_PDF_NONE;at=exr_pdf_value_at(r->file,at)->next) {
    uint32_t candidate;
    if(++r->operations>1048576) return exr_fail(error,EXR_LIMIT,"PDF blend selection exceeds operation budget");
    if(!(r->operations&255) && exr_control_cancel(r->control,error)!=EXR_OK) return EXR_CANCELLED;
    if(resolved(r->file,at,&candidate,error)!=EXR_OK) return error->code;
    if(!exr_pdf_value_at(r->file,candidate) || exr_pdf_value_at(r->file,candidate)->kind!=EXR_PDF_NAME) return exr_fail(error,EXR_FORMAT,"PDF BM array contains a non-name");
    if(!chosen && blend_name(r->file,candidate,&r->state.paint.blend)) chosen=1;
  }
  return EXR_OK;
}
static int rendering_intent(exr_pdf_file *file,uint32_t id,unsigned *out) {
  static const char *names[4]={"Perceptual","RelativeColorimetric","Saturation","AbsoluteColorimetric"};
  unsigned k;
  for(k=0;k<4;k++) if(name_is(file,id,names[k])) { *out=k;return 1; }
  return 0;
}
static exr_status convert_color(content_reader *r,const content_color *source,exr_pdf_color *color,exr_error *error) {
  if(!exr_vector_work(r->color_work,exr_pdf_colorspace_cost(source->space)))
    return exr_fail(error,EXR_LIMIT,"PDF content colour computation budget exceeded");
  color->space=EXR_PDF_DEVICE_RGB;
  color->values[3]=0;
  return exr_pdf_colorspace_rgb_intent(source->space,source->values,color->values,r->state.paint.intent,error);
}
static exr_status sync_fill(content_reader *r,exr_error *error) {
  if(!r->state.fill_dirty) return EXR_OK;
  exr_status status=convert_color(r,&r->state.fill,&r->state.paint.fill,error);
  if(status==EXR_OK) r->state.fill_dirty=0;
  return status;
}
static exr_status sync_stroke(content_reader *r,exr_error *error) {
  if(!r->state.stroke_dirty) return EXR_OK;
  exr_status status=convert_color(r,&r->state.stroke,&r->state.paint.stroke,error);
  if(status==EXR_OK) r->state.stroke_dirty=0;
  return status;
}
static exr_status sync_colors(content_reader *r,exr_error *error) {
  exr_status status=sync_fill(r,error);
  return status==EXR_OK ? sync_stroke(r,error) : status;
}
/* Keep the paint colors in sync with the effective intent, even when ri/RI
   follows scn. Repeated draws can then reuse the converted RGB values. */
static exr_status set_rendering_intent(content_reader *r,unsigned intent,exr_error *error) {
  content_state *s=&r->state;
  if(s->paint.intent==intent) return EXR_OK;
  s->paint.intent=intent;
  if(exr_pdf_colorspace_uses_intent(s->fill.space)) {
    if(exr_pdf_colorspace_lazy_intent(s->fill.space)) s->fill_dirty=1;
    else if(convert_color(r,&s->fill,&s->paint.fill,error)!=EXR_OK) return error->code;
  }
  if(exr_pdf_colorspace_uses_intent(s->stroke.space)) {
    if(exr_pdf_colorspace_lazy_intent(s->stroke.space)) s->stroke_dirty=1;
    else if(convert_color(r,&s->stroke,&s->paint.stroke,error)!=EXR_OK) return error->code;
  }
  return EXR_OK;
}
/* PDF 32000-1 table 58. Convert each scalar function once for the
   display's 256 input levels. Never retain a decoded function or let its
   lifetime depend on q/Q or a Form invocation. */
static exr_status transfer_channel(content_reader *r,uint32_t id,unsigned char table[256],exr_error *e) {
  if(name_is(r->file,id,"Identity")) {
    for(unsigned i=0;i<256;i++) table[i]=(unsigned char)i;
    return EXR_OK;
  }
  const exr_pdf_value *v=exr_pdf_value_at(r->file,id);
  if(!v || (v->kind!=EXR_PDF_DICT && v->kind!=EXR_PDF_STREAM))
    return exr_fail(e,EXR_FORMAT,"PDF transfer entry must be a function or Identity");
  exr_pdf_function *fn=NULL;
  exr_status status=exr_pdf_function_open(r->file,id,1,r->control,&fn,e);
  if(status!=EXR_OK) return status;
  size_t cost=exr_pdf_function_cost(fn);
  for(unsigned i=0;i<256;i++) {
    double value[4];
    if(!(i&31) && exr_control_cancel(r->control,e)!=EXR_OK) { status=EXR_CANCELLED;break; }
    if(!exr_vector_work(r->color_work,cost)) {
      status=exr_fail(e,EXR_LIMIT,"PDF transfer function exceeds work budget");break;
    }
    status=exr_pdf_function_eval(fn,i/255.0,value,e);
    if(status!=EXR_OK) break;
    table[i]=(unsigned char)floor(fmax(0,fmin(1,value[0]))*255+.5);
  }
  exr_pdf_function_free(fn);
  return status;
}
static exr_status apply_transfer(content_reader *r,uint32_t dict,exr_error *e) {
  uint32_t id,channels[4]; unsigned count=0;
  if(resolved(r->file,exr_pdf_get(r->file,dict,"TR2"),&id,e)!=EXR_OK) return e->code;
  const exr_pdf_value *v=exr_pdf_value_at(r->file,id);
  int tr2=v && v->kind!=EXR_PDF_NULL;
  if(!tr2) {
    if(resolved(r->file,exr_pdf_get(r->file,dict,"TR"),&id,e)!=EXR_OK) return e->code;
    v=exr_pdf_value_at(r->file,id);
    if(!v || v->kind==EXR_PDF_NULL) return EXR_OK;
  }
  if(name_is(r->file,id,"Identity") || (tr2 && name_is(r->file,id,"Default"))) {
    r->state.paint.transfer=NULL;
    return EXR_OK;
  }
  for(size_t i=0;i<r->transfer_count;i++) if(r->transfers[i].id==id) {
    r->state.paint.transfer=r->transfers[i].map;
    return EXR_OK;
  }
  if(v->kind==EXR_PDF_ARRAY) {
    for(uint32_t at=v->first;at!=EXR_PDF_NONE;at=exr_pdf_value_at(r->file,at)->next) {
      if(count==4) return exr_fail(e,EXR_FORMAT,"Too many PDF transfer functions");
      if(resolved(r->file,at,&channels[count],e)!=EXR_OK) return e->code;
      count++;
    }
    if(count!=1 && count!=4) return exr_fail(e,EXR_FORMAT,"Expected one or four PDF transfer functions");
  } else channels[count++]=id;
  if(r->transfer_count==128) return exr_fail(e,EXR_LIMIT,"PDF transfer cache exceeds 128 entries");
  exr_pdf_transfer *map=malloc(sizeof(*map));
  if(!map) return exr_fail(e,EXR_MEMORY,"PDF transfer table allocation failed");
  for(unsigned k=0;k<4;k++) {
    unsigned source=count==1 ? 0 : k,prior=0;
    while(prior<source && channels[prior]!=channels[source]) prior++;
    if(prior<k) memcpy(map->channel[k],map->channel[prior],256);
    else {
      exr_status status=transfer_channel(r,channels[source],map->channel[k],e);
      if(status!=EXR_OK) { free(map);return status; }
    }
  }
  r->transfers[r->transfer_count].id=id;
  r->transfers[r->transfer_count++].map=map;
  r->state.paint.transfer=map;
  return EXR_OK;
}
static exr_status apply_ext_state(content_reader *r,uint32_t dictionary,exr_error *error) {
  const char *keys[]={"LW","LC","LJ","ML","CA","ca"}; size_t i; uint32_t id; double value;
  for(i=0;i<6;i++) {
    if(resolved(r->file,exr_pdf_get(r->file,dictionary,keys[i]),&id,error)!=EXR_OK) return error->code;
    if(id==EXR_PDF_NONE || exr_pdf_value_at(r->file,id)->kind==EXR_PDF_NULL) continue;
    if(!numeric(r->file,id,&value)) goto invalid;
    if(i<4) { if(!line_parameter(r,keys[i],value)) goto invalid; }
    else {
      /* Saturate numeric opacity at the compositing boundary. */
      value=value<0 ? 0 : value>1 ? 1 : value;
      if(i==4) r->state.paint.stroke.alpha=value; else r->state.paint.fill.alpha=value;
    }
  }
  if(resolved(r->file,exr_pdf_get(r->file,dictionary,"D"),&id,error)!=EXR_OK) return error->code;
  if(id!=EXR_PDF_NONE && exr_pdf_value_at(r->file,id)->kind!=EXR_PDF_NULL) {
    const exr_pdf_value *v=exr_pdf_value_at(r->file,id); uint32_t array,phase;
    if(v->kind!=EXR_PDF_ARRAY || (array=v->first)==EXR_PDF_NONE || (phase=exr_pdf_value_at(r->file,array)->next)==EXR_PDF_NONE || exr_pdf_value_at(r->file,phase)->next!=EXR_PDF_NONE) goto invalid;
    if(set_dash(r,r->file,array,phase,error)!=EXR_OK) return error->code;
  }
  if(resolved(r->file,exr_pdf_get(r->file,dictionary,"BM"),&id,error)!=EXR_OK) return error->code;
  if(id!=EXR_PDF_NONE && exr_pdf_value_at(r->file,id)->kind!=EXR_PDF_NULL && blend_mode(r,id,error)!=EXR_OK) return error->code;
  if(resolved(r->file,exr_pdf_get(r->file,dictionary,"RI"),&id,error)!=EXR_OK) return error->code;
  if(id!=EXR_PDF_NONE && exr_pdf_value_at(r->file,id)->kind!=EXR_PDF_NULL) {
    unsigned intent;
    if(!rendering_intent(r->file,id,&intent))
      return exr_fail(error,EXR_FORMAT,"Invalid PDF rendering intent");
    if(set_rendering_intent(r,intent,error)!=EXR_OK) return error->code;
  }
  if(resolved(r->file,exr_pdf_get(r->file,dictionary,"AIS"),&id,error)!=EXR_OK) return error->code;
  if(id!=EXR_PDF_NONE && exr_pdf_value_at(r->file,id)->kind!=EXR_PDF_NULL) {
    const exr_pdf_value *v=exr_pdf_value_at(r->file,id);
    if(v->kind!=EXR_PDF_BOOL) return exr_fail(error,EXR_FORMAT,"PDF AIS must be boolean");
    r->state.paint.alpha_is_shape=v->u.integer!=0;
  }
  if(apply_transfer(r,dictionary,error)!=EXR_OK) return error->code;
  if(resolved(r->file,exr_pdf_get(r->file,dictionary,"SMask"),&id,error)!=EXR_OK) return error->code;
  if(id!=EXR_PDF_NONE && exr_pdf_value_at(r->file,id)->kind!=EXR_PDF_NULL) {
    if(name_is(r->file,id,"None")) r->state.paint.smask=EXR_PDF_NONE;
    else {
      exr_pdf_soft_mask mask;
      if(exr_pdf_soft_mask_parse(r->file,id,&mask,error)!=EXR_OK) return error->code;
      r->state.paint.smask=id;memcpy(r->state.paint.smask_matrix,r->state.ctm,sizeof(r->state.paint.smask_matrix));
    }
  }
  return EXR_OK;
invalid:
  if(error->code!=EXR_OK) return error->code;
  return exr_fail(error,EXR_FORMAT,"Invalid PDF line style or alpha graphics state");
}
static exr_status append_path(content_reader *r,exr_vector_verb verb,const exr_vector_point *points,exr_error *error) {
  content_path *path=&r->path; size_t old=path->capacity; unsigned count=verb==EXR_VECTOR_CUBIC ? 3 : verb==EXR_VECTOR_CLOSE ? 0 : 1;
  exr_vector_segment segment={0}; unsigned i;
  if(verb!=EXR_VECTOR_MOVE && !path->has_point) return exr_fail(error,EXR_FORMAT,"PDF path command has no current point");
  if(path->count==1048576) return exr_fail(error,EXR_LIMIT,"PDF path exceeds one million commands");
  if(path->count==old) {
    size_t next=old ? old*2 : 64;
    if((next-old)*sizeof(segment)>EXR_MAX_INPUT-r->path_bytes) return exr_fail(error,EXR_LIMIT,"PDF active path storage exceeds 128 MiB");
    if(!exr_grow((void **)&path->segments,&path->capacity,path->count+1,sizeof(segment))) return exr_fail(error,EXR_MEMORY,"PDF path allocation failed");
    r->path_bytes+=(path->capacity-old)*sizeof(segment);
  }
  segment.verb=verb;
  for(i=0;i<count;i++) segment.points[i]=points[i];
  path->segments[path->count++]=segment;
  if(verb==EXR_VECTOR_CLOSE) path->current=path->start;
  else { path->current=points[count-1]; if(verb==EXR_VECTOR_MOVE) { path->start=points[0]; path->has_point=1; } }
  return EXR_OK;
}
static int transform_point(const double ctm[6],double x,double y,exr_vector_point *out) {
  out->x=ctm[0]*x+ctm[2]*y+ctm[4]; out->y=ctm[1]*x+ctm[3]*y+ctm[5];
  return isfinite(out->x) && isfinite(out->y) && fabs(out->x)<=1e7 && fabs(out->y)<=1e7;
}
static int world_point(const content_reader *r,double x,double y,exr_vector_point *out) {
  return transform_point(r->state.ctm,x,y,out);
}
static int rectangle_interior(const double ctm[6],const double rect[4],int box[4]) {
  exr_vector_point a,b;
  if(!transform_point(ctm,rect[0],rect[1],&a) ||
     !transform_point(ctm,rect[0]+rect[2],rect[1]+rect[3],&b)) return 0;
  box[0]=(int)ceil(fmin(a.x,b.x)); box[1]=(int)ceil(fmin(a.y,b.y));
  box[2]=(int)floor(fmax(a.x,b.x)); box[3]=(int)floor(fmax(a.y,b.y));
  return box[0]<box[2] && box[1]<box[3];
}
static int image_cover(const content_reader *r,const exr_pdf_file *operands,int box[4]) {
  double clip[4],fill[4]; int bounds[4];
  if(r->depth<=r->floor || r->form_depth || r->type3 || r->compatibility ||
     r->path.count || r->path.pending_clip) return 0;
  /* The lookahead begins with Q q. Prove the fill in the restored state. */
  const content_state *next=&r->stack[r->depth-1];
  if(next->ctm[1]!=0 || next->ctm[2]!=0 ||
     next->paint.fill.alpha!=1 || next->paint.blend!=EXR_BLEND_NORMAL ||
     next->paint.smask!=EXR_PDF_NONE || next->paint.alpha_is_shape ||
     next->paint.stroke.space==EXR_PDF_DEVICE_CMYK ||
     !exr_pdf_peek_image_cover(operands,clip,fill) ||
     !rectangle_interior(next->ctm,clip,bounds) ||
     !rectangle_interior(next->ctm,fill,box)) return 0;
  /* Only fully covered device pixels qualify. Preserve the AA fringe. */
  if(bounds[0]>box[0]) box[0]=bounds[0];
  if(bounds[1]>box[1]) box[1]=bounds[1];
  if(bounds[2]<box[2]) box[2]=bounds[2];
  if(bounds[3]<box[3]) box[3]=bounds[3];
  return box[0]<box[2] && box[1]<box[3];
}
static exr_status path_event(content_reader *r,const exr_vector_segment *segments,size_t count,unsigned flags,exr_vector_rule rule,exr_error *error) {
  exr_pdf_path_paint path={0}; exr_status status;
  if(r->hidden) flags&=EXR_PDF_CLIP;
  /* A zero linear transform collapses the entire pen to a point.
     Preserve the pending clip and any independently constructed fill. */
  if((flags&EXR_PDF_STROKE) && !r->state.ctm[0] && !r->state.ctm[1] &&
     !r->state.ctm[2] && !r->state.ctm[3]) flags&=~EXR_PDF_STROKE;
  if(!flags || !r->callbacks.path) return EXR_OK;
  status=sync_colors(r,error); if(status!=EXR_OK) return status;
  path.segments=segments; path.count=count; path.flags=flags; path.rule=rule; paint_state(r,&path.paint);
  status=r->callbacks.path(r->context,&path,error); return status==EXR_OK && error->code!=EXR_OK ? error->code : status;
}
static exr_status finish_path(content_reader *r,unsigned flags,exr_vector_rule rule,exr_error *error) {
  exr_status status=EXR_OK;
  if(flags) status=path_event(r,r->path.segments,r->path.count,flags,rule,error);
  if(status==EXR_OK && r->path.pending_clip) status=path_event(r,r->path.segments,r->path.count,EXR_PDF_CLIP,r->path.clip_rule,error);
  r->path.count=0; r->path.has_point=r->path.pending_clip=0; return status;
}
enum {
  OP_UNKNOWN=0,
  OP_BI,OP_q,OP_Q,OP_BT,OP_ET,OP_BX,OP_EX,OP_cm,OP_gs,OP_Do,
  OP_Tf,OP_Tj,OP_quote,OP_dquote,OP_TJ,OP_Tm,OP_Td,OP_TD,OP_Tstar,
  OP_Tc,OP_Tw,OP_Tz,OP_TL,OP_Ts,OP_Tr,OP_d0,OP_d1,OP_BMC,OP_BDC,OP_EMC,OP_MP,OP_DP,OP_i,
  OP_w,OP_J,OP_j,OP_M,OP_d,OP_ri,
  OP_G,OP_g,OP_RG,OP_rg,OP_K,OP_k,OP_SC,OP_sc,OP_SCN,OP_scn,
  OP_CS,OP_cs,OP_W,OP_Wstar,
  OP_S,OP_s,OP_f,OP_F,OP_fstar,OP_B,OP_Bstar,OP_b,OP_bstar,OP_n,
  OP_m,OP_l,OP_c,OP_v,OP_y,OP_h,OP_re,OP_sh
};
/* Content operators are short ASCII tokens. Dispatch once by code so the
   interpreter does not run dozens of strcmp calls per operand group. */
static unsigned op_code(const char *s) {
  unsigned char c=(unsigned char)s[0];
  if(!c) return OP_UNKNOWN;
  switch(c) {
    case 'q': return s[1] ? OP_UNKNOWN : OP_q;
    case 'Q': return s[1] ? OP_UNKNOWN : OP_Q;
    case 'B':
      if(!s[1]) return OP_B;
      if(s[1]=='*' && !s[2]) return OP_Bstar;
      if(s[1]=='I' && !s[2]) return OP_BI;
      if(s[1]=='T' && !s[2]) return OP_BT;
      if(s[1]=='X' && !s[2]) return OP_BX;
      if(s[1]=='D' && s[2]=='C' && !s[3]) return OP_BDC;
      if(s[1]=='M' && s[2]=='C' && !s[3]) return OP_BMC;
      return OP_UNKNOWN;
    case 'b':
      if(!s[1]) return OP_b;
      return s[1]=='*' && !s[2] ? OP_bstar : OP_UNKNOWN;
    case 'c':
      if(!s[1]) return OP_c;
      if(s[1]=='m' && !s[2]) return OP_cm;
      return s[1]=='s' && !s[2] ? OP_cs : OP_UNKNOWN;
    case 'C': return s[1]=='S' && !s[2] ? OP_CS : OP_UNKNOWN;
    case 'd':
      if(!s[1]) return OP_d;
      if(s[1]=='0' && !s[2]) return OP_d0;
      if(s[1]=='1' && !s[2]) return OP_d1;
      return OP_UNKNOWN;
    case 'D':
      if(s[1]=='o' && !s[2]) return OP_Do;
      return s[1]=='P' && !s[2] ? OP_DP : OP_UNKNOWN;
    case 'E':
      if(s[1]=='T' && !s[2]) return OP_ET;
      if(s[1]=='X' && !s[2]) return OP_EX;
      return s[1]=='M' && s[2]=='C' && !s[3] ? OP_EMC : OP_UNKNOWN;
    case 'f':
      if(!s[1]) return OP_f;
      return s[1]=='*' && !s[2] ? OP_fstar : OP_UNKNOWN;
    case 'F': return s[1] ? OP_UNKNOWN : OP_F;
    case 'g':
      if(!s[1]) return OP_g;
      return s[1]=='s' && !s[2] ? OP_gs : OP_UNKNOWN;
    case 'G': return s[1] ? OP_UNKNOWN : OP_G;
    case 'h': return s[1] ? OP_UNKNOWN : OP_h;
    case 'i': return s[1] ? OP_UNKNOWN : OP_i;
    case 'j': return s[1] ? OP_UNKNOWN : OP_j;
    case 'J': return s[1] ? OP_UNKNOWN : OP_J;
    case 'k': return s[1] ? OP_UNKNOWN : OP_k;
    case 'K': return s[1] ? OP_UNKNOWN : OP_K;
    case 'l': return s[1] ? OP_UNKNOWN : OP_l;
    case 'm': return s[1] ? OP_UNKNOWN : OP_m;
    case 'M':
      if(!s[1]) return OP_M;
      return s[1]=='P' && !s[2] ? OP_MP : OP_UNKNOWN;
    case 'n': return s[1] ? OP_UNKNOWN : OP_n;
    case 'r':
      if(s[1]=='i' && !s[2]) return OP_ri;
      if(s[1]=='e' && !s[2]) return OP_re;
      return s[1]=='g' && !s[2] ? OP_rg : OP_UNKNOWN;
    case 'R': return s[1]=='G' && !s[2] ? OP_RG : OP_UNKNOWN;
    case 's':
      if(!s[1]) return OP_s;
      if(s[1]=='c' && !s[2]) return OP_sc;
      if(s[1]=='c' && s[2]=='n' && !s[3]) return OP_scn;
      return s[1]=='h' && !s[2] ? OP_sh : OP_UNKNOWN;
    case 'S':
      if(!s[1]) return OP_S;
      if(s[1]=='C' && !s[2]) return OP_SC;
      return s[1]=='C' && s[2]=='N' && !s[3] ? OP_SCN : OP_UNKNOWN;
    case 'T':
      if(s[1]=='f' && !s[2]) return OP_Tf;
      if(s[1]=='j' && !s[2]) return OP_Tj;
      if(s[1]=='J' && !s[2]) return OP_TJ;
      if(s[1]=='m' && !s[2]) return OP_Tm;
      if(s[1]=='d' && !s[2]) return OP_Td;
      if(s[1]=='D' && !s[2]) return OP_TD;
      if(s[1]=='*' && !s[2]) return OP_Tstar;
      if(s[1]=='c' && !s[2]) return OP_Tc;
      if(s[1]=='w' && !s[2]) return OP_Tw;
      if(s[1]=='z' && !s[2]) return OP_Tz;
      if(s[1]=='L' && !s[2]) return OP_TL;
      if(s[1]=='s' && !s[2]) return OP_Ts;
      return s[1]=='r' && !s[2] ? OP_Tr : OP_UNKNOWN;
    case 'v': return s[1] ? OP_UNKNOWN : OP_v;
    case 'w': return s[1] ? OP_UNKNOWN : OP_w;
    case 'W':
      if(!s[1]) return OP_W;
      return s[1]=='*' && !s[2] ? OP_Wstar : OP_UNKNOWN;
    case 'y': return s[1] ? OP_UNKNOWN : OP_y;
    case '\'': return s[1] ? OP_UNKNOWN : OP_quote;
    case '"': return s[1] ? OP_UNKNOWN : OP_dquote;
    default: return OP_UNKNOWN;
  }
}
static int color_op(unsigned op) {
  return (op>=OP_G && op<=OP_scn) || op==OP_CS || op==OP_cs;
}
static exr_status shading_operation(content_reader *r,uint32_t shading,exr_error *error);
static exr_status graphics_operation(content_reader *r,exr_pdf_file *arena,const char *name,unsigned op,
                                      const uint32_t *values,size_t count,int *handled,exr_error *error) {
  double numbers[EXR_PDF_MAX_COLORANTS]; size_t i,expected; exr_vector_point points[4]; exr_vector_verb verb; uint32_t id;
  *handled=1;
  switch(op) {
    case OP_w: case OP_J: case OP_j: case OP_M:
      if(count!=1 || !numeric(arena,values[0],&numbers[0]) || !line_parameter(r,name,numbers[0])) goto invalid;
      return EXR_OK;
    case OP_d:
      if(count!=2) goto invalid;
      return set_dash(r,arena,values[0],values[1],error);
    case OP_ri: {
      const exr_pdf_value *v; unsigned intent;
      if(count!=1 || !(v=exr_pdf_value_at(arena,values[0])) || v->kind!=EXR_PDF_NAME) goto invalid;
      if(!rendering_intent(arena,values[0],&intent)) intent=1;
      return set_rendering_intent(r,intent,error);
    }
    case OP_G: case OP_g: case OP_RG: case OP_rg: case OP_K: case OP_k:
    case OP_SC: case OP_sc: case OP_SCN: case OP_scn: {
      int stroke=op==OP_G || op==OP_RG || op==OP_K || op==OP_SC || op==OP_SCN;
      exr_pdf_color *color=stroke ? &r->state.paint.stroke : &r->state.paint.fill;
      content_color *source=stroke ? &r->state.stroke : &r->state.fill;
      unsigned *dirty=stroke ? &r->state.stroke_dirty : &r->state.fill_dirty;
      if(op!=OP_SC && op!=OP_sc && op!=OP_SCN && op!=OP_scn) {
        color->space=(op==OP_G || op==OP_g) ? EXR_PDF_DEVICE_GRAY :
                     (op==OP_RG || op==OP_rg) ? EXR_PDF_DEVICE_RGB : EXR_PDF_DEVICE_CMYK;
        if(select_device(r,color->space,source,error)!=EXR_OK) return error->code;
      }
      if(count!=(source->space ? exr_pdf_colorspace_components(source->space) : (size_t)color->space)) goto invalid;
      for(i=0;i<count;i++) if(!numeric(arena,values[i],&numbers[i])) goto invalid;
      if(source->space) {
        memcpy(source->values,numbers,count*sizeof(double));
        if(exr_pdf_colorspace_lazy_intent(source->space)) { *dirty=1; return EXR_OK; }
        return convert_color(r,source,color,error);
      }
      for(i=0;i<count;i++) color->values[i]=fmax(0,fmin(1,numbers[i]));
      for(;i<4;i++) color->values[i]=0;
      *dirty=0;
      return EXR_OK;
    }
    case OP_CS: case OP_cs: {
      int stroke=op==OP_CS; exr_pdf_color *color=stroke ? &r->state.paint.stroke : &r->state.paint.fill;
      content_color *source=stroke ? &r->state.stroke : &r->state.fill;
      unsigned *dirty=stroke ? &r->state.stroke_dirty : &r->state.fill_dirty;
      if(count!=1) goto invalid;
      source->space=NULL;
      if(device_space(arena,values[0],&color->space)) {
        if(select_device(r,color->space,source,error)!=EXR_OK) return error->code;
      } else {
        exr_pdf_color_space device;
        if(resource(r,arena,values[0],"ColorSpace",&id,error)!=EXR_OK || color_model(r,id,0,&source->space,error)!=EXR_OK) return error->code;
        device=exr_pdf_colorspace_device(source->space);
        if(device) { color->space=device; source->space=NULL; }
      }
      memset(color->values,0,sizeof(color->values));
      if(source->space) {
        exr_pdf_colorspace_initial(source->space,source->values);
        if(exr_pdf_colorspace_lazy_intent(source->space)) { *dirty=1; return EXR_OK; }
        return convert_color(r,source,color,error);
      }
      if(color->space==EXR_PDF_DEVICE_CMYK) color->values[3]=1;
      *dirty=0;
      return EXR_OK;
    }
    case OP_W: case OP_Wstar:
      if(count || r->inside) goto invalid;
      r->path.pending_clip=1; r->path.clip_rule=op==OP_Wstar ? EXR_VECTOR_EVENODD : EXR_VECTOR_NONZERO; return EXR_OK;
    case OP_S: case OP_s: case OP_f: case OP_F: case OP_fstar:
    case OP_B: case OP_Bstar: case OP_b: case OP_bstar: case OP_n: {
      unsigned flags=0; exr_vector_rule rule=(op==OP_fstar || op==OP_Bstar || op==OP_bstar) ? EXR_VECTOR_EVENODD : EXR_VECTOR_NONZERO;
      if(count || r->inside) goto invalid;
      if((op==OP_s || op==OP_b || op==OP_bstar) && r->path.has_point && append_path(r,EXR_VECTOR_CLOSE,NULL,error)!=EXR_OK) return error->code;
      if(op==OP_S || op==OP_s || op==OP_B || op==OP_Bstar || op==OP_b || op==OP_bstar) flags|=EXR_PDF_STROKE;
      if(op==OP_f || op==OP_F || op==OP_fstar || op==OP_B || op==OP_Bstar || op==OP_b || op==OP_bstar) flags|=EXR_PDF_FILL;
      return finish_path(r,flags,rule,error);
    }
    case OP_m: case OP_l: case OP_c: case OP_v: case OP_y: case OP_h: case OP_re: {
      expected=op==OP_h ? 0 : op==OP_c ? 6 : (op==OP_re || op==OP_v || op==OP_y) ? 4 : 2;
      if(r->inside || count!=expected) goto invalid;
      /* Office drawings can store paths in integer EMUs. Permit a larger
         operand only along a shrinking axis. world_point still validates
         every transformed coordinate against the normal device limit. */
      for(i=0;i<count;i++) if(!numeric(arena,values[i],&numbers[i])) {
        const exr_pdf_value *value=exr_pdf_value_at(arena,values[i]);
        const double *m=r->state.ctm+2*(i%2);
        if(!value || value->kind!=EXR_PDF_INT || value->u.integer<INT32_MIN ||
           value->u.integer>INT32_MAX || hypot(m[0],m[1])>=1) goto invalid;
        numbers[i]=(double)value->u.integer;
      }
      if(op==OP_h) return append_path(r,EXR_VECTOR_CLOSE,NULL,error);
      if(op==OP_re) {
        const double x[4]={numbers[0],numbers[0]+numbers[2],numbers[0]+numbers[2],numbers[0]},y[4]={numbers[1],numbers[1],numbers[1]+numbers[3],numbers[1]+numbers[3]};
        for(i=0;i<4;i++) if(!world_point(r,x[i],y[i],&points[i])) {
          /* A producer can use a huge rectangle to mean "no extra clip".
             The active Form BBox is already clipped in this coordinate system.
             Only discard the rectangle if W n follows it immediately. */
          stream_frame *f=r->form_depth ? r->forms[r->form_depth-1] : NULL;
          if(!f || !f->bounded || r->path.count || r->path.pending_clip ||
             memcmp(f->form_ctm,r->state.ctm,sizeof(f->form_ctm)) ||
             fmin(x[0],x[2])>f->bounds[0] || fmax(x[0],x[2])<f->bounds[2] ||
             fmin(y[0],y[2])>f->bounds[1] || fmax(y[0],y[2])<f->bounds[3]) goto limit;
          f->cover_clip=1; return EXR_OK;
        }
        for(i=0;i<4;i++) if(append_path(r,i ? EXR_VECTOR_LINE : EXR_VECTOR_MOVE,&points[i],error)!=EXR_OK) return error->code;
        return append_path(r,EXR_VECTOR_CLOSE,NULL,error);
      }
      if(op==OP_m || op==OP_l) {
        if(!world_point(r,numbers[0],numbers[1],&points[0])) goto limit;
        verb=op==OP_m ? EXR_VECTOR_MOVE : EXR_VECTOR_LINE; return append_path(r,verb,points,error);
      }
      if(op==OP_v) {
        if(!r->path.has_point) goto invalid;
        points[0]=r->path.current;
        if(!world_point(r,numbers[0],numbers[1],&points[1]) || !world_point(r,numbers[2],numbers[3],&points[2])) goto limit;
      } else if(op==OP_y) {
        if(!world_point(r,numbers[0],numbers[1],&points[0]) || !world_point(r,numbers[2],numbers[3],&points[2])) goto limit;
        points[1]=points[2];
      } else for(i=0;i<3;i++) if(!world_point(r,numbers[2*i],numbers[2*i+1],&points[i])) goto limit;
      return append_path(r,EXR_VECTOR_CUBIC,points,error);
    }
    case OP_sh: {
      uint32_t shading=EXR_PDF_NONE;
      if(r->hidden) return EXR_OK;
      if(count!=1 || resource(r,arena,values[0],"Shading",&shading,error)!=EXR_OK) goto invalid;
      if(!r->callbacks.shading && !r->callbacks.source) return exr_fail(error,EXR_UNSUPPORTED,"Drawing consumer does not support PDF shadings");
      return shading_operation(r,shading,error);
    }
    default:
      *handled=0; return EXR_OK;
  }
invalid:
  if(error->code!=EXR_OK) return error->code;
  return exr_fail(error,EXR_FORMAT,"Invalid PDF path, color or line-style operands");
limit:
  return exr_fail(error,EXR_LIMIT,"PDF path coordinate budget exceeded");
}
static exr_status content_operation(void *context,exr_pdf_file *arena,const char *name,const uint32_t *values,size_t count,exr_error *error);
static exr_status clip_bounds(content_reader *r,const double box[4],exr_error *error) {
  exr_vector_segment boundary[5]={0}; size_t i; const double x[4]={box[0],box[2],box[2],box[0]},y[4]={box[1],box[1],box[3],box[3]};
  for(i=0;i<4;i++) {
    boundary[i].verb=i ? EXR_VECTOR_LINE : EXR_VECTOR_MOVE;
    if(!world_point(r,x[i],y[i],&boundary[i].points[0])) return exr_fail(error,EXR_LIMIT,"PDF stream clip coordinates exceed budget");
  }
  boundary[4].verb=EXR_VECTOR_CLOSE;
  return path_event(r,boundary,5,EXR_PDF_CLIP,EXR_VECTOR_NONZERO,error);
}
static exr_status shading_operation(content_reader *r,uint32_t shading,exr_error *error) {
  if(exr_pdf_diag_skip(EXR_DIAG_SHADING)) return EXR_OK;
  uint32_t id;double box[4];int clipped=0;const exr_pdf_value *v;
  exr_pdf_paint_state paint;exr_status status;
  status=sync_colors(r,error);if(status!=EXR_OK) return status;
  paint_state(r,&paint);
  status=resolved(r->file,exr_pdf_get(r->file,shading,"BBox"),&id,error);if(status!=EXR_OK) return status;
  v=exr_pdf_value_at(r->file,id);
  if(v && v->kind!=EXR_PDF_NULL) {
    uint32_t at=v->first;
    if(v->kind!=EXR_PDF_ARRAY) return exr_fail(error,EXR_FORMAT,"PDF shading BBox is not a rectangle");
    for(unsigned i=0;i<4;i++) {
      uint32_t item,next;v=exr_pdf_value_at(r->file,at);
      if(!v) return exr_fail(error,EXR_FORMAT,"PDF shading BBox has too few values");
      next=v->next;status=resolved(r->file,at,&item,error);if(status!=EXR_OK) return status;
      v=exr_pdf_value_at(r->file,item);
      if(!v || (v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL)) return exr_fail(error,EXR_FORMAT,"Invalid PDF shading BBox coordinate");
      box[i]=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
      if(!isfinite(box[i])) return exr_fail(error,EXR_FORMAT,"Nonfinite PDF shading BBox coordinate");
      at=next;
    }
    if(at!=EXR_PDF_NONE) return exr_fail(error,EXR_FORMAT,"PDF shading BBox has too many values");
    for(unsigned i=0;i<2;i++) if(box[i]>box[i+2]) { double t=box[i];box[i]=box[i+2];box[i+2]=t; }
    status=event(r,EXR_PDF_SAVE,error);if(status!=EXR_OK) return status;
    clipped=1;status=clip_bounds(r,box,error);
  }
  if(status==EXR_OK) status=exr_pdf_shading_draw(r->file,r->file,r->resources,shading,r->state.ctm,&paint,r->color_work,
    r->callbacks.shading,r->callbacks.source,r->context,r->callbacks.image_space && r->callbacks.image_space(r->context)==EXR_GROUP_CMYK,r->control,error);
  if(clipped) {
    exr_error cleanup={0};exr_status restored=event(r,EXR_PDF_RESTORE,&cleanup);
    if(status==EXR_OK && restored!=EXR_OK) { status=restored;*error=cleanup; }
  }
  return status;
}
static exr_status run_child(content_reader *r,stream_frame *frame,exr_error *error);
/* Forms and Type3 CharProcs share one interpreter, recursion guard and work
   budget. A glyph may contain its own BT/ET while the caller stays inside BT. */
static exr_status replay_curve(content_reader *r,exr_error *e) {
  if(++r->operations>1048576) return exr_fail(e,EXR_LIMIT,"PDF content/Form operation budget exceeded");
  if(!r->graphics) return EXR_OK;
  exr_vector_segment s[10]={0};
  r->state.paint.line.join=(exr_vector_join)1;
  r->state.paint.line.cap=(exr_vector_cap)0;
  s[0].verb=EXR_VECTOR_MOVE;
  s[9].verb=EXR_VECTOR_CLOSE;
  for(unsigned i=0;i<25;i++) {
    unsigned j=i ? 1+(i-1)/3 : 0,k=i ? (i-1)%3 : 0;
    if(i) s[j].verb=EXR_VECTOR_CUBIC;
    if(!world_point(r,r->curve.xy[2*i],r->curve.xy[2*i+1],&s[j].points[k]))
      return exr_fail(e,EXR_LIMIT,"PDF path coordinate budget exceeded");
  }
  return path_event(r,s,10,EXR_PDF_FILL|EXR_PDF_STROKE,EXR_VECTOR_NONZERO,e);
}
static exr_status stream_scope(content_reader *r,uint32_t id,uint32_t resources,const double ctm[6],const double *box,unsigned glyph,unsigned layer,exr_error *error) {
  stream_frame *saved;
  uint32_t saved_resources=r->resources; size_t saved_floor=r->floor,saved_depth=r->depth,i,n;
  unsigned saved_inside=r->inside,saved_positioned=r->positioned,saved_compatibility=r->compatibility;
  unsigned saved_type3=r->type3,saved_declared=r->declared,saved_uncolored=r->uncolored;
  unsigned saved_hidden=r->hidden;
  const unsigned char *data; exr_status status;int started=0;
  /* Rendering and page text snapshots share the full stream budget. The
     private unmarked exr_pdf_text_ops visitor retains its 32-level limit. */
  unsigned limit=r->graphics || r->marks ? STREAM_DEPTH : TEXT_VISITOR_DEPTH;
  if(r->form_depth>=limit) return exr_fail(error,EXR_LIMIT,"PDF Form/Type3 stream depth exceeds %u",limit);
  for(i=0;i<r->form_depth;i++) if(r->forms[i]->id==id) return exr_fail(error,EXR_FORMAT,"Cyclic PDF Form/Type3 stream invocation");
  if(exr_control_cancel(r->control,error)!=EXR_OK) return EXR_CANCELLED;
  if(exr_pdf_stream_data(r->file,id,&data,&n,error)!=EXR_OK) return error->code;
  saved=r->forms[r->form_depth];
  if(!saved) {
    saved=malloc(sizeof(*saved));
    if(!saved) return exr_fail(error,EXR_MEMORY,"PDF stream frame allocation failed");
    r->forms[r->form_depth]=saved;
  }
  status=event(r,EXR_PDF_SAVE,error); if(status!=EXR_OK) return status;
  saved->id=id; copy_content_state(&saved->state,&r->state); saved->path=r->path;
  saved->bounded=box && !glyph; saved->cover_clip=0;
  if(saved->bounded) { memcpy(saved->bounds,box,sizeof(saved->bounds)); memcpy(saved->form_ctm,ctm,sizeof(saved->form_ctm)); }
  saved->child=CHILD_NONE; saved->end_text=saved->restores=0;
  memcpy(saved->matrix,r->matrix,sizeof(r->matrix)); memcpy(saved->line,r->line,sizeof(r->line));
  /* Form text has its own pen. On return, resume the outer text run. */
  memcpy(saved->previous,r->previous,sizeof(r->previous)); memset(r->previous,0,sizeof(r->previous));
  if(r->callbacks.page) memcpy(r->state.paint.page,r->page_next,sizeof(r->page_next));
  memcpy(r->state.ctm,ctm,sizeof(r->state.ctm)); if(resources!=EXR_PDF_NONE) r->resources=resources;
  memset(&r->path,0,sizeof(r->path)); r->floor=r->depth; r->inside=r->positioned=0; r->compatibility=0; r->type3=glyph; r->declared=0;
  identity(r->matrix); identity(r->line); r->form_depth++;
  if(r->graphics && box) status=clip_bounds(r,box,error);
  if(status==EXR_OK && layer) {
    if(!r->callbacks.begin_group || !r->callbacks.end_layer) status=exr_fail(error,EXR_FORMAT,"PDF consumer does not support isolated groups");
    else {
      status=sync_colors(r,error);
      if(status==EXR_OK) {
        paint_state(r,&r->event_paint);
        status=r->callbacks.begin_group(r->context,&r->event_paint,exr_pdf_group_flags(layer),error);
        if(status==EXR_OK && error->code!=EXR_OK) status=error->code;
        if(status==EXR_OK) {
          started=1;r->state.paint.fill.alpha=r->state.paint.stroke.alpha=1;
          r->state.paint.blend=EXR_BLEND_NORMAL;r->state.paint.smask=EXR_PDF_NONE;
          if(r->state.paint.transfer && r->callbacks.defer_group_transfer &&
             r->callbacks.defer_group_transfer(r->context,r->state.paint.transfer))
            r->state.paint.transfer=NULL;
        }
      }
    }
  }
  if(status==EXR_OK) {
    int candidate=box && !glyph && !layer && n>=64 && n<=1024 && !r->uncolored;
    if(candidate && r->curve.step==13 && r->curve.id==id)
      status=replay_curve(r,error);
    else {
      if(candidate) { r->curve.id=id;r->curve.step=0; }
      status=exr_pdf_content_ops_resources(r->file,r->resources,data,n,content_operation,r,&r->inline_work,r->control,error);
    }
  }
  if(status==EXR_OK && saved->child) status=run_child(r,saved,error);
  if(status==EXR_OK && glyph && !r->declared) status=exr_fail(error,EXR_FORMAT,"PDF Type3 CharProc requires d0 or d1 metrics");
  if(status==EXR_OK && (r->inside || r->depth!=saved_depth || r->compatibility)) status=exr_fail(error,EXR_FORMAT,"Unbalanced PDF Form/Type3 text/graphics state");
  if(status==EXR_OK && r->graphics && (r->path.count || r->path.pending_clip || saved->cover_clip)) status=exr_fail(error,EXR_FORMAT,"Unterminated PDF Form/Type3 path object");
  /* Also balance consumer scopes on a failed stream, preserving its first
     error. A raster canvas may already be failed, but custom sinks can recover. */
  if(r->inside) (void)event(r,EXR_PDF_END_TEXT,cleanup_error(r));
  for(i=r->depth;i>saved_depth;i--) (void)event(r,EXR_PDF_RESTORE,cleanup_error(r));
  if(started) {
    exr_status ended=r->callbacks.end_layer(r->context,status==EXR_OK,cleanup_error(r));
    if(ended==EXR_OK && r->cleanup.code!=EXR_OK) ended=r->cleanup.code;
    if(status==EXR_OK && ended!=EXR_OK) { status=ended;*error=r->cleanup; }
  }
  r->path_bytes-=r->path.capacity*sizeof(*r->path.segments); free(r->path.segments); r->path=saved->path;
  r->form_depth--; copy_content_state(&r->state,&saved->state); r->resources=saved_resources; r->floor=saved_floor; r->depth=saved_depth;
  memcpy(r->previous,saved->previous,sizeof(r->previous));
  r->inside=saved_inside; r->positioned=saved_positioned; r->compatibility=saved_compatibility;
  r->type3=saved_type3; r->declared=saved_declared; r->uncolored=saved_uncolored;
  r->hidden=saved_hidden;
  memcpy(r->matrix,saved->matrix,sizeof(r->matrix)); memcpy(r->line,saved->line,sizeof(r->line));
  exr_status restored=event(r,EXR_PDF_RESTORE,cleanup_error(r));
  if(status==EXR_OK && restored!=EXR_OK) { status=restored; *error=r->cleanup; }
  return status;
}
static exr_status form(content_reader *r,uint32_t id,exr_error *error) {
  double matrix[6],ctm[6],box[4]; uint32_t value,at,resources=EXR_PDF_NONE; size_t i; const exr_pdf_value *v;int layer=0;
  if(r->inside) return exr_fail(error,EXR_FORMAT,"PDF Form invoked inside a text object");
  v=exr_pdf_value_at(r->file,id);
  if(!v || v->kind!=EXR_PDF_STREAM) return exr_fail(error,EXR_FORMAT,"PDF Form is not a stream");
  if(resolved(r->file,exr_pdf_get(r->file,id,"FormType"),&value,error)!=EXR_OK) return error->code;
  if(value!=EXR_PDF_NONE && exr_pdf_value_at(r->file,value)->kind!=EXR_PDF_NULL) { v=exr_pdf_value_at(r->file,value); if(v->kind!=EXR_PDF_INT || v->u.integer!=1) goto invalid; }
  if(resolved(r->file,exr_pdf_get(r->file,id,"BBox"),&value,error)!=EXR_OK) return error->code;
  v=exr_pdf_value_at(r->file,value); if(!v || v->kind!=EXR_PDF_ARRAY) goto invalid;
  at=v->first;
  for(i=0;i<4;i++) {
    uint32_t number;
    if(at==EXR_PDF_NONE || resolved(r->file,at,&number,error)!=EXR_OK || !numeric(r->file,number,&box[i])) goto invalid;
    at=exr_pdf_value_at(r->file,at)->next;
  }
  if(at!=EXR_PDF_NONE) goto invalid;
  /* Real files sometimes store the BBox with reversed corners. The form's clip
     is the same rectangle, so normalize instead of rejecting the page. */
  if(box[0]>box[2]) { double t=box[0]; box[0]=box[2]; box[2]=t; }
  if(box[1]>box[3]) { double t=box[1]; box[1]=box[3]; box[3]=t; }
  identity(matrix);
  if(resolved(r->file,exr_pdf_get(r->file,id,"Matrix"),&value,error)!=EXR_OK) return error->code;
  if(value!=EXR_PDF_NONE && exr_pdf_value_at(r->file,value)->kind!=EXR_PDF_NULL) {
    v=exr_pdf_value_at(r->file,value); if(v->kind!=EXR_PDF_ARRAY) goto invalid; at=v->first;
    for(i=0;i<6;i++) {
      uint32_t number;
      if(at==EXR_PDF_NONE || resolved(r->file,at,&number,error)!=EXR_OK || !numeric(r->file,number,&matrix[i])) goto invalid;
      at=exr_pdf_value_at(r->file,at)->next;
    }
    if(at!=EXR_PDF_NONE) goto invalid;
  }
  if(r->graphics) {
    if(resolved(r->file,exr_pdf_get(r->file,id,"Group"),&value,error)!=EXR_OK) return error->code;
    if(group_space(r->file,value,0,r->callbacks.image_space ?
       r->callbacks.image_space(r->context) : 0,&layer,NULL,error)!=EXR_OK) return error->code;
  }
  if(resolved(r->file,exr_pdf_get(r->file,id,"Resources"),&value,error)!=EXR_OK) return error->code;
  if(value!=EXR_PDF_NONE && exr_pdf_value_at(r->file,value)->kind!=EXR_PDF_NULL) {
    if(exr_pdf_value_at(r->file,value)->kind!=EXR_PDF_DICT) goto invalid;
    resources=value;
  }
  if(!multiply(ctm,r->state.ctm,matrix)) return exr_fail(error,EXR_LIMIT,"PDF Form transform exceeds coordinate budget");
  if(r->callbacks.page) page_translation(r->state.ctm,r->state.paint.page,matrix,r->page_next);
  return stream_scope(r,id,resources,ctm,box,0,(unsigned)layer,error);
invalid:
  if(error->code!=EXR_OK) return error->code;
  return exr_fail(error,EXR_FORMAT,"Invalid PDF Form type, bounding box, matrix or resources");
}
static exr_status type3(content_reader *r,const exr_pdf_text_glyph *glyph,int last,exr_error *error) {
  uint32_t stream,resources; double matrix[6],ctm[6]; exr_status status;
  status=exr_pdf_font_type3(r->file,glyph->font,glyph->character.cid,&stream,&resources,matrix,error); if(status!=EXR_OK) return status;
  if(stream==EXR_PDF_NONE) return EXR_OK;
  if(!multiply(ctm,glyph->transform,matrix)) return exr_fail(error,EXR_LIMIT,"PDF Type3 glyph transform exceeds coordinate budget");
  if(r->callbacks.page) page_translation(glyph->transform,r->page_next,matrix,r->page_next);
  if(last && r->form_depth) {
    stream_frame *frame=r->forms[r->form_depth-1];
    frame->child=CHILD_GLYPH; frame->child_id=stream; frame->resources=resources;
    memcpy(frame->ctm,ctm,sizeof(ctm));
    return EXR_OK;
  }
  return stream_scope(r,stream,resources,ctm,NULL,1,0,error);
}
static exr_status invoke_form(content_reader *r,uint32_t id,uint32_t object,exr_error *error) {
  marked_content *m=r->marks;
  if(!m) return form(r,id,error);
  size_t floor=m->floor;
  uint32_t stream=m->stream;
  m->floor=m->depth; m->stream=object;
  exr_status status=form(r,id,error);
  m->depth=m->floor; m->floor=floor; m->stream=stream;
  return status;
}
/* A chain of nested streams typically ends in Do (or Tj ET), optionally
   followed by Q. Let the lexer release its 1024-entry operand stack before
   descending. Any other operation flushes the call first. No operand arena
   pointers escape the callback, and every operator is counted only once. */
static exr_status run_child(content_reader *r,stream_frame *frame,exr_error *error) {
  exr_status status=frame->child==CHILD_FORM ? invoke_form(r,frame->child_id,frame->object,error) :
    stream_scope(r,frame->child_id,frame->resources,frame->ctm,NULL,1,0,error);
  frame->child=CHILD_NONE;
  if(status==EXR_OK && frame->end_text) {
    r->inside=frame->end_text=0;
    status=event(r,EXR_PDF_END_TEXT,error);
  }
  while(status==EXR_OK && frame->restores) {
    frame->restores--; copy_content_state(&r->state,&r->stack[--r->depth]);
    status=event(r,EXR_PDF_RESTORE,error);
  }
  return status;
}
static int group_visible(const exr_pdf_layer_table *table,uint32_t id) {
  size_t lo=0,hi=table->count;
  while(lo<hi) {
    size_t mid=lo+(hi-lo)/2;
    if(table->groups[mid].id<id) lo=mid+1;else hi=mid;
  }
  return lo==table->count || table->groups[lo].id!=id || table->groups[lo].visible;
}
/* ISO 32000-1 8.11.2.3. VE takes precedence over P and OCGs. Resolve
   operands individually: loading an indirect object may relocate values.
   Validate every branch, even when an earlier operand decides the result. */
static exr_status layer_expression(exr_pdf_file *file,const exr_control *control,size_t *steps,
                                    uint32_t id,uint32_t path[64],
                                    unsigned depth,unsigned *remaining,unsigned *visible,exr_error *e) {
  if(depth>=64) return exr_fail(e,EXR_LIMIT,"PDF visibility expression depth limit");
  for(unsigned i=0;i<depth;i++) if(path[i]==id)
    return exr_fail(e,EXR_FORMAT,"Cyclic PDF visibility expression");
  path[depth]=id;
  const exr_pdf_value *v=exr_pdf_value_at(file,id);
  if(!v || v->kind!=EXR_PDF_ARRAY || v->first==EXR_PDF_NONE)
    return exr_fail(e,EXR_FORMAT,"Invalid PDF visibility expression");
  uint32_t op,first=v->first,at=exr_pdf_value_at(file,first)->next;
  if(resolved(file,first,&op,e)!=EXR_OK) return e->code;
  int negate=name_is(file,op,"Not"),all=name_is(file,op,"And");
  if(!negate && !all && !name_is(file,op,"Or"))
    return exr_fail(e,EXR_FORMAT,"Unknown PDF visibility operator");
  if(at==EXR_PDF_NONE || (negate && exr_pdf_value_at(file,at)->next!=EXR_PDF_NONE))
    return exr_fail(e,EXR_FORMAT,"Invalid PDF visibility operand count");
  unsigned result=all;
  while(at!=EXR_PDF_NONE) {
    uint32_t item,next=exr_pdf_value_at(file,at)->next,kind;
    unsigned value=0;
    if(!*remaining || ++*steps>1048576)
      return exr_fail(e,EXR_LIMIT,"PDF visibility expression work limit");
    (*remaining)--;
    if(!(*remaining&63) && exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
    if(resolved(file,at,&item,e)!=EXR_OK) return e->code;
    v=exr_pdf_value_at(file,item);
    if(v && v->kind==EXR_PDF_ARRAY) {
      exr_status status=layer_expression(file,control,steps,item,path,depth+1,remaining,&value,e);
      if(status!=EXR_OK) return status;
    } else {
      if(!v || v->kind!=EXR_PDF_DICT) return exr_fail(e,EXR_FORMAT,"Expected a PDF layer operand");
      if(resolved(file,exr_pdf_get(file,item,"Type"),&kind,e)!=EXR_OK) return e->code;
      if(!name_is(file,kind,"OCG")) return exr_fail(e,EXR_FORMAT,"Expected a PDF layer group");
      value=group_visible(*exr_pdf_layer_slot(file),item);
    }
    result=negate ? !value : all ? result && value : result || value;
    at=next;
  }
  *visible=result;
  return EXR_OK;
}
exr_status exr_pdf_layer_hidden(exr_pdf_file *file,uint32_t raw,const exr_control *control,
                                 size_t *steps,unsigned *hidden,exr_error *e) {
  uint32_t id,kind,policy,groups;
  *hidden=0;
  const exr_pdf_layer_table *table=*exr_pdf_layer_slot(file);
  if(raw==EXR_PDF_NONE || !table || !table->count) return EXR_OK;
  exr_error local={0};
  if(!e) e=&local;
  if(resolved(file,raw,&id,e)!=EXR_OK) return e->code;
  if(id==EXR_PDF_NONE) return EXR_OK;
  if(resolved(file,exr_pdf_get(file,id,"Type"),&kind,e)!=EXR_OK) return e->code;
  if(!name_is(file,kind,"OCMD")) {
    *hidden=!group_visible(table,id);return EXR_OK;
  }
  uint32_t expression;
  if(resolved(file,exr_pdf_get(file,id,"VE"),&expression,e)!=EXR_OK) return e->code;
  const exr_pdf_value *expr=exr_pdf_value_at(file,expression);
  if(expr && expr->kind!=EXR_PDF_NULL) {
    uint32_t path[64];unsigned remaining=4096,visible=0;
    exr_status status=layer_expression(file,control,steps,expression,path,0,&remaining,&visible,e);
    if(status==EXR_OK) *hidden=!visible;
    return status;
  }
  if(resolved(file,exr_pdf_get(file,id,"P"),&policy,e)!=EXR_OK ||
     resolved(file,exr_pdf_get(file,id,"OCGs"),&groups,e)!=EXR_OK) return e->code;
  const exr_pdf_value *v=exr_pdf_value_at(file,groups);
  int array=v && v->kind==EXR_PDF_ARRAY;
  unsigned on=0,n=0;
  for(uint32_t at=array ? v->first : groups;at!=EXR_PDF_NONE;) {
    uint32_t g,next=array ? exr_pdf_value_at(file,at)->next : EXR_PDF_NONE;
    if(++n>4096 || ++*steps>1048576) return exr_fail(e,EXR_LIMIT,"PDF layer membership limit");
    if(resolved(file,at,&g,e)!=EXR_OK) return e->code;
    on+=group_visible(table,g);at=next;
  }
  if(n) *hidden=name_is(file,policy,"AllOn") ? on!=n : name_is(file,policy,"AllOff") ? on!=0 :
    name_is(file,policy,"AnyOff") ? on==n : !on;
  return EXR_OK;
}
static exr_status interpret_operation(void *context,exr_pdf_file *arena,const char *name,unsigned op,const uint32_t *values,size_t count,exr_error *error) {
  content_reader *r=context; double numbers[6]; size_t i; uint32_t id;
  stream_frame *frame=r->form_depth ? r->forms[r->form_depth-1] : NULL;
  if(++r->operations>1048576) return exr_fail(error,EXR_LIMIT,"PDF content/Form operation budget exceeded");
  /* Some equation exporters put their source metadata at an unrepresentable
     coordinate in invisible text. Never install that matrix or synthesize a
     text position. Require a complete metadata-only run through ET. */
  if(r->metadata==META_FONT) {
    if(op!=OP_Tf) goto limit;
    r->metadata=META_STRING; /* ordinary Tf processing still validates the font */
  } else if(r->metadata==META_STRING) {
    if(op!=OP_Tj || count!=1 || exr_pdf_value_at(arena,values[0])->kind!=EXR_PDF_STRING) goto limit;
    size_t length;
    const unsigned char *text=exr_pdf_bytes(arena,values[0],&length);
    if(!text || length<20 || memcmp(text,"<latexit ",9) || memcmp(text+length-10,"</latexit>",10)) goto limit;
    r->metadata=META_END;
    return EXR_OK;
  } else if(r->metadata==META_END) {
    if(op!=OP_ET) goto limit;
    r->metadata=META_NONE;
  }
  if(frame && frame->cover_clip) {
    if(!count && frame->cover_clip==1 && (op==OP_W || op==OP_Wstar)) {
      frame->cover_clip=2; return EXR_OK;
    }
    if(!count && frame->cover_clip==2 && op==OP_n) { frame->cover_clip=0; return EXR_OK; }
    return exr_fail(error,EXR_LIMIT,"PDF path coordinate budget exceeded");
  }
  if(frame && frame->child) {
    if(!count && r->inside && !frame->end_text && op==OP_ET) { frame->end_text=1; return EXR_OK; }
    if(!count && (!r->inside || frame->end_text) && r->depth>r->floor+frame->restores && op==OP_Q) {
      frame->restores++; return EXR_OK;
    }
    exr_status status=run_child(r,frame,error);
    if(status!=EXR_OK) return status;
  }
  /* Hidden marked content still advances the text matrix and applies
     state changes. Suppress only paint, including nested objects. */
  if(r->layers && r->layers->count) {
    if(op==OP_EMC) { if(r->hidden) r->hidden--; return EXR_OK; }
    if(op==OP_BDC || op==OP_BMC) {
      if(r->hidden) r->hidden++;
      else if(count==2 && op==OP_BDC && name_is(arena,values[0],"OC")) {
        if(lookup_resource(r,arena,values[1],"Properties",&id,NULL,1,error)!=EXR_OK) return error->code;
        return exr_pdf_layer_hidden(r->file,id,r->control,&r->operations,&r->hidden,error);
      }
      return EXR_OK;
    }
  }
  if(r->marks) {
    marked_content *m=r->marks;
    if(r->space.font && op==OP_ET) {
      exr_status status=flush_space(r,NULL,error);
      if(status!=EXR_OK) return status;
    }
    if(op==OP_BMC) return begin_mark(r,arena,EXR_PDF_NONE,error);
    if(op==OP_BDC) {
      /* A malformed tag still needs a stack entry for its matching EMC. */
      const exr_pdf_value *tag=count==2 ? exr_pdf_value_at(arena,values[0]) : NULL;
      return begin_mark(r,arena,tag && tag->kind==EXR_PDF_NAME ? values[1] : EXR_PDF_NONE,error);
    }
    if(op==OP_EMC) {
      if(m->depth>m->floor) {
        size_t index=m->stack[--m->depth];
        if(index!=SIZE_MAX) m->ranges[index].end=m->cursor->end;
      }
      return EXR_OK;
    }
  }
  if(op==OP_d0 || op==OP_d1) {
    int uncolored=op==OP_d1;
    if(!r->type3 || r->declared || count!=(uncolored ? 6u : 2u)) goto invalid;
    for(i=0;i<count;i++) if(!numeric(arena,values[i],numbers+i)) goto invalid;
    if(numbers[1]!=0 || (uncolored && numbers[2]>numbers[4])) goto invalid;
    /* Empty Type 3 glyphs sometimes have negative height. Accept the
       advance only when the CharProc ends with that declaration. */
    if(uncolored && numbers[3]>numbers[5]) { r->declared=2; return EXR_OK; }
    r->declared=1; if(uncolored) r->uncolored=1;
    return uncolored && r->graphics ? clip_bounds(r,numbers+2,error) : EXR_OK;
  }
  if(r->type3 && !r->declared) return exr_fail(error,EXR_FORMAT,"PDF Type3 CharProc must start with d0 or d1");
  if(r->type3 && r->declared==2) goto invalid;
  if(r->uncolored) {
    if(color_op(op)) return exr_fail(error,EXR_FORMAT,"Uncolored PDF Type3 CharProc cannot set colors");
  }
  /* Saves, matrices, XObjects and text operators have their own
     handlers below. Keep them out of the path and paint dispatcher. */
  if(r->graphics && name[0]!='q' && name[0]!='Q' && name[0]!='T' &&
     op!=OP_cm && op!=OP_Do) {
    int handled; exr_status status=graphics_operation(r,arena,name,op,values,count,&handled,error);
    if(status!=EXR_OK || handled) return status;
  }
  if(op==OP_BI) {
    if(r->hidden) return EXR_OK;
    { exr_status color_status=sync_colors(r,error); if(color_status!=EXR_OK) return color_status; }
    paint_state(r,&r->event_paint);
    if(r->inside || count!=1 || exr_pdf_value_at(arena,values[0])->kind!=EXR_PDF_STREAM) goto invalid;
    if(r->uncolored) {
      const exr_pdf_value *mask=exr_pdf_value_at(arena,exr_pdf_get(arena,values[0],"ImageMask"));
      if(!mask || mask->kind!=EXR_PDF_BOOL || !mask->u.integer) return exr_fail(error,EXR_FORMAT,"Uncolored PDF Type3 inline image must be a stencil mask");
    }
    return r->callbacks.image ? r->callbacks.image(r->context,arena,values[0],r->file,r->resources,&r->event_paint,error) : EXR_OK;
  }
  if(op==OP_q) { if(count) goto invalid; if(r->depth==128) goto limit; copy_content_state(&r->stack[r->depth++],&r->state); return event(r,EXR_PDF_SAVE,error); }
  if(op==OP_Q) { if(count || r->depth==r->floor) goto invalid; copy_content_state(&r->state,&r->stack[--r->depth]); return event(r,EXR_PDF_RESTORE,error); }
  if(op==OP_BT) { if(count || r->inside) goto invalid; r->inside=1; r->positioned=1; identity(r->matrix); identity(r->line); return event(r,EXR_PDF_BEGIN_TEXT,error); }
  if(op==OP_ET) { if(count || !r->inside) goto invalid; r->inside=0; return event(r,EXR_PDF_END_TEXT,error); }
  if(op==OP_BX) { if(count) goto invalid; if(r->compatibility==128) goto limit; r->compatibility++; return EXR_OK; }
  if(op==OP_EX) { if(count || !r->compatibility) goto invalid; r->compatibility--; return EXR_OK; }
  if(op==OP_cm) {
    if(count!=6) goto invalid;
    for(i=0;i<6;i++) if(!numeric(arena,values[i],&numbers[i])) goto invalid;
    if(r->callbacks.page) page_translation(r->state.ctm,r->state.paint.page,numbers,r->state.paint.page);
    if(!multiply(r->state.ctm,r->state.ctm,numbers)) goto limit;
    return EXR_OK;
  }
  if(op==OP_gs) {
    uint32_t font,at,size_id; const exr_pdf_value *v; double size;
    if(count!=1 || exr_pdf_value_at(arena,values[0])->kind!=EXR_PDF_NAME ||
       lookup_resource(r,arena,values[0],"ExtGState",&id,NULL,1,error)!=EXR_OK) goto invalid;
    if(id==EXR_PDF_NONE && r->depth>r->floor) {
      /* A dangling graphics-state reference immediately before restore
         cannot affect painting. Still dispatch Q and validate its scope. */
      size_t n;
      const unsigned char *tail=exr_pdf_content_tail(arena,&n);
      while(n && (*tail==' ' || *tail=='\n' || *tail=='\r' || *tail=='\t')) { tail++;n--; }
      if(n && *tail=='Q' && (n==1 || tail[1]==' ' || tail[1]=='\r' || tail[1]=='\n')) return EXR_OK;
    }
    v=exr_pdf_value_at(r->file,id); if(!v || v->kind!=EXR_PDF_DICT) goto invalid;
    if(r->graphics && apply_ext_state(r,id,error)!=EXR_OK) return error->code;
    if(resolved(r->file,exr_pdf_get(r->file,id,"Font"),&font,error)!=EXR_OK) return error->code;
    if(font==EXR_PDF_NONE || exr_pdf_value_at(r->file,font)->kind==EXR_PDF_NULL) return EXR_OK;
    v=exr_pdf_value_at(r->file,font); if(v->kind!=EXR_PDF_ARRAY || (at=v->first)==EXR_PDF_NONE) goto invalid;
    size_id=exr_pdf_value_at(r->file,at)->next;
    if(size_id==EXR_PDF_NONE || exr_pdf_value_at(r->file,size_id)->next!=EXR_PDF_NONE ||
       resolved(r->file,at,&id,error)!=EXR_OK || resolved(r->file,size_id,&size_id,error)!=EXR_OK || !numeric(r->file,size_id,&size)) goto invalid;
    return select_font(r,id,size,error);
  }
  if(op==OP_Do) {
    uint32_t subtype,object=0;
    if(r->hidden) return EXR_OK;
    if(r->inside || count!=1 || lookup_resource(r,arena,values[0],"XObject",&id,r->marks ? &object : NULL,0,error)!=EXR_OK) goto invalid;
    if(r->layers && r->layers->count) {
      unsigned hidden;
      if(exr_pdf_layer_hidden(r->file,exr_pdf_get(r->file,id,"OC"),r->control,
                              &r->operations,&hidden,error)!=EXR_OK) return error->code;
      if(hidden) return EXR_OK;
    }
    if(resolved(r->file,exr_pdf_get(r->file,id,"Subtype"),&subtype,error)!=EXR_OK) return error->code;
    if(name_is(r->file,subtype,"Image")) {
      int cover[4];
      { exr_status color_status=sync_colors(r,error); if(color_status!=EXR_OK) return color_status; }
      paint_state(r,&r->event_paint);
      if(r->graphics && exr_pdf_value_at(r->file,id)->kind!=EXR_PDF_STREAM) return exr_fail(error,EXR_FORMAT,"PDF Image XObject is not a stream");
      if(r->uncolored) {
        uint32_t mask; const exr_pdf_value *v;
        if(resolved(r->file,exr_pdf_get(r->file,id,"ImageMask"),&mask,error)!=EXR_OK) return error->code;
        v=exr_pdf_value_at(r->file,mask);
        if(!v || v->kind!=EXR_PDF_BOOL || !v->u.integer) return exr_fail(error,EXR_FORMAT,"Uncolored PDF Type3 image must be a stencil mask");
      }
      if(r->callbacks.image_coverage && image_cover(r,arena,cover)) r->event_paint.image_cover=cover;
      return r->callbacks.image ? r->callbacks.image(r->context,r->file,id,r->file,r->resources,&r->event_paint,error) : EXR_OK;
    }
    if(name_is(r->file,subtype,"Form")) {
      if(!frame) return invoke_form(r,id,object,error);
      frame->child=CHILD_FORM; frame->child_id=id; frame->object=object;
      return EXR_OK;
    }
    return exr_fail(error,EXR_FORMAT,"Unsupported PDF text XObject subtype");
  }
  if(op==OP_Tf) {
    /* Font selection outside BT/ET is malformed; it only changes text state. */
    if(count!=2 || !numeric(arena,values[1],&numbers[0])) goto invalid;
    if(resource(r,arena,values[0],"Font",&id,error)!=EXR_OK) return error->code;
    return select_font(r,id,numbers[0],error);
  }
  if(op==OP_Tj || op==OP_quote || op==OP_dquote) {
    size_t expected=op==OP_dquote ? 3 : 1;
    if(!r->inside || count!=expected) goto invalid;
    if(expected==3) {
      if(!numeric(arena,values[0],&r->state.word_space) || !numeric(arena,values[1],&r->state.char_space)) goto invalid;
    }
    if(op!=OP_Tj && !new_line(r,0,-r->state.leading)) goto limit;
    text_run run={0};
    return show(r,arena,values[count-1],1,&run,error);
  }
  if(op==OP_TJ) {
    text_run run={0};
    const exr_pdf_value *v; uint32_t at;
    if(!r->inside || count!=1 || !(v=exr_pdf_value_at(arena,values[0])) || v->kind!=EXR_PDF_ARRAY || !r->state.font) goto invalid;
    for(at=v->first;at!=EXR_PDF_NONE;at=exr_pdf_value_at(arena,at)->next) {
      if(numeric(arena,at,&numbers[0])) {
        int vertical=exr_pdf_font_description(r->state.font)->vertical;
        double move=-numbers[0]*r->state.size/1000;
        if(!translate(r->matrix,vertical ? 0 : move*r->state.scale,vertical ? move : 0)) goto limit;
        if(move) r->positioned=1;
      } else {
        exr_status status=show(r,arena,at,exr_pdf_value_at(arena,at)->next==EXR_PDF_NONE,&run,error);
        if(status!=EXR_OK) return status;
      }
    }
    return EXR_OK;
  }
  if(op==OP_Tm || op==OP_Td || op==OP_TD || op==OP_Tstar) {
    size_t expected=op==OP_Tm ? 6 : op==OP_Tstar ? 0 : 2;
    if(!r->inside || count!=expected) goto invalid;
    /* A tiny text matrix can express ordinary page positions as very
       large Td/TD operands. Check their displacement in text space. */
    for(i=0;i<count;i++) if(!bounded_number(arena,values[i],&numbers[i],expected==2 ? 1e12 : 1e7)) {
      if(i==5 && expected==6 && r->state.mode==3 && numbers[0]>0 && numbers[0]<=1e-5 &&
         numbers[3]==numbers[0] && !numbers[1] && !numbers[2] && !numbers[4]) {
        const exr_pdf_value *v=exr_pdf_value_at(arena,values[i]);
        if(v && v->kind==EXR_PDF_REAL && v->u.number>=0x1p63) {
          r->metadata=META_FONT; return EXR_OK;
        }
      }
      goto invalid;
    }
    if(expected==2 && (fabs(numbers[0])>1e7 || fabs(numbers[1])>1e7) &&
       (fabs(r->line[0]*numbers[0]+r->line[2]*numbers[1])>1e7 ||
        fabs(r->line[1]*numbers[0]+r->line[3]*numbers[1])>1e7)) goto invalid;
    if(expected==6) { r->positioned=1; memcpy(r->matrix,numbers,sizeof(numbers)); memcpy(r->line,numbers,sizeof(numbers)); }
    else {
      if(op==OP_TD) r->state.leading=-numbers[1];
      if(!new_line(r,expected ? numbers[0] : 0,expected ? numbers[1] : -r->state.leading)) goto limit;
    }
    return EXR_OK;
  }
  if(op==OP_Tc || op==OP_Tw || op==OP_Tz || op==OP_TL || op==OP_Ts || op==OP_Tr) {
    /* Text state outside BT/ET is malformed but common; it stays harmless as
       long as no showing operator runs. */
    if(count!=1 || !numeric(arena,values[0],&numbers[0])) goto invalid;
    if(op==OP_Tc) r->state.char_space=numbers[0];
    else if(op==OP_Tw) r->state.word_space=numbers[0];
    else if(op==OP_Tz) r->state.scale=numbers[0]/100;
    else if(op==OP_TL) r->state.leading=numbers[0];
    else if(op==OP_Ts) r->state.rise=numbers[0];
    else { if(numbers[0]<0 || numbers[0]>7 || floor(numbers[0])!=numbers[0]) goto invalid; r->state.mode=(unsigned)numbers[0]; }
    return EXR_OK;
  }
  if(op) return EXR_OK;
  if(r->compatibility) return EXR_OK;
invalid:
  if(error->code!=EXR_OK) return error->code;
  return exr_fail(error,EXR_FORMAT,"Invalid or unsupported PDF content operator '%s'",name);
limit:
  return exr_fail(error,EXR_LIMIT,"PDF content state or coordinate budget exceeded");
}
/* Chart exporters often replay the same short stroke under different CTMs.
   Compile only after ordinary interpretation succeeds. Retain no operand
   pointers. Resource scope is fixed at page level, and pattern visitors,
   Forms, text objects and partially constructed paths stay on the slow path. */
static exr_status replay_line(content_reader *r,const compiled_line *line,exr_error *error) {
  if(++r->operations>1048576) return exr_fail(error,EXR_LIMIT,"PDF content/Form operation budget exceeded");
  if(!r->graphics) return EXR_OK;
  double alpha=r->state.paint.stroke.alpha;
  copy_content_color(&r->state.stroke,&line->source);
  r->state.paint.stroke=line->color;
  r->state.paint.stroke.alpha=alpha;
  r->state.stroke_dirty=0;
  r->state.paint.line.join=line->join;
  r->state.paint.line.cap=line->cap;
  for(unsigned i=0;i<4;i+=2) {
    exr_vector_point p;
    if(!world_point(r,line->xy[i],line->xy[i+1],&p))
      return exr_fail(error,EXR_LIMIT,"PDF path coordinate budget exceeded");
    if(append_path(r,i ? EXR_VECTOR_LINE : EXR_VECTOR_MOVE,&p,error)!=EXR_OK) return error->code;
  }
  return finish_path(r,EXR_PDF_STROKE,EXR_VECTOR_NONZERO,error);
}
static exr_status content_operation(void *context,exr_pdf_file *arena,const char *name,const uint32_t *values,size_t count,exr_error *error) {
  static const char *const sequence[]={"CS","SCN","j","J","m","l","S"};
  content_reader *r=context;
  unsigned op=op_code(name);
  if(r->form_depth && r->curve.id==r->forms[r->form_depth-1]->id && r->curve.step<=13) {
    unsigned i=r->curve.step;
    char op=i<3 ? "jJm"[i] : i<11 ? 'c' : i<13 ? "hB"[i-11] : 0;
    size_t need=i<2 ? 1 : i==2 ? 2 : i<11 ? 6 : 0;
    double v=0;
    if(!op || name[0]!=op || name[1] || count!=need) r->curve.step=14;
    else {
      r->curve.step++;
      for(unsigned k=0;k<need;k++) {
        if(!numeric(arena,values[k],&v) || (i<2 && v!=1-i)) { r->curve.step=14;break; }
        if(i>=2) r->curve.xy[(i==2 ? 0 : 2+6*(i-3))+k]=v;
      }
    }
  }
  exr_status status=interpret_operation(context,arena,name,op,values,count,error);
  if(status==EXR_OK && !r->inside && !r->type3 && !r->compatibility && !r->hidden &&
     !r->path.pending_clip && (r->form_depth || !r->line_step) && r->metadata==META_NONE) {
    double args[32];
    if((op==OP_m || op==OP_l) && (!r->graphics || r->path.has_point)) {
      unsigned run=exr_pdf_path_run(arena,1,args,&r->line_comparisons);
      if(run) {
        if(++r->operations>1048576) goto budget;
        if(!r->graphics) return EXR_OK;
        for(unsigned j=0;j<(run&31);j++) {
          exr_vector_point point;
          if(!world_point(r,args[2*j],args[2*j+1],&point)) goto coord;
          if(append_path(r,EXR_VECTOR_LINE,&point,error)!=EXR_OK) return error->code;
        }
        return run&32 ? finish_path(r,EXR_PDF_FILL,EXR_VECTOR_NONZERO,error) : EXR_OK;
      }
    } else if(!r->path.count && r->depth<128 && (op==OP_rg || op==OP_Q)) {
      for(unsigned j=0;j<16 && exr_pdf_path_run(arena,0,args,&r->line_comparisons);j++) {
        if(++r->operations>1048576) goto budget;
        double previous[6];
        memcpy(previous,r->state.ctm,sizeof(previous));
        if(event(r,EXR_PDF_SAVE,error)!=EXR_OK) return error->code;
        if(!multiply(r->state.ctm,r->state.ctm,args)) goto coord;
        if(r->graphics) {
          for(unsigned k=0;k<4;k++) {
            exr_vector_point point;
            if(!world_point(r,args[6]+(k==1 || k==2 ? args[8] : 0),args[7]+(k>=2 ? args[9] : 0),&point)) goto coord;
            if(append_path(r,k ? EXR_VECTOR_LINE : EXR_VECTOR_MOVE,&point,error)!=EXR_OK) return error->code;
          }
          if(append_path(r,EXR_VECTOR_CLOSE,NULL,error)!=EXR_OK ||
             finish_path(r,EXR_PDF_FILL,EXR_VECTOR_NONZERO,error)!=EXR_OK) return error->code;
        }
        memcpy(r->state.ctm,previous,sizeof(previous));
        if(event(r,EXR_PDF_RESTORE,error)!=EXR_OK) return error->code;
      }
    }
  }
  if(status!=EXR_OK || r->form_depth || r->type3) return status;
  size_t remaining;
  if(op==OP_cm) {
    r->line_step=0;
    if(r->inside || r->compatibility || r->hidden || r->path.count || r->path.pending_clip ||
       exr_pdf_get(r->file,r->resources,"Pattern")!=EXR_PDF_NONE) return EXR_OK;
    for(size_t i=0;i<16 && r->lines[i].length;i++) {
      compiled_line *line=r->lines+i;
      if(line->intent!=r->state.paint.intent) continue;
      /* Bound speculative byte comparisons independently of raster work. */
      if(line->length>128u*1024*1024-r->line_comparisons) return EXR_OK;
      r->line_comparisons+=line->length;
      if(exr_pdf_match_content(arena,line->bytes,line->length)) return replay_line(r,line,error);
    }
    exr_pdf_content_tail(arena,&r->line_start);
    r->line_step=1;
  } else if(r->line_step) {
    unsigned step=r->line_step-1;
    r->line_step=0;
    if(strcmp(name,sequence[step])) return EXR_OK;
    const unsigned char *end=exr_pdf_content_tail(arena,&remaining);
    size_t length=r->line_start-remaining;
    compiled_line *line=&r->candidate;
    if(!length || length>sizeof(line->bytes)) return EXR_OK;
    if(step==4 || step==5) {
      double *xy=line->xy+2*(step-4);
      if(count!=2 || !numeric(arena,values[0],xy) || !numeric(arena,values[1],xy+1)) return EXR_OK;
    }
    if(step==6) {
      exr_status color_status=sync_stroke(r,error); if(color_status!=EXR_OK) return color_status;
      memcpy(line->bytes,end-length,length);
      line->length=length;
      copy_content_color(&line->source,&r->state.stroke);
      line->color=r->state.paint.stroke;
      line->intent=r->state.paint.intent;
      line->join=r->state.paint.line.join;
      line->cap=r->state.paint.line.cap;
      r->lines[r->line_next++%16]=*line;
    } else r->line_step=step+2;
  }
  return EXR_OK;
budget:
  return exr_fail(error,EXR_LIMIT,"PDF content/Form operation budget exceeded");
coord:
  return exr_fail(error,EXR_LIMIT,"PDF path coordinate budget exceeded");
}
static exr_status walk_content(exr_pdf_file *file,uint32_t resources,const void *data,size_t size,
                                  const double initial[6],const exr_pdf_draw_callbacks *callbacks,unsigned graphics,void *context,
                                  marked_content *marks,exr_pdf_font_session *fonts,const exr_control *control,exr_error *error) {
  content_reader *r; exr_error local={0}; exr_status status; size_t i;
  exr_pdf_font_session local_fonts={0};
  if(!file || !callbacks || (!callbacks->glyph && !callbacks->path && !callbacks->state && !callbacks->image && !callbacks->shading && !callbacks->source) || (!data && size))
    return exr_fail(error,EXR_ARGUMENT,"Missing PDF content input or callbacks");
  if(initial) for(i=0;i<6;i++) if(!isfinite(initial[i]) || fabs(initial[i])>1e7) return exr_fail(error,EXR_ARGUMENT,"Invalid initial PDF drawing transform");
  r=calloc(1,sizeof(*r)); if(!r) return exr_fail(error,EXR_MEMORY,"PDF content state allocation failed");
  r->file=file; r->resources=resources; r->control=control; r->callbacks=*callbacks; r->context=context; r->state.scale=1; r->graphics=graphics;
  r->marks=marks;
  r->font_session=fonts ? fonts : &local_fonts;
  r->layers=graphics ? *exr_pdf_layer_slot(file) : NULL;
  r->color_work=callbacks->work ? callbacks->work : &r->local_color_work;
  r->state.paint.fill.space=r->state.paint.stroke.space=EXR_PDF_DEVICE_GRAY; r->state.paint.fill.alpha=r->state.paint.stroke.alpha=1;
  r->state.paint.line=(exr_vector_stroke_style){1,10,EXR_VECTOR_BUTT,EXR_VECTOR_MITER};
  identity(r->state.ctm); if(initial) memcpy(r->state.ctm,initial,sizeof(r->state.ctm)); identity(r->matrix); identity(r->line);
  if(callbacks->page) memcpy(r->state.paint.page,callbacks->page,sizeof(r->state.paint.page));
  r->state.paint.transfer=callbacks->initial_transfer;
  r->state.paint.smask=EXR_PDF_NONE; r->state.paint.intent=1; /* relative colorimetric is the PDF default */
  status=graphics ? select_device(r,EXR_PDF_DEVICE_GRAY,&r->state.fill,&local) : EXR_OK;
  if(status==EXR_OK && r->state.fill.space) {
    status=convert_color(r,&r->state.fill,&r->state.paint.fill,&local);
    r->state.stroke=r->state.fill;r->state.paint.stroke=r->state.paint.fill;
  }
  if(status==EXR_OK) status=exr_pdf_content_ops_resources(r->file,r->resources,data,size,content_operation,r,&r->inline_work,control,&local);
  if(status==EXR_OK && (r->inside || r->depth || r->compatibility)) status=exr_fail(&local,EXR_FORMAT,"Unbalanced PDF text/graphics/compatibility state");
  if(status==EXR_OK && graphics && (r->path.count || r->path.pending_clip)) status=exr_fail(&local,EXR_FORMAT,"Unterminated PDF path object");
  for(i=0;i<r->font_count;i++) exr_pdf_font_close(r->fonts[i].font);
  if(!fonts) exr_pdf_font_session_clear(&local_fonts);
  for(i=0;i<STREAM_DEPTH && r->forms[i];i++) free(r->forms[i]);
  for(i=0;i<r->color_count;i++) exr_pdf_colorspace_free(r->colors[i].space);
  for(i=0;i<r->transfer_count;i++) free(r->transfers[i].map);
  while(r->profiles) { dash_profile *next=r->profiles->next; free(r->profiles); r->profiles=next; }
  free(r->path.segments); free(r); if(error) *error=local; return status;
}
exr_status exr_pdf_text_ops(exr_pdf_file *file,uint32_t resources,const void *data,size_t size,
                            exr_pdf_text_fn glyph,void *context,const exr_control *control,exr_error *error) {
  exr_pdf_draw_callbacks callbacks={0}; callbacks.glyph=glyph;
  if(!glyph) return exr_fail(error,EXR_ARGUMENT,"Missing PDF text callback");
  return walk_content(file,resources,data,size,NULL,&callbacks,0,context,NULL,NULL,control,error);
}
exr_status exr_pdf_marked_text_ops(exr_pdf_file *file,uint32_t resources,const void *data,size_t size,
  exr_pdf_text_fn glyph,void *context,const exr_pdf_text_cursor *cursor,exr_pdf_mcid_range **ranges,size_t *count,const exr_control *control,exr_error *error) {
  marked_content m={0};
  m.cursor=cursor;
  exr_pdf_draw_callbacks callbacks={0}; callbacks.glyph=glyph;
  *ranges=NULL; *count=0;
  exr_status status=walk_content(file,resources,data,size,NULL,&callbacks,0,context,&m,NULL,control,error);
  /* Ignore empty and unterminated sequences without shifting any offsets. */
  if(status==EXR_OK) for(size_t i=0;i<m.count;i++)
    if(m.ranges[i].end>m.ranges[i].start) m.ranges[(*count)++]=m.ranges[i];
  if(*count) *ranges=m.ranges; else free(m.ranges);
  return status;
}
exr_status exr_pdf_draw_ops(exr_pdf_file *file,uint32_t resources,const void *data,size_t size,
                            const double initial[6],const exr_pdf_draw_callbacks *callbacks,void *context,
                            const exr_control *control,exr_error *error) {
  return walk_content(file,resources,data,size,initial,callbacks,1,context,NULL,NULL,control,error);
}
exr_status exr_pdf_draw_ops_session(exr_pdf_file *file,uint32_t resources,const void *data,size_t size,
                                    const double initial[6],const exr_pdf_draw_callbacks *callbacks,void *context,
                                    exr_pdf_font_session *fonts,const exr_control *control,exr_error *error) {
  return walk_content(file,resources,data,size,initial,callbacks,1,context,NULL,fonts,control,error);
}
