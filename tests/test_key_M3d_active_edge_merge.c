/* SPDX-License-Identifier: MIT */
/* Cache-key sensitivity test for M3d (#270 active-list edge merge order,
   src/vector.c:269: active[a] < bucketed[b]).
   The documented invariant in src/vector.c:235-237 and :260-261 is:
     "Drop edges that end above this row, then merge the row's new edges
      by edge index so crossings keep the full scan's order."
   Because fill_blend immediately sorts crossings by x before summing equal-x
   windings, edge-index order is invisible in the final pixels alone. Following
   test_docx_edit_alloc.c's white-box pattern, this test includes src/vector.c
   and interposes qsort() to observe crossings[0..n-1] at the exact boundary
   before sorting, asserting that every scanline with >64 active crossings
   emits crossings in exact ascending edge-index order across interleaved
   merges and edge retirements. */
#include "vector_internal.h"
#include "pixels_internal.h"
#include <float.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void m3d_observe_qsort(void *base,size_t nmemb,size_t size,
                              int (*compar)(const void *,const void *));

#define qsort m3d_observe_qsort
#include "../src/vector.c"
#undef qsort

static exr_error error;
static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"M3d FAIL line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)

enum { M3D_W = 112, M3D_H = 6, M3D_PAIRS = 48, M3D_RETIRE_PAIRS = 4, M3D_EDGES = (M3D_PAIRS + M3D_RETIRE_PAIRS) * 2 };

/* Deterministic scanline sequence where active crossings exceed 64:
   - Row 1 samples 0,1 (scan 1.125, 1.375): 32 (y>=0) + 32 (y>=1) + 8 (retiring at 1.5) = 72 > 64.
   - Row 1 samples 2,3 (scan 1.625, 1.875): 64 (uses insertion sort, not qsort).
   - Rows 2,3,4 all 4 samples: 96 (all 48 main pairs active; 8 retiring dropped) > 64. */
static const double m3d_expected_scans[14]={
  1.125, 1.375,
  2.125, 2.375, 2.625, 2.875,
  3.125, 3.375, 3.625, 3.875,
  4.125, 4.375, 4.625, 4.875
};

static const exr_vector_edge *m3d_edges_ref;
static size_t m3d_edge_count_ref;
static size_t m3d_qsort_calls;
static size_t m3d_order_mismatches;
static int m3d_first_mismatch_logged;

static void m3d_observe_qsort(void *base,size_t nmemb,size_t size,
                              int (*compar)(const void *,const void *)) {
  if(m3d_edges_ref && size==sizeof(crossing)) {
    const crossing *got=(const crossing *)base;
    crossing expected[M3D_EDGES];
    size_t exp_n=0;
    CHECK(m3d_qsort_calls < sizeof(m3d_expected_scans)/sizeof(*m3d_expected_scans));
    {
      double scan=m3d_expected_scans[m3d_qsort_calls];
      /* Documented full-scan order: test edges[0..count-1] in ascending index order. */
      for(size_t i=0;i<m3d_edge_count_ref;i++) {
        const exr_vector_edge *e=&m3d_edges_ref[i];
        int upward=e->y1>e->y0;
        double minimum=upward ? e->y0 : e->y1,maximum=upward ? e->y1 : e->y0;
        if(scan>=minimum && scan<maximum)
          expected[exp_n++]=(crossing){e->x0+(scan-e->y0)/(e->y1-e->y0)*(e->x1-e->x0),upward ? 1 : -1};
      }
      CHECK(nmemb==exp_n);
      for(size_t i=0;i<exp_n;i++) {
        if(got[i].x!=expected[i].x || got[i].winding!=expected[i].winding) {
          m3d_order_mismatches++;
          if(!m3d_first_mismatch_logged) {
            m3d_first_mismatch_logged=1;
            fprintf(stderr,"M3d FAIL active-list merge order mismatch at qsort call #%zu (scan=%.3f, crossing index %zu/%zu): "
                           "got (x=%.6f, w=%d) expected full-scan order (x=%.6f, w=%d)\n",
                    m3d_qsort_calls,scan,i,exp_n,got[i].x,got[i].winding,expected[i].x,expected[i].winding);
          }
          break;
        }
      }
      m3d_qsort_calls++;
    }
  }
  qsort(base,nmemb,size,compar);
}

