/* SPDX-License-Identifier: MIT */
#include "vector_internal.h"
#include "pixels_internal.h"
#include <float.h>
#if (defined(__SSE2__) || defined(_M_X64)) && defined(FLT_EVAL_METHOD) && FLT_EVAL_METHOD == 0
#define EXR_SPAN_SSE2 1
#include <emmintrin.h>
#endif
#ifdef _MSC_VER
#include <intrin.h>
#endif

typedef struct { double x; int winding; } crossing;
typedef struct { double x0,y0,dy,dx,min_y,max_y; int winding,pad; } active_edge;
typedef struct { int32_t first,last; float c_first,c_last; } clamped_span;

static inline unsigned ctz64(uint64_t v) {
#ifdef _MSC_VER
  unsigned long idx;
  _BitScanForward64(&idx,v);
  return (unsigned)idx;
#else
  return (unsigned)__builtin_ctzll(v);
#endif
}
static inline size_t align8(size_t n) { return (n+7)&~(size_t)7; }

void exr_vector_scratch_free(exr_vector_scratch *scratch) {
  if(scratch) { free(scratch->data); scratch->data=NULL; scratch->capacity=0; }
}

/* Equal abscissae are combined before filling. Use a typed heap
   for long scanlines to avoid a comparator callback and repeated
   structure copies per comparison. Bound the sort by O(n log n). */
static void sift_crossing(crossing *a,size_t n,size_t i,crossing value) {
  while(i<n/2) {
    size_t child=2*i+1;
    if(child+1<n && a[child+1].x>a[child].x) child++;
    if(a[child].x<=value.x) break;
    a[i]=a[child];
    i=child;
  }
  a[i]=value;
}
static void heap_crossings(crossing *a,size_t n) {
  for(size_t k=n/2;k>0;k--) sift_crossing(a,n,k-1,a[k-1]);
  while(n>1) {
    crossing tail=a[--n];
    a[n]=a[0];
    sift_crossing(a,n,0,tail);
  }
}
static void intro_crossings(crossing *a,size_t n,unsigned depth) {
  while(n>24) {
    if(!depth) { heap_crossings(a,n); return; }
    depth--;
    size_t mid=n/2,last=n-1;
    if(a[mid].x<a[0].x) { crossing t=a[0]; a[0]=a[mid]; a[mid]=t; }
    if(a[last].x<a[mid].x) {
      crossing t=a[mid]; a[mid]=a[last]; a[last]=t;
      if(a[mid].x<a[0].x) { t=a[0]; a[0]=a[mid]; a[mid]=t; }
    }
    /* Sentinels guarantee a[0] <= pivot <= a[last]; park pivot at a[last-1]. */
    double pivot=a[mid].x;
    { crossing t=a[mid]; a[mid]=a[last-1]; a[last-1]=t; }
    size_t i=0,j=last-1;
    for(;;) {
      do { i++; } while(a[i].x<pivot);
      do { j--; } while(a[j].x>pivot);
      if(i>=j) break;
      crossing tmp=a[i]; a[i]=a[j]; a[j]=tmp;
    }
    { crossing t=a[i]; a[i]=a[last-1]; a[last-1]=t; }
    size_t left=i,right=n-i-1;
    if(left<right) { intro_crossings(a,left,depth); a+=i+1; n=right; }
    else { intro_crossings(a+i+1,right,depth); n=left; }
  }
  for(size_t i=1;i<n;i++) {
    if(a[i-1].x<=a[i].x) continue;
    crossing next=a[i]; size_t j=i;
    do { a[j]=a[j-1]; j--; } while(j && next.x<a[j-1].x);
    a[j]=next;
  }
}
static void sort_crossings(crossing *crossings,size_t n) {
  /* The active list often retains the previous subpixel order.
     Insertion usually moves only a few entries. Fall through to
     median-of-3 introsort (bounded O(n log n) via heap fallback). */
  size_t moves=0;
  for(size_t i=1;i<n;i++) {
    if(crossings[i-1].x<=crossings[i].x) continue;
    crossing next=crossings[i];size_t j=i;
    do { crossings[j]=crossings[j-1];j--; } while(j && next.x<crossings[j-1].x);
    crossings[j]=next;
    moves+=i-j;
    if(n>128 && moves>n*2) {
      unsigned depth=0;
      for(size_t k=n;k>1;k>>=1) depth+=2;
      intro_crossings(crossings,n,depth);
      return;
    }
  }
}
static double stable_crossings_until(const exr_vector_edge *edges,size_t count,double scan) {
  double next=DBL_MAX;
  for(size_t i=0;i<count;i++) {
    const exr_vector_edge *edge=&edges[i];
    double low=edge->y0<edge->y1 ? edge->y0 : edge->y1;
    double high=edge->y0<edge->y1 ? edge->y1 : edge->y0;
    if(scan>=high || low==high) continue;
    if(scan<low) {
      if(low<next) next=low;
    } else {
      if(edge->x0!=edge->x1) return scan;
      if(high<next) next=high;
    }
  }
  return next;
}
static int storage(const exr_bitmap *bitmap,unsigned channels) {
  return bitmap && bitmap->pixels && bitmap->width && bitmap->height && bitmap->width<=16384 && bitmap->height<=16384 &&
    bitmap->channels==channels && bitmap->stride>=(size_t)bitmap->width*channels && bitmap->stride<=(size_t)64*1024*1024/bitmap->height;
}
static int overlaps(const exr_bitmap *a,const exr_bitmap *b) {
  uintptr_t first=(uintptr_t)a->pixels,second=(uintptr_t)b->pixels;
  return first<=second ? second-first<(size_t)a->stride*a->height : first-second<(size_t)b->stride*b->height;
}

/* 4-pixel coverage blocks tracked in a 64-bit bitset (256 px per word).
   Only pixels actually accumulated into coverage[] are marked; interior runs
   are painted directly at alpha 255 and never enter the coverage bitset. */
#define COVERAGE_SHIFT 2
#define COVERAGE_BLOCK (1u<<COVERAGE_SHIFT)
static inline void mark_touched_px(uint64_t *bits,int32_t x) {
  size_t b=(size_t)x>>COVERAGE_SHIFT;
  bits[b>>6]|=1ULL<<(b&63);
}
static inline void mark_touched(uint64_t *bits,int32_t x0,int32_t x1) {
  size_t b0=(size_t)x0>>COVERAGE_SHIFT,b1=(size_t)x1>>COVERAGE_SHIFT;
  size_t w0=b0>>6,w1=b1>>6;
  uint64_t m0=~0ULL<<(b0&63),m1=~0ULL>>(63-(b1&63));
  if(w0==w1) { bits[w0]|=(m0&m1); return; }
  bits[w0]|=m0;
  for(size_t w=w0+1;w<w1;w++) bits[w]=~0ULL;
  bits[w1]|=m1;
}
static inline int clamp_span(int origin,uint32_t width,double left,double right,clamped_span *out) {
  double end=origin+(double)width;
  int first,last;
  if(left<origin) left=origin;
  if(right>end) right=end;
  if(right<=left) return 0;
  first=(int)left; last=(int)right;
  if(right==last) last--;
  out->first=(int32_t)(first-origin);
  out->last=(int32_t)(last-origin);
  if(first==last) { out->c_first=(float)(right-left); out->c_last=0.f; }
  else { out->c_first=(float)(first+1-left); out->c_last=(float)(right-last); }
  return 1;
}
static inline void accumulate_plain(float *coverage,uint64_t *bits,const clamped_span *s) {
  if(s->first==s->last) {
    coverage[s->first]+=s->c_first;
    mark_touched_px(bits,s->first);
    return;
  }
  coverage[s->first]+=s->c_first;
  for(int32_t x=s->first+1;x<s->last;x++) coverage[x]+=1.f;
  coverage[s->last]+=s->c_last;
  mark_touched(bits,s->first,s->last);
}
static inline void accumulate_runs(float *coverage,uint64_t *bits,const clamped_span *s,
                                   const int32_t *runs,size_t count,size_t *cursor) {
  int32_t x;
  if(s->first==s->last) {
    coverage[s->first]+=s->c_first;
    mark_touched_px(bits,s->first);
    return;
  }
  coverage[s->first]+=s->c_first;
  mark_touched_px(bits,s->first);
  x=s->first+1;
  if(x<s->last) {
    while(*cursor<count && runs[2*(*cursor)+1]<=x) (*cursor)++;
    while(x<s->last) {
      int32_t stop=*cursor<count && runs[2*(*cursor)]<s->last ? runs[2*(*cursor)] : s->last;
      if(x<stop) {
        for(int32_t p=x;p<stop;p++) coverage[p]+=1.f;
        mark_touched(bits,x,stop-1);
        x=stop;
      }
      if(x<s->last) { x=runs[2*(*cursor)+1]; (*cursor)++; }
    }
  }
  coverage[s->last]+=s->c_last;
  mark_touched_px(bits,s->last);
}
/* Intersect the four samples' strict-interior spans [first+1, last) into runs
   whose coverage is guaranteed to be 4.0 (alpha 255). Uses pointer ping-pong
   to avoid intermediate memcpys. */
