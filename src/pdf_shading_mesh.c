/* SPDX-License-Identifier: MIT */
/* Mesh shadings, types 4 to 7 (ISO 32000-1 8.7.4.5). The mesh is rasterised into
   a bitmap covering its bounding box and emitted like axial and radial shadings,
   so the drawing sink needs no mesh interface. */
#include "pdf_internal.h"
#include "pdf_function_internal.h"
#include "vector_internal.h"
#if defined(__SSE2__) || defined(_M_X64)
#include <emmintrin.h>
#endif

#define MESH_MAX_VERTICES 65536
#define MESH_MAX_SIDE 1024

typedef struct { double x,y,rgb[4]; } mesh_vertex;
typedef struct {
  const unsigned char *data;
  size_t size,bit;
  unsigned coordinate,component,flag,components;
  const double *decode;
  int truncated,seen,varying;
  double first[4];
} mesh_stream;

typedef struct { double input;unsigned char rgba[4],inks[4]; } mesh_sample;

typedef struct {
  exr_pdf_function *function;exr_pdf_colorspace *space;unsigned components,intent;
  exr_raster_work *work;const exr_control *control;exr_error *error;
  unsigned native_cmyk;exr_bitmap inks;
  double left,top,width,height;
  unsigned device,batch,regular;size_t cost;
  const double *solid,*ctm;
  mesh_sample *cache;
} mesh_painter;

EXR_WEB_MINSIZE static unsigned long mesh_bits(mesh_stream *s,unsigned bits) {
  unsigned long value=0;unsigned k;
  if(!bits || bits>32 || s->bit+bits>s->size*8) { s->truncated=1; return 0; }
  for(k=0;k<bits;k++,s->bit++) value=(value<<1)|((s->data[s->bit>>3]>>(7-(s->bit&7)))&1);
  return value;
}
EXR_WEB_MINSIZE static double mesh_map(unsigned long raw,unsigned bits,double lo,double hi) {
  double maximum=bits>=32 ? 4294967295.0 : (double)((1UL<<bits)-1);
  return maximum<=0 ? lo : lo+((double)raw/maximum)*(hi-lo);
}
EXR_WEB_MINSIZE static int mesh_read_color(mesh_stream *s,double out[4]) {
  unsigned i,n=s->components;
  for(i=0;i<n;i++) out[i]=mesh_map(mesh_bits(s,s->component),s->component,s->decode[4+i*2],s->decode[5+i*2]);
  for(;i<4;i++) out[i]=0;
  if(!s->seen) { memcpy(s->first,out,sizeof(s->first));s->seen=1; }
  else if(!s->varying && memcmp(s->first,out,sizeof(s->first))) s->varying=1;
  return !s->truncated;
}

EXR_WEB_MINSIZE static int mesh_read_point(mesh_stream *s,mesh_vertex *v) {
  v->x=mesh_map(mesh_bits(s,s->coordinate),s->coordinate,s->decode[0],s->decode[1]);
  v->y=mesh_map(mesh_bits(s,s->coordinate),s->coordinate,s->decode[2],s->decode[3]);
  return !s->truncated;
}
EXR_WEB_MINSIZE static int mesh_read_vertex(mesh_stream *s,mesh_vertex *v) {
  if(!mesh_read_point(s,v) || !mesh_read_color(s,v->rgb)) return 0;
  s->bit=(s->bit+7)&~(size_t)7;
  return 1;
}
EXR_WEB_MINSIZE static unsigned char mesh_byte(double v) {
  return v<=0 ? 0 : v<1 ? (unsigned char)(v*255+.5) : 255;
}
EXR_WEB_MINSIZE static void mesh_rgb(unsigned char *p,const double *rgb) {
  p[0]=mesh_byte(rgb[0]);p[1]=mesh_byte(rgb[1]);p[2]=mesh_byte(rgb[2]);p[3]=255;
}
/* Function and tint transforms can be discontinuous. Cache exact scalar
   inputs for this shading only, without quantizing the function domain. */
EXR_WEB_MINSIZE static exr_status mesh_color(mesh_painter *p,const double native[4],unsigned char *rgba,unsigned char *inks) {
  double result[4],rgb[3];const double *values=native;exr_status status;
  mesh_sample *entry=NULL;
  if(p->cache) {
    uint64_t bits;
    memcpy(&bits,native,sizeof(bits));
    entry=p->cache+(((bits^(bits>>32))*UINT64_C(11400714819323198485))>>56);
    if(entry->rgba[3] && entry->input==native[0]) {
      memcpy(rgba,entry->rgba,4);
      if(inks) memcpy(inks,entry->inks,4);
      return EXR_OK;
    }
  }
  if(p->function) {
    status=exr_pdf_function_eval(p->function,native[0],result,p->error);
    if(status!=EXR_OK) return status;
    values=result;
  }
  status=exr_pdf_colorspace_rgb_intent(p->space,values,rgb,p->intent,p->error);
  if(status!=EXR_OK) return status;
  mesh_rgb(rgba,rgb);
  if(inks) for(unsigned k=0;k<4;k++) inks[k]=mesh_byte(values[k]);
  if(entry) {
    entry->input=native[0];memcpy(entry->rgba,rgba,4);
    if(inks) memcpy(entry->inks,inks,4);
  }
  return EXR_OK;
}

/* Clip a scanline to the three half-planes. Keep both ends inclusive:
   shared edges must be evaluated in the same order as the original raster. */
typedef struct { double x,y; } mesh_point;
EXR_WEB_MINSIZE static mesh_point mesh_project(const mesh_painter *p,const exr_bitmap *bitmap,double x,double y) {
  return (mesh_point){(x-p->left)/p->width*bitmap->width,(y-p->top)/p->height*bitmap->height};
}
EXR_WEB_MINSIZE static double mesh_side(mesh_point a,mesh_point b,double x,double y) {
  return (a.x-x)*(b.y-y)-(a.y-y)*(b.x-x);
}
EXR_WEB_MINSIZE static void mesh_intersect(mesh_point a,mesh_point b,double y,double *lo,double *hi) {
  if(a.y==b.y || (y<a.y && y<b.y) || (y>a.y && y>b.y)) return;
  double x=a.x+(y-a.y)*(b.x-a.x)/(b.y-a.y);
  if(x<*lo) *lo=x;
  if(x>*hi) *hi=x;
}
EXR_WEB_MINSIZE static int mesh_inside(mesh_point a,mesh_point b,mesh_point c,double x,double y,double area) {
  double s=area<0 ? -1 : 1;
  return s*mesh_side(b,c,x,y)>=0 && s*mesh_side(c,a,x,y)>=0 && s*mesh_side(a,b,x,y)>=0;
}
/* Keep projected coordinates in [0,1024] and every vertex at least
   1/1024 texel away from a scanline through texel centres. */
EXR_WEB_MINSIZE static int mesh_interior(const exr_bitmap *bitmap,mesh_point v) {
  return v.x>=0 && v.x<=bitmap->width && v.y>=0 && v.y<=bitmap->height &&
         fabs(v.y-(int)v.y-.5)>=1./1024;
}
EXR_WEB_MINSIZE static void mesh_values(const mesh_vertex *a,const mesh_vertex *b,const mesh_vertex *c,
  mesh_point pa,mesh_point pb,mesh_point pc,double area,double x,double y,unsigned n,double out[4]) {
  double w0=mesh_side(pb,pc,x,y)/area,w1=mesh_side(pc,pa,x,y)/area,w2=mesh_side(pa,pb,x,y)/area;
  for(unsigned k=0;k<n;k++) out[k]=w0*a->rgb[k]+w1*b->rgb[k]+w2*c->rgb[k];
}

/* Opaque affine runs in 8.24 fixed point. Every value stays in [-.001,1.001]
   and every |step| is at most .45 per texel. The start and the truncated
   steps lose less than one unit each, so restarting every MESH_RUN texels
   bounds the error by MESH_EDGE. The steps are shared by all rows of a
   triangle or patch. */