/* Independent all-edge scanline oracle to verify rendered pixels and work too. */
static void m3d_reference_fill(exr_bitmap *bitmap,const exr_vector_edge *edges,size_t count,
                               exr_vector_rule rule,uint32_t color,size_t *work) {
  crossing crossings[M3D_EDGES];
  float coverage[M3D_W];
  double low=DBL_MAX,high=-DBL_MAX,left_bound=DBL_MAX,right_bound=-DBL_MAX;
  int top,bottom,left,right;
  uint32_t row_width;
  for(size_t i=0;i<count;i++) {
    left_bound=fmin(left_bound,fmin(edges[i].x0,edges[i].x1));
    right_bound=fmax(right_bound,fmax(edges[i].x0,edges[i].x1));
    if(edges[i].y0!=edges[i].y1) {
      low=fmin(low,fmin(edges[i].y0,edges[i].y1));
      high=fmax(high,fmax(edges[i].y0,edges[i].y1));
    }
  }
  top=(int)fmax(0,floor(low)); bottom=(int)fmin(bitmap->height,ceil(high));
  left=(int)fmax(0,floor(left_bound)); right=(int)fmin(bitmap->width,ceil(right_bound));
  row_width=(uint32_t)(right-left);
  *work+=count;
  for(int y=top;y<bottom;y++) {
    memset(coverage,0,row_width*sizeof(*coverage));
    for(unsigned s=0;s<4;s++) {
      double scan=y+(s+.5)/4.,previous=0;
      size_t n=0,at=0,levels=0;
      int winding=0;
      *work+=count;
      for(size_t i=0;i<count;i++) {
        const exr_vector_edge *e=&edges[i];
        int upward=e->y1>e->y0;
        double minimum=upward ? e->y0 : e->y1,maximum=upward ? e->y1 : e->y0;
        if(scan>=minimum && scan<maximum)
          crossings[n++]=(crossing){e->x0+(scan-e->y0)/(e->y1-e->y0)*(e->x1-e->x0),upward ? 1 : -1};
      }
      for(size_t i=n;i>1;i=(i+1)/2) levels++;
      *work+=n*(levels+1)+row_width;
      qsort(crossings,n,sizeof(*crossings),compare_crossing);
      while(at<n) {
        double current=crossings[at].x;
        int delta=0;
        if(winding) {
          double l=previous<left ? left : previous,r=current>right ? right : current;
          if(r>l) {
            int first=(int)l,last=(int)r;
            if(r==last) last--;
            if(first==last) coverage[first-left]+=(float)(r-l);
            else {
              coverage[first-left]+=(float)(first+1-l);
              for(int x=first+1;x<last;x++) coverage[x-left]+=1.f;
              coverage[last-left]+=(float)(r-last);
            }
          }
        }
        do { delta+=rule==EXR_VECTOR_EVENODD ? 1 : crossings[at].winding; at++; } while(at<n && crossings[at].x==current);
        winding=rule==EXR_VECTOR_EVENODD ? (winding+delta)&1 : winding+delta;
        previous=current;
      }
    }
    *work+=row_width;
    for(uint32_t x=0;x<row_width;x++) {
      unsigned alpha=coverage[x]>=4 ? 255u : (unsigned)(coverage[x]*255/4+.5);
      if(alpha) exr_pixel(bitmap,left+(int)x,y,color,alpha);
    }
  }
}

static void build_interleaved_edges(exr_vector_edge edges[M3D_EDGES]) {
  /* 48 sloped edge pairs with unique strictly increasing x intervals [1+k+0.05, 1+k+0.25].
     Start rows interleave across 3 buckets so every merge has both active[a]<bucketed[b]
     and active[a]>bucketed[b] elements:
       pair % 3 == 0 -> starts at y=2 (bucket 2, lowest indices 0,1,6,7,...)
       pair % 3 == 1 -> starts at y=0 (bucket 0, middle indices 2,3,8,9,...)
       pair % 3 == 2 -> starts at y=1 (bucket 1, upper indices  4,5,10,11,...) */
  for(unsigned p=0;p<M3D_PAIRS;p++) {
    double y_start=(p%3==0) ? 2.0 : (p%3==1) ? 0.0 : 1.0;
    double y_end=5.0;
    unsigned k0=2*p,k1=2*p+1;
    edges[k0]=(exr_vector_edge){1.0+k0+0.05,y_start,1.0+k0+0.20,y_end};
    edges[k1]=(exr_vector_edge){1.0+k1+0.20,y_end,  1.0+k1+0.05,y_start};
  }
  /* 4 short-lived pairs clipped above y=0 (top-clamped into bucket 0) and
     retiring at y=1.5 (still active on row 1, retired before row 2's merge). */
  for(unsigned p=0;p<M3D_RETIRE_PAIRS;p++) {
    unsigned k0=2*(M3D_PAIRS+p),k1=k0+1;
    edges[k0]=(exr_vector_edge){1.0+k0+0.05,-1.0,1.0+k0+0.20,1.5};
    edges[k1]=(exr_vector_edge){1.0+k1+0.20, 1.5,1.0+k1+0.05,-1.0};
  }
}

static void test_M3d_active_edge_merge_order(void) {
  exr_vector_edge edges[M3D_EDGES];
  unsigned char actual_px[M3D_W * M3D_H * 4],ref_px[M3D_W * M3D_H * 4];
  exr_bitmap dst={M3D_W,M3D_H,M3D_W*4,actual_px,4};
  exr_bitmap ref={M3D_W,M3D_H,M3D_W*4,ref_px,4};

  build_interleaved_edges(edges);

  for(unsigned r=0;r<2;r++) {
    exr_vector_rule rule=r ? EXR_VECTOR_NONZERO : EXR_VECTOR_EVENODD;
    exr_raster_work wa={0};size_t wb=0;
    memset(actual_px,240,sizeof(actual_px));
    memset(ref_px,240,sizeof(ref_px));

    m3d_edges_ref=edges;
    m3d_edge_count_ref=M3D_EDGES;
    m3d_qsort_calls=0;
    m3d_order_mismatches=0;
    m3d_first_mismatch_logged=0;

    OK(exr_vector_fill(&dst,edges,M3D_EDGES,rule,0x2a6fd3ffu,NULL,&wa,NULL,&error));
    m3d_edges_ref=NULL;

    CHECK(m3d_qsort_calls==sizeof(m3d_expected_scans)/sizeof(*m3d_expected_scans));
    if(m3d_order_mismatches) {
      fprintf(stderr,"M3d FAIL rule=%s: %zu/%zu scanlines delivered crossings out of edge-index order\n",
              r ? "nonzero" : "evenodd",m3d_order_mismatches,m3d_qsort_calls);
      exit(1);
    }
    checks++;

    m3d_reference_fill(&ref,edges,M3D_EDGES,rule,0x2a6fd3ffu,&wb);
    CHECK(wa.used==wb && !memcmp(actual_px,ref_px,sizeof(actual_px)));
  }
}

int main(void) {
  test_M3d_active_edge_merge_order();
  printf("M3d active-list edge merge order: %u checks passed\n",checks);
  return 0;
}