static size_t interior_runs(const clamped_span *spans,const size_t ends[4],int32_t *runs_a,int32_t *runs_b,int32_t **out_runs) {
  int32_t *cur=runs_a,*nxt=runs_b;
  size_t count=0;
  for(size_t i=0;i<ends[0];i++) {
    int32_t from=spans[i].first+1,to=spans[i].last;
    if(from<to) { cur[2*count]=from; cur[2*count+1]=to; count++; }
  }
  if(!count) { *out_runs=cur; return 0; }
  for(unsigned sample=1;sample<4;sample++) {
    size_t a=0,kept=0,i=ends[sample-1],end=ends[sample];
    while(i<end && a<count) {
      int32_t from=spans[i].first+1,to=spans[i].last;
      if(from>=to) { i++; continue; }
      if(from<cur[2*a+1] && cur[2*a]<to) {
        nxt[2*kept]=from>cur[2*a] ? from : cur[2*a];
        nxt[2*kept+1]=to<cur[2*a+1] ? to : cur[2*a+1];
        kept++;
      }
      if(to<cur[2*a+1]) i++; else a++;
    }
    { int32_t *tmp=cur; cur=nxt; nxt=tmp; }
    count=kept;
    if(!count) break;
  }
  *out_runs=cur;
  return count;
}
static int axis_rectangle(const exr_vector_edge edges[4],double left,double top,double right,double bottom) {
  /* Tolerate transform roundoff, capped well below a pixel even at large coordinates. */
  double scale=fmax(fmax(fabs(left),fabs(right)),fmax(fabs(top),fabs(bottom)));
  double eps=fmin(1e-6,1e-9*fmax(1,scale));
  unsigned sides=0,previous=0,first=0; size_t i;
  for(i=0;i<4;i++) {
    const exr_vector_edge *edge=&edges[i],*next=&edges[(i+1)%4]; unsigned side=0,vertical;
    if(fabs(edge->x1-next->x0)>eps || fabs(edge->y1-next->y0)>eps) return 0;
    if(fabs(edge->x0-edge->x1)<=eps &&
       ((fabs(edge->y0-top)<=eps && fabs(edge->y1-bottom)<=eps) ||
        (fabs(edge->y0-bottom)<=eps && fabs(edge->y1-top)<=eps)))
      side=fabs(edge->x0-left)<=eps ? 1u : fabs(edge->x0-right)<=eps ? 2u : 0u;
    else if(fabs(edge->y0-edge->y1)<=eps &&
       ((fabs(edge->x0-left)<=eps && fabs(edge->x1-right)<=eps) ||
        (fabs(edge->x0-right)<=eps && fabs(edge->x1-left)<=eps)))
      side=fabs(edge->y0-top)<=eps ? 4u : fabs(edge->y0-bottom)<=eps ? 8u : 0u;
    if(!side || (sides&side)) return 0;
    vertical=side<=2;
    if(i && vertical==previous) return 0;
    if(!i) first=vertical;
    previous=vertical; sides|=side;
  }
  return sides==15 && first!=previous;
}
int exr_vector_rectangle_bounds(const exr_vector_polyline *path,double bounds[4]) {
  exr_vector_edge edges[4];
  /* Some exporters close a rectangular clip with an explicit line back
     to the first vertex. Only fold an exact duplicate, never a near miss. */
  if(path->contour_count!=1 || (path->point_count!=4 &&
     (path->point_count!=5 || path->points[0].x!=path->points[4].x ||
      path->points[0].y!=path->points[4].y))) return 0;
  bounds[0]=bounds[2]=path->points[0].x;
  bounds[1]=bounds[3]=path->points[0].y;
  for(unsigned i=0;i<4;i++) {
    exr_vector_point a=path->points[i],b=path->points[(i+1)%4];
    if(path->point_count==5 && a.x!=b.x && a.y!=b.y) return 0;
    edges[i]=(exr_vector_edge){a.x,a.y,b.x,b.y};
    bounds[0]=fmin(bounds[0],a.x); bounds[2]=fmax(bounds[2],a.x);
    bounds[1]=fmin(bounds[1],a.y); bounds[3]=fmax(bounds[3],a.y);
  }
  return axis_rectangle(edges,bounds[0],bounds[1],bounds[2],bounds[3]);
}
static int axis_rectangles(const exr_vector_edge *edges,size_t count,exr_vector_rule rule,
                           double left,double top,double right,double bottom) {
  size_t i; int winding=0;
  if(!count || count%4) return 0;
  /* Repeating the same contour must not change its edge coverage. Different
     rectangles and other polygons stay on the ordinary scanline path. */
  for(i=0;i<count;i+=4) {
    const exr_vector_edge *a=&edges[i],*b=&edges[i+1];
    if(!axis_rectangle(a,left,top,right,bottom)) return 0;
    winding+=(a->x1-a->x0)*(b->y1-b->y0)-(a->y1-a->y0)*(b->x1-b->x0)>0 ? 1 : -1;
  }
  return rule==EXR_VECTOR_EVENODD ? (count/4)%2!=0 : winding!=0;
}
static inline int compact_clip_solid_row(const exr_clip_mask *clip,int y) {
  return clip && clip->compact_height && clip->solid_is_rect &&
    y>=(int)clip->solid_rect[1] && y<(int)clip->solid_rect[3];
}
static void paint_rectangle_span(exr_bitmap *bitmap,int left,int right,int y,unsigned coverage,uint32_t color,
                                 const double *cmyk,double cmyk_alpha,const unsigned char *mask,
                                 exr_blend_mode mode,exr_composite_state *state) {
  int x;
  if(!coverage || left>=right) return;
  if(!cmyk && !state && mode==EXR_BLEND_NORMAL && (color&255)==255 && coverage==255) {
    const unsigned char rgba[4]={(unsigned char)(color>>24),(unsigned char)(color>>16),(unsigned char)(color>>8),255};
    const unsigned char gray=(unsigned char)((rgba[0]*77+rgba[1]*150+rgba[2]*29+128)>>8);
    unsigned char *pixel=bitmap->pixels+(size_t)y*bitmap->stride+(size_t)left*bitmap->channels;
    size_t n=(size_t)(right-left);
    /* Preserve the integer rectangle's bulk stores for every fully covered span. */
    if(!mask && bitmap->channels==1) memset(pixel,gray,n);
    else if(!mask && color==0xffffffffu) memset(pixel,255,n*bitmap->channels);
    else if(!mask) {
      uint32_t packed; memcpy(&packed,rgba,4);
      for(size_t k=0;k<n;k++) memcpy(pixel+k*4,&packed,4);
    } else {
      /* Most of a clipped rectangle is wholly inside or outside the
         clip. Test eight mask bytes together, keeping fractional edges. */
      uint32_t packed;memcpy(&packed,rgba,4);
      for(x=left;x<right;) {
        if(right-x>=8) {
          uint64_t word;memcpy(&word,mask+x,8);
          if(!word || word==UINT64_MAX) {
            if(word) {
              if(bitmap->channels==1) memset(pixel,gray,8);
              else for(unsigned k=0;k<8;k++) memcpy(pixel+4*k,&packed,4);
            }
            x+=8;pixel+=8*bitmap->channels;
            continue;
          }
        }
        unsigned alpha=mask[x];
        if(alpha==255) {
          if(bitmap->channels==1) *pixel=gray;
          else memcpy(pixel,rgba,4);
        } else if(alpha) exr_pixel(bitmap,x,y,color,alpha);
        x++;pixel+=bitmap->channels;
      }
    }
    return;
  }
  for(x=left;x<right;x++) {
    unsigned alpha=mask ? (coverage*mask[x]+127)/255 : coverage;
    if(!alpha) continue;
    if(cmyk) exr_pixel_composite_cmyk(bitmap,x,y,cmyk,cmyk_alpha,alpha,mode,state);
    else if(state) exr_pixel_composite(bitmap,x,y,color,alpha,mode,state);
    else if(mode==EXR_BLEND_NORMAL) exr_pixel(bitmap,x,y,color,alpha);
    else exr_pixel_blend(bitmap,x,y,color,alpha,mode);
  }
}
static void rectangle_span(exr_bitmap *bitmap,int left,int right,int y,unsigned coverage,uint32_t color,
                           const double *cmyk,double cmyk_alpha,const exr_clip_mask *clip,
                           exr_blend_mode mode,exr_composite_state *state) {
  /* Live canvas clips track an outer bound on nonzero coverage. Bare
     masks passed to exr_vector_fill have no such bounds. Trim only the
     stores, after the full row charge and cancellation check. */
  if(clip && clip->refs) {
    if(y<(int)clip->dirty_top || y>=(int)clip->dirty_bottom) return;
    if(left<(int)clip->dirty_left) left=(int)clip->dirty_left;
    if(right>(int)clip->dirty_right) right=(int)clip->dirty_right;
    if(left>=right) return;
  }
  const unsigned char *mask=exr_clip_row(clip,(size_t)y);
  if(compact_clip_solid_row(clip,y)) {
    int first=left>=(int)clip->solid_rect[0] ? left : (int)clip->solid_rect[0];
    int last=right<=(int)clip->solid_rect[2] ? right : (int)clip->solid_rect[2];
    if(first<last) {
      if(left<first) paint_rectangle_span(bitmap,left,first,y,coverage,color,cmyk,cmyk_alpha,mask,mode,state);
      paint_rectangle_span(bitmap,first,last,y,coverage,color,cmyk,cmyk_alpha,NULL,mode,state);
      if(last<right) paint_rectangle_span(bitmap,last,right,y,coverage,color,cmyk,cmyk_alpha,mask,mode,state);
      return;
    }
  }
  paint_rectangle_span(bitmap,left,right,y,coverage,color,cmyk,cmyk_alpha,mask,mode,state);
}
static inline void record_solid_span(uint16_t *solid_spans,const exr_solid_clip *clip_solid,int y,int r0,int r1) {
  if(!solid_spans || r0>=r1) return;
  if(clip_solid) {
    int c0,c1;
    if(clip_solid->is_rect) {
      if(y<(int)clip_solid->rect[1] || y>=(int)clip_solid->rect[3]) return;
      c0=clip_solid->rect[0]; c1=clip_solid->rect[2];
    } else if(clip_solid->spans) {
      if(y<(int)clip_solid->top || y>=(int)clip_solid->bottom) return;
      c0=clip_solid->spans[2*y]; c1=clip_solid->spans[2*y+1];
    } else return;
    if(c0>r0) r0=c0;
    if(c1<r1) r1=c1;
    if(r0>=r1) return;
  }
  solid_spans[2*y]=(uint16_t)r0;
  solid_spans[2*y+1]=(uint16_t)r1;
}
static uint16_t *ensure_solid_spans(exr_solid_out *out,uint32_t height) {
  if(!out || !out->spans) return NULL;
  if(!*out->spans) *out->spans=malloc((size_t)height*2*sizeof(uint16_t));
  if(*out->spans) {
    memset(*out->spans,0,(size_t)height*2*sizeof(uint16_t));
    out->used_spans=1;
  }
  return *out->spans;
}

