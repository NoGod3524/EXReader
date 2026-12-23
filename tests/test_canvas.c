/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include "../src/canvas_internal.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static exr_error error; static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
static void rectangle(exr_path_segment p[5],double x,double y,double w,double h) {
  memset(p,0,5*sizeof(*p)); p[0].verb=EXR_PATH_MOVE; p[0].points[0]=(exr_path_point){x,y};
  p[1].verb=EXR_PATH_LINE; p[1].points[0]=(exr_path_point){x+w,y}; p[2].verb=EXR_PATH_LINE; p[2].points[0]=(exr_path_point){x+w,y+h};
  p[3].verb=EXR_PATH_LINE; p[3].points[0]=(exr_path_point){x,y+h}; p[4].verb=EXR_PATH_CLOSE;
}
static void pixel(const exr_bitmap *b,unsigned x,unsigned y,unsigned r,unsigned g,unsigned blue) {
  const unsigned char *p=b->pixels+(size_t)y*b->stride+x*b->channels;
  CHECK(b->channels==4 && p[0]==r && p[1]==g && p[2]==blue && p[3]==255);
}
static exr_canvas *create(size_t budget) {
  exr_canvas_config config={0}; exr_canvas *c=NULL; config.width=config.height=8; config.background=0xffffffff; config.mask_budget=budget;
  OK(exr_canvas_create(&config,&c,&error)); CHECK(c && exr_canvas_bitmap(c)->channels==4); return c;
}
static void backgrounds(void) {
  const uint32_t colors[]={0xffffffff,0,0x7f7f7f7f,0x12345678},channels[]={0,1,4};
  size_t color,channel,i;
  for(color=0;color<sizeof(colors)/sizeof(*colors);color++) for(channel=0;channel<sizeof(channels)/sizeof(*channels);channel++) {
    exr_canvas_config config={0}; exr_canvas *c=NULL; const exr_bitmap *b; unsigned char rgba[4]; unsigned k;
    config.width=3; config.height=2; config.background=colors[color]; config.channels=channels[channel];
    for(k=0;k<4;k++) rgba[k]=(unsigned char)(config.background>>(24-8*k));
    OK(exr_canvas_create(&config,&c,&error)); b=exr_canvas_bitmap(c);
    CHECK(b && b->width==3 && b->height==2 && b->channels==(config.channels ? config.channels : 4));
    CHECK(b->stride==b->width*b->channels);
    for(i=0;i<(size_t)b->stride*b->height;i++)
      CHECK(b->pixels[i]==(b->channels==1 ? (rgba[0]*77+rgba[1]*150+rgba[2]*29+128)>>8 : rgba[i%4]));
    exr_canvas_free(c);
  }
}
static void clip_and_ownership(void) {
  exr_canvas *c=create(64); exr_path_segment rect[5]; exr_draw_style style=exr_draw_style_defaults(); exr_bitmap image; size_t before,clipped,i;
  before=exr_canvas_memory_size(c); OK(exr_canvas_save(c,&error)); rectangle(rect,1,1,3,3); OK(exr_canvas_clip(c,rect,5,NULL,EXR_FILL_NONZERO,&error));
  clipped=exr_canvas_memory_size(c); CHECK(clipped>before && clipped-before>=64);
  for(i=0;i<120;i++) OK(exr_canvas_save(c,&error)); CHECK(exr_canvas_memory_size(c)==clipped);
  rectangle(rect,0,0,8,8); style.fill=0xff0000ff; OK(exr_canvas_path(c,rect,5,NULL,&style,&error));
  /* A released mask is retained (and counted) for reuse until the canvas is freed. */
  for(i=0;i<121;i++) OK(exr_canvas_restore(c,&error)); CHECK(exr_canvas_memory_size(c)==clipped);
  OK(exr_canvas_save(c,&error)); rectangle(rect,1,1,3,3); OK(exr_canvas_clip(c,rect,5,NULL,EXR_FILL_NONZERO,&error));
  CHECK(exr_canvas_memory_size(c)==clipped); OK(exr_canvas_restore(c,&error)); CHECK(exr_canvas_memory_size(c)==clipped);
  rectangle(rect,6,6,1,1); style.fill=0x0000ffff; OK(exr_canvas_path(c,rect,5,NULL,&style,&error));
  pixel(exr_canvas_bitmap(c),2,2,255,0,0); pixel(exr_canvas_bitmap(c),0,0,255,255,255); pixel(exr_canvas_bitmap(c),6,6,0,0,255);
  OK(exr_canvas_take(c,&image,&error)); CHECK(!exr_canvas_bitmap(c)); exr_canvas_free(c); pixel(&image,2,2,255,0,0); exr_bitmap_free(&image); CHECK(!image.pixels);
}
static void stroke_and_images(void) {
  exr_canvas *c=create(0); exr_path_segment line[2]={0}; exr_draw_style style=exr_draw_style_defaults();
  const double transform[6]={2,0,0,2,0,0},identity[6]={1,0,0,1,0,0},dashes[2]={1,1};
  line[0].verb=EXR_PATH_MOVE; line[0].points[0]=(exr_path_point){1,2}; line[1].verb=EXR_PATH_LINE; line[1].points[0]=(exr_path_point){3,2};
  style.flags=EXR_DRAW_STROKE; style.dashes=dashes; style.dash_count=2;
  OK(exr_canvas_path(c,line,2,transform,&style,&error)); pixel(exr_canvas_bitmap(c),2,3,0,0,0); pixel(exr_canvas_bitmap(c),5,3,255,255,255); exr_canvas_free(c);
  c=create(0); style.dash_count=0; style.stroke_matrix=identity;
  OK(exr_canvas_path(c,line,2,transform,&style,&error)); CHECK(exr_canvas_bitmap(c)->pixels[3*32+3*4]>100 && exr_canvas_bitmap(c)->pixels[3*32+3*4]<150); exr_canvas_free(c);
  { unsigned char red[4]={255,0,0,255},mask_pixels[16]={0,0,0,255,85,85,85,255,170,170,170,255,255,255,255,255};
    exr_image_layer image={0},mask={0}; const double matrix[6]={8,0,0,2,0,0};
    image.bitmap.width=image.bitmap.height=1; image.bitmap.channels=image.bitmap.stride=4; image.bitmap.pixels=red;
    mask.bitmap.width=4; mask.bitmap.height=1; mask.bitmap.channels=4; mask.bitmap.stride=16; mask.bitmap.pixels=mask_pixels;
    image.mask=&mask; image.mask_mode=EXR_MASK_GRAY; c=create(0); OK(exr_canvas_image(c,&image,matrix,1,&error));
    memset(red,0,sizeof(red)); memset(mask_pixels,0,sizeof(mask_pixels)); /* Inputs are no longer borrowed. */
    pixel(exr_canvas_bitmap(c),2,0,255,170,170); pixel(exr_canvas_bitmap(c),6,0,255,0,0); exr_canvas_free(c);
  }
}
static int cancel(void *ctx) { return *(int *)ctx; }
static void drawing_sink(void) {
  exr_canvas *c=create(0); exr_draw_sink sink={0}; exr_path_segment p[5]; exr_draw_style style=exr_draw_style_defaults(); exr_bitmap out;
  OK(exr_canvas_get_sink(c,&sink,&error)); CHECK(sink.context==c && sink.path && sink.image && sink.clip && sink.state);
  OK(sink.state(sink.context,EXR_DRAW_BEGIN_CLIP,&error)); rectangle(p,1,1,1,1); OK(sink.clip(sink.context,p,5,NULL,EXR_FILL_NONZERO,1,&error));
  rectangle(p,5,5,1,1); OK(sink.clip(sink.context,p,5,NULL,EXR_FILL_NONZERO,1,&error)); OK(sink.state(sink.context,EXR_DRAW_END_CLIP,&error));
  rectangle(p,0,0,8,8); OK(sink.path(sink.context,p,5,NULL,&style,&error));
  pixel(exr_canvas_bitmap(c),1,1,0,0,0); pixel(exr_canvas_bitmap(c),5,5,0,0,0); pixel(exr_canvas_bitmap(c),3,3,255,255,255);
  OK(sink.state(sink.context,EXR_DRAW_SAVE,&error)); OK(sink.state(sink.context,EXR_DRAW_BEGIN_CLIP,&error)); OK(sink.state(sink.context,EXR_DRAW_END_CLIP,&error)); OK(sink.state(sink.context,EXR_DRAW_RESTORE,&error));
  OK(sink.state(sink.context,EXR_DRAW_BEGIN_CLIP,&error)); OK(sink.clip(sink.context,NULL,0,NULL,EXR_FILL_NONZERO,1,&error)); OK(sink.state(sink.context,EXR_DRAW_END_CLIP,&error));
  style.fill=0xff0000ff; OK(sink.path(sink.context,p,5,NULL,&style,&error)); pixel(exr_canvas_bitmap(c),1,1,0,0,0);
  CHECK(sink.state(sink.context,(exr_draw_state)99,&error)==EXR_ARGUMENT); CHECK(exr_canvas_take(c,&out,&error)==EXR_ARGUMENT && !out.pixels); exr_canvas_free(c);
  c=create(0); OK(exr_canvas_get_sink(c,&sink,&error)); CHECK(sink.clip(sink.context,p,5,NULL,EXR_FILL_NONZERO,2,&error)==EXR_ARGUMENT);
  CHECK(exr_canvas_get_sink(c,&sink,&error)==EXR_ARGUMENT && !sink.path && !sink.context); exr_canvas_free(c);
  CHECK(exr_canvas_get_sink(NULL,&sink,&error)==EXR_ARGUMENT && !sink.path && !sink.context);
}
static void failures(void) {
  exr_canvas *c=create(64); exr_path_segment rect[5]; exr_bitmap out; char message[256]; size_t i;
  /* The first clip has to be a real sub-rectangle: a clip covering the whole canvas
     allocates no mask at all, so it cannot consume the budget the second one exceeds. */
  rectangle(rect,1,1,6,6); OK(exr_canvas_clip(c,rect,5,NULL,EXR_FILL_NONZERO,&error)); OK(exr_canvas_save(c,&error));
  CHECK(exr_canvas_clip(c,rect,5,NULL,EXR_FILL_NONZERO,&error)==EXR_LIMIT); snprintf(message,sizeof(message),"%s",error.message);
  CHECK(!exr_canvas_bitmap(c)); CHECK(exr_canvas_take(c,&out,&error)==EXR_LIMIT && !out.pixels && !strcmp(message,error.message)); exr_canvas_free(c);
  c=create(0); rect[0].points[0].x=NAN; CHECK(exr_canvas_path(c,rect,5,NULL,NULL,&error)==EXR_ARGUMENT); CHECK(exr_canvas_take(c,&out,&error)==EXR_ARGUMENT && !out.width); exr_canvas_free(c);
  c=create(0); CHECK(exr_canvas_restore(c,&error)==EXR_ARGUMENT); exr_canvas_free(c);
  c=create(0); for(i=0;i<160;i++) OK(exr_canvas_save(c,&error)); CHECK(exr_canvas_save(c,&error)==EXR_LIMIT); exr_canvas_free(c);
  { exr_canvas_config config={0}; int stopped=0; config.width=config.height=8; config.control.cancelled=cancel; config.control.context=&stopped;
    OK(exr_canvas_create(&config,&c,&error)); stopped=1; CHECK(exr_canvas_take(c,&out,&error)==EXR_CANCELLED && !out.pixels); exr_canvas_free(c);
    CHECK(exr_canvas_create(&config,&c,&error)==EXR_CANCELLED && !c); stopped=0;
    config.width=config.height=16384; CHECK(exr_canvas_create(&config,&c,&error)==EXR_LIMIT && !c);
  }
  CHECK(!exr_canvas_memory_size(NULL) && !exr_canvas_bitmap(NULL)); exr_canvas_free(NULL);
}
/* Repeated commit/discard reaches a bounded scratch-buffer steady state. */
static void group_churn(void) {
  exr_canvas_config config={0}; exr_canvas *c=NULL; exr_path_segment clip[5],paint[5];
  exr_draw_style style=exr_draw_style_defaults(); size_t baseline=0,allocations=0,i;
  config.width=256; config.height=64; config.background=0xffffffff;
  OK(exr_canvas_create(&config,&c,&error));
  rectangle(clip,32,16,32,32);
  OK(exr_canvas_clip(c,clip,5,NULL,EXR_FILL_NONZERO,&error));
  baseline=exr_canvas_memory_size(c);
  for(i=0;i<1000;i++) {
    rectangle(paint,32,16,32,32);
    OK(exr_canvas_begin_group(c,1,EXR_BLEND_NORMAL,0,&error));
    style.fill=0x3366ccffu; style.flags=EXR_DRAW_FILL;
    OK(exr_canvas_path(c,paint,5,NULL,&style,&error));
    OK(exr_canvas_end_layer(c,i%2,&error));
    if(!i) { baseline=exr_canvas_memory_size(c);allocations=c->pool->allocations; }
    else { CHECK(exr_canvas_memory_size(c)==baseline);CHECK(c->pool->allocations==allocations && c->pool->reuses>0); }
  }
  exr_canvas_free(c);
  /* A discarded painted buffer must be cleared before an empty group reuses it. */
  c=create(0);rectangle(paint,0,0,8,8);style.fill=0xff0000ff;
  OK(exr_canvas_begin_group(c,1,EXR_BLEND_NORMAL,EXR_GROUP_ISOLATED,&error));
  OK(exr_canvas_path(c,paint,5,NULL,&style,&error));OK(exr_canvas_end_layer(c,0,&error));
  OK(exr_canvas_begin_group(c,1,EXR_BLEND_NORMAL,EXR_GROUP_ISOLATED,&error));
  OK(exr_canvas_end_layer(c,1,&error));pixel(exr_canvas_bitmap(c),4,4,255,255,255);
  exr_canvas_free(c);
}
static void sparse_isolated_group(void) {
  exr_canvas_config config={0};exr_canvas *c=NULL;exr_path_segment paint[5];
  exr_draw_style style=exr_draw_style_defaults();size_t before;
  config.width=256;config.height=128;config.background=0xffffffff;
  OK(exr_canvas_create(&config,&c,&error));
  OK(exr_canvas_begin_group(c,1,EXR_BLEND_NORMAL,EXR_GROUP_ISOLATED|EXR_GROUP_KNOCKOUT|EXR_GROUP_RGB,&error));
  rectangle(paint,220,100,1,1);style.flags=EXR_DRAW_FILL;style.fill=0x3366ccff;
  OK(exr_canvas_path(c,paint,5,NULL,&style,&error));
  before=c->work.used;
  OK(exr_canvas_end_layer(c,1,&error));
  CHECK(c->work.used-before==2);
  pixel(exr_canvas_bitmap(c),220,100,0x33,0x66,0xcc);
  pixel(exr_canvas_bitmap(c),219,100,255,255,255);
  pixel(exr_canvas_bitmap(c),220,99,255,255,255);
  exr_canvas_free(c);
}
static int never_cancel(void *ctx) { (void)ctx; return 0; }
static void path_cache_and_solid_clip(int full_span) {
  /* Compare cached path reuse + solid-clip elision against an uncached reference canvas
     (control.cancelled != NULL bypasses the within-page path cache). */
  exr_canvas_config cfg={0},ref_cfg={0};
  exr_canvas *fast=NULL,*ref=NULL;
  exr_path_segment clip[5]={{EXR_PATH_MOVE,{{10,12}}},{EXR_PATH_LINE,{{148,8}}},{EXR_PATH_LINE,{{152,110}}},{EXR_PATH_LINE,{{8,112}}},{EXR_PATH_CLOSE,{{0}}}};
  exr_path_segment star[14]={
    {EXR_PATH_MOVE,{{24,12}}},{EXR_PATH_LINE,{{18,15}}},{EXR_PATH_LINE,{{19,21}}},{EXR_PATH_LINE,{{14,17}}},
    {EXR_PATH_LINE,{{9,21}}},{EXR_PATH_LINE,{{10,15}}},{EXR_PATH_LINE,{{4,12}}},{EXR_PATH_LINE,{{10,9}}},
    {EXR_PATH_LINE,{{9,3}}},{EXR_PATH_LINE,{{14,7}}},{EXR_PATH_LINE,{{19,3}}},{EXR_PATH_LINE,{{18,9}}},
    {EXR_PATH_LINE,{{24,12}}},{EXR_PATH_CLOSE,{{0}}}
  };
  exr_path_segment curve[2]={{EXR_PATH_MOVE,{{14,20}}},{EXR_PATH_CUBIC,{{54,32},{96,8},{136,20}}}};
  const double dashes[2]={4,2};
  exr_draw_style style=exr_draw_style_defaults();
  cfg.width=160; cfg.height=120; cfg.background=0xfafaf8ffu;
  if(full_span) rectangle(clip,0,.5,160,119);
  ref_cfg=cfg; ref_cfg.control.cancelled=never_cancel;
  OK(exr_canvas_create(&cfg,&fast,&error));
  OK(exr_canvas_create(&ref_cfg,&ref,&error));
  OK(exr_canvas_clip(fast,clip,5,NULL,EXR_FILL_NONZERO,&error));
  OK(exr_canvas_clip(ref,clip,5,NULL,EXR_FILL_NONZERO,&error));
  if(full_span) CHECK(fast->clip && fast->clip->full_span && fast->clip->bitmap.height==4);
  /* 1. Repeated dashed curves at integer y shifts (strike 1, 2, hits 3..5) and one crossing clip. */
  style.flags=EXR_DRAW_STROKE; style.line.width=1.4; style.dashes=dashes; style.dash_count=2; style.dash_phase=1;
  for(int i=0;i<6;i++) {
    double m[6]={1,0,0,1,0,(double)(i==5 ? (full_span ? 95 : -14) : i*13)};
    style.stroke=0x102030ffu+(uint32_t)(i*0x19130d00u);
    OK(exr_canvas_path(fast,curve,2,m,&style,&error));
    OK(exr_canvas_path(ref,curve,2,m,&style,&error));
  }
  /* 2. Repeated compound stars: integer x shifts, subpixel y shift, clip-edge overlap, and border-clip test. */
  style.flags=EXR_DRAW_FILL|EXR_DRAW_STROKE; style.rule=EXR_FILL_EVENODD; style.line.width=0.9; style.dash_count=0; style.dashes=NULL;
  {
    const double shifts[][2]={{12,20},{44,20},{76,20},{108,20},{12,50.333},{44,50.333},{76,50.333},{-6,70},{140,70},{20,full_span ? -2 : 70}};
    for(size_t i=0;i<sizeof(shifts)/sizeof(*shifts);i++) {
      double m[6]={1,0,0,1,shifts[i][0],shifts[i][1]};
      style.fill=0x224466ffu+(uint32_t)(i*0x170b1300u); style.stroke=0x333333ffu;
      OK(exr_canvas_path(fast,star,14,m,&style,&error));
      OK(exr_canvas_path(ref,star,14,m,&style,&error));
    }
  }
  CHECK(fast->path_cache_bytes>0 && fast->path_cache_bytes<=512u*1024u);
  CHECK(!memcmp(exr_canvas_bitmap(fast)->pixels,exr_canvas_bitmap(ref)->pixels,(size_t)160*120*4));
  exr_canvas_free(fast); exr_canvas_free(ref);
}
/* Compare every compact coverage byte with the dense union rasterizer.
   Shared fractional edges compound, including a one-pixel intersection. */