#define MESH_RUN 64
#define MESH_EDGE (MESH_RUN+4)
#define MESH_UNIT (255.*16777216.)
typedef struct {
  double delta[3];
#if defined(__SSE2__) || defined(_M_X64)
  __m128i lanes[3],next[3],rg,blue;
#else
  uint64_t rg;uint32_t blue;
#endif
} mesh_step;
static void mesh_step_init(mesh_step *s,const double delta[3]) {
  uint32_t step[3];
  for(unsigned k=0;k<3;k++) { s->delta[k]=delta[k];step[k]=(uint32_t)(int32_t)(delta[k]*MESH_UNIT); }
#if defined(__SSE2__) || defined(_M_X64)
  for(unsigned k=0;k<3;k++) {
    s->lanes[k]=_mm_set_epi32((int)(3*step[k]),(int)(2*step[k]),(int)step[k],0);
    s->next[k]=_mm_set1_epi32((int)(4*step[k]));
  }
  s->rg=_mm_set_epi32(0,(int)step[1],0,(int)step[0]);s->blue=_mm_cvtsi32_si128((int)step[2]);
#else
  /* Without vectors advance the first two channels together. */
  s->rg=(uint64_t)(int64_t)(int32_t)step[0]+((uint64_t)step[1]<<32);s->blue=step[2];
#endif
}
#if defined(__SSE2__) || defined(_M_X64)
/* Pack four texels and collect the lanes next to a rounding boundary. */
static inline __m128i mesh_four(const __m128i value[3],__m128i *tie) {
  const __m128i margin=_mm_set1_epi32(MESH_EDGE),low=_mm_set1_epi32(0xffffff),limit=_mm_set1_epi32(2*MESH_EDGE+1);
  for(unsigned k=0;k<3;k++)
    *tie=_mm_or_si128(*tie,_mm_cmplt_epi32(_mm_and_si128(_mm_add_epi32(value[k],margin),low),limit));
  __m128i rg=_mm_or_si128(_mm_srli_epi32(value[0],24),_mm_and_si128(_mm_srli_epi32(value[1],16),_mm_set1_epi32(0xff00)));
  __m128i ba=_mm_or_si128(_mm_and_si128(_mm_srli_epi32(value[2],8),_mm_set1_epi32(0xff0000)),_mm_set1_epi32((int)0xff000000u));
  return _mm_or_si128(rg,ba);
}
#endif
/* Return 0 if a texel is within MESH_EDGE of a rounding boundary. The
   caller then repaints the complete run in double. */
static inline int mesh_run(unsigned char *dst,int count,const double v[3],const mesh_step *s) {
#if defined(__SSE2__) || defined(_M_X64)
  /* Conversions are signed. Shift the range down by 2^31 and back. */
  const __m128d unit=_mm_set1_pd(MESH_UNIT),bias=_mm_set1_pd(.5*16777216.-2147483648.);
  const __m128i sign=_mm_set1_epi32((int)0x80000000u);
  __m128i tie=_mm_setzero_si128();
#endif
  for(int x=0;x<count;x+=MESH_RUN) {
    int n=count-x<MESH_RUN ? count-x : MESH_RUN;
#if defined(__SSE2__) || defined(_M_X64)
    __m128d rg=_mm_loadu_pd(v),b=_mm_load_sd(v+2);
    if(x) {
      __m128d offset=_mm_set1_pd(x);
      rg=_mm_add_pd(rg,_mm_mul_pd(offset,_mm_loadu_pd(s->delta)));
      b=_mm_add_sd(b,_mm_mul_sd(offset,_mm_load_sd(s->delta+2)));
    }
    __m128i two=_mm_xor_si128(_mm_cvttpd_epi32(_mm_add_pd(_mm_mul_pd(rg,unit),bias)),sign);
    __m128i third=_mm_xor_si128(_mm_cvttpd_epi32(_mm_add_sd(_mm_mul_sd(b,unit),bias)),sign);
    __m128i value[3]={_mm_add_epi32(_mm_shuffle_epi32(two,0),s->lanes[0]),
      _mm_add_epi32(_mm_shuffle_epi32(two,0x55),s->lanes[1]),_mm_add_epi32(_mm_shuffle_epi32(third,0),s->lanes[2])};
    if(n<4) {
      __m128i edge=_mm_setzero_si128(),rgba=mesh_four(value,&edge);
      if(_mm_movemask_ps(_mm_castsi128_ps(edge))&((1<<n)-1)) return 0;
      if(n&2) { _mm_storel_epi64((__m128i *)dst,rgba);rgba=_mm_srli_si128(rgba,8); }
      if(n&1) { int last=_mm_cvtsi128_si32(rgba);memcpy(dst+4*(n&2),&last,4); }
      break;
    }
    /* The last group ends with the run and may overlap the one before. */
    __m128i offset=_mm_set1_epi32(n-4);
    two=_mm_add_epi32(_mm_shuffle_epi32(two,0x50),_mm_mul_epu32(s->rg,offset));
    third=_mm_add_epi32(third,_mm_mul_epu32(s->blue,offset));
    __m128i end[3]={_mm_add_epi32(_mm_shuffle_epi32(two,0),s->lanes[0]),
      _mm_add_epi32(_mm_shuffle_epi32(two,0xaa),s->lanes[1]),_mm_add_epi32(_mm_shuffle_epi32(third,0),s->lanes[2])};
    _mm_storeu_si128((__m128i *)(dst+4*(n-4)),mesh_four(end,&tie));
    for(int i=0;i<n-4;i+=4) {
      _mm_storeu_si128((__m128i *)(dst+4*i),mesh_four(value,&tie));
      for(unsigned k=0;k<3;k++) value[k]=_mm_add_epi32(value[k],s->next[k]);
    }
    if(_mm_movemask_epi8(tie)) return 0;
    dst+=4*n;
#else
    uint32_t at[3];
    for(unsigned k=0;k<3;k++) at[k]=(uint32_t)((v[k]+x*s->delta[k])*MESH_UNIT+.5*16777216.);
    uint64_t rg=at[0]|((uint64_t)at[1]<<32);
    const uint64_t spread=MESH_EDGE*UINT64_C(0x100000001);
    for(;n>0;n--,dst+=4,rg+=s->rg,at[2]+=s->blue) {
      if((((rg+spread)^(rg-spread))&UINT64_C(0xff000000ff000000)) ||
         ((at[2]+MESH_EDGE)&0xffffffu)<=2*MESH_EDGE) return 0;
      dst[0]=(unsigned char)(rg>>24);dst[1]=(unsigned char)(rg>>56);
      dst[2]=(unsigned char)(at[2]>>24);dst[3]=255;
    }
#endif
  }
  return 1;
}
/* Recheck a span with the three oriented sides and inclusive endpoints. */
EXR_WEB_MINSIZE static void mesh_span(mesh_point a,mesh_point b,mesh_point c,double area,double y,
                                      double lo,double hi,int x0,int x1,int *first,int *last) {
  int l=lo>x0 ? (int)floor(lo) : x0,r=hi<x1 ? (int)ceil(hi) : x1;
  while(l<r && !mesh_inside(a,b,c,l+.5,y,area)) l++;
  while(l<r && !mesh_inside(a,b,c,r-.5,y,area)) r--;
  *first=l;*last=r;
}
/* Curved patches produce many triangles only a few texels wide. Share the
   edge slopes and colour gradients between the rows of a triangle. The caller
   ensures an interior triangle (see below) of area >= 16 with coordinates
   <= 1024, where the gradients reproduce the weighted sum to within a tenth
   of a fixed-point unit. */
static exr_status mesh_ramp(exr_bitmap *bitmap,const mesh_vertex *a,const mesh_vertex *b,const mesh_vertex *c,
  mesh_point pa,mesh_point pb,mesh_point pc,double area,const double delta[4],int x0,int x1,mesh_painter *p) {
  const unsigned n=p->components;
  const int poll=p->control && p->control->cancelled;
  double base[3],dx[3],dy[3];
  for(unsigned k=0;k<3;k++) {
    unsigned i=n==3 ? k : 0;
    dx[k]=delta[i];
    dy[k]=((pc.x-pb.x)*a->rgb[i]+(pa.x-pc.x)*b->rgb[i]+(pb.x-pa.x)*c->rgb[i])/area;
    base[k]=a->rgb[i];
  }
  mesh_step step;
  mesh_step_init(&step,dx);
  mesh_point top=pa,mid=pb,low=pc,swap;
  if(mid.y<top.y) { swap=top;top=mid;mid=swap; }
  if(low.y<mid.y) { swap=mid;mid=low;low=swap; }
  if(mid.y<top.y) { swap=top;top=mid;mid=swap; }
  double side=(low.x-top.x)/(low.y-top.y),slope=mid.y>top.y ? (mid.x-top.x)/(mid.y-top.y) : 0;
  mesh_point from=top;
  /* No vertex is within 1/1024 of a scanline, so these casts pick the
     first texel centre below each vertex and two edges cross every row. */
  int y=(int)(top.y+.5),turn=(int)(mid.y+.5),end=(int)(low.y+.5);
  for(;y<end;y++) {
    double py=y+.5;
    int first,last;
    if(poll && exr_control_cancel(p->control,p->error)!=EXR_OK) return EXR_CANCELLED;
    if(y==turn) { from=mid;slope=(low.x-mid.x)/(low.y-mid.y); }
    double lo=top.x+(py-top.y)*side,hi=from.x+(py-from.y)*slope;
    if(lo>hi) { double other=lo;lo=hi;hi=other; }
    first=(int)(lo+.5);last=(int)(hi+.5);
    if(fabs(lo-first)>.5-1./1024 || fabs(hi-last)>.5-1./1024)
      mesh_span(pa,pb,pc,area,py,lo,hi,x0,x1,&first,&last);
    if(first>=last) continue;
    unsigned char *dst=bitmap->pixels+(size_t)y*bitmap->stride+4*(size_t)first;
    double v[4];
    for(unsigned k=0;k<3;k++) v[k]=base[k]+(first+.5-pa.x)*dx[k]+(py-pa.y)*dy[k];
    if(mesh_run(dst,last-first,v,&step)) continue;
    mesh_values(a,b,c,pa,pb,pc,area,first+.5,py,n,v);
    for(;first<last;first++,dst+=4) {
      for(unsigned k=0;k<3;k++) dst[k]=mesh_byte(v[n==3 ? k : 0]);
      dst[3]=255;
      for(unsigned k=0;k<n;k++) v[k]+=delta[k];
    }
  }
  return EXR_OK;
}