typedef struct {
  float coverage[32];
#ifdef EXR_SPAN_SSE2
  /* Narrow fills accumulate four lanes at a time. Only materialize
     the active blocks when all quarter-row spans have been added. */
  __m128 first4,last4;
#endif
} small_row;

#define EXR_FILL_NAME(name) name
#define EXR_FILL_TARGET
#include "vector_small_fill.inc"
#undef EXR_FILL_TARGET
#undef EXR_FILL_NAME

/* Dispatch once per path. Only the specialized functions may use AVX2.
   Exclude builds where the scalar path may contract intersections. */
#if defined(EXR_SPAN_SSE2) && defined(__x86_64__) && defined(__GNUC__) && !defined(_MSC_VER) && \
    !defined(__FMA__) && !defined(__FMA4__) && !defined(__FAST_MATH__) && !defined(__AVX2__) && \
    !defined(EXR_DISABLE_AVX2)
#include <immintrin.h>
#define EXR_WIDE_FILL
#define EXR_FILL_NAME(name) name##_avx2
#define EXR_FILL_TARGET __attribute__((target("avx2,no-fma")))
#include "vector_small_fill.inc"
#undef EXR_FILL_TARGET
#undef EXR_FILL_NAME
#undef EXR_WIDE_FILL
#define EXR_SMALL_FILL (__builtin_cpu_supports("avx2") ? small_fill_avx2 : small_fill)
#else
#define EXR_SMALL_FILL small_fill
#endif

/* Small edge-count fills inside non-isolated groups often have a wide
   bounding box but only a few pixels per row (for example thin diagonal
   strokes). Keep the exact four-sample crossing arithmetic and coverage
   accumulation, but avoid materializing a full-row coverage array and
   touched-bit set when the path stays narrow. */
typedef struct { double x0,y0,dy,dx,min_y,max_y,xs[4]; int winding; } narrow_edge;
#ifdef EXR_SPAN_SSE2
/* A thin convex strip has exactly two crossings at each sample in its
   interior rows. Work directly in the covered columns, retaining the
   per-sample float rounding of clamp_span and the same work charge. */
static inline int narrow_strip(const double *a,const double *b,int left,uint32_t row_width,
                               int *x,unsigned char alphas[4]) {
  double lo=a[0]<a[3] ? a[0] : a[3],hi=a[0]>a[3] ? a[0] : a[3];
  if(b[0]<lo) lo=b[0];
  if(b[3]<lo) lo=b[3];
  if(b[0]>hi) hi=b[0];
  if(b[3]>hi) hi=b[3];
  if(!(lo>=left && hi<=left+(double)row_width)) return 0;
  int first=(int)lo,width=(int)hi-first+((int)hi<hi);
  if(width<=0 || width>4) return 0;
  float row[5]={0};
  for(unsigned i=0;i<4;i++) {
    double l=a[i],r=b[i];
    if(l>r) { double t=l;l=r;r=t; }
    if(!(l>=first && l<r && r<=first+width)) return 0;
    int u=(int)l,v=(int)r;
    if(u==v) row[u-first]+=(float)(r-l);
    else {
      row[u-first]+=(float)(u+1-l);
      for(int j=u+1;j<v;j++) row[j-first]+=1.f;
      row[v-first]+=(float)(r-v);
    }
  }
  for(int j=0;j<width;j++)
    alphas[j]=(unsigned char)(row[j]>=4.f ? 255u : (unsigned)(row[j]*255/4+.5));
  *x=first;
  return width;
}
#endif
EXR_WEB_MINSIZE static exr_status narrow_fill(exr_bitmap *bitmap,const exr_vector_edge *edges,size_t count,
                              int top,int bottom,int left,uint32_t row_width,uint32_t color,
                              exr_composite_state *state,exr_raster_work *work,
                              const exr_control *control,exr_error *error) {
  narrow_edge active[8]; size_t active_count=0;
  unsigned cost=(20+state->depth*4)+1;
  for(size_t i=0;i<count;i++) {
    const exr_vector_edge *e=&edges[i];
    double low=e->y0<e->y1 ? e->y0 : e->y1,high=e->y0<e->y1 ? e->y1 : e->y0;
    if(!(low<high)) continue;
    int upward=e->y1>e->y0;
    active[active_count++]=(narrow_edge){e->x0,e->y0,e->y1-e->y0,e->x1-e->x0,low,high,{0,0,0,0},upward ? 1 : -1};
  }
  float *wide=NULL;
  exr_pixel_span_prep span_prep;
  exr_pixel_span_prepare(&span_prep,bitmap,color,EXR_BLEND_NORMAL,state);
  for(int y=top;y<bottom;y++) {
    clamped_span spans[4][16]; size_t nspans[4]={0,0,0,0};
    size_t scan_work=4*count;
    int min_x=INT_MAX,max_x=INT_MIN;
    double samples[4]={y+0.125,y+0.375,y+0.625,y+0.875};
    if(control) { exr_status status=exr_control_cancel(control,error); if(status!=EXR_OK) { free(wide); return status; } }
#ifdef EXR_SPAN_SSE2
    {
      __m128d s01=_mm_set_pd(samples[1],samples[0]),s23=_mm_set_pd(samples[3],samples[2]);
      const double *pair[2]={NULL,NULL};unsigned lines=0;
      for(size_t i=0;i<active_count;i++) {
        narrow_edge *e=active+i;
        if(e->max_y<=samples[0] || e->min_y>samples[3]) continue;
        if(lines<2 && e->min_y<=samples[0] && e->max_y>samples[3]) pair[lines++]=e->xs;
        else lines=3;
        if(e->dx==0.0) { e->xs[0]=e->xs[1]=e->xs[2]=e->xs[3]=e->x0; continue; }
        __m128d y0=_mm_set1_pd(e->y0),dy=_mm_set1_pd(e->dy),dx=_mm_set1_pd(e->dx),x0=_mm_set1_pd(e->x0);
        __m128d r01=_mm_add_pd(x0,_mm_mul_pd(_mm_div_pd(_mm_sub_pd(s01,y0),dy),dx));
        __m128d r23=_mm_add_pd(x0,_mm_mul_pd(_mm_div_pd(_mm_sub_pd(s23,y0),dy),dx));
        _mm_storeu_pd(e->xs,r01);_mm_storeu_pd(e->xs+2,r23);
      }
      if(lines==2) {
        unsigned char alphas[4];int x;
        int n=narrow_strip(pair[0],pair[1],left,row_width,&x,alphas);
        if(n) {
          size_t charged=row_width<=32 ? row_width : (size_t)n;
          if(!exr_vector_work(work,scan_work+16+charged*(4+cost))) {
            free(wide);return exr_fail(error,EXR_LIMIT,"Vector raster work budget exceeded");
          }
          exr_pixel_span_emit(&span_prep,x,y,n,alphas);
          continue;
        }
      }
    }
#endif
    for(unsigned sample=0;sample<4;sample++) {
      crossing cs[16]; size_t n=0,levels=0;
      double scan=samples[sample];
      for(size_t i=0;i<active_count;i++) {
        const narrow_edge *e=active+i;
        if(scan>=e->min_y && scan<e->max_y) {
#ifdef EXR_SPAN_SSE2
          double cx=e->xs[sample];
#else
          double cx=e->dx==0.0 ? e->x0 : e->x0+(scan-e->y0)/e->dy*e->dx;
#endif
          cs[n++]=(crossing){cx,e->winding};
        }
      }
      if(n<=1) { scan_work+=n; continue; }
      if(n==2) {
        scan_work+=4;
        double a=cs[0].x,b=cs[1].x;
        if(a>b) { double tmp=a;a=b;b=tmp; }
        clamped_span sp;
        if(clamp_span(left,row_width,a,b,&sp)) {
          spans[sample][0]=sp;nspans[sample]=1;
          int first=left+sp.first,last=left+sp.last;
          if(first<min_x) min_x=first;
          if(last>max_x) max_x=last;
        }
        continue;
      }
      for(size_t k=n;k>1;k=(k+1)/2) levels++;
      scan_work+=n*(levels+1);
      sort_crossings(cs,n);
      size_t at=0; double previous=0; int winding=0;
      while(at<n) {
        double current=cs[at].x; int delta=0;
        if(winding) {
          clamped_span sp;
          if(clamp_span(left,row_width,previous,current,&sp)) {
            spans[sample][nspans[sample]++]=sp;
            int first=left+sp.first,last=left+sp.last;
            if(first<min_x) min_x=first;
            if(last>max_x) max_x=last;
          }
        }
        do { delta+=cs[at].winding; at++; } while(at<n && cs[at].x==current);
        winding+=delta;
        previous=current;
      }
    }
    /* Always charge the four scans. Retain the ordinary rasterizer's
       full-row charge for small paths that fit in the local buffer.
       For larger boxes only the active interval is cleared and painted. */
    float small[32];
    int width=min_x>max_x ? 0 : max_x-min_x+1;
    size_t charged=row_width<=sizeof(small)/sizeof(*small) ? row_width : (size_t)width;
    if(!exr_vector_work(work,scan_work+charged*(4+cost))) {
      free(wide); return exr_fail(error,EXR_LIMIT,"Vector raster work budget exceeded");
    }
    if(!width) continue;
    float *coverage=small;
    if(width>(int)(sizeof(small)/sizeof(*small))) {
      if(!wide) wide=malloc((size_t)row_width*sizeof(*wide));
      if(!wide) return exr_fail(error,EXR_MEMORY,"Vector scanline allocation failed");
      coverage=wide;
      memset(coverage,0,(size_t)width*sizeof(*coverage));
    } else for(int x=0;x<width;x++) coverage[x]=0;
    for(unsigned sample=0;sample<4;sample++) for(size_t si=0;si<nspans[sample];si++) {
      const clamped_span *sp=&spans[sample][si];
      int first=left+sp->first-min_x,last=left+sp->last-min_x;
      if(first==last) coverage[first]+=sp->c_first;
      else {
        coverage[first]+=sp->c_first;
        for(int x=first+1;x<last;x++) coverage[x]+=1.f;
        coverage[last]+=sp->c_last;
      }
    }
    if(width<=32) {
      unsigned char alphas[32];
      for(int x=0;x<width;x++) {
        float cov=coverage[x];
        alphas[x]=(unsigned char)(cov>=4.0f ? 255u : (unsigned)(cov*255/4+.5));
      }
      exr_pixel_span_emit(&span_prep,min_x,y,width,alphas);
    } else for(int x=0;x<width;x++) {
      float cov=coverage[x];
      if(!cov) continue;
      unsigned alpha=cov>=4.0f ? 255u : (unsigned)(cov*255/4+.5);
      if(alpha) exr_pixel_composite(bitmap,min_x+x,y,color,alpha,EXR_BLEND_NORMAL,state);
    }
  }
  free(wide);
  return EXR_OK;
}