static void fractional_clip_rows(int explicit_line) {
  const double boxes[][4]={
    {-5,-2,68.5,65.875},{2.25,3.125,57.5,55.625},{2.25,3.125,57.5,55.625},
    {59.25,58.375,.625,2},{59.5,59.125,.375,.25},{-8,-4,2,3}
  };
  exr_canvas_config config={0}; exr_canvas *compact=NULL,*dense=NULL;
  exr_path_segment path[5];
  exr_draw_sink sink={0};
  config.width=config.height=64;
  OK(exr_canvas_create(&config,&compact,&error));
  OK(exr_canvas_create(&config,&dense,&error));
  OK(exr_canvas_get_sink(dense,&sink,&error));
  for(size_t i=0;i<sizeof(boxes)/sizeof(*boxes);i++) {
    rectangle(path,boxes[i][0],boxes[i][1],boxes[i][2],boxes[i][3]);
    if(explicit_line) {
      path[4].verb=EXR_PATH_LINE;
      path[4].points[0]=path[0].points[0];
    }
    OK(exr_canvas_clip(compact,path,5,NULL,EXR_FILL_NONZERO,&error));
    OK(sink.state(dense,EXR_DRAW_BEGIN_CLIP,&error));
    OK(sink.clip(dense,path,5,NULL,EXR_FILL_NONZERO,1,&error));
    OK(sink.state(dense,EXR_DRAW_END_CLIP,&error));
    CHECK(compact->clip && compact->clip->bitmap.height==4);
    for(unsigned y=0;y<config.height;y++)
      CHECK(!memcmp(exr_clip_row(compact->clip,y),exr_clip_row(dense->clip,y),config.width));
  }
  exr_canvas_free(dense); exr_canvas_free(compact);
}
/* A fractional viewport keeps its fringe when intersected with an identity clip. */
static void fractional_full_span_clip(void) {
  exr_canvas_config config={0}; exr_canvas *c=NULL; exr_path_segment rect[5];
  exr_draw_style style=exr_draw_style_defaults(); const exr_bitmap *b;
  config.width=8; config.height=6; config.mask_budget=1;
  OK(exr_canvas_create(&config,&c,&error));
  rectangle(rect,.00001,0,8,6);
  OK(exr_canvas_clip(c,rect,5,NULL,EXR_FILL_NONZERO,&error));
  CHECK(!c->clip && !c->mask_count);
  rectangle(rect,0,0,8,5.5);
  OK(exr_canvas_clip(c,rect,5,NULL,EXR_FILL_NONZERO,&error));
  CHECK(c->clip && c->clip->full_span && !c->mask_bytes && c->full_span_bytes==32);
  CHECK(c->clip->solid_is_rect && c->clip->solid_rect[3]==5);
  OK(exr_canvas_save(c,&error));
  rectangle(rect,.00001,0,8,5.5);
  OK(exr_canvas_clip(c,rect,5,NULL,EXR_FILL_NONZERO,&error));
  CHECK(exr_clip_row(c->clip,5)[0]==64 && exr_clip_row(c->clip,5)[1]==64);
  OK(exr_canvas_restore(c,&error));
  exr_clip_mask *viewport=c->clip;
  rectangle(rect,0,0,8,6);
  OK(exr_canvas_clip(c,rect,5,NULL,EXR_FILL_NONZERO,&error));
  CHECK(c->clip==viewport && exr_clip_row(c->clip,5)[1]==128);
  OK(exr_canvas_begin_group(c,1,EXR_BLEND_NORMAL,EXR_GROUP_ISOLATED|EXR_GROUP_RGB,&error));
  rectangle(rect,.00001,0,8,5.5);
  OK(exr_canvas_clip(c,rect,5,NULL,EXR_FILL_NONZERO,&error));
  CHECK(exr_clip_row(c->clip,5)[0]==127 && exr_clip_row(c->clip,5)[1]==128);
  rectangle(rect,0,0,8,6); style.fill=0x204080ff;
  OK(exr_canvas_path(c,rect,5,NULL,&style,&error));
  OK(exr_canvas_end_layer(c,1,&error));
  b=exr_canvas_bitmap(c);
  pixel(b,0,4,0x20,0x40,0x80);
  CHECK(b->pixels[4*b->stride+3]==255);
  const unsigned char *fringe=b->pixels+5*b->stride;
  CHECK(!memcmp(fringe,(const unsigned char[]){0x20,0x40,0x80,63,0x20,0x40,0x80,64},8));
  CHECK(exr_canvas_clip(c,rect,5,NULL,(exr_fill_rule)99,&error)==EXR_ARGUMENT);
  exr_canvas_free(c);
}
static double disk_coverage(unsigned x,unsigned y,double cx,double cy,double r) {
  double area=0;
  for(unsigned line=0;line<4;line++) {
    double dy=y+(line+.5)/4-cy;
    double t=r*r-dy*dy;
    if(t>0) {
      double extent=sqrt(t);
      area+=fmax(0,fmin(x+1,cx+extent)-fmax(x,cx-extent));
    }
  }
  return area;
}
static void plot_markers(void) {
  /* Compare the local bounding box against independent full-canvas
     masks, including clipped markers, tangencies and heavy outlines. */
  static const double cases[][4]={{4,4,1.5,.25},{.125,4.875,2,1},{7.5,7,3.25,.625},
                                   {-1.75,1.125,2.5,.375},{3.875,4.25,.5,1.5}};
  static const double u[]={.2652,.5196,.7071067811865475,.894634,1,1};
  static const double v[]={-1,-.894634,-.7071067811865475,-.5196,-.2652,0};
  for(unsigned i=0;i<sizeof(cases)/sizeof(cases[0]);i++) {
    double cx=cases[i][0],cy=cases[i][1],r=cases[i][2],half=cases[i][3];
    double matrix[]={1,0,0,1,cx,cy};
    exr_path_segment s[10]={0};
    s[0].verb=EXR_PATH_MOVE;s[0].points[0]=(exr_path_point){cx,cy-r};
    s[9].verb=EXR_PATH_CLOSE;
    for(unsigned q=0;q<4;q++) for(unsigned j=0;j<6;j++) {
      double x=u[j],y=v[j];
      for(unsigned rotate=0;rotate<q;rotate++) { double tmp=x;x=-y;y=tmp; }
      exr_path_segment *p=s+1+2*q+j/3;
      p->verb=EXR_PATH_CUBIC;p->points[j%3]=(exr_path_point){cx+x*r,cy+y*r};
    }
    exr_canvas *c=create(0);
    exr_draw_style style=exr_draw_style_defaults();
    style.flags=EXR_DRAW_FILL|EXR_DRAW_STROKE;style.fill=0x224488ff;style.stroke=0xee7722ff;
    style.line.join=EXR_JOIN_ROUND;style.line.width=half*2;style.stroke_matrix=matrix;
    OK(exr_canvas_path(c,s,10,NULL,&style,&error));
    const exr_bitmap *result=exr_canvas_bitmap(c);
    for(unsigned y=0;y<8;y++) for(unsigned x=0;x<8;x++) {
      double fill=disk_coverage(x,y,cx,cy,r);
      double outer=disk_coverage(x,y,cx,cy,r+half);
      double inner=disk_coverage(x,y,cx,cy,fmax(0,r-half));
      double f=floor(fill*63.75+.5)/255.;
      double stroke=floor((outer-inner)*63.75+.5)/255.;
      const unsigned char *pixel=result->pixels+y*result->stride+4*x;
      for(unsigned channel=0;channel<3;channel++) {
        unsigned shift=24-8*channel;
        double base=f*((style.fill>>shift)&255)+(1-f)*255;
        double color=stroke*((style.stroke>>shift)&255)+(1-stroke)*base;
        CHECK(pixel[channel]==(unsigned char)floor(color+.5));
      }
      CHECK(pixel[3]==255);
    }
    exr_canvas_free(c);
  }
}
static void compact_group_fill(void) {
  exr_canvas_config config={0};
  exr_canvas *pair[2]={NULL,NULL};
  config.width=128;config.height=96;config.background=0xffeeddff;
  exr_draw_style style=exr_draw_style_defaults();
  exr_path_segment shape[10],clip[5];
  rectangle(shape,0,0,6,7);
  shape[1]=(exr_path_segment){EXR_PATH_CUBIC,{{1,3},{3,-2},{6,0}}};
  rectangle(shape+5,1,1,3,3);
  rectangle(clip,3.25,3.5,118.25,89);
  style.flags=EXR_DRAW_FILL;style.fill=255;
  for(unsigned i=0;i<2;i++) {
    exr_canvas *c=NULL;
    OK(exr_canvas_create(&config,&c,&error));pair[i]=c;
    c->fixed_bitmap=1;
    if(i) c->control.cancelled=never_cancel;
    OK(exr_canvas_path(c,shape,5,NULL,&style,&error));
    CHECK(c->spare_fill.point_capacity>=64 && c->spare_fill.contour_capacity>=64);
    OK(exr_canvas_clip(c,clip,5,NULL,EXR_FILL_NONZERO,&error));
    OK(exr_canvas_begin_group(c,1,EXR_BLEND_NORMAL,EXR_GROUP_ISOLATED|EXR_GROUP_RGB,&error));
    for(unsigned j=0;j<64;j++) {
      double m[]={j&1 ? -1 : 1,.125,j&4 ? .5 : 0,1,1+(j%8)*17.125,1+(j/8)*12.25};
      style.rule=j&2 ? EXR_FILL_EVENODD : EXR_FILL_NONZERO;
      style.fill=j&8 ? 0x9c3266bbu : 255;
      OK(exr_canvas_path(c,shape,10,m,&style,&error));
    }
    OK(exr_canvas_end_layer(c,1,&error));
    style=exr_draw_style_defaults();style.flags=EXR_DRAW_FILL;style.fill=255;
  }
  CHECK(pair[0]->work.used==pair[1]->work.used);
  CHECK(!memcmp(pair[0]->bitmap.pixels,pair[1]->bitmap.pixels,(size_t)128*96*4));
  exr_canvas_free(pair[0]);exr_canvas_free(pair[1]);
}
static void retained_fill(void) {
  exr_canvas *fast=create(0),*cold=create(0);
  exr_path_segment path[5];
  exr_draw_style style=exr_draw_style_defaults();
  style.flags=EXR_DRAW_FILL;style.fill=0x2c395aff;
  fast->fixed_bitmap=1;
  rectangle(path,0,0,3,3);
  path[1]=(exr_path_segment){EXR_PATH_CUBIC,{{1,2},{2,-1},{3,0}}};
  for(unsigned i=0;i<16;i++) {
    double m[]={1,0,0,1,(i%4)+.125,(i/4)+.25};
    const void *points=fast->spare_fill.points,*contours=fast->spare_fill.contours;
    OK(exr_canvas_path(fast,path,5,m,&style,&error));
    OK(exr_canvas_path(cold,path,5,m,&style,&error));
    CHECK(fast->spare_fill.points && fast->spare_fill.contours && !cold->spare_fill.points);
    if(i) CHECK(points==fast->spare_fill.points && contours==fast->spare_fill.contours);
    CHECK(fast->work.used==cold->work.used);
    CHECK(!memcmp(fast->bitmap.pixels,cold->bitmap.pixels,8*8*4));
  }
  path[0].points[0].x=NAN;
  CHECK(exr_canvas_path(fast,path,5,NULL,&style,&error)==EXR_ARGUMENT);
  CHECK(!fast->spare_fill.points && !fast->spare_fill.contours);
  exr_canvas_free(fast);exr_canvas_free(cold);
}
static int all_zero(const void *data,size_t bytes) {
  const unsigned char *p=data;
  for(size_t i=0;i<bytes;i++) if(p[i]) return 0;
  return 1;
}
static void buffer_pool_zero_state(void) {
  exr_buffer_pool pool={0};
  unsigned char *p=exr_buffer_take(&pool,37,1);
  CHECK(p && pool.allocations==1 && pool.bytes==0 && all_zero(p,37));
  memset(p,0xa5,37);
  exr_buffer_put(&pool,p,37);
  CHECK(pool.bytes==37 && pool.reuses==0);
  p=exr_buffer_take(&pool,37,1);
  CHECK(p && pool.reuses==1 && pool.bytes==0 && all_zero(p,37));
  memset(p,0,37);
  exr_buffer_put_zeroed(&pool,p,37);
  CHECK(pool.bytes==37 && pool.slots[0].data==p && pool.slots[0].zeroed==1);
  p=exr_buffer_take(&pool,37,0);
  CHECK(p && pool.bytes==0 && pool.slots[0].data==NULL && pool.slots[0].zeroed==0 && all_zero(p,37));
  memset(p,0x77,37);
  exr_buffer_put(&pool,p,37);
  p=exr_buffer_take(&pool,37,1);
  CHECK(p && all_zero(p,37));
  exr_buffer_put(&pool,p,37);
  exr_buffer_pool_clear(&pool);
  CHECK(!pool.bytes && !pool.slots[0].data);
}
static int cancel_after(void *context) {
  unsigned *calls=context;
  return ++*calls>=5;
}
static void layer_zero_recycle(void) {
  enum { W=256,H=64 };
  exr_canvas_config config={0};
  exr_canvas *c=NULL;
  exr_path_segment rect[5];
  exr_draw_style style=exr_draw_style_defaults();
  size_t bytes=(size_t)W*H*4,i;
  void *source;
  config.width=W;config.height=H;config.channels=4;config.background=0xffffffffu;
  OK(exr_canvas_create(&config,&c,&error));
  exr_buffer_pool *pool=&c->local_pool;
  OK(exr_canvas_begin_layer(c,1,EXR_BLEND_NORMAL,&error));
  source=c->bitmap.pixels;
  CHECK(source && c->layer_depth==1 && c->layers[0].damage.band_height && all_zero(source,bytes));
  rectangle(rect,0,0,3,2);style.fill=0xff0000ffu;OK(exr_canvas_path(c,rect,5,NULL,&style,&error));
  rectangle(rect,10,0,4,3);style.fill=0x00ff00ffu;OK(exr_canvas_path(c,rect,5,NULL,&style,&error));
  rectangle(rect,0,33,5,2);style.fill=0x0000ffffu;OK(exr_canvas_path(c,rect,5,NULL,&style,&error));
  rectangle(rect,250,60,4,2);style.fill=0x123456ffu;OK(exr_canvas_path(c,rect,5,NULL,&style,&error));
  CHECK(!all_zero(source,bytes));
  OK(exr_canvas_end_layer(c,1,&error));
  int found=0;
  for(i=0;i<16;i++) if(pool->slots[i].data==source) {
    found=1;
    CHECK(pool->slots[i].size==bytes && pool->slots[i].zeroed==1 && all_zero(source,bytes));
  }
  CHECK(found);
  const exr_bitmap *b=exr_canvas_bitmap(c);
  pixel(b,0,0,255,0,0);pixel(b,12,1,0,255,0);pixel(b,1,34,0,0,255);
  pixel(b,251,61,0x12,0x34,0x56);pixel(b,100,20,255,255,255);
  /* The next top-level layer reuses the zeroed slot and has no ghost ink. */
  size_t reuses=pool->reuses;
  OK(exr_canvas_begin_layer(c,1,EXR_BLEND_NORMAL,&error));
  CHECK(c->bitmap.pixels==source && pool->reuses==reuses+1 && all_zero(source,bytes));
  rectangle(rect,100,20,2,2);style.fill=0x804020ffu;OK(exr_canvas_path(c,rect,5,NULL,&style,&error));
  OK(exr_canvas_end_layer(c,1,&error));
  b=exr_canvas_bitmap(c);
  pixel(b,100,20,0x80,0x40,0x20);pixel(b,101,21,0x80,0x40,0x20);
  pixel(b,0,0,255,0,0);pixel(b,50,50,255,255,255);
  /* A cancelled commit clears part of the source at most and must not mark
     the buffer clean for reuse. */
  OK(exr_canvas_begin_layer(c,1,EXR_BLEND_NORMAL,&error));
  source=c->bitmap.pixels;
  rectangle(rect,30,10,5,5);style.fill=0x00ccffffu;OK(exr_canvas_path(c,rect,5,NULL,&style,&error));
  unsigned calls=0;exr_control saved=c->control;
  c->control.cancelled=cancel_after;c->control.context=&calls;
  CHECK(exr_canvas_end_layer(c,1,&error)==EXR_CANCELLED);
  c->control=saved;
  CHECK(calls>=5 && c->layer_depth==0);
  found=0;
  for(i=0;i<16;i++) if(pool->slots[i].data==source) { found=1; CHECK(pool->slots[i].zeroed==0); }
  CHECK(found);
  exr_canvas_free(c);
  c=NULL;
  OK(exr_canvas_create(&config,&c,&error));
  b=exr_canvas_bitmap(c);
  pixel(b,30,10,255,255,255);pixel(b,0,0,255,255,255);
  exr_canvas_free(c);
}
static int cancel_fourth(void *ctx) { return ++*(int *)ctx>=4; }
static void repeated_quad_clip(void) {
  exr_path_segment parent[5],quad[5];
  exr_canvas *c=create(128);
  unsigned char pixels[64]; size_t cost=0;
  rectangle(quad,1,1,6,6);
  quad[0].points[0].x+=.25;
  quad[2].points[0].y-=.125;
  /* The pool can return the same parent address for different coverages. */
  for(unsigned side=0;side<2;side++) {
    OK(exr_canvas_save(c,&error));
    rectangle(parent,4*side,0,4,8);
    OK(exr_canvas_clip(c,parent,5,NULL,EXR_FILL_NONZERO,&error));
    for(unsigned rep=0;rep<3;rep++) {
      OK(exr_canvas_save(c,&error));
      size_t before=c->work.used;
      OK(exr_canvas_clip(c,quad,5,NULL,EXR_FILL_NONZERO,&error));
      CHECK(c->mask_bytes==128 && c->mask_count==2 && c->quad.mask==c->clip);
      CHECK(c->clip->bitmap.pixels[3*8+2]==(side ? 0 : 255));
      CHECK(c->clip->bitmap.pixels[3*8+5]==(side ? 255 : 0));
      if(!rep) {
        cost=c->work.used-before;
        memcpy(pixels,c->clip->bitmap.pixels,sizeof(pixels));
      }
      CHECK(cost>1 && c->work.used-before==cost);
      CHECK(!memcmp(pixels,c->clip->bitmap.pixels,sizeof(pixels)));
      OK(exr_canvas_restore(c,&error));
      CHECK(c->mask_bytes==64 && c->mask_count==1);
    }
    OK(exr_canvas_restore(c,&error));
    CHECK(c->mask_bytes==0 && !c->quad.mask);
  }
  /* A different shape and fill rule must replace the key. A hit may not
     skip the work limit or the scanline cancellation callback. */
  OK(exr_canvas_save(c,&error));
  OK(exr_canvas_clip(c,quad,5,NULL,EXR_FILL_NONZERO,&error));
  OK(exr_canvas_restore(c,&error));
  quad[0].points[0].x=6;
  OK(exr_canvas_save(c,&error));
  size_t before=c->work.used;
  OK(exr_canvas_clip(c,quad,5,NULL,EXR_FILL_EVENODD,&error));
  cost=c->work.used-before;
  CHECK(c->quad.rule==EXR_FILL_EVENODD && !c->clip->bitmap.pixels[2*8+2]);
  OK(exr_canvas_restore(c,&error));
  c->work.limit=c->work.used+cost-1;
  CHECK(exr_canvas_clip(c,quad,5,NULL,EXR_FILL_EVENODD,&error)==EXR_LIMIT);
  exr_canvas_free(c);
  c=create(64);
  OK(exr_canvas_save(c,&error));
  OK(exr_canvas_clip(c,quad,5,NULL,EXR_FILL_EVENODD,&error));
  OK(exr_canvas_restore(c,&error));
  int polls=0;
  c->control.cancelled=cancel_fourth;c->control.context=&polls;
  CHECK(exr_canvas_clip(c,quad,5,NULL,EXR_FILL_EVENODD,&error)==EXR_CANCELLED);
  CHECK(polls==4);
  exr_canvas_free(c);
}
static int count_cancel(void *ctx) {
  (*(unsigned *)ctx)++;
  return 0;
}
static void sparse_dense_rect_clip(void) {
  enum { W=160,H=120 };
  exr_canvas_config config={0};
  exr_canvas *c=NULL,*wide_c=NULL;
  exr_path_segment parent[5]={
    {EXR_PATH_MOVE,{{80.25,44.375}}},
    {EXR_PATH_LINE,{{97.625,58.125}}},
    {EXR_PATH_LINE,{{78.875,75.625}}},
    {EXR_PATH_LINE,{{62.375,61.25}}},
    {EXR_PATH_CLOSE,{{0}}}
  };
  exr_path_segment wide[5]={
    {EXR_PATH_MOVE,{{0.25,0.375}}},
    {EXR_PATH_LINE,{{159.75,0.25}}},
    {EXR_PATH_LINE,{{159.5,119.625}}},
    {EXR_PATH_LINE,{{0.375,119.5}}},
    {EXR_PATH_CLOSE,{{0}}}
  };
  exr_path_segment large[5],slice[5],disj_both[5],disj_x[5],disj_y[5],paint[5];
  exr_draw_style style=exr_draw_style_defaults();
  unsigned char parent_pixels[(size_t)W*H];
  uint32_t pl,pt,pr,pb;
  unsigned sparse_polls=0,wide_polls=0;
  size_t sparse_work,wide_work,parent_bytes;
  config.width=W; config.height=H; config.background=0xffffffffu;
  config.control.cancelled=count_cancel; config.control.context=&sparse_polls;
  OK(exr_canvas_create(&config,&c,&error));
  OK(exr_canvas_save(c,&error));
  OK(exr_canvas_clip(c,parent,5,NULL,EXR_FILL_NONZERO,&error));
  CHECK(c->clip && !c->clip->compact_height);
  pl=c->clip->dirty_left; pt=c->clip->dirty_top;
  pr=c->clip->dirty_right; pb=c->clip->dirty_bottom;
  CHECK(pl==61 && pt==43 && pr==99 && pb==77);
  CHECK(c->clip->bitmap.stride==W);
  memcpy(parent_pixels,c->clip->bitmap.pixels,sizeof(parent_pixels));
  parent_bytes=c->mask_bytes;

  /* Compare exact work and cancellation callback counts against a wide
     noncompact parent for the same large fractional rectangle clip. */
  config.control.context=&wide_polls;
  OK(exr_canvas_create(&config,&wide_c,&error));
  OK(exr_canvas_save(wide_c,&error));
  OK(exr_canvas_clip(wide_c,wide,5,NULL,EXR_FILL_NONZERO,&error));
  CHECK(wide_c->clip && !wide_c->clip->compact_height);
  /* Curve flattening also polls on multiples of 256 cumulative work
     units. Align the starting counter after drawing different parents. */
  size_t initial=c->work.used>wide_c->work.used ? c->work.used : wide_c->work.used;
  c->work.used=wide_c->work.used=initial;
  rectangle(large,0,0,159.75,119.625);

  /* Repeated nested large rectangle save/restore/reuse preserves
     parent coverage and the usual mask budget. */
  for(unsigned rep=0;rep<4;rep++) {
    OK(exr_canvas_save(wide_c,&error));
    wide_polls=0; wide_work=wide_c->work.used;
    OK(exr_canvas_clip(wide_c,large,5,NULL,EXR_FILL_NONZERO,&error));
    wide_work=wide_c->work.used-wide_work;
    OK(exr_canvas_save(c,&error));
    sparse_polls=0; sparse_work=c->work.used;
    OK(exr_canvas_clip(c,large,5,NULL,EXR_FILL_NONZERO,&error));
    sparse_work=c->work.used-sparse_work;
    CHECK(sparse_polls==wide_polls && sparse_work==wide_work);
    CHECK(c->clip && !c->clip->compact_height);
    CHECK(c->mask_bytes==parent_bytes*2 && c->mask_count==2);
    CHECK(!memcmp(c->clip->bitmap.pixels,parent_pixels,sizeof(parent_pixels)));
    OK(exr_canvas_restore(wide_c,&error));
    OK(exr_canvas_restore(c,&error));
    CHECK(c->mask_bytes==parent_bytes && c->mask_count==1);
  }

  exr_canvas_free(wide_c);
  /* Large rectangle with fractional edges slicing through the sparse parent. */
  rectangle(slice,0.25,0.375,79.5,59.25);
  OK(exr_canvas_save(c,&error));
  OK(exr_canvas_clip(c,slice,5,NULL,EXR_FILL_NONZERO,&error));
  CHECK(c->clip && !c->clip->compact_height);
  CHECK(c->clip->bitmap.pixels[59*W+79]==120);
  CHECK(c->clip->bitmap.pixels[55*W+79]==191);
  CHECK(c->clip->bitmap.pixels[59*W+70]==159);
  CHECK(c->clip->bitmap.pixels[55*W+80]==0);
  CHECK(c->clip->bitmap.pixels[60*W+70]==0);
  rectangle(paint,0,0,159.5,119.375);
  style.flags=EXR_DRAW_FILL; style.fill=0x204080ffu;
  OK(exr_canvas_path(c,paint,5,NULL,&style,&error));
  {
    const exr_bitmap *b=exr_canvas_bitmap(c);
    const unsigned char *edge=b->pixels+59*b->stride+79*4;
    pixel(b,75,55,0x20,0x40,0x80);
    CHECK(edge[0]>0x20 && edge[0]<255 && edge[3]==255);
    pixel(b,0,0,255,255,255); pixel(b,80,55,255,255,255);
    pixel(b,70,60,255,255,255); pixel(b,159,119,255,255,255);
  }
  OK(exr_canvas_restore(c,&error));

  /* Disjoint clips (both axes, X-only, Y-only) remain
     empty even when reusing a previously dirty spare mask. */
  rectangle(disj_both,120.25,90.5,20.5,15.25);
  rectangle(disj_x,10.25,50.5,20.5,15.25);
  rectangle(disj_y,70.25,10.5,20.5,15.25);
  const exr_path_segment *disjoint[3]={disj_both,disj_x,disj_y};
  for(unsigned i=0;i<3;i++) {
    OK(exr_canvas_save(c,&error));
    OK(exr_canvas_clip(c,disjoint[i],5,NULL,EXR_FILL_NONZERO,&error));
    CHECK(c->clip && !c->clip->compact_height);
    CHECK(all_zero(c->clip->bitmap.pixels,(size_t)c->clip->bitmap.stride*c->clip->bitmap.height));
    /* Nested large rectangle against the empty clip stays valid empty. */
    OK(exr_canvas_save(c,&error));
    OK(exr_canvas_clip(c,large,5,NULL,EXR_FILL_NONZERO,&error));
    CHECK(all_zero(c->clip->bitmap.pixels,(size_t)c->clip->bitmap.stride*c->clip->bitmap.height));
    OK(exr_canvas_path(c,paint,5,NULL,&style,&error));
    pixel(exr_canvas_bitmap(c),130,96,255,255,255);
    pixel(exr_canvas_bitmap(c),20,58,255,255,255);
    pixel(exr_canvas_bitmap(c),80,18,255,255,255);
    OK(exr_canvas_restore(c,&error));
    OK(exr_canvas_restore(c,&error));
  }
  OK(exr_canvas_restore(c,&error));
  CHECK(!c->clip && c->mask_bytes==0);
  exr_canvas_free(c);
}
int main(void) {
  sparse_dense_rect_clip();
  repeated_quad_clip();
  plot_markers();
  retained_fill();compact_group_fill();
  fractional_clip_rows(0); fractional_clip_rows(1); fractional_full_span_clip(); backgrounds(); clip_and_ownership();
  stroke_and_images(); drawing_sink(); failures(); group_churn(); sparse_isolated_group();
  path_cache_and_solid_clip(0); path_cache_and_solid_clip(1);
  buffer_pool_zero_state();layer_zero_recycle();
  printf("%u native canvas checks passed\n",checks); return 0;
}