static exr_status mesh_triangle(exr_bitmap *bitmap,const mesh_vertex *a,const mesh_vertex *b,const mesh_vertex *c,
  mesh_point pa,mesh_point pb,mesh_point pc,mesh_painter *p) {
  double area=mesh_side(pb,pc,pa.x,pa.y),delta[4]={0};
  unsigned n=p->components;
  int direct=!p->function && (p->device==EXR_PDF_DEVICE_RGB || p->device==EXR_PDF_DEVICE_GRAY);
  int x0,x1,y0,y1;
  if(fabs(area)<1e-9) return EXR_OK;
  x0=(int)fmax(0,floor(fmin(pa.x,fmin(pb.x,pc.x))));
  x1=(int)fmin(bitmap->width,ceil(fmax(pa.x,fmax(pb.x,pc.x))));
  y0=(int)fmax(0,floor(fmin(pa.y,fmin(pb.y,pc.y))));
  y1=(int)fmin(bitmap->height,ceil(fmax(pa.y,fmax(pb.y,pc.y))));
  if(x0>=x1 || y0>=y1) return EXR_OK;
  int interior=fabs(area)>=1 && mesh_interior(bitmap,pa) && mesh_interior(bitmap,pb) && mesh_interior(bitmap,pc);
  /* Ill-conditioned triangles and extreme Decode values retain the
     direct evaluation at each sample instead of accumulating roundoff. */
  if(direct && !p->solid && fabs(area)<1e-7*(x1-x0)*(y1-y0)) direct=0;
  if(direct && !p->solid) for(unsigned k=0;k<n;k++) {
    if(fabs(a->rgb[k])>1 || fabs(b->rgb[k])>1 || fabs(c->rgb[k])>1) { direct=0;break; }
    delta[k]=((pb.y-pc.y)*a->rgb[k]+(pc.y-pa.y)*b->rgb[k]+(pa.y-pb.y)*c->rgb[k])/area;
  }
  int ramp=direct && !p->solid && interior && fabs(area)>=16;
  for(unsigned k=0;k<n && ramp;k++)
    ramp=a->rgb[k]>=0 && b->rgb[k]>=0 && c->rgb[k]>=0 && fabs(delta[k])<=.45;
  /* The bounding box is at most 1024 x 1024. Charge it in one step. */
  if(ramp && exr_vector_work_fits(p->work,(size_t)(x1-x0)*(y1-y0)*p->cost)) {
    exr_vector_work(p->work,(size_t)(x1-x0)*(y1-y0)*p->cost);
    return mesh_ramp(bitmap,a,b,c,pa,pb,pc,area,delta,x0,x1,p);
  }
  mesh_step step;
  int stepped=0;
  for(int y=y0;y<y1;y++) {
    double py=y+.5,lo=x1,hi=x0;
    int first,last;
    if(exr_control_cancel(p->control,p->error)!=EXR_OK) return EXR_CANCELLED;
    if(!exr_vector_work(p->work,(size_t)(x1-x0)*p->cost))
      return exr_fail(p->error,EXR_LIMIT,"PDF mesh raster work budget exceeded");
    mesh_intersect(pa,pb,py,&lo,&hi);mesh_intersect(pb,pc,py,&lo,&hi);mesh_intersect(pc,pa,py,&lo,&hi);
    /* Away from half-texel ties the two intersections identify the
       inclusive span. Each crossed edge has |dy| >= 2/1024, so a
       1/1024 gap in x leaves |side| >= 2^-19. At each intersection
       the third edge has |side| >= |area| * (1/1024) / 1024 by
       similar triangles. Both margins exceed double roundoff for
       coordinates <= 1024. Recheck ties and clipped or thin triangles
       with the original three oriented sides and inclusive endpoints. */
    if(interior) { first=(int)(lo+.5);last=(int)(hi+.5); }
    if(!interior || fabs(lo-first)>.5-1./1024 || fabs(hi-last)>.5-1./1024)
      mesh_span(pa,pb,pc,area,py,lo,hi,x0,x1,&first,&last);
    if(first>=last) continue;
    unsigned char *row=bitmap->pixels+(size_t)y*bitmap->stride;
    if(p->solid) { memset(row+first,255,(size_t)(last-first));continue; }
    if(direct) {
      double v[4];
      mesh_values(a,b,c,pa,pb,pc,area,first+.5,py,n,v);
      /* Each component is affine along this row. If both ends lie inside
         the byte rounding range (with room for 1024 additions), avoid
         three clamps per texel. Retain the same accumulation order. */
      int unit=n==3 && last-first>=8;
      for(unsigned k=0;k<3 && unit;k++) {
        double end=v[k]+(last-first-1)*delta[k];
        unit=v[k]>=-.001 && v[k]<=1.001 && end>=-.001 && end<=1.001;
      }
      if(unit) {
        /* The endpoint test also bounds |delta| from eight texels up. */
        if(!stepped) { mesh_step_init(&step,delta);stepped=1; }
        if(mesh_run(row+4*first,last-first,v,&step)) continue;
        for(int x=first;x<last;x++) {
          unsigned char *dst=row+4*x;
          dst[0]=(unsigned char)(v[0]*255+.5);dst[1]=(unsigned char)(v[1]*255+.5);
          dst[2]=(unsigned char)(v[2]*255+.5);dst[3]=255;
          v[0]+=delta[0];v[1]+=delta[1];v[2]+=delta[2];
        }
        continue;
      }
      for(int x=first;x<last;x++) {
        unsigned char *dst=row+4*x;
        if(n==1) { dst[0]=dst[1]=dst[2]=mesh_byte(v[0]);dst[3]=255;v[0]+=delta[0]; }
        else { mesh_rgb(dst,v);v[0]+=delta[0];v[1]+=delta[1];v[2]+=delta[2]; }
      }
    } else {
      /* Keep the exact weights before nonlinear transforms. LittleCMS accepts
         packed runs, so one call handles a whole block of covered texels. */
      unsigned char *inks=p->inks.pixels ? p->inks.pixels+(size_t)y*p->inks.stride : NULL;
      for(int x=first;x<last;) {
        double samples[4*EXR_PDF_COLOR_BATCH],rgb[3*EXR_PDF_COLOR_BATCH];
        unsigned count=p->batch ? (unsigned)(last-x) : 1;
        if(count>EXR_PDF_COLOR_BATCH) count=EXR_PDF_COLOR_BATCH;
        for(unsigned i=0;i<count;i++)
          mesh_values(a,b,c,pa,pb,pc,area,x+i+.5,py,n,samples+i*n);
        if(p->batch) {
          if(inks) for(unsigned i=0;i<count*4;i++) inks[4*x+i]=mesh_byte(samples[i]);
          exr_status status=exr_pdf_colorspace_rgb_batch(p->space,samples,count,rgb,p->intent,p->error);
          if(status!=EXR_OK) return status;
          for(unsigned i=0;i<count;i++) mesh_rgb(row+4*(x+i),rgb+i*3);
        } else {
          exr_status status=mesh_color(p,samples,row+4*x,inks ? inks+4*x : NULL);
          if(status!=EXR_OK) return status;
        }
        x+=(int)count;
      }
    }
  }
  return EXR_OK;
}

/* A constant mesh only needs coverage during rasterization. If the union
   covers the entire rectangle, bilinear filtering a single opaque texel
   gives the same result at every device sample, at any rotation or scale. */
