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
typedef struct { double x0,y0,dy,dx,min_y,max_y,x_est; int winding,pad; } active_edge;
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
static void sort_crossings(crossing *crossings,size_t n) {
  /* The active list often retains the previous subpixel order.
     Insertion usually moves only a few entries. Fall through to the
     bounded heap if there are many new edges or intersections. */
  size_t moves=0;
  for(size_t i=1;i<n;i++) {
    if(crossings[i-1].x<=crossings[i].x) continue;
    crossing next=crossings[i];size_t j=i;
    do { crossings[j]=crossings[j-1];j--; } while(j && next.x<crossings[j-1].x);
    crossings[j]=next;
    moves+=i-j;
    if(n>64 && moves>n*4) {
      for(size_t k=n/2;k>0;k--) sift_crossing(crossings,n,k-1,crossings[k-1]);
      while(n>1) {
        crossing tail=crossings[--n];
        crossings[n]=crossings[0];
        sift_crossing(crossings,n,0,tail);
      }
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

#ifdef EXR_SPAN_SSE2
/* Clip [a,b) against each pixel in double precision. Partial endpoints
   are rounded to float once before adding to coverage, as in clamp_span. */
static inline __m128 cover_four(__m128 sum,int left,double a,double b) {
  __m128d l=_mm_set1_pd(a),r=_mm_set1_pd(b);
  __m128d low=_mm_set_pd(left+1,left),high=_mm_set_pd(left+2,left+1);
  __m128d v=_mm_sub_pd(_mm_min_pd(r,high),_mm_max_pd(l,low));
  low=_mm_add_pd(low,_mm_set1_pd(2));
  high=_mm_add_pd(high,_mm_set1_pd(2));
  __m128d w=_mm_sub_pd(_mm_min_pd(r,high),_mm_max_pd(l,low));
  __m128 values=_mm_movelh_ps(_mm_cvtpd_ps(v),_mm_cvtpd_ps(w));
  return _mm_add_ps(sum,_mm_max_ps(values,_mm_setzero_ps()));
}
#endif
typedef struct {
  float coverage[32];
#ifdef EXR_SPAN_SSE2
  /* Narrow fills accumulate four lanes at a time. Only materialize
     the active blocks when all quarter-row spans have been added. */
  __m128 first4,last4;
#endif
} small_row;
static inline void small_span(small_row *row,int left,unsigned width,double a,double b) {
#ifdef EXR_SPAN_SSE2
  if(width<=8) {
    row->first4=cover_four(row->first4,left,a,b);
    if(width>4) row->last4=cover_four(row->last4,left+4,a,b);
    return;
  }
#endif
  float *coverage=row->coverage;
  clamped_span span;
  if(!clamp_span(left,width,a,b,&span)) return;
  coverage[span.first]+=span.c_first;
  for(int k=span.first+1;k<span.last;k++) coverage[k]+=1;
  if(span.first!=span.last) coverage[span.last]+=span.c_last;
}
static inline void put_small_row(exr_bitmap *bitmap,int left,int row,unsigned width,
                                 uint32_t color,exr_composite_state *state,const float *coverage) {
  unsigned char fill_rgba[4]={(unsigned char)(color>>24),(unsigned char)(color>>16),(unsigned char)(color>>8),0};
  unsigned char *dst=bitmap->pixels+(size_t)row*bitmap->stride+4*left;
#ifdef EXR_SPAN_SSE2
  if(!state && color==255) {
    /* On solid white, opaque black reduces all channels by coverage.
       On transparent black, only alpha changes. Leave mixed backdrops
       and incomplete blocks to the ordinary source-over loop. */
    __m128i zero=_mm_setzero_si128(),white=_mm_set1_epi32(-1);
    __m128 half=_mm_set1_ps(.5f);
    while(width>=4) {
      __m128i old=_mm_loadu_si128((const __m128i *)dst);
      __m128i light=_mm_cmpeq_epi32(old,white);
      if(_mm_movemask_epi8(_mm_or_si128(light,_mm_cmpeq_epi32(old,zero)))!=65535) break;
      __m128 v=_mm_mul_ps(_mm_loadu_ps(coverage),_mm_set1_ps(63.75f));
      v=_mm_and_ps(_mm_cmpge_ps(v,half),_mm_min_ps(v,_mm_set1_ps(255.f)));
      __m128i a=_mm_cvttps_epi32(_mm_add_ps(v,half));
      __m128i rgb=_mm_or_si128(a,_mm_or_si128(_mm_slli_epi32(a,8),_mm_slli_epi32(a,16)));
      __m128i pixel=_mm_or_si128(_mm_andnot_si128(rgb,light),
                                _mm_andnot_si128(light,_mm_slli_epi32(a,24)));
      _mm_storeu_si128((__m128i *)dst,pixel);
      dst+=16;coverage+=4;left+=4;width-=4;
    }
  }
#endif
  for(unsigned x=0;x<width;x++) if(coverage[x]>0) {
#if defined(FLT_EVAL_METHOD) && FLT_EVAL_METHOD == 0
    /* Multiplication by 255 and scaling by 1/4 round once in float.
       Values just below 0.5 must not round up when adding 0.5f. */
    float value=coverage[x]*63.75f;
    unsigned a=value<.5f ? 0 : value>=255 ? 255 : (unsigned)(value+.5f);
#else
    /* On extended-precision targets an assignment to float here
       could move a value across a half-byte rounding boundary. */
    unsigned a=coverage[x]>=4 ? 255 : (unsigned)(coverage[x]*255/4+.5);
#endif
    if(!a) continue;
    unsigned char *p=dst+4*x;
    if(state) {
      exr_pixel_composite(bitmap,left+(int)x,row,color,a,EXR_BLEND_NORMAL,state);
    } else if(!p[3] || a==255) {
      fill_rgba[3]=(unsigned char)a;
      memcpy(p,fill_rgba,4);
    } else if(color==255) {
      uint32_t back;
      memcpy(&back,p,sizeof(back));
      if(back==UINT32_MAX) memset(p,255-a,3);
      else exr_pixel(bitmap,left+(int)x,row,color,a);
    } else exr_pixel(bitmap,left+(int)x,row,color,a);
  }
}
/* Only opaque sources with normal blending reach this path.
   Gather glyph crossings before touching the bitmap. A dense line
   falls back without charging work or painting a partial glyph. */
static int small_fill(exr_bitmap *bitmap,const exr_vector_edge *edges,size_t count,
                      int left,int top,unsigned width,unsigned height,uint32_t color,exr_composite_state *state,
                      exr_raster_work *work,const exr_control *control,exr_error *error,
                      exr_status *status) {
  enum { ROWS=24, COLS=32, MAX_HITS=8 };
  static const unsigned char costs[MAX_HITS+1]={0,1,4,9,12,20,24,28,32};
  /* Separate the signs from the coordinates to avoid crossing padding.
     Single strokes need only their two endpoints, in either order. */
  double hits[ROWS*4][MAX_HITS];
  signed char signs[ROWS*4][MAX_HITS];
  unsigned char sizes[ROWS*4]={0};
  /* Four sample rows plus the regular fill_blend composition charge. */
  size_t row_work=4*count+(size_t)width*(5+(state ? 20+state->depth*4 : 0));
  if(width>COLS || height>ROWS || count>128 ||
     !exr_vector_work_fits(work,height*(row_work+4*costs[MAX_HITS]))) return 0;
  for(size_t i=0;i<count;i++) {
    const exr_vector_edge *edge=edges+i;
    double dy=edge->y1-edge->y0,dx=edge->x1-edge->x0;
    if(!dy) continue;
    /* Coordinates were bounded by 1e7 in fill_blend. Truncation already
       rounds negative values up and leaves integral endpoints unchanged. */
    int first,end;
#ifdef EXR_SPAN_SSE2
    /* Convert both endpoints to quarter rows. Correct truncation
       independently in each lane, including negative coordinates. */
    __m128d y=_mm_set_pd(edge->y1,edge->y0);
    __m128d limits=_mm_sub_pd(_mm_mul_pd(y,_mm_set1_pd(4)),_mm_set1_pd(.5));
    __m128i trunc=_mm_cvttpd_epi32(limits);
    __m128d inc=_mm_cmplt_pd(_mm_cvtepi32_pd(trunc),limits);
    __m128i rounded=_mm_sub_epi32(trunc,_mm_shuffle_epi32(_mm_castpd_si128(inc),_MM_SHUFFLE(2,0,2,0)));
    __m128i index=_mm_sub_epi32(rounded,_mm_set1_epi32(4*top));
    int u=_mm_cvtsi128_si32(index),v=_mm_cvtsi128_si32(_mm_srli_si128(index,4));
    first=u<v ? u : v;
    end=u<v ? v : u;
#else
    double lo=(dy>0 ? edge->y0 : edge->y1)*4-.5;
    double hi=(dy>0 ? edge->y1 : edge->y0)*4-.5;
    first=(int)lo+((int)lo<lo)-4*top;
    end=(int)hi+((int)hi<hi)-4*top;
#endif
    if(first<0) first=0;
    if(end>(int)height*4) end=(int)height*4;
    if(first>=end) continue;
    signed char sign=dy>0 ? 1 : -1;
    if(dx==0) {
      for(int line=first;line<end;line++) {
        unsigned j=sizes[line];
        if(j==MAX_HITS) return 0;
        hits[line][j]=edge->x0;signs[line][j]=sign;
        sizes[line]++;
      }
      continue;
    }
#if defined(EXR_SPAN_SSE2) && !defined(__FMA__) && !defined(__FMA4__) && \
    !defined(_M_FP_FAST) && !defined(__FAST_MATH__) && !defined(__AVX2__)
    /* Quarter-row heights are exact. Compute two intersections in the
       same subtract, divide, multiply, add order as a scalar line. */
    for(;first+1<end;first+=2) {
      unsigned j=sizes[first],k=sizes[first+1];
      if(j==MAX_HITS || k==MAX_HITS) return 0;
      double y=top+.125+first*.25;
      __m128d scan=_mm_set_pd(y+.25,y);
      __m128d q=_mm_div_pd(_mm_sub_pd(scan,_mm_set1_pd(edge->y0)),_mm_set1_pd(dy));
      __m128d v=_mm_add_pd(_mm_set1_pd(edge->x0),_mm_mul_pd(q,_mm_set1_pd(dx)));
      _mm_storel_pd(&hits[first][j],v);
      _mm_storeh_pd(&hits[first+1][k],v);
      signs[first][j]=signs[first+1][k]=sign;
      sizes[first]++;sizes[first+1]++;
    }
#endif
    for(int line=first;line<end;line++) {
      unsigned j=sizes[line];
      if(j==MAX_HITS) return 0;
      double scan=top+.125+line*.25;
      hits[line][j]=edge->x0+(scan-edge->y0)/dy*dx;
      signs[line][j]=sign;
      sizes[line]++;
    }
  }
  for(unsigned y=0;y<height;y++) {
    if(control && control->cancelled) {
      *status=exr_control_cancel(control,error);if(*status!=EXR_OK) return 1;
    }
    const unsigned char *ns=sizes+4*y;
    work->used+=row_work+costs[ns[0]]+costs[ns[1]]+costs[ns[2]]+costs[ns[3]];
    if((ns[0]|ns[1]|ns[2]|ns[3])<2) continue;
    small_row current;
#ifdef EXR_SPAN_SSE2
    if(width<=8) current.first4=current.last4=_mm_setzero_ps();
    else
#endif
      memset(current.coverage,0,sizeof(current.coverage));
    for(unsigned line=y*4;line<y*4+4;line++) {
      double *row=hits[line];
      signed char *sign=signs[line];
      unsigned n=sizes[line];
      int winding=0;
      if(n<2) continue;
      if(n==2) {
        /* Either initial sign produces nonzero winding for the sole span. */
        double a=row[0],b=row[1];
        small_span(&current,left,width,a<b ? a : b,a<b ? b : a);
        continue;
      }
      if(n==4) {
        /* Two strokes have three intervals after sorting. An odd
           number of signed crossings always leaves nonzero winding.
           Only the middle interval depends on the first pair of signs. */
        double a=row[0],b=row[1],c=row[2],d=row[3];
        double l0=a<b ? a : b,h0=a<b ? b : a,l1=c<d ? c : d,h1=c<d ? d : c;
        double l=l0<l1 ? l0 : l1,r=h0>h1 ? h0 : h1;
        double m=l0<l1 ? l1 : l0,t=h0>h1 ? h1 : h0;
        double u=m<t ? m : t,v=m<t ? t : m;
        int span=h0<=l1 ? sign[0]==sign[1] : h1<=l0 ? sign[2]==sign[3] :
                 sign[a>b]==sign[2+(c>d)];
        small_span(&current,left,width,l,u);
        if(span) small_span(&current,left,width,u,v);
        small_span(&current,left,width,v,r);
        continue;
      }
      for(unsigned i=1;i<n;i++) {
        double x=row[i];signed char direction=sign[i];unsigned j=i;
        while(j && x<row[j-1]) { row[j]=row[j-1];sign[j]=sign[j-1];j--; }
        row[j]=x;sign[j]=direction;
      }
      for(unsigned j=0;j+1<n;j++) {
        winding+=sign[j];
        if(winding) small_span(&current,left,width,row[j],row[j+1]);
      }
    }
#ifdef EXR_SPAN_SSE2
    if(width<=8) {
      _mm_storeu_ps(current.coverage,current.first4);
      _mm_storeu_ps(current.coverage+4,current.last4);
    }
#endif
    put_small_row(bitmap,left,top+(int)y,width,color,state,current.coverage);
  }
  *status=exr_fail(error,EXR_OK,"");return 1;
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

  if(!clip && !cmyk && bitmap->channels==4 && (color&255)==255 &&
     mode==EXR_BLEND_NORMAL && rule==EXR_VECTOR_NONZERO &&
     small_fill(bitmap,edges,count,left,top,row_width,(unsigned)height_rows,color,state,work,control,error,&status))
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
  /* starts[row] now ends bucket row; bucket row begins at starts[row-1]. */
  /* Coverage reuse probes the entire path for the next changed crossing.
     Restrict it to the bounded four-scan batch. The streaming path below
     only visits bucketed edges active on this row. */
  reuse_coverage=use_batch && write_mask && (!control || !control->cancelled);
  for(y=top;y<bottom;y++) {
    unsigned sample,x;
    int build_coverage,keep_coverage;
    status=exr_control_cancel(control,error); if(status!=EXR_OK) goto done;
    {
      /* Drop edges ending at or above y+0.125, append new edges for row y, and
         maintain active edges roughly in x order so per-sample crossing sorts
         run in near-linear time. Equal crossings are summed as a group, so
         active-list order does not affect results. */
      double drop_y=y+0.125;
      size_t r=(size_t)(y-top),first=r ? starts[r-1] : 0,last=starts[r],kept=0;
      for(i=0;i<active_count;i++) {
        if(active[i].max_y>drop_y) {
          if(kept!=i) active[kept]=active[i];
          kept++;
        }
      }
      active_count=kept;
      for(size_t b=first;b<last;b++) {
        const exr_vector_edge *e=&edges[bucketed[b]];
        int upward=e->y1>e->y0;
        active[active_count++]=(active_edge){
          e->x0,e->y0,e->y1-e->y0,e->x1-e->x0,
          upward ? e->y0 : e->y1,upward ? e->y1 : e->y0,
          upward ? e->x0 : e->x1,upward ? 1 : -1,0
        };
      }
      if(active_count>2 && active_count<=256) {
        size_t moves=0;
        for(i=1;i<active_count;i++) {
          if(active[i].x_est<active[i-1].x_est) {
            active_edge tmp=active[i]; size_t j=i;
            do { active[j]=active[j-1]; j--; } while(j && tmp.x_est<active[j-1].x_est);
            active[j]=tmp;
            moves+=i-j;
            if(moves>active_count*6) break;
          }
        }
      }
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
              e->x_est=cx3;
            }
          } else {
            double x0=e->x0,y0=e->y0,dy=e->dy,dx=e->dx,miny=e->min_y,maxy=e->max_y,last_x=e->x_est;
            if(s0>=miny && s0<maxy) { last_x=dx==0.0 ? x0 : x0+(s0-y0)/dy*dx; c_arr[0][n_arr[0]++]=(crossing){last_x,w}; }
            if(s1>=miny && s1<maxy) { last_x=dx==0.0 ? x0 : x0+(s1-y0)/dy*dx; c_arr[1][n_arr[1]++]=(crossing){last_x,w}; }
            if(s2>=miny && s2<maxy) { last_x=dx==0.0 ? x0 : x0+(s2-y0)/dy*dx; c_arr[2][n_arr[2]++]=(crossing){last_x,w}; }
            if(s3>=miny && s3<maxy) { last_x=dx==0.0 ? x0 : x0+(s3-y0)/dy*dx; c_arr[3][n_arr[3]++]=(crossing){last_x,w}; }
            e->x_est=last_x;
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
          double scan=y+(sample+.5)/4,previous=0; size_t n=0,at=0,sorting=0,levels=0; int winding=0;
          /* Keep the batch charge on its low-budget fallback. Large
             streaming paths have already paid to bucket the full path. */
          if(!exr_vector_work(work,use_batch ? count : active_count)) goto limit;
          for(i=0;i<active_count;i++) {
            active_edge *e=&active[i];
            if(scan>=e->min_y && scan<e->max_y) {
              double cx=e->dx==0.0 ? e->x0 : e->x0+(scan-e->y0)/e->dy*e->dx;
              crossings[n++]=(crossing){cx,e->winding};
              e->x_est=cx;
            }
          }
          for(i=n;i>1;i=(i+1)/2) levels++;
          sorting=n*(levels+1);
          if(!exr_vector_work(work,sorting) || !exr_vector_work(work,row_width)) goto limit;
          sort_crossings(crossings,n);
          while(at<n) {
            double current=crossings[at].x; int delta=0;
            if(winding) {
              clamped_span sp;
              if(clamp_span(left,row_width,previous,current,&sp)) {
                if(row_use_runs) {
                  if(!sample && !wide_seen && sp.first+1>=sp.last) accumulate_plain(coverage,touched_bits,&sp);
                  else { if(!sample && sp.first+1<sp.last) wide_seen=1; spans[span_count++]=sp; }
                } else accumulate_plain(coverage,touched_bits,&sp);
              }
            }
            do { delta+=rule==EXR_VECTOR_EVENODD ? 1 : crossings[at].winding; at++; } while(at<n && crossings[at].x==current);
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
