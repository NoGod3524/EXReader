/* SPDX-License-Identifier: MIT */
#include "vector_internal.h"
#include <float.h>
#if (defined(__SSE2__) || defined(_M_X64)) && defined(FLT_EVAL_METHOD) && FLT_EVAL_METHOD == 0
#define EXR_CURVE_SSE2 1
#include <emmintrin.h>
#endif
#if defined(EXR_CURVE_SSE2) && !defined(__FMA__) && !defined(__FMA4__) && \
    !defined(_M_FP_FAST) && !defined(__FAST_MATH__) && !defined(__AVX2__)
#define EXR_CURVE_AXIS_SSE2 1
#if defined(__GNUC__) || defined(__clang__)
#define EXR_CURVE_NOINLINE __attribute__((noinline))
#elif defined(_MSC_VER)
#define EXR_CURVE_NOINLINE __declspec(noinline)
#else
#define EXR_CURVE_NOINLINE
#endif
#endif
typedef struct {
  exr_vector_polyline path; exr_raster_work *work; const exr_control *control; exr_error *error; exr_status status;
} flatten_reader;
typedef struct { exr_vector_point b,c,end; unsigned depth; } curve_half;
static int fail(flatten_reader *r,exr_status code,const char *message) { r->status=exr_fail(r->error,code,"%s",message); return 0; }
static int step(flatten_reader *r) {
  if(!exr_vector_work(r->work,1)) return fail(r,EXR_LIMIT,"Vector flatten work budget exceeded");
  if(!(r->work->used&255) && (r->status=exr_control_cancel(r->control,r->error))!=EXR_OK) return 0;
  return 1;
}
static int point(flatten_reader *r,exr_vector_point p) {
  exr_vector_polyline *path=&r->path;
  if(path->point_count==1048576) return fail(r,EXR_LIMIT,"Vector flattened point count exceeds one million");
  if(path->point_count==path->point_capacity &&
     !exr_grow((void **)&path->points,&path->point_capacity,path->point_count+1,sizeof(*path->points))) return fail(r,EXR_MEMORY,"Vector point allocation failed");
  path->points[path->point_count++]=p; path->contours[path->contour_count-1].count++; return 1;
}
static int contour(flatten_reader *r,exr_vector_point p) {
  exr_vector_polyline *path=&r->path;
  if(path->contour_count==1048576) return fail(r,EXR_LIMIT,"Vector contour count exceeds one million");
  if(path->contour_count==path->contour_capacity &&
     !exr_grow((void **)&path->contours,&path->contour_capacity,path->contour_count+1,sizeof(*path->contours))) return fail(r,EXR_MEMORY,"Vector contour allocation failed");
  path->contours[path->contour_count++]=(exr_vector_contour){path->point_count,0,0}; return point(r,p);
}
static inline exr_status transform_point(exr_vector_point p,const double *matrix,exr_vector_point *out) {
  if(!(fabs(p.x)<=1e7 && fabs(p.y)<=1e7)) return EXR_ARGUMENT;
  out->x=matrix[0]*p.x+matrix[2]*p.y+matrix[4]; out->y=matrix[1]*p.x+matrix[3]*p.y+matrix[5];
  return fabs(out->x)<=1e7 && fabs(out->y)<=1e7 ? EXR_OK : EXR_LIMIT;
}
static int transformed(flatten_reader *r,exr_vector_point p,const double *matrix,exr_vector_point *out) {
  exr_status status=transform_point(p,matrix,out);
  if(status==EXR_ARGUMENT) return fail(r,status,"Invalid vector curve coordinates");
  if(status==EXR_LIMIT) return fail(r,status,"Transformed vector coordinates exceed budget");
  return 1;
}
static inline double distance_squared(exr_vector_point p,exr_vector_point a,double dx,double dy,double denominator) {
  double t=denominator ? ((p.x-a.x)*dx+(p.y-a.y)*dy)/denominator : 0;
  /* Keep the original projection and distance evaluation order. As in
     fmax(0,fmin(1,t)), the upper endpoint also handles unordered t. */
  t=t<=0 ? 0 : t<1 ? t : 1;
  dx=p.x-(a.x+t*dx); dy=p.y-(a.y+t*dy); return dx*dx+dy*dy;
}
static inline int curve_flat(exr_vector_point b,exr_vector_point c,exr_vector_point start,
                             unsigned degree,double dx,double dy,double denominator,double limit) {
#ifdef EXR_CURVE_SSE2
  /* Test both control points against the infinite chord before projecting.
     A distant point rejects the segment. Accept only interior projections.
     Coordinates are bounded by 1e7. With a chord of at least 1e-6, errors
     from the cross products and projection are below 1e-5 pixels. Use the
     original segment distances near the 1/8-pixel boundary. */
  if(degree==3 && limit==.125*.125 && denominator>=1e-12) {
    __m128d x=_mm_sub_pd(_mm_set_pd(c.x,b.x),_mm_set1_pd(start.x));
    __m128d y=_mm_sub_pd(_mm_set_pd(c.y,b.y),_mm_set1_pd(start.y));
    __m128d cross=_mm_sub_pd(_mm_mul_pd(x,_mm_set1_pd(dy)),_mm_mul_pd(y,_mm_set1_pd(dx)));
    __m128d square=_mm_mul_pd(cross,cross);
    if(_mm_movemask_pd(_mm_cmpgt_pd(square,_mm_set1_pd((.12501*.12501)*denominator)))) return 0;
    __m128d dot=_mm_add_pd(_mm_mul_pd(x,_mm_set1_pd(dx)),_mm_mul_pd(y,_mm_set1_pd(dy)));
    __m128d inside=_mm_and_pd(_mm_cmpge_pd(dot,_mm_setzero_pd()),_mm_cmple_pd(dot,_mm_set1_pd(denominator)));
    __m128d close=_mm_cmplt_pd(square,_mm_set1_pd((.12499*.12499)*denominator));
    if(_mm_movemask_pd(_mm_and_pd(inside,close))==3) return 1;
  }
#endif
  return distance_squared(b,start,dx,dy,denominator)<=limit &&
         (degree==2 || distance_squared(c,start,dx,dy,denominator)<=limit);
}
static exr_vector_point midpoint(exr_vector_point a,exr_vector_point b) {
  return (exr_vector_point){(a.x+b.x)*.5,(a.y+b.y)*.5};
}
static inline void split_curve(curve_half *right,unsigned depth,unsigned degree,exr_vector_point start,
                               exr_vector_point *b,exr_vector_point *c,exr_vector_point *end) {
  right->depth=depth;right->end=*end;
  exr_vector_point a=midpoint(start,*b);
  if(degree==2) {
    right->b=midpoint(*b,*end);
    right->c=*end;
    *end=midpoint(a,right->b);
  } else {
    exr_vector_point mid=midpoint(*b,*c);
    right->c=midpoint(*c,*end);
    right->b=midpoint(mid,right->c);
    *c=midpoint(a,mid);
    *end=midpoint(*c,right->b);
  }
  *b=a;
}
/* De Casteljau at one half. Follow the left branch in place and save
   only the right half at each depth, in the original evaluation order. */