EXR_WEB_MINSIZE static exr_status mesh_emit(mesh_painter *p,exr_bitmap *bitmap,const double matrix[6],
                            const exr_pdf_paint_state *state,exr_pdf_shading_fn emit,void *context) {
  if(!p->solid) return emit(context,bitmap,p->inks.pixels ? &p->inks : NULL,matrix,state,p->error);
  unsigned char rgba[4]={0},ink[4]={0};
  size_t count=(size_t)bitmap->width*bitmap->height;
  int full=memchr(bitmap->pixels,0,count)==NULL;
  if(full || memchr(bitmap->pixels,255,count)) {
    exr_status status=mesh_color(p,p->solid,rgba,p->native_cmyk ? ink : NULL);
    if(status!=EXR_OK) return status;
  }
  if(full || !rgba[3]) {
    exr_bitmap image={1,1,4,rgba,4},inks={1,1,4,ink,4};
    return emit(context,&image,p->native_cmyk ? &inks : NULL,matrix,state,p->error);
  }
  if(p->native_cmyk) {
    /* The painter can sample the coverage itself. See exr_pdf_shading_fn. */
    unsigned char pair[8];
    memcpy(pair,ink,4);memcpy(pair+4,rgba,4);
    exr_bitmap colors={2,1,8,pair,4};
    return emit(context,bitmap,&colors,matrix,state,p->error);
  }
  unsigned char *mask=bitmap->pixels;
  bitmap->stride=bitmap->width*4;bitmap->channels=4;
  bitmap->pixels=calloc(count,4);
  if(!bitmap->pixels) { free(mask);return exr_fail(p->error,EXR_MEMORY,"PDF mesh colour allocation failed"); }
  for(size_t y=0;y<bitmap->height;y++) {
    if(exr_control_cancel(p->control,p->error)!=EXR_OK) { free(mask);return EXR_CANCELLED; }
    for(size_t i=y*bitmap->width;i<(y+1)*bitmap->width;i++) if(mask[i]) {
      memcpy(bitmap->pixels+4*i,rgba,4);
    }
  }
  free(mask);
  return emit(context,bitmap,NULL,matrix,state,p->error);
}

EXR_WEB_MINSIZE static int mesh_number(exr_pdf_file *file,uint32_t id,double *out) {
  uint32_t resolved;const exr_pdf_value *v;
  if(exr_pdf_resolve(file,id,&resolved,NULL)!=EXR_OK) return 0;
  v=exr_pdf_value_at(file,resolved);
  if(!v || (v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL)) return 0;
  *out=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
  return isfinite(*out) && fabs(*out)<=1e7;
}
EXR_WEB_MINSIZE static int mesh_integer(exr_pdf_file *file,uint32_t dict,const char *key,unsigned fallback,unsigned *out) {
  uint32_t id=exr_pdf_get(file,dict,key);double value;
  if(id==EXR_PDF_NONE) { *out=fallback; return 1; }
  if(!mesh_number(file,id,&value) || value<0 || value>4096 || floor(value)!=value) return 0;
  *out=(unsigned)value;
  return 1;
}
EXR_WEB_MINSIZE static void mesh_matrix(const double ctm[6],const double local[6],double out[6]) {
  out[0]=ctm[0]*local[0]+ctm[2]*local[1];
  out[1]=ctm[1]*local[0]+ctm[3]*local[1];
  out[2]=ctm[0]*local[2]+ctm[2]*local[3];
  out[3]=ctm[1]*local[2]+ctm[3]*local[3];
  out[4]=ctm[0]*local[4]+ctm[2]*local[5]+ctm[4];
  out[5]=ctm[1]*local[4]+ctm[3]*local[5]+ctm[5];
}
/* Map the *whole* decoded extent to the allocated texels. A minimum
   common scale crops large coordinates; using a common scale after rounding
   also loses thin lattices under a strongly anisotropic CTM. */
EXR_WEB_MINSIZE static exr_status mesh_bitmap(mesh_painter *p,exr_bitmap *bitmap,const mesh_stream *s,const double ctm[6],
                              double x0,double y0,double x1,double y1,double matrix[6]) {
  double w=x1-x0,h=y1-y0,span=fmax(w,h);
  double local[6]={w,0,0,h,x0,y0};
  if(w<=0 || h<=0) return EXR_OK;
  mesh_matrix(ctm,local,matrix);
  for(unsigned i=0;i<6;i++) if(!isfinite(matrix[i]) || fabs(matrix[i])>1e7)
    return exr_fail(p->error,EXR_LIMIT,"PDF mesh device transform exceeds budget");
  if(matrix[0]*matrix[3]==matrix[1]*matrix[2]) return EXR_OK;
  p->left=x0;p->top=y0;p->width=w;p->height=h;
  /* A single, rectangular, affine patch has neither an interior
     silhouette nor a seam. Sample its continuous colors at display density,
     with a 256-texel floor for the nonlinear CMYK conversion. Below that
     size rounded RGB texels would no longer average out, and the clamped
     half texel at the border would show. Keep the dense grid there. */
  double sx=hypot(matrix[0],matrix[1]),sy=hypot(matrix[2],matrix[3]);
  if(p->regular && p->device==EXR_PDF_DEVICE_CMYK) { sx=fmax(256,sx);sy=fmax(256,sy); }
  else if(!p->regular || fmin(sx,sy)<256) { sx=fmax(w/span*MESH_MAX_SIDE,sx);sy=fmax(h/span*MESH_MAX_SIDE,sy); }
  bitmap->width=(unsigned)fmax(1,fmin(MESH_MAX_SIDE,ceil(sx)));
  bitmap->height=(unsigned)fmax(1,fmin(MESH_MAX_SIDE,ceil(sy)));
  p->ctm=ctm;
  p->solid=!s->varying && !p->function && p->device ? s->first : NULL;
  if(p->regular && p->solid) bitmap->width=bitmap->height=1;
  bitmap->channels=p->solid ? 1 : 4;bitmap->stride=bitmap->width*bitmap->channels;
  bitmap->pixels=calloc(bitmap->height,bitmap->stride);
  if(!bitmap->pixels) return exr_fail(p->error,EXR_MEMORY,"PDF mesh shading bitmap allocation failed");
  if(p->native_cmyk && !p->solid) {
    p->inks=*bitmap;p->inks.pixels=calloc(bitmap->height,bitmap->stride);
    if(!p->inks.pixels) return exr_fail(p->error,EXR_MEMORY,"PDF mesh ink allocation failed");
  }
  return EXR_OK;
}
/* Types 6 and 7 (PDF 32000-1 8.7.4.5.7-8). A Coons patch carries 12 boundary
   control points; a tensor-product patch adds four interior points. Patches may
   share one edge with the previous patch (flag 1/2/3); corner colours are
   interpolated bilinearly. Patch records form a continuous bit stream. */
#define MESH_MAX_PATCHES 65536
#define MESH_MAX_TRIANGLES 2000000
#define MESH_PATCH_SUBDIV 64
typedef struct { mesh_vertex p[16],c[4]; } mesh_patch;
static const unsigned patch_index[4][4]={{0,1,2,3},{11,12,13,4},{10,15,14,5},{9,8,7,6}};