/* In a heavily reduced drawing most edges span less than one pixel.
   Bucket their actual intersections by quarter row, retaining the original
   per-row active edge counts for work accounting. Reuse the normal scan
   buffer up to the first coverage byte. Long edges fall back to streaming. */
enum { SHORT_BAND_ROWS=32 };
typedef struct {
  uint32_t active[SHORT_BAND_ROWS+1],end[4*SHORT_BAND_ROWS+1];
} short_band;
static inline unsigned first_sample(double y,int top,unsigned lines) {
  /* Clipped ceil(4*y - 0.5), with coordinates already bounded by 1e7. */
  double v=4*y-.5;
  int q=(int)v+((int)v<v)-4*top;
  return q<=0 ? 0 : (unsigned)q<lines ? (unsigned)q : lines;
}
static short_band *prepare_band(unsigned char *mem,size_t bytes,const exr_vector_edge *edges,
                                size_t count,int top,unsigned height) {
  size_t capacity=4*count,total=0;
  if(capacity*sizeof(crossing)+2*count+align8(sizeof(short_band))>bytes) return NULL;
  crossing *dest=(crossing *)mem;
  unsigned char *ranges=mem+capacity*sizeof(crossing);
  short_band *band=(short_band *)(mem+bytes-align8(sizeof(short_band)));
  unsigned lines=4*height;
  memset(band,0,sizeof(*band));
  for(size_t i=0;i<count;i++) {
    const exr_vector_edge *e=edges+i;
    double lo=e->y0<e->y1 ? e->y0 : e->y1,hi=e->y0<e->y1 ? e->y1 : e->y0;
    unsigned row=lo<=top ? 0 : (unsigned)lo-(unsigned)top;
    if(hi<=top || row>=height || lo==hi) {
      ranges[2*i]=ranges[2*i+1]=0;
      continue;
    }
    unsigned first=first_sample(lo,top,lines),end=first_sample(hi,top,lines);
    total+=end-first;
    if(total>capacity) return NULL;
    ranges[2*i]=(unsigned char)first;ranges[2*i+1]=(unsigned char)end;
    /* An edge is charged on insertion even if it ends before the first
       sample. On subsequent rows it is dropped before that sample. */
    unsigned after=(end+3)/4;
    band->active[row]++;band->active[after>row ? after : row+1]--;
    band->end[first]++;band->end[end]--;
  }
  for(unsigned r=1;r<height;r++) band->active[r]+=band->active[r-1];
  uint32_t n=0,start=0;
  for(unsigned q=0;q<lines;q++) {
    n+=band->end[q];band->end[q]=start;start+=n;
  }
  for(size_t i=0;i<count;i++) {
    unsigned q=ranges[2*i],end=ranges[2*i+1];
    if(q==end) continue;
    const exr_vector_edge *e=edges+i;
    double dx=e->x1-e->x0,dy=e->y1-e->y0;
    int winding=dy>0 ? 1 : -1;
    for(;q<end;q++) {
      double scan=top+.125+q*.25;
      double x=dx==0 ? e->x0 : e->x0+(scan-e->y0)/dy*dx;
      dest[band->end[q]++]=(crossing){x,winding};
    }
  }
  return band;
}
static exr_status fill_blend(exr_bitmap *bitmap,const exr_vector_edge *edges,size_t count,
                            exr_vector_rule rule,uint32_t color,const double *cmyk,double cmyk_alpha,
                            const exr_clip_mask *clip,exr_blend_mode mode,exr_composite_state *state,
                            exr_vector_scratch *scratch,exr_solid_out *solid_out,const exr_solid_clip *clip_solid,
                            exr_raster_work *work,const exr_control *control,exr_error *error) {
  exr_raster_work local_work={0}; size_t i;
  double low=DBL_MAX,high=-DBL_MAX,left_bound=DBL_MAX,right_bound=-DBL_MAX;
  double stable_until=-DBL_MAX; size_t stable_work=0;
  int y,top,bottom,left,right,write_mask,reuse_coverage,has_vertical=0,coverage_dirty=0;
  uint32_t row_width; size_t height_rows,blocks,touched_words,active_count=0,run_count=0;
  size_t span_capacity=4*count+4;
  int use_runs,use_batch;
  short_band *band=NULL;
  unsigned char stack_buf[2048];
  unsigned char *mem=NULL,*owned_mem=NULL;
  crossing *crossings=NULL; active_edge *active=NULL; uint32_t *bucketed=NULL,*starts=NULL;
  float *coverage=NULL; uint64_t *touched_bits=NULL; unsigned char *opacity=NULL;
  clamped_span *spans=NULL; int32_t *runs_a=NULL,*runs_b=NULL,*runs=NULL;
  exr_status status=EXR_OK;

  if(!storage(bitmap,1) && !storage(bitmap,4)) return exr_fail(error,EXR_ARGUMENT,"Invalid vector target bitmap storage");
  if(mode<EXR_BLEND_NORMAL || mode>EXR_BLEND_LUMINOSITY) return exr_fail(error,EXR_ARGUMENT,"Invalid vector blend mode");
  if((count && !edges) || (rule!=EXR_VECTOR_NONZERO && rule!=EXR_VECTOR_EVENODD) ||
     (clip && (!storage(&clip->bitmap,1) || clip->bitmap.width!=bitmap->width || exr_clip_height(clip)!=bitmap->height || overlaps(&clip->bitmap,bitmap))))
    return exr_fail(error,EXR_ARGUMENT,"Invalid vector edges, fill rule or clip bitmap");
  if(count>1048576) return exr_fail(error,EXR_LIMIT,"Vector edge count exceeds one million");
  if(!work) work=&local_work;
  if(!exr_vector_work(work,count)) goto limit;
  for(i=0;i<count;i++) {
    const exr_vector_edge *edge=&edges[i];
    if(!(fabs(edge->x0)<=1e7 && fabs(edge->y0)<=1e7 && fabs(edge->x1)<=1e7 && fabs(edge->y1)<=1e7))
      return exr_fail(error,EXR_ARGUMENT,"Invalid vector edge coordinates");
    if(edge->x0<left_bound) left_bound=edge->x0;
    if(edge->x1<left_bound) left_bound=edge->x1;
    if(edge->x0>right_bound) right_bound=edge->x0;
    if(edge->x1>right_bound) right_bound=edge->x1;
    if(edge->y0!=edge->y1) {
      if(edge->x0==edge->x1) has_vertical=1;
      if(edge->y0<low) low=edge->y0;
      if(edge->y1<low) low=edge->y1;
      if(edge->y0>high) high=edge->y0;
      if(edge->y1>high) high=edge->y1;
    }
  }
  status=exr_control_cancel(control,error); if(status!=EXR_OK) return status;
  if((!(cmyk ? cmyk_alpha>0 : (color&255)) && (!state || !(state->knockout || state->shape) || (state->alpha_flags&EXR_ALPHA_CONSTANT_SHAPE))) ||
     high<=0 || low>=bitmap->height || low>=high || right_bound<=0 || left_bound>=bitmap->width || left_bound>=right_bound)
    return exr_fail(error,EXR_OK,"");
  /* The visible bounds are positive at the far edges and every input
     coordinate fits in int. Keep exact right and bottom edges exclusive. */
  top=low>0 ? (int)low : 0;
  left=left_bound>0 ? (int)left_bound : 0;
  bottom=high>=bitmap->height ? (int)bitmap->height : (int)high+((int)high<high);
  right=right_bound>=bitmap->width ? (int)bitmap->width : (int)right_bound+((int)right_bound<right_bound);
  row_width=(uint32_t)(right-left);
  height_rows=(size_t)(bottom-top);
  /* If the active clip is identically 255 across this draw's integer bbox,
     drop the clip pointer for this draw: (alpha*255+127)/255 == alpha. */
  if(clip && clip_solid) {
    if(clip_solid->is_rect) {
      if(left>=(int)clip_solid->rect[0] && right<=(int)clip_solid->rect[2] &&
         top>=(int)clip_solid->rect[1] && bottom<=(int)clip_solid->rect[3]) {
        clip=NULL; clip_solid=NULL;
      }
    } else if(clip_solid->spans && (uint32_t)top>=clip_solid->top && (uint32_t)bottom<=clip_solid->bottom) {
      int covered=1;
      for(int ry=top;ry<bottom;ry++) {
        if(left<(int)clip_solid->spans[2*ry] || right>(int)clip_solid->spans[2*ry+1]) { covered=0; break; }
      }
      if(covered) { clip=NULL; clip_solid=NULL; }
    }
  }
  write_mask=bitmap->channels==1 && color==0xffffffffu && !cmyk && !state && mode==EXR_BLEND_NORMAL;
  /* Exact rectangle/pixel intersection area: bulk interior, at most two edge
     pixels per row and two fractional rows. No crossings/coverage allocation. */
  if(axis_rectangles(edges,count,rule,left_bound,low,right_bound,high)) {
    int inner_left=(int)fmax(left,ceil(left_bound)),inner_right=(int)fmin(right,floor(right_bound));
    double first_width=fmin(right_bound,left+1)-fmax(left_bound,left);
    double last_width=fmin(right_bound,right)-fmax(left_bound,right-1);
    size_t levels=0,scan_work;
    for(i=count/2;i>1;i=(i+1)/2) levels++;
    scan_work=4*(count+(count/2)*(levels+1));
    for(y=top;y<bottom;y++) {
      double height=fmin(high,y+1)-fmax(low,y);
      unsigned alpha=(unsigned)floor(height*255+.5);
      size_t cost=(state ? 20+state->depth*4 : 0)+(mode==EXR_BLEND_NORMAL ? 1 : mode<EXR_BLEND_HUE ? 24 : 64);
      status=exr_control_cancel(control,error); if(status!=EXR_OK) return status;
      /* The rectangle fast path computes coverage analytically. It never
         runs four subpixel crossing passes over the interior. */
      if(!exr_vector_work(work,(size_t)row_width*cost+scan_work)) goto limit;
      rectangle_span(bitmap,inner_left,inner_right,y,alpha,color,cmyk,cmyk_alpha,clip,mode,state);
      if(left<inner_left)
        rectangle_span(bitmap,left,left+1,y,(unsigned)floor(first_width*height*255+.5),color,cmyk,cmyk_alpha,clip,mode,state);
      if(right>inner_right && (right-left>1 || left>=inner_left))
        rectangle_span(bitmap,right-1,right,y,(unsigned)floor(last_width*height*255+.5),color,cmyk,cmyk_alpha,clip,mode,state);
    }
    if(write_mask && solid_out) {
      int sy0=top,sy1=bottom,sx0=inner_left,sx1=inner_right;
      if(sy0<sy1 && (unsigned)floor((fmin(high,sy0+1)-fmax(low,sy0))*255+.5)!=255) sy0++;
      if(sy1>sy0 && (unsigned)floor((fmin(high,sy1)-fmax(low,sy1-1))*255+.5)!=255) sy1--;
      if(!clip_solid || clip_solid->is_rect) {
        if(clip_solid) {
          if((int)clip_solid->rect[0]>sx0) sx0=clip_solid->rect[0];
          if((int)clip_solid->rect[1]>sy0) sy0=clip_solid->rect[1];
          if((int)clip_solid->rect[2]<sx1) sx1=clip_solid->rect[2];
          if((int)clip_solid->rect[3]<sy1) sy1=clip_solid->rect[3];
        }
        if(sx0<sx1 && sy0<sy1) {
          solid_out->rect[0]=(uint16_t)sx0; solid_out->rect[1]=(uint16_t)sy0;
          solid_out->rect[2]=(uint16_t)sx1; solid_out->rect[3]=(uint16_t)sy1;
        } else {
          solid_out->rect[0]=solid_out->rect[1]=solid_out->rect[2]=solid_out->rect[3]=0;
        }
        solid_out->is_rect=1;
      } else if(sx0<sx1 && sy0<sy1) {
        uint16_t *sp=ensure_solid_spans(solid_out,bitmap->height);
        if(sp) for(int ry=sy0;ry<sy1;ry++) record_solid_span(sp,clip_solid,ry,sx0,sx1);
      }
    }
    return exr_fail(error,EXR_OK,"");
  }

  if(state && !cmyk && !write_mask && !clip && bitmap->channels==4 && rule==EXR_VECTOR_NONZERO &&
     mode==EXR_BLEND_NORMAL && (color&255)==255 && count>=3 && count<=8) {
    return narrow_fill(bitmap,edges,count,top,bottom,left,row_width,color,state,work,control,error);
  }
  if(!clip && !cmyk && bitmap->channels==4 && (color&255)==255 &&
     mode==EXR_BLEND_NORMAL && rule==EXR_VECTOR_NONZERO &&
     EXR_SMALL_FILL(bitmap,edges,count,left,top,row_width,(unsigned)height_rows,color,state,work,control,error,&status))
    return status;
  uint16_t *solid_spans=(write_mask && solid_out) ? ensure_solid_spans(solid_out,bitmap->height) : NULL;
  blocks=((size_t)row_width+COVERAGE_BLOCK-1)>>COVERAGE_SHIFT;
  touched_words=(blocks+63)>>6;
  use_runs=count<=16384 && (write_mask ? row_width>=4 : (!cmyk && !state && row_width>=8));
  use_batch=count<=4096;
  {
    size_t off=0;
    size_t o_cross=off; off+=align8((use_batch ? 4*count : count)*sizeof(*crossings));
    size_t o_active=off; off+=align8(count*sizeof(*active));
    size_t o_bucket=off; off+=align8(count*sizeof(*bucketed));
    size_t o_starts=off; off+=align8((height_rows+1)*sizeof(*starts));
    size_t o_cov=off; off+=align8((size_t)row_width*sizeof(*coverage));
    size_t o_bits=off; off+=align8(touched_words*sizeof(*touched_bits));
    size_t o_opac=off; if(write_mask) off+=align8((size_t)row_width);
    size_t o_spans=off; if(use_runs) off+=align8(span_capacity*sizeof(*spans));
    size_t o_runs=off; if(use_runs) off+=align8(4*span_capacity*sizeof(*runs_a));
    if(off<=sizeof(stack_buf)) {
      mem=stack_buf;
    } else if(scratch && off<=(size_t)2*1024*1024) {
      if(off>scratch->capacity) {
        size_t cap=off<65536 ? 65536 : off;
        void *next_buf=realloc(scratch->data,cap);
        if(!next_buf) { status=exr_fail(error,EXR_MEMORY,"Vector scanline allocation failed"); goto done; }
        scratch->data=next_buf; scratch->capacity=cap;
      }
      mem=scratch->data;
    } else {
      owned_mem=malloc(off);
      if(!owned_mem) { status=exr_fail(error,EXR_MEMORY,"Vector scanline allocation failed"); goto done; }
      mem=owned_mem;
    }
    if(!use_batch && height_rows<=SHORT_BAND_ROWS && (!control || (!control->cancelled && !control->progress)) &&
       exr_vector_work_fits(work,4*count))
      band=prepare_band(mem,o_cov,edges,count,top,(unsigned)height_rows);
    crossings=(crossing *)(mem+o_cross);
    active=(active_edge *)(mem+o_active);
    bucketed=(uint32_t *)(mem+o_bucket);
    starts=(uint32_t *)(mem+o_starts);
    coverage=(float *)(mem+o_cov);
    touched_bits=(uint64_t *)(mem+o_bits);
    opacity=write_mask ? (mem+o_opac) : NULL;
    spans=use_runs ? (clamped_span *)(mem+o_spans) : NULL;
    runs_a=use_runs ? (int32_t *)(mem+o_runs) : NULL;
    runs_b=use_runs ? runs_a+2*span_capacity : NULL;
  }
  memset(coverage,0,(size_t)row_width*sizeof(*coverage));
  memset(touched_bits,0,touched_words*sizeof(*touched_bits));

  if(!band) {
    memset(starts,0,(height_rows+1)*sizeof(*starts));
    for(i=0;i<count;i++) {
      const exr_vector_edge *edge=&edges[i];
      double minimum=edge->y0<edge->y1 ? edge->y0 : edge->y1,maximum=edge->y0<edge->y1 ? edge->y1 : edge->y0;
      size_t row=minimum<=top ? 0 : (size_t)minimum-(size_t)top;
      if(minimum<maximum && maximum>top && row<height_rows) starts[row+1]++;
    }
    for(i=0;i<height_rows;i++) starts[i+1]+=starts[i];
    for(i=0;i<count;i++) {
      const exr_vector_edge *edge=&edges[i];
      double minimum=edge->y0<edge->y1 ? edge->y0 : edge->y1,maximum=edge->y0<edge->y1 ? edge->y1 : edge->y0;
      size_t row=minimum<=top ? 0 : (size_t)minimum-(size_t)top;
      if(minimum<maximum && maximum>top && row<height_rows) bucketed[starts[row]++]=(uint32_t)i;
    }
  }
  /* starts[row] now ends bucket row; bucket row begins at starts[row-1]. */
  /* Coverage reuse probes the entire path for the next changed crossing.
     Restrict it to the bounded four-scan batch. The streaming path below
     only visits bucketed edges active on this row. */
  reuse_coverage=use_batch && write_mask && (!control || !control->cancelled);
  for(y=top;y<bottom;y++) {
    unsigned sample,x;
    int build_coverage,keep_coverage;
    size_t r=(size_t)(y-top),row_active_count;
    status=exr_control_cancel(control,error); if(status!=EXR_OK) goto done;
    if(band) {
      row_active_count=band->active[r];
    } else {
      /* Drop edges ending at or above y+0.125 and append new edges for row y.
         Preserve the surviving order so the per-sample crossing sorts stay
         close to their previous order. Equal crossings are summed as a group,
         so correctness does not depend on order. */
      double drop_y=y+0.125;
      size_t first=r ? starts[r-1] : 0,last=starts[r],kept=0;
      i=0;
      while(i<active_count) {
        if(active[i].max_y<=drop_y) { i++; continue; }
        size_t start=i;
        do { i++; } while(i<active_count && active[i].max_y>drop_y);
        size_t run=i-start;
        if(kept!=start) memmove(active+kept,active+start,run*sizeof(*active));
        kept+=run;
      }
      active_count=kept;
      for(size_t b=first;b<last;b++) {
        const exr_vector_edge *e=&edges[bucketed[b]];
        int upward=e->y1>e->y0;
        active[active_count++]=(active_edge){
          e->x0,e->y0,e->y1-e->y0,e->x1-e->x0,
          upward ? e->y0 : e->y1,upward ? e->y1 : e->y0,
          upward ? 1 : -1,0
        };
      }
      row_active_count=active_count;
    }
    build_coverage=y+.875>=stable_until || !exr_vector_work(work,stable_work);
    if(build_coverage) {
      size_t work_before=work->used;
      size_t span_count=0,ends[4]={0,0,0,0};
      int row_use_runs=use_runs,wide_seen=0;
      run_count=0; runs=runs_a;
      if(coverage_dirty) {
        for(size_t w=0;w<touched_words;w++) {
          uint64_t m=touched_bits[w];
          if(!m) continue;
          touched_bits[w]=0;
          while(m) {
            unsigned bit=ctz64(m); m&=m-1;
            size_t from=((w<<6)+bit)<<COVERAGE_SHIFT;
            size_t to=from+COVERAGE_BLOCK<row_width ? from+COVERAGE_BLOCK : row_width;
            memset(coverage+from,0,(to-from)*sizeof(*coverage));
          }
        }
        coverage_dirty=0;
      }
      /* Fast edge-major 4-sample crossing pass when safely below the work limit. */
      size_t max_row_work=4*(count+active_count*25+row_width);
      int batch_ok=use_batch && exr_vector_work_fits(work,max_row_work);
      if(batch_ok) {
        double s0=y+0.125,s1=y+0.375,s2=y+0.625,s3=y+0.875;
        crossing *c_arr[4]={crossings,crossings+active_count,crossings+2*active_count,crossings+3*active_count};
        size_t n_arr[4]={0,0,0,0};
        for(i=0;i<active_count;i++) {
          active_edge *e=&active[i];
          int w=e->winding;
          if(e->min_y<=s0 && e->max_y>s3) {
            if(e->dx==0.0) {
              double cx=e->x0;
              c_arr[0][n_arr[0]++]=(crossing){cx,w}; c_arr[1][n_arr[1]++]=(crossing){cx,w};
              c_arr[2][n_arr[2]++]=(crossing){cx,w}; c_arr[3][n_arr[3]++]=(crossing){cx,w};
            } else {
              double x0=e->x0,y0=e->y0,dy=e->dy,dx=e->dx;
              double cx0=x0+(s0-y0)/dy*dx,cx1=x0+(s1-y0)/dy*dx,cx2=x0+(s2-y0)/dy*dx,cx3=x0+(s3-y0)/dy*dx;
              c_arr[0][n_arr[0]++]=(crossing){cx0,w}; c_arr[1][n_arr[1]++]=(crossing){cx1,w};
              c_arr[2][n_arr[2]++]=(crossing){cx2,w}; c_arr[3][n_arr[3]++]=(crossing){cx3,w};
            }
          } else {
            double x0=e->x0,y0=e->y0,dy=e->dy,dx=e->dx,miny=e->min_y,maxy=e->max_y;
            if(s0>=miny && s0<maxy) { double cx=dx==0.0 ? x0 : x0+(s0-y0)/dy*dx; c_arr[0][n_arr[0]++]=(crossing){cx,w}; }
            if(s1>=miny && s1<maxy) { double cx=dx==0.0 ? x0 : x0+(s1-y0)/dy*dx; c_arr[1][n_arr[1]++]=(crossing){cx,w}; }
            if(s2>=miny && s2<maxy) { double cx=dx==0.0 ? x0 : x0+(s2-y0)/dy*dx; c_arr[2][n_arr[2]++]=(crossing){cx,w}; }
            if(s3>=miny && s3<maxy) { double cx=dx==0.0 ? x0 : x0+(s3-y0)/dy*dx; c_arr[3][n_arr[3]++]=(crossing){cx,w}; }
          }
        }
        for(sample=0;sample<4;sample++) {
          crossing *cs=c_arr[sample]; size_t n=n_arr[sample],at=0,levels=0; double previous=0; int winding=0;
          for(i=n;i>1;i=(i+1)/2) levels++;
          work->used+=count+n*(levels+1)+row_width;
          sort_crossings(cs,n);
          while(at<n) {
            double current=cs[at].x; int delta=0;
            if(winding) {
              clamped_span sp;
              if(clamp_span(left,row_width,previous,current,&sp)) {
                if(row_use_runs) {
                  if(!sample && !wide_seen && sp.first+1>=sp.last) accumulate_plain(coverage,touched_bits,&sp);
                  else { if(!sample && sp.first+1<sp.last) wide_seen=1; spans[span_count++]=sp; }
                } else accumulate_plain(coverage,touched_bits,&sp);
              }
            }
            do { delta+=rule==EXR_VECTOR_EVENODD ? 1 : cs[at].winding; at++; } while(at<n && cs[at].x==current);
            if(rule==EXR_VECTOR_EVENODD) winding=(winding+delta)&1; else winding+=delta;
            previous=current;
          }
          ends[sample]=span_count;
          if(!sample && !wide_seen) row_use_runs=0;
        }
      } else {
        for(sample=0;sample<4;sample++) {
          double previous=0; crossing *cs=crossings; size_t n=0,at=0,sorting=0,levels=0; int winding=0;
          /* Keep the batch charge on its low-budget fallback. Large
             streaming paths have already paid to bucket the full path. */
          if(!exr_vector_work(work,use_batch ? count : row_active_count)) goto limit;
          if(band) {
            size_t q=r*4+sample;
            size_t q0=q ? band->end[q-1] : 0,q1=band->end[q];
            n=q1-q0;
            cs=crossings+q0;
          } else {
            double scan=y+(sample+.5)/4;
            for(i=0;i<active_count;i++) {
              active_edge *e=&active[i];
              if(scan>=e->min_y && scan<e->max_y) {
                double cx=e->dx==0.0 ? e->x0 : e->x0+(scan-e->y0)/e->dy*e->dx;
                cs[n++]=(crossing){cx,e->winding};
              }
            }
          }
          for(i=n;i>1;i=(i+1)/2) levels++;
          sorting=n*(levels+1);
          if(!exr_vector_work(work,sorting) || !exr_vector_work(work,row_width)) goto limit;
          sort_crossings(cs,n);
          while(at<n) {
            double current=cs[at].x; int delta=0;
            if(winding) {
              clamped_span sp;
              if(clamp_span(left,row_width,previous,current,&sp)) {
                if(row_use_runs) {
                  if(!sample && !wide_seen && sp.first+1>=sp.last) accumulate_plain(coverage,touched_bits,&sp);
                  else { if(!sample && sp.first+1<sp.last) wide_seen=1; spans[span_count++]=sp; }
                } else accumulate_plain(coverage,touched_bits,&sp);
              }
            }
            do { delta+=rule==EXR_VECTOR_EVENODD ? 1 : cs[at].winding; at++; } while(at<n && cs[at].x==current);
            if(rule==EXR_VECTOR_EVENODD) winding=(winding+delta)&1; else winding+=delta;
            previous=current;
          }
          ends[sample]=span_count;
          if(!sample && !wide_seen) row_use_runs=0;
        }
      }
      if(row_use_runs && span_count) {
        size_t cursor=0;
        run_count=interior_runs(spans,ends,runs_a,runs_b,&runs);
        if(run_count) {
          /* On a tracked clip, the intersection is written once by the
             solid-run loop. No subpixel accumulation visits its interior.
             Keep the separate row write and crossing charges. */
          if(write_mask && solid_out) for(size_t k=0;k<run_count;k++)
            work->used-=4*(size_t)(runs[2*k+1]-runs[2*k]);
          for(sample=0,i=0;sample<4;sample++,cursor=0)
            for(;i<ends[sample];i++) accumulate_runs(coverage,touched_bits,&spans[i],runs,run_count,&cursor);
        } else {
          for(i=0;i<span_count;i++) accumulate_plain(coverage,touched_bits,&spans[i]);
        }
      }
      if(reuse_coverage) {
        int all_vertical=1;
        if(!has_vertical) all_vertical=(active_count==0);
        else for(i=0;i<active_count;i++) if(active[i].dx!=0.0) { all_vertical=0; break; }
        if(all_vertical) {
          double change=stable_crossings_until(edges,count,y+.125);
          stable_until=change>y+.875 ? change : -DBL_MAX;
          stable_work=work->used-work_before;
        } else {
          stable_until=-DBL_MAX;
        }
      }
    }
    if(!exr_vector_work(work,(size_t)row_width*((state ? 20+state->depth*4 : 0)+(mode==EXR_BLEND_NORMAL ? 1 : mode<EXR_BLEND_HUE ? 24 : 64)))) goto limit;
    keep_coverage=write_mask && stable_until>y+.875;
    if(keep_coverage) coverage_dirty=1;
    const exr_clip_mask *row_clip=clip;
    if(compact_clip_solid_row(clip,y) && left>=(int)clip->solid_rect[0] && right<=(int)clip->solid_rect[2]) row_clip=NULL;

    /* Clip masks paint opaque white into one channel. Keep the identical
       source-over arithmetic in a row loop without per-pixel paint dispatch. */
    if(write_mask) {
      unsigned char *target=bitmap->pixels+(size_t)y*bitmap->stride+left;
      const unsigned char *mask=row_clip ? exr_clip_row(row_clip,(size_t)y)+left : NULL;
      if(!keep_coverage && build_coverage) {
        /* Common non-stable row: consume coverage directly without packing into
           opacity[], skipping zero-coverage pixels and zeroing on consume. */
        if(!mask) {
          for(size_t w=0;w<touched_words;w++) {
            uint64_t m=touched_bits[w];
            if(!m) continue;
            touched_bits[w]=0;
            while(m) {
              unsigned bit=ctz64(m); m&=m-1;
              size_t from=((w<<6)+bit)<<COVERAGE_SHIFT;
              size_t to=from+COVERAGE_BLOCK<row_width ? from+COVERAGE_BLOCK : row_width;
              for(x=(unsigned)from;x<to;x++) {
                float cov=coverage[x];
                if(cov==0.0f) continue;
                coverage[x]=0.0f;
                unsigned alpha=cov>=4.0f ? 255u : (unsigned)(cov*255/4+.5);
                if(!alpha) continue;
                if(!target[x] || alpha==255u) target[x]=(unsigned char)alpha;
                else target[x]=(unsigned char)(target[x]+((255u-target[x])*alpha+127)/255);
              }
            }
          }
        } else {
          for(size_t w=0;w<touched_words;w++) {
            uint64_t m=touched_bits[w];
            if(!m) continue;
            touched_bits[w]=0;
            while(m) {
              unsigned bit=ctz64(m); m&=m-1;
              size_t from=((w<<6)+bit)<<COVERAGE_SHIFT;
              size_t to=from+COVERAGE_BLOCK<row_width ? from+COVERAGE_BLOCK : row_width;
              for(x=(unsigned)from;x<to;x++) {
                float cov=coverage[x];
                if(cov==0.0f) continue;
                coverage[x]=0.0f;
                unsigned alpha=cov>=4.0f ? 255u : (unsigned)(cov*255/4+.5);
                if(!alpha) continue;
                alpha=(alpha*mask[x]+127)/255;
                if(!alpha) continue;
                if(!target[x] || alpha==255u) target[x]=(unsigned char)alpha;
                else target[x]=(unsigned char)(target[x]+((255u-target[x])*alpha+127)/255);
              }
            }
          }
        }
      } else {
        /* Stable row: pack touched pixels into opacity[] once and keep bits/coverage. */
        for(size_t w=0;w<touched_words;w++) {
          uint64_t m=touched_bits[w];
          if(!m) continue;
          while(m) {
            unsigned bit=ctz64(m); m&=m-1;
            size_t from=((w<<6)+bit)<<COVERAGE_SHIFT;
            size_t to=from+COVERAGE_BLOCK<row_width ? from+COVERAGE_BLOCK : row_width;
            if(build_coverage) for(x=(unsigned)from;x<to;x++)
              opacity[x]=coverage[x]>=4.0f ? 255 : (unsigned char)(coverage[x]*255/4+.5);
            for(x=(unsigned)from;x<to;x++) {
              unsigned alpha=opacity[x];
              if(!alpha) continue;
              if(mask) { alpha=(alpha*mask[x]+127)/255; if(!alpha) continue; }
              if(!target[x] || alpha==255u) target[x]=(unsigned char)alpha;
              else target[x]=(unsigned char)(target[x]+((255u-target[x])*alpha+127)/255);
            }
          }
        }
      }
      /* Paint interior runs (opacity 255) and track the widest run for solid-clip elision. */
      if(run_count) {
        int best_l=0,best_r=0;
        for(i=0;i<run_count;i++) {
          int32_t r0=runs[2*i],r1=runs[2*i+1];
          if(r1-r0>best_r-best_l) { best_l=r0; best_r=r1; }
          if(!mask) {
            memset(target+r0,255,(size_t)(r1-r0));
          } else {
            for(int32_t px=r0;px<r1;px++) {
              unsigned alpha=mask[px];
              if(!alpha) continue;
              if(!target[px] || alpha==255u) target[px]=(unsigned char)alpha;
              else target[px]=(unsigned char)(target[px]+((255u-target[px])*alpha+127)/255);
            }
          }
        }
        if(solid_spans && best_r>best_l) record_solid_span(solid_spans,clip_solid,y,left+best_l,left+best_r);
      }
      continue;
    }

    if(!cmyk && !state && mode==EXR_BLEND_NORMAL && bitmap->channels==4 && (color&255)==255) {
      unsigned r=color>>24,g=(color>>16)&255,b=(color>>8)&255;
      const unsigned char rgba[4]={(unsigned char)r,(unsigned char)g,(unsigned char)b,255};
      uint32_t packed; memcpy(&packed,rgba,4);
      unsigned char *row_dst=bitmap->pixels+(size_t)y*bitmap->stride+(size_t)left*4;
      if(!row_clip) {
        for(size_t w=0;w<touched_words;w++) {
          uint64_t m=touched_bits[w];
          if(!m) continue;
          touched_bits[w]=0;
          while(m) {
            unsigned bit=ctz64(m); m&=m-1;
            size_t from=((w<<6)+bit)<<COVERAGE_SHIFT;
            size_t to=from+COVERAGE_BLOCK<row_width ? from+COVERAGE_BLOCK : row_width;
            for(x=(unsigned)from;x<to;x++) {
              float cov=coverage[x];
              if(cov==0.0f) continue;
              coverage[x]=0.0f;
              unsigned alpha=cov>=4.0f ? 255u : (unsigned)(cov*255/4+.5);
              if(!alpha) continue;
              unsigned char *p=row_dst+(size_t)x*4;
              if(alpha==255u) { memcpy(p,&packed,4); }
              else if(p[3]==255u) {
                unsigned inv=255u-alpha;
                p[0]=(unsigned char)((p[0]*inv+r*alpha+127)/255);
                p[1]=(unsigned char)((p[1]*inv+g*alpha+127)/255);
                p[2]=(unsigned char)((p[2]*inv+b*alpha+127)/255);
              } else exr_pixel(bitmap,left+(int)x,y,color,alpha);
            }
          }
        }
      } else {
        const unsigned char *clip_row=exr_clip_row(row_clip,(size_t)y)+(unsigned)left;
        for(size_t w=0;w<touched_words;w++) {
          uint64_t m=touched_bits[w];
          if(!m) continue;
          touched_bits[w]=0;
          while(m) {
            unsigned bit=ctz64(m); m&=m-1;
            size_t from=((w<<6)+bit)<<COVERAGE_SHIFT;
            size_t to=from+COVERAGE_BLOCK<row_width ? from+COVERAGE_BLOCK : row_width;
            for(x=(unsigned)from;x<to;x++) {
              float cov=coverage[x];
              if(cov==0.0f) continue;
              coverage[x]=0.0f;
              unsigned cm=clip_row[x];
              if(!cm) continue;
              unsigned alpha=cov>=4.0f ? 255u : (unsigned)(cov*255/4+.5);
              if(cm!=255u) alpha=(alpha*cm+127)/255;
              if(!alpha) continue;
              unsigned char *p=row_dst+(size_t)x*4;
              if(alpha==255u) { memcpy(p,&packed,4); }
              else if(p[3]==255u) {
                unsigned inv=255u-alpha;
                p[0]=(unsigned char)((p[0]*inv+r*alpha+127)/255);
                p[1]=(unsigned char)((p[1]*inv+g*alpha+127)/255);
                p[2]=(unsigned char)((p[2]*inv+b*alpha+127)/255);
              } else exr_pixel(bitmap,left+(int)x,y,color,alpha);
            }
          }
        }
      }
    } else {
      const unsigned char *clip_row=row_clip ? exr_clip_row(row_clip,(size_t)y)+(unsigned)left : NULL;
      for(size_t w=0;w<touched_words;w++) {
        uint64_t m=touched_bits[w];
        if(!m) continue;
        touched_bits[w]=0;
        while(m) {
          unsigned bit=ctz64(m); m&=m-1;
          size_t from=((w<<6)+bit)<<COVERAGE_SHIFT;
          size_t to=from+COVERAGE_BLOCK<row_width ? from+COVERAGE_BLOCK : row_width;
          for(x=(unsigned)from;x<to;x++) {
            float cov=coverage[x];
            if(cov==0.0f) continue;
            coverage[x]=0.0f;
            /* Coverage is nonnegative: truncation after adding .5 equals floor. */
            unsigned alpha=cov>=4.0f ? 255u : (unsigned)(cov*255/4+.5);
            if(clip_row) alpha=(alpha*clip_row[x]+127)/255;
            if(alpha) {
              if(cmyk) exr_pixel_composite_cmyk(bitmap,left+(int)x,y,cmyk,cmyk_alpha,alpha,mode,state);
              else if(state) exr_pixel_composite(bitmap,left+(int)x,y,color,alpha,mode,state);
              else if(mode==EXR_BLEND_NORMAL) exr_pixel(bitmap,left+(int)x,y,color,alpha);
              else exr_pixel_blend(bitmap,left+(int)x,y,color,alpha,mode);
            }
          }
        }
      }
    }
    /* Run pixels kept coverage 0 above; each is painted once at alpha 255. */
    for(i=0;i<run_count;i++) rectangle_span(bitmap,left+runs[2*i],left+runs[2*i+1],y,255,color,cmyk,cmyk_alpha,row_clip,mode,state);
  }
  status=exr_fail(error,EXR_OK,""); goto done;
limit:
  status=exr_fail(error,EXR_LIMIT,"Vector raster work budget exceeded");
done:
  free(owned_mem); return status;
}

