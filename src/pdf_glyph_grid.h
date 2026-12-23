/* SPDX-License-Identifier: MIT */
/* Differential area raster for small, fully bounded native glyph masks.
   Match the subpixel grid, chord tolerances and rounding of FreeType
   2.15's smooth renderer (src/smooth/ftgrays.c). A direct loop handles
   validated On/Conic outlines; FreeType handles all others. Each edge
   fragment adds two increments, so a single horizontal prefix sum recovers
   the coverage. */
#ifndef EXR_PDF_GLYPH_GRID_H
#define EXR_PDF_GLYPH_GRID_H
#include <stdint.h>
#include <string.h>
#include <stdlib.h>
#include <ft2build.h>
#include FT_OUTLINE_H

#if !defined(__EMSCRIPTEN__) && defined(FT_INT64) && FREETYPE_MAJOR==2 && FREETYPE_MINOR==15
#define EXR_SMALL_GLYPH_GRID 1

enum { GRID_EDGE=16 };
typedef struct {
  int x,y,pitch;
  /* Store the top and right borders too. An edge ending on those borders
     contributes nothing inside the image beyond the last visible cell. */
  uint32_t area[(GRID_EDGE+1)*(GRID_EDGE+2)];
} glyph_grid;

static inline void grid_add(uint32_t *col,int rise,int sum) {
  col[0]+=(uint32_t)(rise*(512-sum));
  col[1]+=(uint32_t)(rise*sum);
}
static inline int grid_ratio(int n,uint32_t reciprocal) {
  return (int)(((uint64_t)(unsigned)n*reciprocal)>>32);
}
static void grid_segment(glyph_grid *g,int x,int y) {
  int a=g->x,b=g->y,dx=x-a,dy=y-b;
  g->x=x;g->y=y;
  if(!dy) return;
  int u=a>>8,v=b>>8,tx=x>>8,ty=y>>8,fx=a&255,fy=b&255;
  int pitch=g->pitch;
  uint32_t *col=g->area+v*pitch+u;
  if(v==ty && u==tx) {
    grid_add(col,dy,fx+(x&255));return;
  }
  if(!dx) {
    int step=dy>0 ? 1 : -1,out=dy>0 ? 256 : 0;
    do {
      grid_add(col,out-fy,2*fx);
      fy=256-out;v+=step;col+=step*pitch;
    } while(v!=ty);
  } else {
    int du=tx-u,dv=ty-v;
    /* A short chord crossing one edge has only two contributions.
       Use the same integer intersection and tie rule as the loop below. */
    if(!dv && abs(du)==1) {
      int ax=abs(dx),edge_x=dx>0 ? 256 : 0;
      int next=grid_ratio(fy*ax+dy*abs(edge_x-fx),UINT32_MAX/(unsigned)ax);
      grid_add(col,next-fy,fx+edge_x);
      grid_add(col+du,(y&255)-next,256-edge_x+(x&255));
      return;
    }
    if(!du && abs(dv)==1) {
      int ay=abs(dy),edge_y=dy>0 ? 256 : 0;
      int next=grid_ratio(fx*ay+dx*abs(edge_y-fy),UINT32_MAX/(unsigned)ay);
      grid_add(col,edge_y-fy,fx+next);
      grid_add(col+dv*pitch,(y&255)-(256-edge_y),next+(x&255));
      return;
    }
    /* Compare the distances to the next vertical and horizontal grid
       lines by cross multiplication. Backward edges start at the other
       side of a cell. A corner follows the same half-open convention as
       the reference. Reciprocal multiplication rounds exact grid hits
       down by one subpixel, except when the numerator is zero. */
    int sx=dx>0 ? 1 : -1,sy=dy>0 ? 1 : -1;
    int ax=abs(dx),ay=abs(dy),edge_x=dx>0 ? 256 : 0,edge_y=dy>0 ? 256 : 0;
    int delta=ay*abs(edge_x-fx)-ax*abs(edge_y-fy);
    uint32_t ix=u==tx ? 0 : UINT32_MAX/(unsigned)ax;
    uint32_t iy=v==ty ? 0 : UINT32_MAX/(unsigned)ay;
    do {
      if(v==ty || (u!=tx && (delta<0 || (!delta && (dx>0 || dy<0))))) {
        int next=grid_ratio(dy>0 ? ax*256+delta : -delta,ix);
        grid_add(col,next-fy,fx+edge_x);
        u+=sx;col+=sx;fx=256-edge_x;fy=next;delta+=ay*256;
      } else {
        int next=grid_ratio(dx>0 ? ay*256-delta : delta,iy);
        grid_add(col,edge_y-fy,fx+next);
        v+=sy;col+=sy*pitch;fx=next;fy=256-edge_y;delta-=ax*256;
      }
    } while(u!=tx || v!=ty);
  }
  grid_add(col,(y&255)-fy,fx+(x&255));
}
static int grid_move(const FT_Vector *p,void *context) {
  glyph_grid *g=context;g->x=(int)p->x*4;g->y=(int)p->y*4;return 0;
}
static int grid_line(const FT_Vector *p,void *context) {
  grid_segment(context,(int)p->x*4,(int)p->y*4);return 0;
}
static int grid_quad(const FT_Vector *p,const FT_Vector *q,void *context) {
  glyph_grid *g=context;
  int x=g->x,y=g->y,c=(int)p->x*4,d=(int)p->y*4;
  int end_x=(int)q->x*4,end_y=(int)q->y*4;
  int ax=x-2*c+end_x,ay=y-2*d+end_y;
  int deviation=abs(ax)>abs(ay) ? abs(ax) : abs(ay);
  if(deviation>64) {
    int n=1,shift=0;
    do { n*=2;shift+=2;deviation>>=2; } while(deviation>64);
    /* At most 16 chords. Evaluate the quadratic at i/n using integers. */
    for(int i=1;i<n;i++) {
      int px=x*n*n+i*(2*(c-x)*n+ax*i);
      int py=y*n*n+i*(2*(d-y)*n+ay*i);
      grid_segment(g,px>>shift,py>>shift);
    }
  }
  grid_segment(g,end_x,end_y);return 0;
}
typedef struct { int x,y; } grid_point;
static int grid_bezier(glyph_grid *g,grid_point b,grid_point c,grid_point d,int depth) {
  int x=g->x,y=g->y;
  if(abs(2*x+d.x-3*b.x)<=128 && abs(2*y+d.y-3*b.y)<=128 &&
     abs(x+2*d.x-3*c.x)<=128 && abs(y+2*d.y-3*c.y)<=128) {
    grid_segment(g,d.x,d.y);return 0;
  }
  if(!depth) return 1;
  grid_point m={(x+3*(b.x+c.x)+d.x)/8,(y+3*(b.y+c.y)+d.y)/8};
  grid_point l1={(x+b.x)/2,(y+b.y)/2},l2={(x+2*b.x+c.x)/4,(y+2*b.y+c.y)/4};
  grid_point r1={(b.x+2*c.x+d.x)/4,(b.y+2*c.y+d.y)/4},r2={(c.x+d.x)/2,(c.y+d.y)/2};
  return grid_bezier(g,l1,l2,m,depth-1) || grid_bezier(g,r1,r2,d,depth-1);
}
static int grid_cubic(const FT_Vector *p,const FT_Vector *q,const FT_Vector *r,void *context) {
  grid_point b={(int)p->x*4,(int)p->y*4},c={(int)q->x*4,(int)q->y*4},d={(int)r->x*4,(int)r->y*4};
  return grid_bezier(context,b,c,d,5);
}
static void grid_decompose_conic(glyph_grid *g,const FT_Outline *o) {
  int first=0;
  for(int c=0;c<o->n_contours;c++) {
    int last=o->contours[c],limit=last,i=first;
    FT_Vector start=o->points[first],ctrl=start;
    if(FT_CURVE_TAG(o->tags[first])==FT_CURVE_TAG_CONIC) {
      if(FT_CURVE_TAG(o->tags[last])==FT_CURVE_TAG_ON) {
        start=o->points[last];limit--;
      } else {
        start.x=(start.x+o->points[last].x)/2;
        start.y=(start.y+o->points[last].y)/2;
      }
    } else i++;
    g->x=(int)start.x*4;g->y=(int)start.y*4;
    int pending=0;
    for(;i<=limit;i++) {
      FT_Vector p=o->points[i];
      if(FT_CURVE_TAG(o->tags[i])==FT_CURVE_TAG_ON) {
        if(pending) { grid_quad(&ctrl,&p,g);pending=0; }
        else grid_segment(g,(int)p.x*4,(int)p.y*4);
      } else {
        if(pending) {
          FT_Vector mid={(ctrl.x+p.x)/2,(ctrl.y+p.y)/2};
          grid_quad(&ctrl,&mid,g);
        }
        ctrl=p;pending=1;
      }
    }
    if(pending) grid_quad(&ctrl,&start,g);
    else grid_segment(g,(int)start.x*4,(int)start.y*4);
    first=last+1;
  }
}
static int exr_pdf_glyph_grid(FT_Outline *o,unsigned w,unsigned h,unsigned char *dst) {
  static const FT_Outline_Funcs ops={grid_move,grid_line,grid_quad,grid_cubic,0,0};
  if(!w || !h || w>GRID_EDGE || h>GRID_EDGE || !o || !dst ||
     o->n_points<=0 || o->n_points>192 || o->n_contours<=0 || o->n_contours>o->n_points ||
     (o->flags&(FT_OUTLINE_EVEN_ODD_FILL|FT_OUTLINE_OVERLAP)) || !o->tags || !o->points || !o->contours) return 0;
  int last=-1,conic_only=1;
  for(int i=0;i<o->n_contours;i++) {
    if(o->contours[i]<=last || o->contours[i]>=o->n_points) return 0;
    last=o->contours[i];
  }
  if(last+1!=o->n_points) return 0;
  for(int i=0;i<o->n_points;i++) {
    if((unsigned long)o->points[i].x>w*64 || (unsigned long)o->points[i].y>h*64) return 0;
    int tag=FT_CURVE_TAG(o->tags[i]);
    if(tag!=FT_CURVE_TAG_ON && tag!=FT_CURVE_TAG_CONIC) conic_only=0;
  }
  glyph_grid g;
  g.x=g.y=0;
  g.pitch=(int)w+2;
  memset(g.area,0,(h+1)*(w+2)*sizeof(*g.area));
  if(conic_only) grid_decompose_conic(&g,o);
  else if(FT_Outline_Decompose(o,&ops,&g)) return 0;
  for(unsigned y=0;y<h;y++) {
    const uint32_t *row=g.area+(h-1-y)*(w+2);
    uint32_t total=0;
    for(unsigned x=0;x<w;x++) {
      total+=row[x];
      uint32_t level=(total^(0u-(total>>31)))>>9;
      *dst++=(unsigned char)(level<255 ? level : 255);
    }
  }
  return 1;
}
#endif
#endif