EXR_WEB_MINSIZE static int mesh_patch_read(mesh_stream *s,mesh_patch *cur,const mesh_patch *prev,int tensor) {
  static const unsigned edge_points[4][4]={{0,1,2,3},{3,4,5,6},{6,7,8,9},{9,10,11,0}};
  static const unsigned edge_colors[4][2]={{0,1},{1,2},{2,3},{3,0}};
  unsigned flag,k;
  if(s->bit>=s->size*8 || s->size*8-s->bit<8) return 0;
  flag=(unsigned)(mesh_bits(s,s->flag)&3u);
  if(s->truncated) return -1;
  memset(cur,0,sizeof(*cur));
  if(flag==0) {
    for(k=0;k<12;k++) if(!mesh_read_point(s,&cur->p[k])) return -1;
  } else {
    if(!prev) return -1;
    for(k=0;k<4;k++) cur->p[k]=prev->p[edge_points[flag][k]];
    cur->c[0]=prev->c[edge_colors[flag][0]];
    cur->c[1]=prev->c[edge_colors[flag][1]];
    for(k=4;k<12;k++) if(!mesh_read_point(s,&cur->p[k])) return -1;
  }
  if(tensor) for(k=12;k<16;k++) if(!mesh_read_point(s,&cur->p[k])) return -1;
  for(k=flag ? 2 : 0;k<4;k++)
    if(!mesh_read_color(s,cur->c[k].rgb)) return -1;
  return 1;
}
EXR_WEB_MINSIZE static double mesh_cubic(double a,double b,double c,double d,double t) {
  double m=1-t;
  return m*m*m*a+3*t*m*m*b+3*t*t*m*c+t*t*t*d;
}
EXR_WEB_MINSIZE static void mesh_edge(const mesh_patch *p,unsigned a,unsigned b,unsigned c,unsigned d,double t,
                      double *x,double *y) {
  *x=mesh_cubic(p->p[a].x,p->p[b].x,p->p[c].x,p->p[d].x,t);
  *y=mesh_cubic(p->p[a].y,p->p[b].y,p->p[c].y,p->p[d].y,t);
}
EXR_WEB_MINSIZE static void mesh_patch_point(const mesh_patch *p,int tensor,double u,double v,double *x,double *y) {
  double c1x,c1y,c2x,c2y,d1x,d1y,d2x,d2y,sbx,sby;
  if(tensor) {
    double bu[4],bv[4],px=0,py=0,mu=1-u,mv=1-v;int i,j;
    bu[0]=mu*mu*mu;bu[1]=3*u*mu*mu;bu[2]=3*u*u*mu;bu[3]=u*u*u;
    bv[0]=mv*mv*mv;bv[1]=3*v*mv*mv;bv[2]=3*v*v*mv;bv[3]=v*v*v;
    for(i=0;i<4;i++) for(j=0;j<4;j++) {
      double w=bu[i]*bv[j];
      const mesh_vertex *q=p->p+patch_index[i][j];
      px+=w*q->x;py+=w*q->y;
    }
    *x=px;*y=py;return;
  }
  /* Coons: S = (1-v)*bottom(u) + v*top(u) + (1-u)*left(v) + u*right(v) - bilinear */
  mesh_edge(p,0,11,10,9,u,&c1x,&c1y);
  mesh_edge(p,3,4,5,6,u,&c2x,&c2y);
  mesh_edge(p,0,1,2,3,v,&d1x,&d1y);
  mesh_edge(p,9,8,7,6,v,&d2x,&d2y);
  sbx=(1-u)*(1-v)*p->p[0].x+(1-u)*v*p->p[3].x+u*v*p->p[6].x+u*(1-v)*p->p[9].x;
  sby=(1-u)*(1-v)*p->p[0].y+(1-u)*v*p->p[3].y+u*v*p->p[6].y+u*(1-v)*p->p[9].y;
  *x=(1-v)*c1x+v*c2x+(1-u)*d1x+u*d2x-sbx;
  *y=(1-v)*c1y+v*c2y+(1-u)*d1y+u*d2y-sby;
}
EXR_WEB_MINSIZE static void mesh_patch_color(const mesh_patch *p,double u,double v,double rgb[4]) {
  double w0=(1-u)*(1-v),w1=(1-u)*v,w2=u*v,w3=u*(1-v);unsigned k;
  for(k=0;k<4;k++) rgb[k]=w0*p->c[0].rgb[k]+w1*p->c[1].rgb[k]+w2*p->c[2].rgb[k]+w3*p->c[3].rgb[k];
}
/* Subpixel geometric error alone cannot preserve a silhouette. A single
   changed texture sample can have a large weight in a bilinear lookup.
   Test the strips swept out by replacing each run of fine boundary edges
   with its chord. If a texel centre lies in a strip, keep the finer grid. */
EXR_WEB_MINSIZE static int mesh_strip_covered(mesh_point a,mesh_point b,mesh_point c) {
  double low=fmin(a.y,fmin(b.y,c.y)),high=fmax(a.y,fmax(b.y,c.y));
  if(a.x==b.x && a.x==c.x) return 0;
  if(low==high) return 0;
  for(double y=fmax(.5,ceil(low-.5)+.5);y<=high && y<MESH_MAX_SIDE;y++) {
    double lo=INFINITY,hi=-INFINITY;
    mesh_intersect(a,b,y,&lo,&hi);mesh_intersect(b,c,y,&lo,&hi);mesh_intersect(c,a,y,&lo,&hi);
    if(ceil(lo-.5)+.5<=hi) return 1;
  }
  return 0;
}
EXR_WEB_MINSIZE static int mesh_edges_fit(const mesh_patch *p,int tensor,const mesh_painter *paint,const exr_bitmap *bitmap,
                          unsigned n,unsigned limit) {
  if(limit%n) return 0;
  unsigned stride=limit/n;
  for(unsigned edge=0;edge<4;edge++) {
    mesh_point start={0},prev={0};
    for(unsigned i=0;i<=limit;i++) {
      double t=(double)i/limit,x,y;
      mesh_patch_point(p,tensor,edge<2 ? t : edge-2,edge<2 ? edge : t,&x,&y);
      mesh_point cur=mesh_project(paint,bitmap,x,y);
      if(i && i%stride!=1 && mesh_strip_covered(start,prev,cur)) return 0;
      if(i%stride==0) start=cur;
      prev=cur;
    }
  }
  return 1;
}
/* Compare the control net to the degree-elevated bilinear patch, in
   device pixels. On a bicubic net the second and mixed derivatives of
   a residual bounded by d are bounded by 24d, 24d and 36d. Linear
   interpolation on an n x n grid therefore costs at most
   (24/8 + 24/8 + 36/4)d / n^2. A Coons residual is the sum of two
   interpolated edge residuals. Include the bilinear twist separately. */