/* A curve can contain many more nodes than output vertices. Count
   locally only through the node before the next cancellation poll.
   Near the budget use step() for each node so a failure reports the
   exact amount of work completed. */
static inline size_t curve_stop(const exr_raster_work *work) {
  size_t last=work->used|255u;
  return exr_vector_work_fits(work,last-work->used) ? last : work->used;
}
static int curve(flatten_reader *r,const exr_vector_point p[3],unsigned degree,double tolerance) {
  curve_half stack[32];
  unsigned count=0,depth=0;
  double limit=tolerance*tolerance;
  size_t used=r->work->used;
  size_t stop=curve_stop(r->work);
  size_t size=r->path.point_count;
  exr_vector_contour *current=r->path.contours+r->path.contour_count-1;
  exr_vector_point start=r->path.points[r->path.point_count-1],b=p[0],c=p[1],end=p[degree-1];
  for(;;) {
    if(used<stop) used++;
    else {
      r->work->used=used;
      if(!step(r)) return 0;
      used=r->work->used;stop=curve_stop(r->work);
    }
    double dx=end.x-start.x,dy=end.y-start.y,denominator=dx*dx+dy*dy;
    if(curve_flat(b,c,start,degree,dx,dy,denominator,limit)) {
      /* A point allocation cannot move the current contour. Publish the
         count before calling point() in case it needs to grow the array. */
      if(size<r->path.point_capacity && size<1048576) {
        r->path.points[size++]=end;
        current->count++;
      } else {
        r->work->used=used;r->path.point_count=size;
        if(!point(r,end)) return 0;
        size=r->path.point_count;
      }
      if(!count) { r->path.point_count=size;r->work->used=used;return 1; }
      /* The next right half starts exactly where this one ended. */
      start=end;
      const curve_half *next=&stack[--count];
      b=next->b;c=next->c;end=next->end;depth=next->depth;
      continue;
    }
    if(depth==32 || count==32) {
      r->work->used=used;
      return fail(r,EXR_LIMIT,"Vector curve subdivision exceeds depth budget");
    }
    split_curve(&stack[count++],++depth,degree,start,&b,&c,&end);
  }
}
static inline void fill_edges_set_bounds(const exr_vector_edge *edges,size_t count,double bounds[4]) {
  if(!bounds) return;
  double lx=DBL_MAX,ly=DBL_MAX,rx=-DBL_MAX,ry=-DBL_MAX;
  for(size_t i=0;i<count;i++) {
    const exr_vector_edge *e=&edges[i];
    if(e->x0<lx) lx=e->x0;
    if(e->x1<lx) lx=e->x1;
    if(e->x0>rx) rx=e->x0;
    if(e->x1>rx) rx=e->x1;
    if(e->y0!=e->y1) {
      if(e->y0<ly) ly=e->y0;
      if(e->y1<ly) ly=e->y1;
      if(e->y0>ry) ry=e->y0;
      if(e->y1>ry) ry=e->y1;
    }
  }
  bounds[0]=lx;bounds[1]=ly;bounds[2]=rx;bounds[3]=ry;
}
#ifdef EXR_CURVE_AXIS_SSE2
typedef struct { __m128d b,c,end; unsigned depth; } curve_half_sse;
static inline exr_vector_point sse_point(__m128d p) {
  return (exr_vector_point){_mm_cvtsd_f64(p),_mm_cvtsd_f64(_mm_unpackhi_pd(p,p))};
}
static inline __m128d midpoint_sse(__m128d a,__m128d b,__m128d half) {
  return _mm_mul_pd(_mm_add_pd(a,b),half);
}
static inline void store_edge_sse(exr_vector_edge *edge,__m128d a,__m128d b) {
  _mm_storeu_pd(&edge->x0,a);
  _mm_storeu_pd(&edge->x1,b);
}
static inline int curve_flat_cubic_sse(__m128d start,__m128d b,__m128d c,__m128d end) {
  __m128d d=_mm_sub_pd(end,start);
  __m128d d2=_mm_mul_pd(d,d);
  __m128d vdx=_mm_unpacklo_pd(d,d),vdy=_mm_unpackhi_pd(d,d);
  __m128d vden=_mm_add_pd(d2,_mm_shuffle_pd(d2,d2,_MM_SHUFFLE2(0,1)));
  double denominator=_mm_cvtsd_f64(vden);
  if(denominator>=1e-12) {
    __m128d br=_mm_sub_pd(b,start),cr=_mm_sub_pd(c,start);
    __m128d x=_mm_unpacklo_pd(br,cr),y=_mm_unpackhi_pd(br,cr);
    __m128d cross=_mm_sub_pd(_mm_mul_pd(x,vdy),_mm_mul_pd(y,vdx));
    __m128d square=_mm_mul_pd(cross,cross);
    if(_mm_movemask_pd(_mm_cmpgt_pd(square,_mm_mul_pd(_mm_set1_pd(.12501*.12501),vden)))) return 0;
    __m128d dot=_mm_add_pd(_mm_mul_pd(x,vdx),_mm_mul_pd(y,vdy));
    __m128d inside=_mm_and_pd(_mm_cmpge_pd(dot,_mm_setzero_pd()),_mm_cmple_pd(dot,vden));
    __m128d close=_mm_cmplt_pd(square,_mm_mul_pd(_mm_set1_pd(.12499*.12499),vden));
    if(_mm_movemask_pd(_mm_and_pd(inside,close))==3) return 1;
  }
  double dx=_mm_cvtsd_f64(d),dy=_mm_cvtsd_f64(vdy);
  exr_vector_point s=sse_point(start);
  return distance_squared(sse_point(b),s,dx,dy,denominator)<=.125*.125 &&
         distance_squared(sse_point(c),s,dx,dy,denominator)<=.125*.125;
}
static inline int curve_flat_quad_sse(__m128d start,__m128d b,__m128d end) {
  __m128d d=_mm_sub_pd(end,start);
  __m128d d2=_mm_mul_pd(d,d);
  double dx=_mm_cvtsd_f64(d),dy=_mm_cvtsd_f64(_mm_unpackhi_pd(d,d));
  double denominator=_mm_cvtsd_f64(_mm_add_sd(d2,_mm_unpackhi_pd(d2,d2)));
  if(denominator>=1e-12) {
    __m128d br=_mm_sub_pd(b,start);
    double rx=_mm_cvtsd_f64(br),ry=_mm_cvtsd_f64(_mm_unpackhi_pd(br,br));
    double cross=rx*dy-ry*dx,square=cross*cross;
    if(square>(.12501*.12501)*denominator) return 0;
    double dot=rx*dx+ry*dy;
    if(dot>=0 && dot<=denominator && square<(.12499*.12499)*denominator) return 1;
  }
  return distance_squared(sse_point(b),sse_point(start),dx,dy,denominator)<=.125*.125;
}
static EXR_CURVE_NOINLINE size_t fill_edges_general(const exr_vector_segment *segments,size_t count,
                                                    const double matrix[6],exr_vector_edge edges[64],
                                                    double bounds[4],exr_raster_work *work) {
#else
/* A small fill has exactly one edge per point, including each closing
   edge. Build those edges as we subdivide and keep the horizontal ones
   for the x bounds. Unsupported paths and insufficient budgets leave
   the work counter untouched for the ordinary flattening path. */
size_t exr_vector_fill_edges(const exr_vector_segment *segments,size_t count,const double matrix[6],
                             exr_vector_edge edges[64],exr_raster_work *work) {
  return exr_vector_fill_edges_bounds(segments,count,matrix,edges,NULL,work);
}
size_t exr_vector_fill_edges_bounds(const exr_vector_segment *segments,size_t count,const double matrix[6],
                                    exr_vector_edge edges[64],double bounds[4],exr_raster_work *work) {
  if(!segments || !matrix || !edges || !work || !count || count>64 || segments[0].verb!=EXR_VECTOR_MOVE) return 0;
  for(unsigned j=0;j<6;j++) if(!(fabs(matrix[j])<=1e7)) return 0;
#endif
  /* Charge every command, curve subdivision node and contour here.
     Edge construction adds one unit per point at the end. */
  size_t points=0,first=0,charge=count;
  exr_vector_point start={0},origin={0};
  for(size_t i=0;i<count;i++) {
    const exr_vector_segment *seg=segments+i;
    if(seg->verb==EXR_VECTOR_CLOSE) {
      if(i+1<count && segments[i+1].verb!=EXR_VECTOR_MOVE) return 0;
      continue;
    }
    if((unsigned)seg->verb>EXR_VECTOR_CLOSE) return 0;
    unsigned degree=seg->verb==EXR_VECTOR_CUBIC ? 3 : seg->verb==EXR_VECTOR_QUAD ? 2 : 1;
    exr_vector_point p[3];
    for(unsigned k=0;k<degree;k++)
      if(transform_point(seg->points[k],matrix,&p[k])!=EXR_OK) return 0;
    if(seg->verb==EXR_VECTOR_MOVE) {
      if(i) {
        if(first==points || points==64) return 0;
        edges[points++]=(exr_vector_edge){start.x,start.y,origin.x,origin.y};
      }
      charge++;first=points;start=origin=p[0];
      continue;
    }
    if(degree==1) {
      if(points==64) return 0;
      edges[points++]=(exr_vector_edge){start.x,start.y,p[0].x,p[0].y};
      start=p[0];continue;
    }
    curve_half stack[32];
    unsigned depth=0,n=0;
    exr_vector_point b=p[0],c=p[1],end=p[degree-1];
    for(;;) {
      double dx=end.x-start.x,dy=end.y-start.y,denominator=dx*dx+dy*dy;
      charge++;
      if(curve_flat(b,c,start,degree,dx,dy,denominator,.125*.125)) {
        if(points==64) return 0;
        edges[points++]=(exr_vector_edge){start.x,start.y,end.x,end.y};
        start=end;
        if(!n) break;
        const curve_half *right=&stack[--n];
        b=right->b;c=right->c;end=right->end;depth=right->depth;
      } else {
        if(depth==32 || n==32) return 0;
        split_curve(&stack[n++],++depth,degree,start,&b,&c,&end);
      }
    }
  }
  /* Keep the four-edge rectangle check in the canvas. */
  if(first==points || points==64 || points==3) return 0;
  edges[points++]=(exr_vector_edge){start.x,start.y,origin.x,origin.y};
  if(!exr_vector_work(work,charge+points)) return 0;
  fill_edges_set_bounds(edges,points,bounds);
  return points;
}
#ifdef EXR_CURVE_AXIS_SSE2
/* A small fill has exactly one edge per point, including each closing
   edge. Specialize axis-aligned transforms with nonzero translations,
   where omitting the zero cross-terms preserves exact IEEE-754 results
   including signed zeros across all rounding modes. */
size_t exr_vector_fill_edges(const exr_vector_segment *segments,size_t count,const double matrix[6],
                             exr_vector_edge edges[64],exr_raster_work *work) {
  return exr_vector_fill_edges_bounds(segments,count,matrix,edges,NULL,work);
}
size_t exr_vector_fill_edges_bounds(const exr_vector_segment *segments,size_t count,const double matrix[6],
                                    exr_vector_edge edges[64],double bounds[4],exr_raster_work *work) {
  if(!segments || !matrix || !edges || !work || !count || count>64 || segments[0].verb!=EXR_VECTOR_MOVE) return 0;
  const __m128d sign=_mm_set1_pd(-0.),bound=_mm_set1_pd(1e7);
  __m128d m01=_mm_loadu_pd(matrix),m23=_mm_loadu_pd(matrix+2),trans=_mm_loadu_pd(matrix+4);
  __m128d mok=_mm_and_pd(_mm_and_pd(
    _mm_cmple_pd(_mm_andnot_pd(sign,m01),bound),
    _mm_cmple_pd(_mm_andnot_pd(sign,m23),bound)),
    _mm_cmple_pd(_mm_andnot_pd(sign,trans),bound));
  if(_mm_movemask_pd(mok)!=3) return 0;
  __m128d off=_mm_shuffle_pd(m01,m23,_MM_SHUFFLE2(0,1));
  if(_mm_movemask_pd(_mm_and_pd(_mm_cmpeq_pd(off,_mm_setzero_pd()),
                                _mm_cmpneq_pd(trans,_mm_setzero_pd())))!=3)
    return fill_edges_general(segments,count,matrix,edges,bounds,work);
  const __m128d scale=_mm_shuffle_pd(m01,m23,_MM_SHUFFLE2(1,0)),half=_mm_set1_pd(.5);
  /* When |sx|,|sy|<=0.5 and |tx|,|ty|<=4e6, valid inputs (<=1e7) always
     map within 9e6<=1e7 in every IEEE-754 rounding mode. */
  const int safe=_mm_movemask_pd(_mm_and_pd(
    _mm_cmple_pd(_mm_andnot_pd(sign,scale),half),
    _mm_cmple_pd(_mm_andnot_pd(sign,trans),_mm_set1_pd(4e6))))==3;
  __m128d p0=_mm_loadu_pd(&segments[0].points[0].x);
  __m128d ok0=_mm_cmple_pd(_mm_andnot_pd(sign,p0),bound);
  __m128d start=_mm_add_pd(_mm_mul_pd(p0,scale),trans);
  if(!safe) ok0=_mm_and_pd(ok0,_mm_cmple_pd(_mm_andnot_pd(sign,start),bound));
  if(_mm_movemask_pd(ok0)!=3) return 0;
  __m128d origin=start;
  size_t points=0,first=0,charge=count+1;
  curve_half_sse stack[32];
  for(size_t i=1;i<count;i++) {
    const exr_vector_segment *seg=segments+i;
    switch(seg->verb) {
      case EXR_VECTOR_CLOSE:
        if(i+1<count && segments[i+1].verb!=EXR_VECTOR_MOVE) return 0;
        break;
      case EXR_VECTOR_MOVE: {
        __m128d in=_mm_loadu_pd(&seg->points[0].x);
        __m128d ok=_mm_cmple_pd(_mm_andnot_pd(sign,in),bound);
        __m128d q=_mm_add_pd(_mm_mul_pd(in,scale),trans);
        if(!safe) ok=_mm_and_pd(ok,_mm_cmple_pd(_mm_andnot_pd(sign,q),bound));
        if(_mm_movemask_pd(ok)!=3 || first==points || points==64) return 0;
        store_edge_sse(edges+points++,start,origin);
        charge++;first=points;start=origin=q;
        break;
      }
      case EXR_VECTOR_LINE: {
        __m128d in=_mm_loadu_pd(&seg->points[0].x);
        __m128d ok=_mm_cmple_pd(_mm_andnot_pd(sign,in),bound);
        __m128d q=_mm_add_pd(_mm_mul_pd(in,scale),trans);
        if(!safe) ok=_mm_and_pd(ok,_mm_cmple_pd(_mm_andnot_pd(sign,q),bound));
        if(_mm_movemask_pd(ok)!=3 || points==64) return 0;
        store_edge_sse(edges+points++,start,q);
        start=q;
        break;
      }
      case EXR_VECTOR_CUBIC: {
        __m128d in0=_mm_loadu_pd(&seg->points[0].x);
        __m128d in1=_mm_loadu_pd(&seg->points[1].x);
        __m128d in2=_mm_loadu_pd(&seg->points[2].x);
        __m128d ok=_mm_and_pd(_mm_and_pd(
          _mm_cmple_pd(_mm_andnot_pd(sign,in0),bound),
          _mm_cmple_pd(_mm_andnot_pd(sign,in1),bound)),
          _mm_cmple_pd(_mm_andnot_pd(sign,in2),bound));
        __m128d b=_mm_add_pd(_mm_mul_pd(in0,scale),trans);
        __m128d c=_mm_add_pd(_mm_mul_pd(in1,scale),trans);
        __m128d end=_mm_add_pd(_mm_mul_pd(in2,scale),trans);
        if(!safe) {
          ok=_mm_and_pd(ok,_mm_and_pd(_mm_and_pd(
            _mm_cmple_pd(_mm_andnot_pd(sign,b),bound),
            _mm_cmple_pd(_mm_andnot_pd(sign,c),bound)),
            _mm_cmple_pd(_mm_andnot_pd(sign,end),bound)));
        }
        if(_mm_movemask_pd(ok)!=3) return 0;
        unsigned depth=0,n=0;
        for(;;) {
          charge++;
          if(curve_flat_cubic_sse(start,b,c,end)) {
            if(points==64) return 0;
            store_edge_sse(edges+points++,start,end);
            start=end;
            if(!n) break;
            const curve_half_sse *right=&stack[--n];
            b=right->b;c=right->c;end=right->end;depth=right->depth;
          } else {
            if(depth==32 || n==32) return 0;
            __m128d a=midpoint_sse(start,b,half);
            __m128d mid=midpoint_sse(b,c,half);
            __m128d rc=midpoint_sse(c,end,half);
            __m128d rb=midpoint_sse(mid,rc,half);
            c=midpoint_sse(a,mid,half);
            stack[n++]=(curve_half_sse){rb,rc,end,++depth};
            end=midpoint_sse(c,rb,half);
            b=a;
          }
        }
        break;
      }
      case EXR_VECTOR_QUAD: {
        __m128d in0=_mm_loadu_pd(&seg->points[0].x);
        __m128d in1=_mm_loadu_pd(&seg->points[1].x);
        __m128d ok=_mm_and_pd(
          _mm_cmple_pd(_mm_andnot_pd(sign,in0),bound),
          _mm_cmple_pd(_mm_andnot_pd(sign,in1),bound));
        __m128d b=_mm_add_pd(_mm_mul_pd(in0,scale),trans);
        __m128d end=_mm_add_pd(_mm_mul_pd(in1,scale),trans);
        if(!safe) {
          ok=_mm_and_pd(ok,_mm_and_pd(
            _mm_cmple_pd(_mm_andnot_pd(sign,b),bound),
            _mm_cmple_pd(_mm_andnot_pd(sign,end),bound)));
        }
        if(_mm_movemask_pd(ok)!=3) return 0;
        unsigned depth=0,n=0;
        for(;;) {
          charge++;
          if(curve_flat_quad_sse(start,b,end)) {
            if(points==64) return 0;
            store_edge_sse(edges+points++,start,end);
            start=end;
            if(!n) break;
            const curve_half_sse *right=&stack[--n];
            b=right->b;end=right->end;depth=right->depth;
          } else {
            if(depth==32 || n==32) return 0;
            __m128d a=midpoint_sse(start,b,half);
            __m128d rb=midpoint_sse(b,end,half);
            stack[n++]=(curve_half_sse){rb,end,end,++depth};
            end=midpoint_sse(a,rb,half);
            b=a;
          }
        }
        break;
      }
      default:
        return 0;
    }
  }
  /* Keep the four-edge rectangle check in the canvas. */
  if(first==points || points==64 || points==3) return 0;
  store_edge_sse(edges+points++,start,origin);
  if(!exr_vector_work(work,charge+points)) return 0;
  fill_edges_set_bounds(edges,points,bounds);
  return points;
}
#endif
void exr_vector_polyline_free(exr_vector_polyline *path) {
  if(path) { free(path->points); free(path->contours); memset(path,0,sizeof(*path)); }
}
exr_status exr_vector_flatten(const exr_vector_segment *segments,size_t count,const double transform[6],
                               double tolerance,exr_vector_polyline *out,exr_raster_work *work,
                               const exr_control *control,exr_error *error) {
  return exr_vector_flatten_spare(segments,count,transform,tolerance,out,work,control,error,NULL);
}
exr_status exr_vector_flatten_spare(const exr_vector_segment *segments,size_t count,const double transform[6],
                               double tolerance,exr_vector_polyline *out,exr_raster_work *work,
                               const exr_control *control,exr_error *error,exr_vector_polyline *spare) {
  const double identity[6]={1,0,0,1,0,0}; flatten_reader r={0}; exr_raster_work local_work={0}; size_t i;
  if(out) memset(out,0,sizeof(*out));
  if(!out || (count && !segments) || !isfinite(tolerance) || tolerance<=0 || tolerance>1e7) return exr_fail(error,EXR_ARGUMENT,"Invalid vector path input or tolerance");
  if(count>1048576) return exr_fail(error,EXR_LIMIT,"Vector path command budget exceeded");
  if(!transform) transform=identity;
  for(i=0;i<6;i++) if(!isfinite(transform[i]) || fabs(transform[i])>1e7) return exr_fail(error,EXR_ARGUMENT,"Invalid vector path transform");
  r.work=work ? work : &local_work;
  if(!exr_vector_work(r.work,0)) return exr_fail(error,EXR_LIMIT,"Vector flatten work budget exceeded");
  r.control=control; r.error=error; r.status=exr_control_cancel(control,error);
  if(r.status!=EXR_OK) return r.status;
  if(spare && count) {
    r.path=*spare;
    r.path.point_count=r.path.contour_count=0;
    memset(spare,0,sizeof(*spare));
  }
  for(i=0;i<count;i++) {
    const exr_vector_segment *segment=&segments[i]; exr_vector_point p[3]; unsigned points,k;
    if(!step(&r)) goto done;
    if((unsigned)segment->verb>EXR_VECTOR_CLOSE) { fail(&r,EXR_ARGUMENT,"Invalid vector path verb"); goto done; }
    points=segment->verb==EXR_VECTOR_CLOSE ? 0 : segment->verb==EXR_VECTOR_QUAD ? 2 : segment->verb==EXR_VECTOR_CUBIC ? 3 : 1;
    for(k=0;k<points;k++) if(!transformed(&r,segment->points[k],transform,&p[k])) goto done;
    if(segment->verb==EXR_VECTOR_MOVE) { if(!contour(&r,p[0])) goto done; }
    else {
      exr_vector_contour *current;
      if(!r.path.contour_count) { fail(&r,EXR_ARGUMENT,"Vector drawing command has no current point"); goto done; }
      current=&r.path.contours[r.path.contour_count-1];
      if(segment->verb==EXR_VECTOR_CLOSE) { current->closed=1; continue; }
      if(current->closed && !contour(&r,r.path.points[current->start])) goto done;
      if(segment->verb==EXR_VECTOR_LINE) { if(!point(&r,p[0])) goto done; continue; }
      if(!curve(&r,p,points,tolerance)) goto done;
    }
  }
  r.status=exr_control_cancel(control,error);
  if(r.status==EXR_OK) { *out=r.path; return exr_fail(error,EXR_OK,""); }
done:
  exr_vector_polyline_free(&r.path); return r.status;
}
exr_status exr_vector_edges(const exr_vector_polyline *path,int close_open,exr_vector_edge **out,
                             size_t *count,exr_raster_work *work,const exr_control *control,exr_error *error) {
  return exr_vector_edges_buffered(path,close_open,out,count,work,control,error,NULL,0);
}
exr_status exr_vector_edges_buffered(const exr_vector_polyline *path,int close_open,exr_vector_edge **out,
                             size_t *count,exr_raster_work *work,const exr_control *control,exr_error *error,
                             exr_vector_edge *buffer,size_t capacity) {
  exr_vector_edge *edges=NULL; size_t used=0,at=0,i,j; exr_raster_work local_work={0}; exr_status status;
  if(out) *out=NULL;
  if(count) *count=0;
  if(!path || !out || !count || (path->point_count && !path->points) || (path->contour_count && !path->contours)) return exr_fail(error,EXR_ARGUMENT,"Missing vector polyline input/output");
  if(path->point_count>1048576 || path->contour_count>1048576) return exr_fail(error,EXR_LIMIT,"Vector polyline exceeds vertex budget");
  if(!work) work=&local_work;
  if(!exr_vector_work(work,path->point_count+path->contour_count)) return exr_fail(error,EXR_LIMIT,"Vector edge construction work budget exceeded");
  status=exr_control_cancel(control,error); if(status!=EXR_OK) return status;
  if(path->point_count) {
    edges=buffer && path->point_count<=capacity ? buffer : malloc(path->point_count*sizeof(*edges));
    if(!edges) return exr_fail(error,EXR_MEMORY,"Vector edge allocation failed");
  }
  for(i=0;i<path->contour_count;i++) {
    const exr_vector_contour *c=&path->contours[i];
    status=exr_control_cancel(control,error); if(status!=EXR_OK) goto done;
    if(c->start!=at || !c->count || c->count>path->point_count-at || c->closed>1) goto invalid;
    for(j=0;j<c->count;j++) {
      const exr_vector_point *p=&path->points[at+j];
      if(!(fabs(p->x)<=1e7 && fabs(p->y)<=1e7)) goto invalid;
      if(j) { const exr_vector_point *previous=p-1; edges[used++]=(exr_vector_edge){previous->x,previous->y,p->x,p->y}; }
    }
    if(c->count>1 && (c->closed || close_open)) {
      const exr_vector_point *a=&path->points[at+c->count-1],*b=&path->points[at]; edges[used++]=(exr_vector_edge){a->x,a->y,b->x,b->y};
    }
    at+=c->count;
  }
  if(at!=path->point_count) goto invalid;
  *out=edges; *count=used; return exr_fail(error,EXR_OK,"");
invalid:
  status=exr_fail(error,EXR_ARGUMENT,"Invalid vector polyline spans or points");
done:
  if(edges!=buffer) free(edges);
  return status;
}