/* An explicit close after tracing a box adds a fifth, empty edge.
   Only two full-height vertical crossings contribute to the small fill.
   Do not use axis_rectangle here: near-vertical lines must stay distinct. */
static int tiny_box_edges(const exr_vector_edge *edges,const double bounds[4]) {
  unsigned seen=0;
  for(unsigned i=0;i<5;i++) {
    const exr_vector_edge *e=edges+i;
    if(e->y0==e->y1) continue;
    if(e->x0!=e->x1 || !((e->y0==bounds[1] && e->y1==bounds[3]) ||
                          (e->y1==bounds[1] && e->y0==bounds[3]))) return 0;
    unsigned side=e->x0==bounds[0] ? 1u : e->x0==bounds[2] ? 2u : 0;
    if(!side || (seen&side)) return 0;
    seen|=side;
  }
  return seen==3;
}
int exr_vector_fill_small_direct(exr_bitmap *bitmap,const exr_vector_edge *edges,size_t count,
                                 const double bounds[4],uint32_t color,exr_raster_work *work,
                                 const exr_control *control,exr_error *error,exr_status *status) {
  if(!exr_vector_work(work,count)) {
    *status=exr_fail(error,EXR_LIMIT,"Vector raster work budget exceeded");
    return 1;
  }
  double left_bound=bounds[0],low=bounds[1],right_bound=bounds[2],high=bounds[3];
  if(high<=0 || low>=bitmap->height || low>=high || right_bound<=0 || left_bound>=bitmap->width || left_bound>=right_bound) {
    *status=exr_fail(error,EXR_OK,"");
    return 1;
  }
  int top=low>0 ? (int)low : 0;
  int left=left_bound>0 ? (int)left_bound : 0;
  int bottom=high>=bitmap->height ? (int)bitmap->height : (int)high+((int)high<high);
  int right=right_bound>=bitmap->width ? (int)bitmap->width : (int)right_bound+((int)right_bound<right_bound);
  /* Keep quarter-row sampling, float additions and the small-fill work
     check even when there are only one or two punctuation pixels. */
  unsigned w=(unsigned)(right-left),h=(unsigned)(bottom-top);
  if(count==5 && w<=2 && h<=2 && (!control || !control->cancelled) && tiny_box_edges(edges,bounds)) {
    size_t row_work=4*count+w*5;
    clamped_span span;
    if(exr_vector_work_fits(work,h*(row_work+4*32)) && clamp_span(left,w,left_bound,right_bound,&span)) {
      unsigned start=first_sample(low,top,4*h),end=first_sample(high,top,4*h);
      for(unsigned row=0;row<h;row++) {
        unsigned a=row*4,b=a+4;
        if(a<start) a=start;
        if(b>end) b=end;
        work->used+=row_work;
        if(a>=b) continue;
        work->used+=(b-a)*4;
        float coverage[2]={0};
        for(;a<b;a++) {
          coverage[0]+=span.c_first;
          coverage[1]+=span.c_last;
        }
        put_small_row(bitmap,left,top+(int)row,w,color,NULL,coverage);
      }
      *status=exr_fail(error,EXR_OK,"");
      return 1;
    }
  }
  if(EXR_SMALL_FILL(bitmap,edges,count,left,top,w,h,color,NULL,work,control,error,status))
    return 1;
  work->used-=count;
  return 0;
}
exr_status exr_vector_fill_blend_ex(exr_bitmap *bitmap,const exr_vector_edge *edges,size_t count,
  exr_vector_rule rule,uint32_t color,const double *cmyk,double cmyk_alpha,const exr_clip_mask *clip,
  exr_blend_mode mode,exr_composite_state *state,exr_vector_scratch *scratch,
  exr_solid_out *solid_out,const exr_solid_clip *clip_solid,
  exr_raster_work *work,const exr_control *control,exr_error *error) {
  return fill_blend(bitmap,edges,count,rule,color,cmyk,cmyk_alpha,clip,mode,state,scratch,solid_out,clip_solid,work,control,error);
}
exr_status exr_vector_fill_blend(exr_bitmap *bitmap,const exr_vector_edge *edges,size_t count,
                            exr_vector_rule rule,uint32_t color,const exr_clip_mask *clip,exr_blend_mode mode,exr_composite_state *state,
                            exr_raster_work *work,const exr_control *control,exr_error *error) {
  return fill_blend(bitmap,edges,count,rule,color,NULL,0,clip,mode,state,NULL,NULL,NULL,work,control,error);
}
exr_status exr_vector_fill_blend_cmyk(exr_bitmap *bitmap,const exr_vector_edge *edges,size_t count,
                            exr_vector_rule rule,const double cmyk[4],double alpha,const exr_clip_mask *clip,exr_blend_mode mode,
                            exr_composite_state *state,exr_raster_work *work,const exr_control *control,exr_error *error) {
  return fill_blend(bitmap,edges,count,rule,0,cmyk,alpha,clip,mode,state,NULL,NULL,NULL,work,control,error);
}
exr_status exr_vector_fill(exr_bitmap *bitmap,const exr_vector_edge *edges,size_t count,
  exr_vector_rule rule,uint32_t color,const exr_bitmap *clip,exr_raster_work *work,const exr_control *control,exr_error *error) {
  return exr_vector_fill_blend(bitmap,edges,count,rule,color,clip ? &(exr_clip_mask){.bitmap=*clip} : NULL,EXR_BLEND_NORMAL,NULL,work,control,error);
}