EXR_WEB_MINSIZE static unsigned mesh_steps(const mesh_patch *p,int tensor,const mesh_painter *paint,const exr_bitmap *bitmap) {
  const double *m=paint->ctm;
  const mesh_vertex *a=p->p,*b=a+3,*c=a+6,*d=a+9;
  double dx=a->x-b->x+c->x-d->x,dy=a->y-b->y+c->y-d->y;
  double twist=hypot(m[0]*dx+m[2]*dy,m[1]*dx+m[3]*dy),deviation=0,local=0;
  double minx=a->x,maxx=a->x,miny=a->y,maxy=a->y;
  unsigned n=1,limit;
  for(unsigned i=0;i<4;i++) for(unsigned j=0;j<4;j++) {
    unsigned k=patch_index[i][j];
    if(!tensor && k>=12) continue;
    const mesh_vertex *q=p->p+k;
    double u=i/3.,v=j/3.;
    double x=q->x-(a->x+u*(d->x-a->x)+v*(b->x-a->x)+u*v*dx);
    double y=q->y-(a->y+u*(d->y-a->y)+v*(b->y-a->y)+u*v*dy);
    deviation=fmax(deviation,hypot(m[0]*x+m[2]*y,m[1]*x+m[3]*y));
    local=fmax(local,hypot(x,y));
    minx=fmin(minx,q->x);maxx=fmax(maxx,q->x);miny=fmin(miny,q->y);maxy=fmax(maxy,q->y);
  }
  /* Retain the texture's sampling ceiling. In particular, don't increase
     the triangle count on a small patch embedded in a large lattice. */
  double span=fmax((maxx-minx)/paint->width*bitmap->width,(maxy-miny)/paint->height*bitmap->height);
  limit=(unsigned)fmin(MESH_PATCH_SUBDIV,fmax(4,ceil(span/6)));
  /* A nonlinear colour transform can turn arbitrarily small input error
     into a visible jump. Likewise, a folded patch has interior silhouettes.
     Bound the least stretch by det / Frobenius norm less the maximum
     derivative of the non-affine part before simplifying the grid. */
  if(!paint->solid && (paint->function ||
     (paint->device!=EXR_PDF_DEVICE_RGB && paint->device!=EXR_PDF_DEVICE_GRAY))) return limit;
  double ux=d->x-a->x,uy=d->y-a->y,vx=b->x-a->x,vy=b->y-a->y;
  double norm=hypot(hypot(ux,uy),hypot(vx,vy)),mixed=hypot(dx,dy);
  double stretch=norm ? fabs(ux*vy-uy*vx)/norm-sqrt(2.)*(mixed+(tensor ? 6 : 8)*local) : 0;
  if(stretch<=0) return limit;
  double error=(tensor ? 15 : 30)*deviation+twist*.25;
  double uv_error=((tensor ? 15 : 30)*local+mixed*.25)/stretch;
  if(!paint->solid) for(unsigned k=0;k<paint->components;k++) {
    double ca=p->c[0].rgb[k],cb=p->c[1].rgb[k],cc=p->c[2].rgb[k],cd=p->c[3].rgb[k];
    double gradient=hypot(fmax(fabs(cd-ca),fabs(cc-cb)),fmax(fabs(cb-ca),fabs(cc-cd)));
    error=fmax(error,(fabs(ca-cb+cc-cd)*.25+gradient*uv_error)*255);
  }
  /* Bound both screen-space error in pixels and colour error in bytes. */
  while(n<limit && error>n*n/32.) n*=2;
  if(n>=limit || !mesh_edges_fit(p,tensor,paint,bitmap,n,limit)) return limit;
  return n;
}
static exr_status mesh_patch_paint(exr_bitmap *bitmap,
                             const mesh_patch *p,int tensor,mesh_vertex *lattice,size_t *triangles,mesh_painter *paint) {
  mesh_point projected[2][MESH_PATCH_SUBDIV+1];
  unsigned n=mesh_steps(p,tensor,paint,bitmap);
  if(2*n*n>MESH_MAX_TRIANGLES-*triangles) return exr_fail(paint->error,EXR_LIMIT,"PDF mesh triangle limit exceeded");
  *triangles+=2*n*n;
  for(unsigned iv=0;iv<=n;iv++) {
    mesh_vertex *row=lattice+(iv&1)*(n+1),*prev=lattice+((iv+1)&1)*(n+1);
    mesh_point *at=projected[iv&1],*above=projected[(iv+1)&1];
    for(unsigned iu=0;iu<=n;iu++) {
      mesh_vertex *v=row+iu;
      double u=(double)iu/n,vv=(double)iv/n;
      mesh_patch_point(p,tensor,u,vv,&v->x,&v->y);
      at[iu]=mesh_project(paint,bitmap,v->x,v->y);
      if(!paint->solid) mesh_patch_color(p,u,vv,v->rgb);
    }
    if(iv) for(unsigned iu=0;iu<n;iu++) {
      const mesh_vertex *a=prev+iu,*b=a+1,*c=row+iu,*d=c+1;
      exr_status status=mesh_triangle(bitmap,a,b,c,above[iu],above[iu+1],at[iu],paint);
      if(status==EXR_OK) status=mesh_triangle(bitmap,b,d,c,above[iu+1],at[iu+1],at[iu],paint);
      if(status!=EXR_OK) return status;
    }
  }
  return EXR_OK;
}
EXR_WEB_MINSIZE static int regular_patch(const mesh_patch *patch,int tensor) {
  const mesh_vertex *a=patch->p,*b=a+3,*d=a+9;
  double ux=d->x-a->x,uy=d->y-a->y,vx=b->x-a->x,vy=b->y-a->y;
  if(!((ux && !uy && !vx && vy) || (!ux && uy && vx && !vy))) return 0;
  for(unsigned u=0;u<4;u++) for(unsigned v=0;v<4;v++) {
    unsigned index=patch_index[u][v];
    if(!tensor && index>=12) continue;
    const mesh_vertex *q=patch->p+index;
    if(fabs(q->x-a->x-(ux*u+vx*v)/3.)>1e-10*(fabs(ux)+fabs(vx)) ||
       fabs(q->y-a->y-(uy*u+vy*v)/3.)>1e-10*(fabs(uy)+fabs(vy))) return 0;
  }
  for(unsigned i=0;i<4;i++) for(unsigned k=0;k<4;k++)
    if(patch->c[i].rgb[k]<0 || patch->c[i].rgb[k]>1) return 0;
  return 1;
}
/* A single axis-aligned affine patch has exact bilinear native colours and
   no interior edges. Probe the pinned output profile at grid vertices and
   cell centres. In smooth cells interpolate the RGB surface with a centre
   correction which vanishes on the shared edges. Reconvert every texel of
   cells with steep slopes or a poor midpoint fit. Custom profiles, native
   separations and curved / shared patches always use the triangle path. */
#define GRID_CELLS 63u
EXR_WEB_MINSIZE static exr_status grid_samples(mesh_painter *p,const mesh_patch *patch,double x,double dx,double y,
                                unsigned n,double *rgb) {
  double cmyk[EXR_PDF_COLOR_BATCH*4];
  if(!exr_vector_work(p->work,n*p->cost)) return exr_fail(p->error,EXR_LIMIT,"PDF patch exceeds work budget");
  for(unsigned i=0;i<n;i++) mesh_patch_color(patch,x+i*dx,y,cmyk+i*4);
  return exr_pdf_colorspace_rgb_batch(p->space,cmyk,n,rgb,p->intent,p->error);
}
EXR_WEB_MINSIZE static unsigned grid_start(unsigned i,unsigned length) {
  return (2*i*length+GRID_CELLS-1)/(2*GRID_CELLS);
}
/* Put the corner colours in texture order: (0,0), (0,1), (1,1), (1,0). */
EXR_WEB_MINSIZE static void patch_corners(const mesh_painter *p,const mesh_patch *src,mesh_patch *out) {
  for(unsigned j=0;j<4;j++) {
    const mesh_vertex *v=src->p+j*3;
    unsigned top=v->y<p->top+p->height*.5,left=v->x<p->left+p->width*.5;
    out->c[left ? (top ? 0 : 1) : (top ? 3 : 2)]=src->c[j];
  }
}
/* The same patch in RGB or gray needs no conversion. Its bilinear surface
   is affine along every row, without the error of a triangulated twist. */
static exr_status ramp_patch(mesh_painter *p,exr_bitmap *bitmap,const mesh_patch *src) {
  mesh_patch patch={0};
  patch_corners(p,src,&patch);
  if(!exr_vector_work(p->work,p->cost*bitmap->width*bitmap->height))
    return exr_fail(p->error,EXR_LIMIT,"PDF patch exceeds work budget");
  for(unsigned y=0;y<bitmap->height;y++) {
    if(exr_control_cancel(p->control,p->error)!=EXR_OK) return EXR_CANCELLED;
    unsigned char *row=bitmap->pixels+(size_t)y*bitmap->stride;
    double v=(y+.5)/bitmap->height,start[3],delta[3];
    for(unsigned k=0;k<3;k++) {
      unsigned i=p->components==3 ? k : 0;
      double l=(1-v)*patch.c[0].rgb[i]+v*patch.c[1].rgb[i],r=(1-v)*patch.c[3].rgb[i]+v*patch.c[2].rgb[i];
      delta[k]=(r-l)/bitmap->width;start[k]=l+.5*delta[k];
    }
    mesh_step step;
    mesh_step_init(&step,delta);
    if(mesh_run(row,(int)bitmap->width,start,&step)) continue;
    for(unsigned x=0;x<bitmap->width;x++) {
      double rgb[3];
      for(unsigned k=0;k<3;k++) rgb[k]=start[k]+x*delta[k];
      mesh_rgb(row+4*x,rgb);
    }
  }
  return EXR_OK;
}
static exr_status grid_patch(mesh_painter *p,exr_bitmap *bitmap,const mesh_patch *src) {
  double samples[3][3*EXR_PDF_COLOR_BATCH],*a=samples[0],*b=samples[1],*m=samples[2];
  const double step=1./GRID_CELLS,dx=1./bitmap->width,dy=1./bitmap->height;
  mesh_patch patch={0};
  patch_corners(p,src,&patch);
  if(!exr_vector_work(p->work,4*(size_t)bitmap->width*bitmap->height))
    return exr_fail(p->error,EXR_LIMIT,"PDF patch exceeds work budget");
  exr_status status=grid_samples(p,&patch,0,step,0,GRID_CELLS+1,a);
  if(status!=EXR_OK) return status;
  for(unsigned j=0;j<GRID_CELLS;j++) {
    unsigned y0=grid_start(j,bitmap->height),y1=grid_start(j+1,bitmap->height);
    status=grid_samples(p,&patch,0,step,(j+1)*step,GRID_CELLS+1,b);
    if(status==EXR_OK) status=grid_samples(p,&patch,step*.5,step,(j+.5)*step,GRID_CELLS,m);
    if(status!=EXR_OK) return status;
    for(unsigned i=0;i<GRID_CELLS;i++) {
      unsigned x0=grid_start(i,bitmap->width),x1=grid_start(i+1,bitmap->width);
      const double *l=a+3*i,*r=b+3*i;
      double err[3];int exact=0;
      for(unsigned k=0;k<3;k++) {
        err[k]=m[3*i+k]-.25*(l[k]+l[k+3]+r[k]+r[k+3]);
        if(fabs(err[k])>.45/255 || fabs(l[k]-r[k+3])>12./255 ||
           fabs(l[k+3]-r[k])>12./255) exact=1;
      }
      for(unsigned y=y0;y<y1;y++) {
        unsigned char *row=bitmap->pixels+bitmap->stride*y;
        if(exact) {
          double rgb[EXR_PDF_COLOR_BATCH*3];
          status=grid_samples(p,&patch,(x0+.5)*dx,dx,(y+.5)*dy,x1-x0,rgb);
          if(status!=EXR_OK) return status;
          for(unsigned x=x0;x<x1;x++) mesh_rgb(row+x*4,rgb+3*(x-x0));
        } else {
          double v=(y+.5)*dy*GRID_CELLS-j,base[3],slope[3],curve[3];
          for(unsigned k=0;k<3;k++) {
            base[k]=l[k]+v*(r[k]-l[k]);
            slope[k]=l[k+3]+v*(r[k+3]-l[k+3])-base[k];
            curve[k]=err[k]*16*v*(1-v);
          }
          /* grid_start puts the texel centres inside the cell. The
             bilinear term is in [0,1] and the correction is bounded
             by |err| <= .45/255, so rounding already fits a byte. */
          for(unsigned x=x0;x<x1;x++) {
            double u=(x+.5)*dx*GRID_CELLS-i;
            for(unsigned k=0;k<3;k++) {
              double value=base[k]+u*(slope[k]+(1-u)*curve[k]);
              row[x*4+k]=(unsigned char)(value*255+.5);
            }
            row[x*4+3]=255;
          }
        }
      }
    }
    double *swap=a;a=b;b=swap;
  }
  return EXR_OK;
}
static exr_status mesh_shading_patches(const double ctm[6],int type,mesh_stream *s,
                                       exr_pdf_shading_fn emit,void *context,
                                       exr_error *error,mesh_painter *paint,const exr_pdf_paint_state *state) {
  mesh_patch cur,prev;int tensor=type==7,have_prev=0;
  size_t patches=0,triangles=0,k;double minx=0,miny=0,maxx=0,maxy=0;
  int first=1;exr_bitmap bitmap={0};mesh_vertex *lattice=NULL;
  double matrix[6];exr_status status=EXR_OK;
  for(;;) {
    int read;
    if(exr_control_cancel(paint->control,error)!=EXR_OK) return EXR_CANCELLED;
    read=mesh_patch_read(s,&cur,have_prev?&prev:NULL,tensor);
    unsigned count=tensor ? 16u : 12u;
    if(read==0) break;
    if(read<0) {
      if(error->code!=EXR_OK) return error->code;
      return exr_fail(error,EXR_FORMAT,"Truncated PDF mesh shading stream at patch %zu (bit %zu of %zu)",patches,s->bit,s->size*8);
    }
    for(k=0;k<count;k++) {
      if(first) { minx=maxx=cur.p[k].x;miny=maxy=cur.p[k].y;first=0; }
      else {
        if(cur.p[k].x<minx) minx=cur.p[k].x;
        if(cur.p[k].x>maxx) maxx=cur.p[k].x;
        if(cur.p[k].y<miny) miny=cur.p[k].y;
        if(cur.p[k].y>maxy) maxy=cur.p[k].y;
      }
    }
    prev=cur;have_prev=1;
    if(++patches>MESH_MAX_PATCHES) return exr_fail(error,EXR_LIMIT,"PDF mesh patch limit exceeded");
  }
  if(!patches) return exr_fail(error,EXR_FORMAT,"Empty PDF mesh shading stream");
  /* A constant patch fills its rectangle with one colour or native ink. */
  paint->regular=patches==1 && paint->device && !paint->function && !(s->varying && paint->native_cmyk) &&
      regular_patch(&prev,tensor);
  status=mesh_bitmap(paint,&bitmap,s,ctm,minx,miny,maxx,maxy,matrix);
  if(status!=EXR_OK || !bitmap.pixels) { free(bitmap.pixels);return status; }
  if(paint->regular && (paint->solid || paint->device!=EXR_PDF_DEVICE_CMYK || paint->batch)) {
    if(paint->solid) bitmap.pixels[0]=255;
    else status=paint->device==EXR_PDF_DEVICE_CMYK ? grid_patch(paint,&bitmap,&prev) : ramp_patch(paint,&bitmap,&prev);
    if(status==EXR_OK) status=mesh_emit(paint,&bitmap,matrix,state,emit,context);
    free(bitmap.pixels);return status;
  }
  lattice=malloc(2*(MESH_PATCH_SUBDIV+1)*sizeof(*lattice));
  if(!lattice) { free(bitmap.pixels); return exr_fail(error,EXR_MEMORY,"PDF mesh shading allocation failed"); }
  s->bit=0;s->truncated=0;have_prev=0;
  for(;;) {
    if(exr_control_cancel(paint->control,error)!=EXR_OK) { status=EXR_CANCELLED;break; }
    int read=mesh_patch_read(s,&cur,have_prev?&prev:NULL,tensor);
    if(read<=0) {
      if(read<0) status=error->code!=EXR_OK ? error->code : exr_fail(error,EXR_FORMAT,"Truncated PDF mesh shading stream");
      break;
    }
    status=mesh_patch_paint(&bitmap,&cur,tensor,lattice,&triangles,paint);if(status!=EXR_OK) break;
    prev=cur;have_prev=1;
  }
  if(status==EXR_OK) {
    status=mesh_emit(paint,&bitmap,matrix,state,emit,context);
  }
  free(lattice);free(bitmap.pixels);
  return status;
}
EXR_WEB_MINSIZE static exr_status mesh_vertices(exr_bitmap *bitmap,const mesh_vertex *a,const mesh_vertex *b,const mesh_vertex *c,mesh_painter *p) {
  return mesh_triangle(bitmap,a,b,c,mesh_project(p,bitmap,a->x,a->y),mesh_project(p,bitmap,b->x,b->y),
                       mesh_project(p,bitmap,c->x,c->y),p);
}
exr_status exr_pdf_shading_mesh(exr_pdf_file *file,exr_pdf_file *resource_file,uint32_t resources,uint32_t value,int type,
                                const double ctm[6],const exr_pdf_paint_state *state,exr_raster_work *work,
                                exr_pdf_shading_fn emit,void *context,unsigned native_cmyk,
                                const exr_control *control,exr_error *error) {
  uint32_t id,stream_id,space_id,function_id=EXR_PDF_NONE;
  const exr_pdf_value *array;uint32_t at;
  const unsigned char *data=NULL;size_t size=0;
  double decode[12]={0,1,0,1,0,1,0,1,0,1,0,1};
  unsigned vertices_per_row=0;
  exr_pdf_colorspace *space=NULL;exr_pdf_function *function=NULL;
  mesh_vertex *points=NULL;size_t count=0;
  mesh_stream stream;exr_bitmap bitmap={0};exr_status status=EXR_OK;double matrix[6];
  unsigned intent=state->intent;mesh_painter paint={0};
  if(exr_control_cancel(control,error)!=EXR_OK) return EXR_CANCELLED;
  if(type<4 || type>7) return exr_fail(error,EXR_UNSUPPORTED,"Only PDF mesh shading types 4 to 7 are implemented");
  memset(&stream,0,sizeof(stream));
  if(!mesh_integer(file,value,"BitsPerCoordinate",0,&stream.coordinate) || !stream.coordinate)
    return exr_fail(error,EXR_FORMAT,"Invalid PDF mesh shading bits");
  if(!mesh_integer(file,value,"BitsPerComponent",8,&stream.component))
    return exr_fail(error,EXR_FORMAT,"Invalid PDF mesh shading bits");
  stream.flag=0;
  if(type==4 || type==6 || type==7) {
    if(!mesh_integer(file,value,"BitsPerFlag",8,&stream.flag) || !stream.flag)
      return exr_fail(error,EXR_FORMAT,"Invalid PDF mesh shading bits");
  } else if(!mesh_integer(file,value,"VerticesPerRow",0,&vertices_per_row) || !vertices_per_row)
    return exr_fail(error,EXR_FORMAT,"Invalid PDF mesh shading lattice");
  if(!((stream.coordinate==1)||(stream.coordinate==2)||(stream.coordinate==4)||(stream.coordinate==8)||(stream.coordinate==12)||(stream.coordinate==16)||(stream.coordinate==24)||(stream.coordinate==32)) ||
     !((stream.component==1)||(stream.component==2)||(stream.component==4)||(stream.component==8)||(stream.component==12)||(stream.component==16)) ||
     (type!=5 && stream.flag!=2 && stream.flag!=4 && stream.flag!=8) || (type==5 && vertices_per_row<2))
    return exr_fail(error,EXR_FORMAT,"Invalid PDF mesh bit widths or row count");
  if(exr_pdf_resolve(file,exr_pdf_get(file,value,"ColorSpace"),&space_id,error)!=EXR_OK) return error->code;
  if(exr_pdf_get(file,value,"Function")!=EXR_PDF_NONE) {
    if(exr_pdf_resolve(file,exr_pdf_get(file,value,"Function"),&function_id,error)!=EXR_OK) return error->code;
  }
  status=exr_pdf_colorspace_open(file,space_id,resource_file,resources,control,&space,error);
  if(status!=EXR_OK) return status;
  stream.components=exr_pdf_colorspace_components(space);
  if(stream.components<1 || stream.components>4) { exr_pdf_colorspace_free(space); return exr_fail(error,EXR_UNSUPPORTED,"Unsupported PDF mesh shading colour space"); }
  if(function_id!=EXR_PDF_NONE) {
    status=exr_pdf_function_open_components(file,function_id,1,stream.components,control,&function,error);
    if(status!=EXR_OK) { exr_pdf_colorspace_free(space); return status; }
    stream.components=1; /* Interpolate the scalar input before evaluating Function. */
  }
  /* Decode holds x/y ranges plus one pair per colour component (or a single
     parametric pair when a Function is present). */
  if(exr_pdf_resolve(file,exr_pdf_get(file,value,"Decode"),&id,error)!=EXR_OK) { status=error->code; goto done; }
  array=exr_pdf_value_at(file,id);
  if(!array || array->kind!=EXR_PDF_ARRAY) { status=exr_fail(error,EXR_FORMAT,"Invalid PDF mesh shading decode array"); goto done; }
  { unsigned wanted=4u+stream.components*2u;unsigned k;at=array->first;
    for(k=0;k<wanted;k++) {
      uint32_t item;
      if(at==EXR_PDF_NONE || exr_pdf_resolve(file,at,&item,error)!=EXR_OK || !mesh_number(file,item,&decode[k])) {
        status=exr_fail(error,EXR_FORMAT,"Invalid PDF mesh shading decode array"); goto done;
      }
      at=exr_pdf_value_at(file,at)->next;
    }
    if(at!=EXR_PDF_NONE) { status=exr_fail(error,EXR_FORMAT,"Unexpected extra PDF mesh Decode entries");goto done; }
  }
  if(exr_pdf_resolve(file,exr_pdf_get(file,value,"Stream"),&stream_id,error)!=EXR_OK) { status=error->code; goto done; }
  status=exr_pdf_stream_data(file,value,&data,&size,error);
  if(status!=EXR_OK) goto done;
  stream.data=data;stream.size=size;stream.decode=decode;
  paint.function=function;paint.space=space;paint.components=stream.components;paint.intent=intent;
  paint.work=work;paint.control=control;paint.error=error;
  paint.device=exr_pdf_colorspace_device(space);
  paint.native_cmyk=native_cmyk && paint.device==EXR_PDF_DEVICE_CMYK;
  paint.cost=4+exr_pdf_colorspace_cost(space)+exr_pdf_function_cost(function);
  paint.batch=!function && exr_pdf_colorspace_can_batch(space);
  if(function || (!paint.device && !paint.batch && paint.components==1))
    paint.cache=calloc(256,sizeof(*paint.cache)); /* Optional, a miss always has the scalar path. */
  if(type>=6) {
    status=mesh_shading_patches(ctm,type,&stream,emit,context,error,&paint,state);
    goto done;
  }
  /* First pass: bounding box (and vertex count for the lattice). */
  {
    double minx=0,miny=0,maxx=0,maxy=0;int first_point=1;
    for(;;) {
      mesh_vertex v;unsigned flag=0;
      if(exr_control_cancel(control,error)!=EXR_OK) { status=EXR_CANCELLED;goto done; }
      if(stream.bit>=size*8) break;
      if(type==4) {
        flag=(unsigned)(mesh_bits(&stream,stream.flag)&3u);
        if(flag==3 || (flag && !count)) { status=exr_fail(error,EXR_FORMAT,"Invalid PDF mesh shading edge flag");goto done; }
      }
      if(!mesh_read_vertex(&stream,&v)) { status=exr_fail(error,EXR_FORMAT,"Truncated PDF mesh shading stream"); goto done; }
      if(first_point) { minx=maxx=v.x;miny=maxy=v.y;first_point=0; }
      else { minx=fmin(minx,v.x);maxx=fmax(maxx,v.x);miny=fmin(miny,v.y);maxy=fmax(maxy,v.y); }
      count++;
      if(type==4 && flag==0) {
        mesh_vertex vb,vc;
        (void)mesh_bits(&stream,stream.flag);
        if(!mesh_read_vertex(&stream,&vb)) { status=exr_fail(error,EXR_FORMAT,"Truncated PDF mesh shading stream"); goto done; }
        (void)mesh_bits(&stream,stream.flag);
        if(!mesh_read_vertex(&stream,&vc)) { status=exr_fail(error,EXR_FORMAT,"Truncated PDF mesh shading stream"); goto done; }
        minx=fmin(minx,fmin(vb.x,vc.x));maxx=fmax(maxx,fmax(vb.x,vc.x));
        miny=fmin(miny,fmin(vb.y,vc.y));maxy=fmax(maxy,fmax(vb.y,vc.y));
        count+=2;
      }
      if(count>MESH_MAX_VERTICES) { status=exr_fail(error,EXR_LIMIT,"PDF mesh shading vertex limit exceeded"); goto done; }
    }
    if(!count) { status=exr_fail(error,EXR_FORMAT,"Empty PDF mesh shading stream"); goto done; }
    if(type==5 && (count%vertices_per_row || count<=vertices_per_row)) {
      status=exr_fail(error,EXR_FORMAT,"Invalid PDF mesh shading lattice");goto done;
    }
    status=mesh_bitmap(&paint,&bitmap,&stream,ctm,minx,miny,maxx,maxy,matrix);
    if(status!=EXR_OK || !bitmap.pixels) goto done;
    /* Second pass paints the mesh. */
    stream.bit=0;stream.truncated=0;
    if(type==4) {
      mesh_vertex a={0},b={0},c={0};int have_prev=0;
      for(;;) {
        mesh_vertex v;unsigned flag;
        if(stream.bit>=size*8) break;
        flag=(unsigned)(mesh_bits(&stream,stream.flag)&3u);
        if(!mesh_read_vertex(&stream,&v)) break;
        if(flag==0) {
          mesh_vertex vb,vc;
          (void)mesh_bits(&stream,stream.flag);
          if(!mesh_read_vertex(&stream,&vb)) break;
          (void)mesh_bits(&stream,stream.flag);
          if(!mesh_read_vertex(&stream,&vc)) break;
          a=v;b=vb;c=vc;have_prev=1;
          status=mesh_vertices(&bitmap,&a,&b,&c,&paint);if(status!=EXR_OK) goto done;
        } else if(have_prev && flag==1) {
          a=b;b=c;c=v;
          status=mesh_vertices(&bitmap,&a,&b,&c,&paint);if(status!=EXR_OK) goto done;
        } else if(have_prev && flag==2) {
          /* PDF reference 4.6.3: flag 2 continues from the edge (va, vc). */
          status=mesh_vertices(&bitmap,&a,&c,&v,&paint);if(status!=EXR_OK) goto done;
          b=c; c=v; /* va stays at the shared corner */
        } else { status=exr_fail(error,EXR_FORMAT,"Invalid PDF mesh shading edge flag"); goto done; }
      }
    } else {
      size_t index=0;
      if(count>MESH_MAX_VERTICES) { status=exr_fail(error,EXR_LIMIT,"PDF mesh shading vertex limit exceeded"); goto done; }
      points=calloc(count,sizeof(*points));
      if(!points) { status=exr_fail(error,EXR_MEMORY,"PDF mesh shading allocation failed"); goto done; }
      while(index<count && stream.bit<size*8) {
        if(!mesh_read_vertex(&stream,&points[index])) break;
        index++;
      }
      if(index<count) { status=exr_fail(error,EXR_FORMAT,"Truncated PDF mesh shading stream"); goto done; }
      { size_t row,column,rows=count/vertices_per_row;
        for(row=0;row+1<rows;row++) for(column=0;column+1<vertices_per_row;column++) {
          size_t i0=row*vertices_per_row+column,i1=i0+1,i2=i0+vertices_per_row,i3=i2+1;
          status=mesh_vertices(&bitmap,&points[i0],&points[i1],&points[i2],&paint);if(status!=EXR_OK) goto done;
          status=mesh_vertices(&bitmap,&points[i1],&points[i3],&points[i2],&paint);if(status!=EXR_OK) goto done;
        }
      }
    }
    status=mesh_emit(&paint,&bitmap,matrix,state,emit,context);
  }
done:
  free(paint.cache);free(paint.inks.pixels);free(bitmap.pixels);free(points);
  exr_pdf_function_free(function);exr_pdf_colorspace_free(space);
  return status;
}
