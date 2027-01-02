/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include "../src/vector_internal.h"
#include "../src/pixels_internal.h"
#include <fenv.h>
static exr_error error; static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
static exr_bitmap bitmap(unsigned channels,unsigned value) {
  exr_bitmap out={0}; out.width=out.height=8; out.channels=channels; out.stride=8*channels; out.pixels=malloc((size_t)out.stride*out.height);
  CHECK(out.pixels); memset(out.pixels,value,(size_t)out.stride*out.height); return out;
}
static void rectangle(exr_vector_edge *edges,double left,double top,double right,double bottom,int reverse) {
  double x[4]={left,right,right,left},y[4]={top,top,bottom,bottom}; size_t i;
  for(i=0;i<4;i++) { size_t a=reverse ? 3-i : i,b=reverse ? (6-i)%4 : (i+1)%4; edges[i]=(exr_vector_edge){x[a],y[a],x[b],y[b]}; }
}
static unsigned pixel(const exr_bitmap *out,unsigned x,unsigned y,unsigned channel) { return out->pixels[(size_t)y*out->stride+x*out->channels+channel]; }
static void mask_fill_equivalence(void) {
  exr_bitmap mask=bitmap(1,0),rgba=bitmap(4,0),clip=bitmap(1,0);
  unsigned trial,i;exr_raster_work work={0};
  for(trial=0;trial<100;trial++) {
    double shift=(trial-50.)/97.;
    exr_vector_edge edges[5]={{-1+shift,.1,5.7,1.3},{5.7,1.3,8.2,5.1},
      {8.2,5.1,3.2+shift,7.9},{3.2+shift,7.9,.2,4.2},{.2,4.2,-1+shift,.1}};
    for(i=0;i<64;i++) {
      mask.pixels[i]=(unsigned char)(i*31+trial);
      memset(rgba.pixels+4*i,mask.pixels[i],3);rgba.pixels[4*i+3]=255;
      clip.pixels[i]=(unsigned char)(i*17+trial*3);
    }
    work.used=0;OK(exr_vector_fill(&mask,edges,5,EXR_VECTOR_EVENODD,0xffffffff,trial&1 ? &clip : NULL,&work,NULL,&error));
    work.used=0;OK(exr_vector_fill(&rgba,edges,5,EXR_VECTOR_EVENODD,0xffffffff,trial&1 ? &clip : NULL,&work,NULL,&error));
    for(i=0;i<64;i++) CHECK(mask.pixels[i]==rgba.pixels[4*i] && mask.pixels[i]==rgba.pixels[4*i+1] && mask.pixels[i]==rgba.pixels[4*i+2]);
  }
  free(mask.pixels);free(rgba.pixels);free(clip.pixels);
}
/* An all-white mask forces the general scan converter. Check fractional
   boundaries, coincident intersections and overflow of short scanlines. */
static void small_path_equivalence(void) {
  exr_bitmap a=bitmap(4,0),b=bitmap(4,0),clip=bitmap(1,255);
  uint32_t seed=12345;
  /* Two narrow strokes across the four-lane boundary. Move the top
     and bottom just across sample centres, including clipped rows. */
  for(int row=-4;row<32;row++) for(int step=-1;step<=1;step++) {
    exr_vector_edge edges[8];
    exr_raster_work fast={0},reference={0};
    double shift=step*0x1p-40,top=.125+row*.25+shift;
    rectangle(edges,.25+shift,top,4.0+shift,top+1.5,0);
    rectangle(edges+4,4.5-shift,top-.25,7.75-shift,top+1.25,1);
    memset(a.pixels,255,256);memcpy(b.pixels,a.pixels,256);
    OK(exr_vector_fill(&a,edges,8,EXR_VECTOR_NONZERO,0x000000ff,NULL,&fast,NULL,&error));
    OK(exr_vector_fill(&b,edges,8,EXR_VECTOR_NONZERO,0x000000ff,&clip,&reference,NULL,&error));
    CHECK(fast.used==reference.used && !memcmp(a.pixels,b.pixels,256));
  }
  for(unsigned trial=0;trial<512;trial++) {
    exr_vector_edge edges[28];
    unsigned count=3+trial%26;
    double x[28],y[28];
    exr_raster_work fast={0},reference={0};
    for(unsigned i=0;i<count;i++) {
      seed=1664525u*seed+1013904223u;x[i]=((int)(seed>>24)-64)/16.;
      seed=1664525u*seed+1013904223u;y[i]=((int)(seed>>24)-64)/16.;
    }
    for(unsigned i=0;i<count;i++) {
      unsigned j=(i+1)%count;
      edges[i]=(exr_vector_edge){x[i],y[i],x[j],y[j]};
    }
    memset(a.pixels,trial%256,256);memcpy(b.pixels,a.pixels,256);
    OK(exr_vector_fill(&a,edges,count,EXR_VECTOR_NONZERO,0x352688ff,NULL,&fast,NULL,&error));
    OK(exr_vector_fill(&b,edges,count,EXR_VECTOR_NONZERO,0x352688ff,&clip,&reference,NULL,&error));
    CHECK(fast.used==reference.used && !memcmp(a.pixels,b.pixels,256));
    /* A full clip forces the general scan converter. Compare the group
       state before any byte conversion can hide a rounding difference. */
    float fa[64*5]={0},fb[64*5]={0};
    exr_composite_state sa={.pixels=fa,.depth=1,.isolated=1,.left=8,.top=8},sb=sa;
    sb.pixels=fb;
    fast.used=reference.used=0;
    OK(exr_vector_fill_blend(&a,edges,count,EXR_VECTOR_NONZERO,0x352688ff,NULL,EXR_BLEND_NORMAL,&sa,&fast,NULL,&error));
    OK(exr_vector_fill_blend(&b,edges,count,EXR_VECTOR_NONZERO,0x352688ff,&(exr_clip_mask){.bitmap=clip},
                             EXR_BLEND_NORMAL,&sb,&reference,NULL,&error));
    CHECK(fast.used==reference.used && !memcmp(a.pixels,b.pixels,256) && !memcmp(fa,fb,sizeof(fa)));
    /* Commit over opaque paper. A distinct copy of the backdrop forces
       ordinary removal even though its contents are identical. */
    sa.isolated=0;sa.backdrop=a;
    unsigned char original[256];
    memset(a.pixels,255,256);
    for(int j=0;j<64;j++) {
      if(trial&1) a.pixels[j*4]=(unsigned char)(j*7);
      if(trial&2) fa[5*j+1]=fa[5*j+2]=fa[5*j];
    }
    memcpy(b.pixels,a.pixels,256);memcpy(original,a.pixels,256);
    sb=sa;sb.backdrop.pixels=original;
    unsigned char source[256]={0};
    exr_bitmap src={8,8,32,source,4};
    double opacity=(trial&4) ? .37 : 1;
    fast.used=reference.used=0;
    OK(exr_composite_frame(&a,&src,opacity,EXR_BLEND_NORMAL,NULL,NULL,&sa,NULL,0,0,&fast,NULL,&error));
    OK(exr_composite_frame(&b,&src,opacity,EXR_BLEND_NORMAL,NULL,NULL,&sb,NULL,0,0,&reference,NULL,&error));
    CHECK(fast.used==reference.used && !memcmp(a.pixels,b.pixels,256));
  }
  free(a.pixels);free(b.pixels);free(clip.pixels);
}
static int cancel(void *context) { unsigned *calls=context; return ++*calls>=3; }
static int keep_drawing(void *context) { (void)context; return 0; }
static void compound_spans(void) {
  unsigned char fill[]={255,255,255,0,80,0,0,0},stroke[]={0,0,255,255,100,0,0,0};
  unsigned char clip[]={255,255,255,255,128,255,0,255},actual[32],reference[32];
  const exr_bitmap fm={8,1,8,fill,1},sm={8,1,8,stroke,1},cm={8,1,8,clip,1};
  exr_bitmap fast={8,1,32,actual,4},slow={8,1,32,reference,4};
  const uint32_t bounds[]={0,0,8,1};
  const size_t limit=(size_t)256*1024*1024;
  exr_raster_work a={0},b={.used=limit-(8+5*12)};
  for(size_t i=0;i<sizeof(actual);i++) actual[i]=reference[i]=(unsigned char)(i*13);
  OK(exr_composite_compound(&fast,&fm,&sm,bounds,0xaabbccff,0x112233ff,EXR_BLEND_NORMAL,&(exr_clip_mask){.bitmap=cm},NULL,&a,NULL,&error));
  OK(exr_composite_compound(&slow,&fm,&sm,bounds,0xaabbccff,0x112233ff,EXR_BLEND_NORMAL,&(exr_clip_mask){.bitmap=cm},NULL,&b,NULL,&error));
  CHECK(a.used==8+5*12 && b.used==limit && !memcmp(actual,reference,sizeof(actual)));
  CHECK(!memcmp(actual,"\xaa\xbb\xcc\xff\xaa\xbb\xcc\xff\x11\x22\x33\xff\x11\x22\x33\xff",16));
  /* Exhaustive check of fast opaque normal-blend AA and offset masks against the slow path. */
  {
    const unsigned char vals[]={0,1,37,127,128,219,254,255};
    unsigned char fbuf[64],sbuf[64],cbuf[16*8],fast_px[16*8*4],slow_px[16*8*4];
    const exr_bitmap tight_f={8,8,8,fbuf,1},tight_s={8,8,8,sbuf,1};
    unsigned char full_f[16*8],full_s[16*8];
    const exr_bitmap big_f={16,8,16,full_f,1},big_s={16,8,16,full_s,1},big_c={16,8,16,cbuf,1};
    const uint32_t bnds[]={5,0,13,8};
    memset(full_f,0,sizeof(full_f)); memset(full_s,0,sizeof(full_s));
    for(unsigned y=0;y<8;y++) for(unsigned x=0;x<8;x++) {
      fbuf[y*8+x]=full_f[y*16+5+x]=vals[x];
      sbuf[y*8+x]=full_s[y*16+5+x]=vals[y];
    }
    for(unsigned use_clip=0;use_clip<2;use_clip++) for(unsigned bg_a=0;bg_a<3;bg_a++) {
      exr_bitmap fbm={16,8,64,fast_px,4},sbm={16,8,64,slow_px,4};
      for(size_t i=0;i<16*8;i++) {
        fast_px[i*4+0]=slow_px[i*4+0]=(unsigned char)(i*19+7);
        fast_px[i*4+1]=slow_px[i*4+1]=(unsigned char)(i*31+3);
        fast_px[i*4+2]=slow_px[i*4+2]=(unsigned char)(i*43+11);
        fast_px[i*4+3]=slow_px[i*4+3]=bg_a==0 ? 255 : bg_a==1 ? 0 : (unsigned char)((i*29)%255);
        cbuf[i]=vals[(i*3+use_clip)%8];
      }
      exr_raster_work wf={0},ws={0};
      exr_composite_state slow_state={0};
      OK(exr_composite_compound_at(&fbm,&tight_f,&tight_s,5,0,bnds,0x357bd1ff,0xd94e2aff,EXR_BLEND_NORMAL,use_clip ? &(exr_clip_mask){.bitmap=big_c} : NULL,NULL,&wf,NULL,&error));
      OK(exr_composite_compound(&sbm,&big_f,&big_s,bnds,0x357bd1ff,0xd94e2aff,EXR_BLEND_NORMAL,use_clip ? &(exr_clip_mask){.bitmap=big_c} : NULL,&slow_state,&ws,NULL,&error));
      CHECK(!memcmp(fast_px,slow_px,sizeof(fast_px)));
    }
  }
}
static void stable_clip_rows(void) {
  exr_vector_edge edges[8];
  exr_bitmap actual=bitmap(1,0),reference=bitmap(1,0),clip=bitmap(1,0);
  exr_control control={0};
  control.cancelled=keep_drawing;
  rectangle(edges,.2,.125,7.6,7.875,0);
  rectangle(edges+4,2.3,2.875,5.1,5.125,1);
  for(size_t i=0;i<64;i++) clip.pixels[i]=(unsigned char)(i*37);
  for(unsigned sloped=0;sloped<2;sloped++) {
    if(sloped) edges[4].x0=edges[7].x1=2.7;
    for(unsigned rule=0;rule<2;rule++) {
      exr_vector_rule fill_rule=rule ? EXR_VECTOR_EVENODD : EXR_VECTOR_NONZERO;
      for(size_t remaining=0;remaining<=1024;remaining++) {
        exr_raster_work a={.used=(size_t)256*1024*1024-remaining},b=a;
        memset(actual.pixels,17,64);memset(reference.pixels,17,64);
        exr_status s=exr_vector_fill(&actual,edges,8,fill_rule,0xffffffff,&clip,&a,NULL,&error);
        exr_status t=exr_vector_fill(&reference,edges,8,fill_rule,0xffffffff,&clip,&b,&control,&error);
        CHECK(s==t && a.used==b.used && !memcmp(actual.pixels,reference.pixels,64));
      }
    }
  }
  free(actual.pixels);free(reference.pixels);free(clip.pixels);
}
static double segment_distance(exr_vector_point p,exr_vector_point a,exr_vector_point b) {
  double length=hypot(b.x-a.x,b.y-a.y),left=hypot(p.x-a.x,p.y-a.y),right=hypot(p.x-b.x,p.y-b.y);
  if(!length || left*left>=right*right+length*length || right*right>=left*left+length*length) return fmin(left,right);
  return fabs((b.x-a.x)*(a.y-p.y)-(a.x-p.x)*(b.y-a.y))/length;
}
static void curve_distance(const exr_vector_polyline *path,const exr_vector_point *p,unsigned degree,const double *m,double tolerance) {
  unsigned i; size_t j;
  for(i=0;i<=1000;i++) {
    double t=i/1000.0,s=1-t,distance=1e20; exr_vector_point point;
    if(degree==2) { point.x=s*s*p[0].x+2*s*t*p[1].x+t*t*p[2].x; point.y=s*s*p[0].y+2*s*t*p[1].y+t*t*p[2].y; }
    else { point.x=s*s*s*p[0].x+3*s*s*t*p[1].x+3*s*t*t*p[2].x+t*t*t*p[3].x; point.y=s*s*s*p[0].y+3*s*s*t*p[1].y+3*s*t*t*p[2].y+t*t*t*p[3].y; }
    if(m) { exr_vector_point original=point; point.x=m[0]*original.x+m[2]*original.y+m[4]; point.y=m[1]*original.x+m[3]*original.y+m[5]; }
    for(j=1;j<path->point_count;j++) distance=fmin(distance,segment_distance(point,path->points[j-1],path->points[j]));
    CHECK(distance<=tolerance+1e-8);
  }
}
static void curves(void) {
  const double transform[6]={2,.5,-.25,3,10,-2}; const exr_vector_point quadratic[3]={{1,7},{4,-3},{7,7}},cubic[4]={{0,0},{10,0},{-10,0},{1,0}};
  exr_vector_segment segments[4]={{EXR_VECTOR_MOVE,{{1,7}}},{EXR_VECTOR_QUAD,{{4,-3},{7,7}}},{EXR_VECTOR_CLOSE,{{0,0}}}};
  exr_vector_polyline path={0}; exr_vector_edge *edges=NULL; size_t count=0,i;exr_raster_work work={0};
  OK(exr_vector_flatten(segments,3,transform,.125,&path,&work,NULL,&error));
  CHECK(path.contour_count==1 && path.contours[0].closed && path.point_count>2); curve_distance(&path,quadratic,2,transform,.125);
  OK(exr_vector_edges(&path,0,&edges,&count,&work,NULL,&error)); CHECK(count==path.point_count && edges[count-1].x1==path.points[0].x);
  {
    exr_vector_polyline spare={0},again={0};
    exr_vector_edge small[64],*actual=NULL;
    size_t n=0;
    exr_raster_work repeated={0};
    OK(exr_vector_flatten(segments,3,transform,.125,&spare,NULL,NULL,&error));
    exr_vector_point *storage=spare.points;
    OK(exr_vector_flatten_spare(segments,3,transform,.125,&again,&repeated,NULL,&error,&spare));
    CHECK(!spare.points && !spare.contours && again.points==storage);
    OK(exr_vector_edges_buffered(&again,0,&actual,&n,&repeated,NULL,&error,small,64));
    CHECK(actual==small && n==count && repeated.used==work.used && !memcmp(actual,edges,n*sizeof(*edges)));
    OK(exr_vector_edges_buffered(&again,0,&actual,&n,&repeated,NULL,&error,small,1));
    CHECK(actual!=small && n==count && !memcmp(actual,edges,n*sizeof(*edges)));
    free(actual);
    exr_vector_polyline_free(&again);
  }
  free(edges); exr_vector_polyline_free(&path); CHECK(!path.points && !path.contours);
  OK(exr_vector_flatten(segments,3,NULL,.05,&path,&work,NULL,&error));
  OK(exr_vector_edges(&path,1,&edges,&count,&work,NULL,&error));
  { exr_bitmap image=bitmap(1,255); OK(exr_vector_fill(&image,edges,count,EXR_VECTOR_NONZERO,0x000000ff,NULL,&work,NULL,&error));
    CHECK(pixel(&image,4,4,0)==0 && pixel(&image,0,4,0)==255 && pixel(&image,4,0,0)==255 && pixel(&image,4,7,0)==255); free(image.pixels);
  }
  free(edges); exr_vector_polyline_free(&path);
  segments[0]=(exr_vector_segment){EXR_VECTOR_MOVE,{{0,0}}}; segments[1]=(exr_vector_segment){EXR_VECTOR_CUBIC,{{10,0},{-10,0},{1,0}}};
  OK(exr_vector_flatten(segments,2,NULL,.01,&path,&work,NULL,&error)); CHECK(path.point_count>2); curve_distance(&path,cubic,3,NULL,.01);
  { double low=0,high=0; for(i=0;i<path.point_count;i++) { low=fmin(low,path.points[i].x); high=fmax(high,path.points[i].x); } CHECK(low<-1 && high>2); }
  exr_vector_polyline_free(&path);
  segments[1]=(exr_vector_segment){EXR_VECTOR_LINE,{{2,0}}}; segments[2].verb=EXR_VECTOR_CLOSE; segments[3]=(exr_vector_segment){EXR_VECTOR_LINE,{{0,2}}};
  OK(exr_vector_flatten(segments,4,NULL,.25,&path,&work,NULL,&error)); CHECK(path.contour_count==2 && path.contours[0].closed && !path.contours[1].closed && path.contours[1].count==2);
  OK(exr_vector_edges(&path,0,&edges,&count,&work,NULL,&error)); CHECK(count==3); free(edges);
  OK(exr_vector_edges(&path,1,&edges,&count,&work,NULL,&error)); CHECK(count==4); free(edges); exr_vector_polyline_free(&path);
  CHECK(exr_vector_flatten(segments+1,1,NULL,.25,&path,&work,NULL,&error)==EXR_ARGUMENT && !path.points);
  CHECK(exr_vector_flatten(segments,4,NULL,0,&path,&work,NULL,&error)==EXR_ARGUMENT);
  CHECK(exr_vector_flatten(segments,1048577,NULL,.25,&path,&work,NULL,&error)==EXR_LIMIT);
  segments[0].points[0].x=INFINITY; CHECK(exr_vector_flatten(segments,4,NULL,.25,&path,&work,NULL,&error)==EXR_ARGUMENT && !path.points && !path.contours);
  segments[0].points[0].x=1e7; CHECK(exr_vector_flatten(segments,4,transform,.25,&path,&work,NULL,&error)==EXR_LIMIT && !path.points);
  segments[0].points[0].x=0;
  { exr_control control={0}; unsigned calls=2; control.cancelled=cancel; control.context=&calls;
    CHECK(exr_vector_flatten(segments,4,NULL,.25,&path,&work,&control,&error)==EXR_CANCELLED && !path.points);
  }
  { exr_raster_work limited={.used=(size_t)256*1024*1024}; CHECK(exr_vector_flatten(segments,4,NULL,.25,&path,&limited,NULL,&error)==EXR_LIMIT && !path.points); }
  OK(exr_vector_flatten(NULL,0,NULL,.25,&path,&work,NULL,&error)); CHECK(!path.point_count && !path.contour_count); exr_vector_polyline_free(&path);
}
static exr_bitmap stroked(const exr_vector_polyline *source,const exr_vector_stroke_style *style,const double *matrix,uint32_t color) {
  exr_vector_polyline outline={0}; exr_vector_edge *edges=NULL; size_t count;exr_raster_work work={0}; exr_bitmap image=bitmap(1,255);
  OK(exr_vector_stroke(source,style,matrix,.01,&outline,&work,NULL,&error));
  OK(exr_vector_edges(&outline,0,&edges,&count,&work,NULL,&error));
  OK(exr_vector_fill(&image,edges,count,EXR_VECTOR_NONZERO,color,NULL,&work,NULL,&error));
  free(edges); exr_vector_polyline_free(&outline); return image;
}
static void strokes(void) {
  exr_vector_segment commands[5]={{EXR_VECTOR_MOVE,{{2,4}}},{EXR_VECTOR_LINE,{{6,4}}}};
  exr_vector_polyline line={0},out={0}; exr_vector_stroke_style style={2,10,EXR_VECTOR_BUTT,EXR_VECTOR_MITER}; exr_bitmap image; size_t i;exr_raster_work work={0};
  OK(exr_vector_flatten(commands,2,NULL,.1,&line,&work,NULL,&error));
  image=stroked(&line,&style,NULL,0x000000ff); CHECK(pixel(&image,1,3,0)==255 && pixel(&image,2,3,0)==0 && pixel(&image,5,4,0)==0 && pixel(&image,6,3,0)==255); free(image.pixels);
  style.cap=EXR_VECTOR_SQUARE; image=stroked(&line,&style,NULL,0x000000ff); CHECK(pixel(&image,1,3,0)==0 && pixel(&image,6,4,0)==0 && pixel(&image,0,4,0)==255); free(image.pixels);
  style.cap=EXR_VECTOR_ROUND_CAP; image=stroked(&line,&style,NULL,0x000000ff); CHECK(pixel(&image,1,3,0)>30 && pixel(&image,1,3,0)<90 && pixel(&image,3,3,0)==0 && pixel(&image,0,3,0)==255); free(image.pixels);
  exr_vector_polyline_free(&line);
  commands[0].points[0]=(exr_vector_point){1,5}; commands[1].points[0]=(exr_vector_point){5,5}; commands[2]=(exr_vector_segment){EXR_VECTOR_LINE,{{5,1}}};
  OK(exr_vector_flatten(commands,3,NULL,.1,&line,&work,NULL,&error)); style.cap=EXR_VECTOR_BUTT;
  image=stroked(&line,&style,NULL,0x000000ff); CHECK(pixel(&image,5,5,0)==0); free(image.pixels);
  style.join=EXR_VECTOR_BEVEL; image=stroked(&line,&style,NULL,0x000000ff); CHECK(pixel(&image,5,5,0)==127); free(image.pixels);
  style.join=EXR_VECTOR_ROUND_JOIN; image=stroked(&line,&style,NULL,0x000000ff); CHECK(pixel(&image,5,5,0)>30 && pixel(&image,5,5,0)<90); free(image.pixels);
  style.join=EXR_VECTOR_MITER; style.miter_limit=1; image=stroked(&line,&style,NULL,0x000000ff); CHECK(pixel(&image,5,5,0)==127); free(image.pixels);
  style.miter_limit=10; image=stroked(&line,&style,NULL,0x00000080); CHECK(pixel(&image,4,4,0)==127); free(image.pixels); exr_vector_polyline_free(&line);
  commands[0].points[0]=(exr_vector_point){4,4}; commands[1].points[0]=(exr_vector_point){4.1,4}; commands[2].points[0]=(exr_vector_point){4.1,4.1};
  OK(exr_vector_flatten(commands,3,NULL,.1,&line,&work,NULL,&error)); style.width=4; style.join=EXR_VECTOR_ROUND_JOIN;
  image=stroked(&line,&style,NULL,0x000000ff); CHECK(pixel(&image,3,3,0)==255 && pixel(&image,4,3,0)==0); free(image.pixels); exr_vector_polyline_free(&line);
  style.join=EXR_VECTOR_MITER;
  commands[0].points[0]=(exr_vector_point){1,2}; commands[1].points[0]=(exr_vector_point){3,2};
  OK(exr_vector_flatten(commands,2,NULL,.1,&line,&work,NULL,&error));
  { const double matrix[6]={2,0,0,3,0,0}; style.width=0; image=stroked(&line,&style,matrix,0x000000ff);
    CHECK(pixel(&image,3,5,0)==127 && pixel(&image,3,6,0)==127 && pixel(&image,3,4,0)==255); free(image.pixels);
    style.width=2; image=stroked(&line,&style,matrix,0x000000ff); CHECK(pixel(&image,3,4,0)==0 && pixel(&image,1,4,0)==255); free(image.pixels);
  }
  exr_vector_polyline_free(&line);
  commands[0].points[0]=(exr_vector_point){4,4}; commands[1].points[0]=(exr_vector_point){4,4}; style.width=4; style.cap=EXR_VECTOR_ROUND_CAP;
  OK(exr_vector_flatten(commands,2,NULL,.1,&line,&work,NULL,&error)); image=stroked(&line,&style,NULL,0x000000ff);
  CHECK(pixel(&image,4,4,0)==0 && pixel(&image,1,4,0)==255); free(image.pixels);
  style.cap=EXR_VECTOR_BUTT; image=stroked(&line,&style,NULL,0x000000ff); for(i=0;i<64;i++) CHECK(image.pixels[i]==255); free(image.pixels);
  style.width=-1; CHECK(exr_vector_stroke(&line,&style,NULL,.1,&out,&work,NULL,&error)==EXR_ARGUMENT && !out.points); style.width=2;
  style.miter_limit=.5; CHECK(exr_vector_stroke(&line,&style,NULL,.1,&out,&work,NULL,&error)==EXR_ARGUMENT && !out.points); style.miter_limit=10;
  { exr_control control={0}; unsigned calls=2; control.context=&calls; control.cancelled=cancel;
    CHECK(exr_vector_stroke(&line,&style,NULL,.1,&out,&work,&control,&error)==EXR_CANCELLED && !out.points);
  }
  CHECK(exr_vector_stroke(&line,&style,NULL,.1,&line,&work,NULL,&error)==EXR_ARGUMENT && line.points);
  { exr_raster_work limited={.used=(size_t)256*1024*1024}; CHECK(exr_vector_stroke(&line,&style,NULL,.1,&out,&limited,NULL,&error)==EXR_LIMIT && !out.points); }
  exr_vector_polyline_free(&line);
}
static void interval(const exr_vector_polyline *path,size_t index,double first,double last) {
  const exr_vector_contour *c; CHECK(index<path->contour_count); c=&path->contours[index];
  CHECK(fabs(path->points[c->start].x-first)<1e-9 && fabs(path->points[c->start+c->count-1].x-last)<1e-9);
}
static void dashes(void) {
  exr_vector_segment commands[5]={{EXR_VECTOR_MOVE,{{0,4}}},{EXR_VECTOR_LINE,{{12,4}}}};
  exr_vector_polyline line={0},dashed={0}; size_t i;exr_raster_work work={0}; const double pattern[2]={2,1},odd[3]={2,1,1},dots[2]={0,2},zero_gap[2]={2,0};
  OK(exr_vector_flatten(commands,2,NULL,.1,&line,&work,NULL,&error));
  OK(exr_vector_dash(&line,pattern,2,0,&dashed,&work,NULL,&error)); CHECK(dashed.contour_count==4);
  for(i=0;i<4;i++) interval(&dashed,i,3*(double)i,3*(double)i+2);
  exr_vector_polyline_free(&dashed);
  OK(exr_vector_dash(&line,pattern,2,-1,&dashed,&work,NULL,&error)); CHECK(dashed.contour_count==4); interval(&dashed,0,1,3); interval(&dashed,3,10,12); exr_vector_polyline_free(&dashed);
  OK(exr_vector_dash(&line,odd,3,0,&dashed,&work,NULL,&error)); CHECK(dashed.contour_count==5); interval(&dashed,0,0,2); interval(&dashed,1,3,4); interval(&dashed,2,6,7); interval(&dashed,4,11,12); exr_vector_polyline_free(&dashed);
  OK(exr_vector_dash(&line,dots,2,0,&dashed,&work,NULL,&error)); CHECK(dashed.contour_count==7);
  for(i=0;i<7;i++) { CHECK(dashed.contours[i].count==2); interval(&dashed,i,2*(double)i,2*(double)i); } exr_vector_polyline_free(&dashed);
  OK(exr_vector_dash(&line,zero_gap,2,0,&dashed,&work,NULL,&error)); CHECK(dashed.contour_count==6); interval(&dashed,5,10,12); exr_vector_polyline_free(&dashed);
  OK(exr_vector_dash(&line,NULL,0,0,&dashed,&work,NULL,&error)); CHECK(dashed.point_count==line.point_count && dashed.points!=line.points && !memcmp(dashed.points,line.points,line.point_count*sizeof(*line.points))); exr_vector_polyline_free(&dashed); exr_vector_polyline_free(&line);
  commands[1].points[0].x=3; commands[2]=(exr_vector_segment){EXR_VECTOR_MOVE,{{10,4}}}; commands[3]=(exr_vector_segment){EXR_VECTOR_LINE,{{13,4}}};
  OK(exr_vector_flatten(commands,4,NULL,.1,&line,&work,NULL,&error));
  OK(exr_vector_dash(&line,pattern,2,1,&dashed,&work,NULL,&error)); CHECK(dashed.contour_count==4); interval(&dashed,0,0,1); interval(&dashed,1,2,3); interval(&dashed,2,10,11); interval(&dashed,3,12,13); exr_vector_polyline_free(&dashed); exr_vector_polyline_free(&line);
  commands[0].points[0]=(exr_vector_point){2,2}; commands[1].points[0]=(exr_vector_point){6,2}; commands[2]=(exr_vector_segment){EXR_VECTOR_LINE,{{6,6}}}; commands[3]=(exr_vector_segment){EXR_VECTOR_LINE,{{2,6}}}; commands[4]=(exr_vector_segment){EXR_VECTOR_CLOSE,{{0,0}}};
  OK(exr_vector_flatten(commands,5,NULL,.1,&line,&work,NULL,&error));
  { const double solid[2]={100,1}; OK(exr_vector_dash(&line,solid,2,0,&dashed,&work,NULL,&error)); CHECK(dashed.contour_count==1 && dashed.contours[0].closed); exr_vector_polyline_free(&dashed); }
  { const double wraps[2]={3,2}; exr_vector_contour *c;
    OK(exr_vector_dash(&line,wraps,2,0,&dashed,&work,NULL,&error)); CHECK(dashed.contour_count==3); c=&dashed.contours[2]; CHECK(c->count==3 && !c->closed);
    CHECK(dashed.points[c->start].x==2 && dashed.points[c->start].y==3 && dashed.points[c->start+1].x==2 && dashed.points[c->start+1].y==2 && dashed.points[c->start+2].x==5);
    exr_vector_polyline_free(&dashed);
  }
  { const double wraps[4]={0,0,3,2}; exr_vector_edge *edges=NULL; size_t count;
    OK(exr_vector_dash(&line,wraps,4,0,&dashed,&work,NULL,&error)); OK(exr_vector_edges(&dashed,0,&edges,&count,&work,NULL,&error)); CHECK(count>0); free(edges); exr_vector_polyline_free(&dashed);
  }
  { const double wraps[6]={0,0,3,0,0,2}; exr_vector_edge *edges=NULL; size_t count; exr_vector_contour *last;
    line.points[0].x=line.points[3].x=1;
    OK(exr_vector_dash(&line,wraps,6,0,&dashed,&work,NULL,&error)); CHECK(dashed.contour_count==11);
    last=&dashed.contours[10]; CHECK(last->count==2 && dashed.points[last->start].x==1 && dashed.points[last->start].y==2);
    OK(exr_vector_edges(&dashed,0,&edges,&count,&work,NULL,&error)); CHECK(count>0); free(edges); exr_vector_polyline_free(&dashed);
  }
  { const double invalid[2]={0,0}; CHECK(exr_vector_dash(&line,invalid,2,0,&dashed,&work,NULL,&error)==EXR_ARGUMENT && !dashed.points); }
  { const double invalid[2]={1,-1}; CHECK(exr_vector_dash(&line,invalid,2,0,&dashed,&work,NULL,&error)==EXR_ARGUMENT && !dashed.points); }
  { const double tiny[2]={1e-300,1e-300}; CHECK(exr_vector_dash(&line,tiny,2,0,&dashed,&work,NULL,&error)==EXR_LIMIT && !dashed.points); }
  /* The final half-ULP of a partially consumed dash rounds to the
     current point. Preserve the following gap rather than restarting. */
  { const double steps[2]={1,1}; exr_vector_polyline span={0};
    exr_vector_segment edge[2]={{EXR_VECTOR_MOVE,{{11274.75,0}}},{EXR_VECTOR_LINE,{{11278.75,0}}}};
    OK(exr_vector_flatten(edge,2,NULL,.1,&span,&work,NULL,&error));
    OK(exr_vector_dash(&span,steps,2,1-ldexp(1.,-40),&dashed,&work,NULL,&error));
    CHECK(dashed.contour_count==2);
    interval(&dashed,0,11275.75,11276.75);interval(&dashed,1,11277.75,11278.75);
    exr_vector_polyline_free(&span);exr_vector_polyline_free(&dashed);
  }
  /* The last interpolated point already rounds to the endpoint even
     though subtraction leaves a nonzero distance. */
  { const double steps[2]={1.92,1.92}; exr_vector_polyline span={0};
    exr_vector_segment edge[2]={{EXR_VECTOR_MOVE,{{92.16,0}}},{EXR_VECTOR_LINE,{{96,0}}}};
    OK(exr_vector_flatten(edge,2,NULL,.1,&span,&work,NULL,&error));
    OK(exr_vector_dash(&span,steps,2,0,&dashed,&work,NULL,&error));
    CHECK(dashed.contour_count==1); interval(&dashed,0,92.16,94.08);
    exr_vector_polyline_free(&span);exr_vector_polyline_free(&dashed);
  }
  CHECK(exr_vector_dash(&line,pattern,2,0,&line,&work,NULL,&error)==EXR_ARGUMENT && line.points);
  { exr_control control={0}; unsigned calls=2; control.context=&calls; control.cancelled=cancel;
    CHECK(exr_vector_dash(&line,pattern,2,0,&dashed,&work,&control,&error)==EXR_CANCELLED && !dashed.points);
  }
  exr_vector_polyline_free(&line);
  commands[0].points[0]=(exr_vector_point){0,4}; commands[1].points[0]=(exr_vector_point){8,4};
  OK(exr_vector_flatten(commands,2,NULL,.1,&line,&work,NULL,&error));
  { const double gaps[2]={2,2}; exr_vector_stroke_style style={2,10,EXR_VECTOR_BUTT,EXR_VECTOR_MITER}; exr_bitmap image;
    OK(exr_vector_dash(&line,gaps,2,0,&dashed,&work,NULL,&error)); image=stroked(&dashed,&style,NULL,0x000000ff);
    for(i=0;i<8;i++) CHECK(pixel(&image,(unsigned)i,3,0)==(i%4<2 ? 0 : 255));
    free(image.pixels);
    exr_vector_polyline_free(&dashed);
  }
  exr_vector_polyline_free(&line);
}
static void rectangle_fill_equivalence(void) {
  const uint32_t colors[]={0x123456ff,0xffffffff,0x000000ff,0xed5b27ff,0x49a2ef80};
  exr_vector_edge shapes[8][4],split[5],clip_edges[4];
  exr_bitmap clips[2]={bitmap(1,0),bitmap(1,0)};
  size_t shape,color,background,mask,channels;exr_raster_work work={0};
  rectangle(shapes[0],0,0,8,8,0); rectangle(shapes[1],1,2,6,7,0);
  rectangle(shapes[2],1,2,6,7,1); rectangle(shapes[3],-2,-1,5,6,0);
  rectangle(shapes[4],3,1,3,6,0); rectangle(shapes[5],1.25,1.25,6.75,6.75,0);
  /* Retraced edges have a nonempty bbox but enclose no area. */
  shapes[6][0]=(exr_vector_edge){1,1,6,1}; shapes[6][1]=(exr_vector_edge){6,1,1,1};
  shapes[6][2]=(exr_vector_edge){1,1,1,6}; shapes[6][3]=(exr_vector_edge){1,6,1,1};
  shapes[7][0]=(exr_vector_edge){1,1,6,1}; shapes[7][1]=(exr_vector_edge){6,1,5,6};
  shapes[7][2]=(exr_vector_edge){5,6,1,6}; shapes[7][3]=(exr_vector_edge){1,6,1,1};
  rectangle(clip_edges,1,2,7,7,0);
  OK(exr_vector_fill(&clips[0],clip_edges,4,EXR_VECTOR_NONZERO,0xffffffff,NULL,&work,NULL,&error));
  rectangle(clip_edges,.25,.5,6.75,7.25,0);
  OK(exr_vector_fill(&clips[1],clip_edges,4,EXR_VECTOR_NONZERO,0xffffffff,NULL,&work,NULL,&error));
  CHECK(clips[1].pixels[0]>0 && clips[1].pixels[0]<255 && pixel(&clips[1],2,2,0)==255);
  for(shape=0;shape<8;shape++) {
    const exr_vector_edge first=shapes[shape][0];
    double mx=(first.x0+first.x1)/2,my=(first.y0+first.y1)/2;
    split[0]=(exr_vector_edge){first.x0,first.y0,mx,my};
    split[1]=(exr_vector_edge){mx,my,first.x1,first.y1};
    memcpy(split+2,shapes[shape]+1,3*sizeof(*split));
    for(channels=1;channels<=4;channels+=3) for(background=0;background<3;background++) for(color=0;color<5;color++) for(mask=0;mask<3;mask++) {
      exr_bitmap actual=bitmap((unsigned)channels,background==1 ? 255 : 0),reference=bitmap((unsigned)channels,background==1 ? 255 : 0);
      const exr_bitmap *clip=mask ? &clips[mask-1] : NULL;
      if(background==2) {
        size_t i;
        if(channels==1) { memset(actual.pixels,128,64); memset(reference.pixels,128,64); }
        else for(i=0;i<64;i++) {
          unsigned char rgba[4]={73,162,239,128};
          memcpy(actual.pixels+i*4,rgba,4); memcpy(reference.pixels+i*4,rgba,4);
        }
      }
      work.used=0;
      OK(exr_vector_fill(&actual,shapes[shape],4,EXR_VECTOR_NONZERO,colors[color],clip,&work,NULL,&error));
      /* A collinear midpoint preserves coverage while count=5 forces the
         ordinary scanline rasterizer, independently of the rectangle path. */
      OK(exr_vector_fill(&reference,split,5,EXR_VECTOR_NONZERO,colors[color],clip,&work,NULL,&error));
      CHECK(!memcmp(actual.pixels,reference.pixels,(size_t)actual.stride*actual.height));
      free(actual.pixels); free(reference.pixels);
    }
  }
  for(channels=1;channels<=4;channels+=3) {
    exr_bitmap image=bitmap((unsigned)channels,255); exr_control control={0}; unsigned calls=0;
    control.cancelled=cancel; control.context=&calls; work.used=0;
    CHECK(exr_vector_fill(&image,shapes[0],4,EXR_VECTOR_NONZERO,0x123456ff,NULL,&work,&control,&error)==EXR_CANCELLED);
    CHECK(pixel(&image,0,0,0)==(channels==1 ? 46 : 0x12) && pixel(&image,0,1,0)==255);
    work.used=(size_t)256*1024*1024-4;
    CHECK(exr_vector_fill(&image,shapes[0],4,EXR_VECTOR_NONZERO,0x123456ff,NULL,&work,NULL,&error)==EXR_LIMIT);
    free(image.pixels);
  }
  free(clips[0].pixels); free(clips[1].pixels);
}
/* Integer arithmetic on an eighth-pixel grid is an independent area oracle;
   unlike the scanline reference it includes edges between the four samples. */
static unsigned overlap_eighths(int pixel_index,int first,int last) {
  int low=pixel_index*8>first ? pixel_index*8 : first;
  int high=(pixel_index+1)*8<last ? (pixel_index+1)*8 : last;
  return high>low ? (unsigned)(high-low) : 0;
}
static void rectangle_area(void) {
  const int boxes[][4]={{8,8,56,56},{9,11,54,51},{-11,-9,35,41},
                       {18,19,21,22},{7,7,9,9},{-8,1,3,5}};
  const uint32_t colors[]={0x123456ff,0xed5b2780,0x49a2ef00};
  const double inks[4]={.2,.4,.1,.3};
  exr_bitmap clip=bitmap(1,0); size_t box;exr_raster_work work={0}; unsigned i,channels,reverse,kind,mode,mask,color;
  for(i=0;i<64;i++) clip.pixels[i]=(unsigned char)(i*73);
  clip.pixels[3]=255;
  for(box=0;box<sizeof(boxes)/sizeof(*boxes);box++) for(channels=1;channels<=4;channels+=3)
    for(reverse=0;reverse<2;reverse++) for(kind=0;kind<4;kind++)
    for(mode=0;mode<=EXR_BLEND_LUMINOSITY;mode++) for(mask=0;mask<2;mask++) for(color=0;color<3;color++) {
      exr_vector_edge edges[4]; exr_bitmap actual=bitmap(channels,128),reference=bitmap(channels,128);
      exr_composite_state state={0}; const exr_clip_mask *mask_bitmap=mask ? &(exr_clip_mask){.bitmap=clip} : NULL;
      exr_composite_state *s=kind>=2 ? &state : NULL;
      unsigned x,y;
      if(kind==0 && mode!=EXR_BLEND_NORMAL) { free(actual.pixels); free(reference.pixels); continue; }
      state.soft_mask=clip.pixels; state.soft_mask_width=state.soft_mask_height=8; state.gray=kind==2;
      rectangle(edges,boxes[box][0]/8.,boxes[box][1]/8.,boxes[box][2]/8.,boxes[box][3]/8.,(int)reverse);
      work.used=0;
      if(kind==3) OK(exr_vector_fill_blend_cmyk(&actual,edges,4,reverse ? EXR_VECTOR_EVENODD : EXR_VECTOR_NONZERO,
                        inks,(colors[color]&255)/255.,mask_bitmap,(exr_blend_mode)mode,s,&work,NULL,&error));
      else OK(exr_vector_fill_blend(&actual,edges,4,reverse ? EXR_VECTOR_EVENODD : EXR_VECTOR_NONZERO,
                        colors[color],mask_bitmap,(exr_blend_mode)mode,s,&work,NULL,&error));
      for(y=0;y<8;y++) for(x=0;x<8;x++) {
        unsigned alpha=(overlap_eighths((int)x,boxes[box][0],boxes[box][2])*
                        overlap_eighths((int)y,boxes[box][1],boxes[box][3])*255+32)/64;
        if(mask) alpha=(alpha*clip.pixels[y*8+x]+127)/255;
        if(!alpha) continue;
        if(kind==3) exr_pixel_composite_cmyk(&reference,(int)x,(int)y,inks,(colors[color]&255)/255.,alpha,(exr_blend_mode)mode,s);
        else if(s) exr_pixel_composite(&reference,(int)x,(int)y,colors[color],alpha,(exr_blend_mode)mode,s);
        else if(mode==EXR_BLEND_NORMAL) exr_pixel(&reference,(int)x,(int)y,colors[color],alpha);
        else exr_pixel_blend(&reference,(int)x,(int)y,colors[color],alpha,(exr_blend_mode)mode);
      }
      CHECK(!memcmp(actual.pixels,reference.pixels,(size_t)actual.stride*actual.height));
      free(actual.pixels); free(reference.pixels);
    }
  { exr_vector_edge edges[4]; exr_bitmap image=bitmap(1,0);
    rectangle(edges,1.0002,.9998,6.9998,7.0002,0);
    work.used=0; OK(exr_vector_fill(&image,edges,4,EXR_VECTOR_NONZERO,0xffffffff,NULL,&work,NULL,&error));
    CHECK(pixel(&image,1,1,0)==255 && pixel(&image,6,6,0)==255 && pixel(&image,0,1,0)==0 && pixel(&image,1,7,0)==0);
    /* Sub-epsilon transform residuals qualify; a visible slant must not. */
    rectangle(edges,1.125,1.125,6.75,6.75,0); edges[0].y1+=1e-10; edges[1].y0+=1e-10;
    memset(image.pixels,0,64); work.used=0;
    OK(exr_vector_fill(&image,edges,4,EXR_VECTOR_NONZERO,0xffffffff,NULL,&work,NULL,&error));
    CHECK(pixel(&image,2,1,0)==223);
    edges[0].y1+=1e-4; edges[1].y0+=1e-4;
    memset(image.pixels,0,64); work.used=0;
    OK(exr_vector_fill(&image,edges,4,EXR_VECTOR_NONZERO,0xffffffff,NULL,&work,NULL,&error));
    CHECK(pixel(&image,2,1,0)==191);
    free(image.pixels);
  }
  /* Coincident contours keep analytic coverage, nonzero winding and even-odd
     cancellation, including reversed contours used by annotation appearances. */
  { unsigned repeats,pattern,rule;
    for(repeats=1;repeats<=3;repeats++) for(pattern=0;pattern<3;pattern++) for(rule=0;rule<2;rule++) {
      exr_vector_edge edges[12]; exr_bitmap actual=bitmap(1,0),reference=bitmap(1,0);
      int winding=0; unsigned x,y,filled;
      for(i=0;i<repeats;i++) {
        unsigned reversed=pattern==2 || (pattern==1 && (i&1)); winding+=reversed ? -1 : 1;
        rectangle(edges+i*4,1.125,1.375,6.75,6.375,(int)reversed);
      }
      filled=rule ? repeats%2 : winding!=0; work.used=0;
      OK(exr_vector_fill(&actual,edges,repeats*4,rule ? EXR_VECTOR_EVENODD : EXR_VECTOR_NONZERO,
                         0xffffffff,NULL,&work,NULL,&error));
      if(filled) for(y=0;y<8;y++) for(x=0;x<8;x++)
        reference.pixels[y*8+x]=(unsigned char)((overlap_eighths((int)x,9,54)*overlap_eighths((int)y,11,51)*255+32)/64);
      CHECK(!memcmp(actual.pixels,reference.pixels,64));
      free(actual.pixels); free(reference.pixels);
    }
  }
  free(clip.pixels);
}
/* Sweep adjacent half-byte thresholds, including a full 32-pixel row.
   Vary the horizontal phase without moving the sample lines. The full
   clip on the reference forces the general scan converter. */
static void narrow_rows(void) {
  enum { W=32,H=12,S=W*4+5 };
  unsigned char a[H*S+2],b[sizeof(a)],coverage[H*W];
  exr_bitmap dst={W,H,S,a+1,4},ref=dst,clip={W,H,W,coverage,1};ref.pixels=b+1;
  exr_vector_scratch scratch={0};
  memset(coverage,255,sizeof(coverage));
  for(unsigned t=0;t<256;t++) for(unsigned j=0;j<5;j++) {
    double u=(t+.5)/255.,phase=(t%13)/19.;
    if(j==1 || j==2) u=nextafter(u,j==1 ? 0 : 2);
    unsigned n=j<3 ? 2 : (t&1) ? 4 : 8;
    double end=j==0 ? (double)W : j<3 ? 3+u : 7.875-phase;
    exr_vector_edge edges[8]={{u,1.125,u,10.625},{end,10.625,end,1.125}};
    for(unsigned i=2;i<n;i++) {
      double x=(i+phase)*.75,y=i&1 ? 1.125 : 10.625;
      if(j==4) x=i<4 ? -.25 : i>5 ? W+.5 : 2+phase;
      edges[i]=(exr_vector_edge){x,y,x+(t%5)*.125,11.75-y};
    }
    for(unsigned i=0;i<sizeof(a);i++) a[i]=(unsigned char)(i*23+t);
    for(unsigned y=0;y<H;y++) for(unsigned x=0;x<W;x++)
      if(j<3 || x%5) a[1+y*S+4*x+3]=j==2 ? 255 : 0;
    memcpy(b,a,sizeof(a));
    exr_raster_work fast={0},slow={0};uint32_t color=0x4217f3ff;
    OK(exr_vector_fill_blend_ex(&dst,edges,n,EXR_FILL_NONZERO,color,NULL,0,NULL,
      EXR_BLEND_NORMAL,NULL,&scratch,NULL,NULL,&fast,NULL,&error));
    OK(exr_vector_fill(&ref,edges,n,EXR_VECTOR_NONZERO,color,&clip,&slow,NULL,&error));
    CHECK(fast.used==slow.used && !memcmp(a,b,sizeof(a)));
    /* Mix transparent and white lanes on an unaligned row, including
       one partly transparent backdrop that requires real blending. */
    memset(a,0x5a,sizeof(a));
    for(unsigned y=0;y<H;y++) for(unsigned k=0;k<W;k++)
      if(j!=3 || k!=5) memset(dst.pixels+y*S+4*k,(y+k+t)&1 ? 255 : 0,4);
    memcpy(b,a,sizeof(a));
    fast.used=slow.used=0;
    OK(exr_vector_fill_blend_ex(&dst,edges,n,EXR_FILL_NONZERO,255,NULL,0,NULL,
      EXR_BLEND_NORMAL,NULL,&scratch,NULL,NULL,&fast,NULL,&error));
    OK(exr_vector_fill(&ref,edges,n,EXR_VECTOR_NONZERO,255,&clip,&slow,NULL,&error));
    CHECK(fast.used==slow.used && !memcmp(a,b,sizeof(a)));
  }
  /* Sloped edges crossing an odd number of quarter rows exercise both
     lanes and the scalar tail. Vary the width across both block ends.
     A ninth crossing has to fall back before any row is painted. */
  for(unsigned width=1;width<=9;width++) for(unsigned n=2;n<=10;n+=2) {
    exr_vector_edge edges[10];
    for(unsigned i=0;i<n;i++) {
      double x=1+(i+.125)*width/n,y=1.125+(i%3)*.25;
      double u=1+(n-i-.25)*width/n,v=10.375-(i%2)*.5;
      edges[i]=i&1 ? (exr_vector_edge){u,v,x,y} : (exr_vector_edge){x,y,u,v};
    }
    for(unsigned i=0;i<sizeof(a);i++) a[i]=(unsigned char)(i*37+n*width);
    memcpy(b,a,sizeof(a));
    exr_raster_work fast={0},slow={0};
    OK(exr_vector_fill(&dst,edges,n,EXR_VECTOR_NONZERO,255,NULL,&fast,NULL,&error));
    OK(exr_vector_fill(&ref,edges,n,EXR_VECTOR_NONZERO,255,&clip,&slow,NULL,&error));
    CHECK(fast.used==slow.used && !memcmp(a,b,sizeof(a)));
  }
  /* Partially transparent paint cannot use the opaque direct store. */
  exr_vector_edge stems[2]={{1,0,1,10},{7,10,7,0}};
  for(unsigned i=0;i<4;i++) {
    uint32_t red=i&1 ? 0xff000080u : 0xff000000u;
    memset(a,i&2 ? 255 : 0,sizeof(a));memcpy(b,a,sizeof(b));
    OK(exr_vector_fill(&dst,stems,2,EXR_VECTOR_NONZERO,red,NULL,NULL,NULL,&error));
    OK(exr_vector_fill(&ref,stems,2,EXR_VECTOR_NONZERO,red,&clip,NULL,NULL,&error));
    CHECK(!memcmp(a,b,sizeof(a)));
  }
  /* One poll precedes the scan. The third poll stops the second row. */
  unsigned calls=0;
  exr_control control={.cancelled=cancel,.context=&calls};
  exr_raster_work work={0};
  memset(a,0,sizeof(a));
  CHECK(exr_vector_fill(&dst,stems,2,EXR_VECTOR_NONZERO,0xff0000ffu,NULL,&work,&control,&error)==EXR_CANCELLED);
  CHECK(calls==3 && work.used==2+8+6*5+4*4 && a[1+4+3]==255 && a[1+S+4+3]==0);
  exr_vector_scratch_free(&scratch);
}
static void compact_fill_edges(void) {
  /* Closing an open contour must keep the horizontal edge, even
     though it produces no scan crossings. Include both curve degrees. */
  exr_vector_segment path[66]={0};
  path[0].verb=EXR_VECTOR_MOVE;
  path[0].points[0]=(exr_vector_point){1,1};
  path[1].verb=EXR_VECTOR_LINE;
  path[1].points[0]=(exr_vector_point){5,1};
  path[2].verb=EXR_VECTOR_CUBIC;
  path[2].points[0]=(exr_vector_point){7,2};
  path[2].points[1]=(exr_vector_point){2,6};
  path[2].points[2]=(exr_vector_point){1,4};
  path[3].verb=EXR_VECTOR_CLOSE;
  path[4].verb=EXR_VECTOR_MOVE;
  path[4].points[0]=(exr_vector_point){2,2};
  path[5].verb=EXR_VECTOR_QUAD;
  path[5].points[0]=(exr_vector_point){3,5};
  path[5].points[1]=(exr_vector_point){4,2};
  for(unsigned i=0;i<8;i++) {
    double m[6]={i&1 ? -1 : 1,i&2 ? .125 : 0,i&4 ? .25 : 0,1,8.125,2.625};
    exr_vector_polyline poly={0};
    exr_vector_edge fast[64],*edges=NULL;
    size_t n=0;
    exr_raster_work a={.used=249},b=a;
    OK(exr_vector_flatten(path,6,m,.125,&poly,&a,NULL,&error));
    OK(exr_vector_edges(&poly,1,&edges,&n,&a,NULL,&error));
    CHECK(n>4 && n<=64);
    b.limit=a.used-1;
    CHECK(!exr_vector_fill_edges(path,6,m,fast,&b) && b.used==249);
    b.limit=a.used;
    CHECK(exr_vector_fill_edges(path,6,m,fast,&b)==n && b.used==a.used);
    CHECK(!memcmp(fast,edges,n*sizeof(*edges)));
    free(edges);exr_vector_polyline_free(&poly);
  }
  double m[6]={1,0,0,1,0,0};
  exr_vector_edge edges[64];
  exr_raster_work work={0};
  for(unsigned i=1;i<=64;i++) {
    path[i].verb=EXR_VECTOR_LINE;
    path[i].points[0]=(exr_vector_point){i%8,i/8};
  }
  CHECK(!exr_vector_fill_edges(path,6,m,NULL,&work) && !work.used);
  CHECK(!exr_vector_fill_edges(path,6,m,edges,NULL));
  CHECK(!exr_vector_fill_edges(path,65,m,edges,&work) && !work.used);
  CHECK(!exr_vector_fill_edges(path,4,m,edges,&work) && !work.used);
  path[3].verb=EXR_VECTOR_CLOSE;
  CHECK(!exr_vector_fill_edges(path,6,m,edges,&work) && !work.used);
  path[3].verb=EXR_VECTOR_LINE;path[5].points[0].y=NAN;
  CHECK(!exr_vector_fill_edges(path,6,m,edges,&work) && !work.used);
  path[5].points[0].y=1;
  CHECK(exr_vector_fill_edges(path,64,m,edges,&work)==64 && work.used==129);
}
static unsigned axis_edge_seed=0x7f4a7c15u;
static unsigned axis_edge_random(void) {
  axis_edge_seed^=axis_edge_seed<<13;
  axis_edge_seed^=axis_edge_seed>>17;
  axis_edge_seed^=axis_edge_seed<<5;
  return axis_edge_seed;
}
static double axis_edge_coordinate(void) {
  return (int)(axis_edge_random()%200001)/1024.0-97.65625;
}
static void axis_fill_edges_differential(void) {
  static const int rounding[]={FE_TONEAREST,FE_DOWNWARD,FE_UPWARD,FE_TOWARDZERO};
  exr_vector_segment path[64];
  unsigned compared=0;
  int previous=fegetround();
  CHECK(previous>=0);
  for(unsigned round=0;round<sizeof(rounding)/sizeof(*rounding);round++) {
    CHECK(fesetround(rounding[round])==0);
    axis_edge_seed=0x7f4a7c15u;
    for(unsigned trial=0;trial<1000;trial++) {
      memset(path,0,sizeof(path));
      unsigned count=0,contours=1+axis_edge_random()%4;
      for(unsigned contour=0;contour<contours && count+5<64;contour++) {
        path[count].verb=EXR_VECTOR_MOVE;
        path[count++].points[0]=(exr_vector_point){axis_edge_coordinate(),axis_edge_coordinate()};
        unsigned parts=1+axis_edge_random()%4;
        for(unsigned part=0;part<parts && count<62;part++) {
          unsigned kind=axis_edge_random()%10,degree=kind<4 ? 1 : kind<7 ? 2 : 3;
          path[count].verb=degree==1 ? EXR_VECTOR_LINE : degree==2 ? EXR_VECTOR_QUAD : EXR_VECTOR_CUBIC;
          for(unsigned k=0;k<degree;k++)
            path[count].points[k]=(exr_vector_point){axis_edge_coordinate(),axis_edge_coordinate()};
          count++;
        }
        if((axis_edge_random()&1) && count<63) path[count++].verb=EXR_VECTOR_CLOSE;
      }
      if(count<3) continue;
      double m[6]={0.25,0,0,0.375,11.5,-7.25};
      switch(trial%8) {
        case 0: m[0]=0.05+(trial%17)*0.02;m[3]=0.075+(trial%13)*0.03;m[4]=-333.25;m[5]=75.5;break;
        case 1: m[0]=-0.11-(trial%7)*0.03;m[3]=-0.07-(trial%5)*0.04;m[4]=-3999999.0;m[5]=3999999.0;break;
        case 2: m[0]=0.75+(trial%7)*0.2;m[3]=-0.6-(trial%5)*0.25;m[4]=1.25;m[5]=-3.5;break;
        case 3: m[0]=0.3;m[1]=0.1;m[2]=-0.05;m[3]=0.4;break;
        case 4: m[0]=0.25;m[3]=0.3;m[4]=trial&1 ? 0 : 5;m[5]=trial&2 ? -3 : 0;break;
        case 5: m[0]=0.5;m[3]=-0.5;m[4]=4000000.0;m[5]=-4000000.0;break;
        case 6: m[0]=0;m[3]=-0.37;m[4]=1.25;m[5]=-2.5;break;
        default: m[0]=-0.42;m[3]=0.13;m[4]=-127.75;m[5]=63.25;break;
      }
      exr_vector_polyline poly={0};exr_vector_edge *reference=NULL;size_t n=0;
      exr_raster_work refwork={0},fillwork={0};
      OK(exr_vector_flatten(path,count,m,.125,&poly,&refwork,NULL,&error));
      OK(exr_vector_edges(&poly,1,&reference,&n,&refwork,NULL,&error));
      if(n && n!=3 && n!=4 && n<64) {
        exr_vector_edge actual[64];
        size_t got=exr_vector_fill_edges(path,count,m,actual,&fillwork);
        if(got!=n) fprintf(stderr,"axis trial %u mode %u count %u edges %zu got %zu matrix %g %g %g %g %g %g\n",
                           trial,trial%8,count,n,got,m[0],m[1],m[2],m[3],m[4],m[5]);
        CHECK(got==n);
        CHECK(fillwork.used==refwork.used);
        CHECK(!memcmp(actual,reference,n*sizeof(*reference)));
        compared++;
      }
      free(reference);exr_vector_polyline_free(&poly);
    }
  }
  CHECK(fesetround(previous)==0);
  CHECK(compared>1000);
}
static void segment_charges(void) {
  exr_vector_segment path[258]={0};
  const double matrix[]={1.5,.25,-.5,2,3,5};
  exr_vector_polyline flat={0};
  exr_raster_work work={0};
  path[0].verb=EXR_VECTOR_MOVE;
  for(unsigned i=1;i<258;i++) {
    path[i].verb=EXR_VECTOR_LINE;path[i].points[0]=(exr_vector_point){i,2};
  }
  OK(exr_vector_flatten(path,258,matrix,.125,&flat,&work,NULL,&error));
  CHECK(flat.point_count==258 && work.used==258);
  for(unsigned i=1;i<258;i++) CHECK(flat.points[i].x==1.5*i+2 && flat.points[i].y==.25*i+9);
  exr_vector_polyline_free(&flat);
  unsigned calls=1;
  exr_control control={.context=&calls,.cancelled=cancel};
  work.used=0;
  CHECK(exr_vector_flatten(path,258,matrix,.125,&flat,&work,&control,&error)==EXR_CANCELLED);
  CHECK(work.used==256 && calls==3 && !flat.points);
  for(size_t n=254;n<258;n++) {
    work=(exr_raster_work){.limit=n};
    CHECK(exr_vector_flatten(path,258,matrix,.125,&flat,&work,NULL,&error)==EXR_LIMIT);
    CHECK(work.used==n && !flat.points && !flat.contours);
  }
  path[256].points[0].y=1e7;
  work=(exr_raster_work){0};
  CHECK(exr_vector_flatten(path,258,matrix,.125,&flat,&work,NULL,&error)==EXR_LIMIT && work.used==257);
  path[256].points[0].x=NAN;work.used=0;
  CHECK(exr_vector_flatten(path,258,matrix,.125,&flat,&work,NULL,&error)==EXR_ARGUMENT && work.used==257);
}
/* Values on opposite sides of the fixed curve tolerance must still
   choose opposite branches. A rejected node adds both children. */
static void subdivision_boundaries(void) {
  exr_vector_segment path[2]={{EXR_VECTOR_MOVE,{{0,0}}},{EXR_VECTOR_QUAD,{{1,0},{2,0}}}};
  exr_vector_polyline flat={0};
  for(unsigned i=0;i<3;i++) {
    double y=i==0 ? nextafter(.125,0.) : i==1 ? .125 : nextafter(.125,1.);
    path[1]=(exr_vector_segment){EXR_VECTOR_QUAD,{{1,y},{2,0}}};
    exr_raster_work work={0};
    OK(exr_vector_flatten(path,2,NULL,.125,&flat,&work,NULL,&error));
    CHECK(flat.point_count==(i==2 ? 3u : 2u) && work.used==(i==2 ? 5u : 3u));
    exr_vector_polyline_free(&flat);
    path[1]=(exr_vector_segment){EXR_VECTOR_CUBIC,{{1,y},{2,-y},{3,0}}};
    const double offset[]={1,0,0,1,9999997,0};
    work.used=0;
    OK(exr_vector_flatten(path,2,offset,.125,&flat,&work,NULL,&error));
    CHECK(flat.point_count==(i==2 ? 3u : 2u) && work.used==(i==2 ? 5u : 3u));
    exr_vector_polyline_free(&flat);
  }
  /* Collinear controls beyond the endpoints and a zero-length chord
     both need the original distance-to-segment test. */
  for(unsigned i=0;i<2;i++) {
    path[1]=(exr_vector_segment){EXR_VECTOR_CUBIC,{{-2,0},{2,0},{i ? 0 : 1,0}}};
    OK(exr_vector_flatten(path,2,NULL,.125,&flat,NULL,NULL,&error));
    CHECK(flat.point_count>2);
    exr_vector_polyline_free(&flat);
  }
  path[1]=(exr_vector_segment){EXR_VECTOR_CUBIC,{{0,95},{31,-117},{57,23}}};
  exr_raster_work ref={0};
  OK(exr_vector_flatten(path,2,NULL,.125,&flat,&ref,NULL,&error));
  CHECK(ref.used>16);
  exr_vector_polyline_free(&flat);
  for(size_t start=240;start<=256;start++) {
    /* The callback must see the same 256-unit boundary even if the
       budget will be exhausted on the following subdivision. */
    unsigned calls=1;
    exr_control control={.cancelled=cancel,.context=&calls};
    exr_raster_work work={.used=start,.limit=257};
    if(start<256) {
      CHECK(exr_vector_flatten(path,2,NULL,.125,&flat,&work,&control,&error)==EXR_CANCELLED);
      CHECK(work.used==256 && calls==3 && !flat.points && !flat.contours);
    }
    for(size_t cap=1;cap<ref.used;cap++) {
      work=(exr_raster_work){.used=start,.limit=start+cap};
      CHECK(exr_vector_flatten(path,2,NULL,.125,&flat,&work,NULL,&error)==EXR_LIMIT);
      CHECK(work.used==work.limit && !flat.points && !flat.contours);
    }
  }
}
/* A four-crossing row can have paired, nested or coincident stems.
   Exercise every sign and permutation, including partially clipped spans. */
static void four_crossings(void) {
  static const double positions[]={-.25,.125,1.75,3.,7.875};
  exr_bitmap a=bitmap(4,0),b=bitmap(4,0),clip=bitmap(1,255);
  for(unsigned t=0;t<625;t++) for(unsigned bits=0;bits<16;bits++) {
    unsigned order=t;
    exr_vector_edge edges[4];
    for(unsigned j=0;j<4;j++) {
      double x=positions[order%5];order/=5;
      int up=(bits>>j)&1;
      edges[j]=(exr_vector_edge){x,up ? 1 : 3,x,up ? 3 : 1};
    }
    exr_raster_work wa={0},wb={0};
    memset(a.pixels,(int)(bits*17),256);memcpy(b.pixels,a.pixels,256);
    OK(exr_vector_fill(&a,edges,4,EXR_VECTOR_NONZERO,0x378facff,NULL,&wa,NULL,&error));
    OK(exr_vector_fill(&b,edges,4,EXR_VECTOR_NONZERO,0x378facff,&clip,&wb,NULL,&error));
    CHECK(wa.used==wb.used && !memcmp(a.pixels,b.pixels,256));
  }
  free(a.pixels);free(b.pixels);free(clip.pixels);
}
static void composite_rows(void) {
  /* Every source/destination alpha pair, padded/unaligned rows and an offset
     destination. The existing integer pixel compositor is the pixel oracle. */
  exr_bitmap source={256,256,1027,NULL,4},target={260,260,1043,NULL,4},expected,clip={260,260,263,NULL,1};
  size_t bytes=(size_t)target.stride*target.height,x,y,want;exr_raster_work work={0};unsigned test;
  float unused=0;exr_composite_state isolated={0},flags={0};
  source.pixels=malloc((size_t)source.stride*source.height);target.pixels=malloc(bytes);clip.pixels=malloc((size_t)clip.stride*clip.height);
  expected=target;expected.pixels=malloc(bytes);CHECK(source.pixels && target.pixels && clip.pixels && expected.pixels);
  isolated.isolated=1;isolated.pixels=&unused;isolated.left=3;isolated.top=1;isolated.right=253;isolated.bottom=255;
  flags.alpha_flags=EXR_ALPHA_CONSTANT_SHAPE|EXR_ALPHA_IMAGE_SHAPE;
  for(test=0;test<10;test++) {
    const exr_composite_state *state=test==5 ? &isolated : NULL;
    size_t left=state ? state->left : 0,top=state ? state->top : 0,right=state ? state->right : 256,bottom=state ? state->bottom : 256;
    double opacity=test==7 ? .37 : 1;
    memset(source.pixels,0xa5,(size_t)source.stride*source.height);memset(target.pixels,0x5a,bytes);memset(clip.pixels,255,(size_t)clip.stride*clip.height);
    for(y=0;y<256;y++) for(x=0;x<256;x++) {
      unsigned char *s=source.pixels+y*source.stride+x*4,*d=target.pixels+(y+2)*target.stride+(x+2)*4;
      s[0]=(unsigned char)(x*73+y*19);s[1]=(unsigned char)(x*11+y*53);s[2]=(unsigned char)(x*37+y*7);
      s[3]=(unsigned char)(test==1 ? 255 : test==2 && y%3!=2 ? (y%3 ? 0 : 255) : x);
      d[0]=(unsigned char)(x*13+y*23);d[1]=(unsigned char)(x*59+y*3);d[2]=(unsigned char)(x*17+y*31);d[3]=(unsigned char)y;
      /* Mixed-alpha blocks over an opaque backdrop, then one nonopaque
         destination at a changing offset to exercise block fallback. */
      if(test>=8) {
        d[3]=test==9 && x%32==y%32 ? 254 : 255;
        s[3]=x%7 ? (unsigned char)(x*y+3*x+y) : 0;
      }
      if(test==4 && y%2) clip.pixels[(y+2)*clip.stride+x+2]=(unsigned char)(x*29);
    }
    memcpy(expected.pixels,target.pixels,bytes);want=(right-left)*(bottom-top);
    for(y=top;y<bottom;y++) for(x=left;x<right;x++) {
      const unsigned char *s=source.pixels+y*source.stride+x*4;
      unsigned a=(unsigned)floor(s[3]*opacity+.5),coverage=test==3 || test==4 ? clip.pixels[(y+2)*clip.stride+x+2] : 255;
      uint32_t color=((uint32_t)s[0]<<24)|((uint32_t)s[1]<<16)|((uint32_t)s[2]<<8)|a;
      if(a && coverage) { want++;exr_pixel(&expected,(int)x+2,(int)y+2,color,coverage); }
    }
    work.used=0;OK(exr_composite_frame(&target,&source,opacity,EXR_BLEND_NORMAL,test==3 || test==4 ? &(exr_clip_mask){.bitmap=clip} : NULL,
      test==6 ? &flags : NULL,state,NULL,2,2,&work,NULL,&error));
    CHECK(work.used==want);CHECK(!memcmp(target.pixels,expected.pixels,bytes));
  }
  for(test=0;test<4;test++) {
    unsigned calls=0;exr_control control={0};size_t active=test%2 ? 256 : 255;
    const size_t limit=(size_t)256*1024*1024;
    memset(target.pixels,0x5a,bytes);
    for(y=0;y<256;y++) for(x=0;x<256;x++) {
      unsigned char *s=source.pixels+y*source.stride+x*4;
      s[0]=21;s[1]=93;s[2]=187;s[3]=(unsigned char)(test%2 ? 255 : x);
    }
    memcpy(expected.pixels,target.pixels,bytes);
    /* Budget exhaustion after the first row and ten painted pixels of row 2;
       cancellation on the third poll leaves exactly the first row painted. */
    for(y=0;y<(test<2 ? 2u : 1u);y++) for(x=0;x<(y ? (test%2 ? 10u : 11u) : 256u);x++) {
      const unsigned char *s=source.pixels+y*source.stride+x*4;
      exr_pixel(&expected,(int)x+2,(int)y+2,0x155dbb00u|s[3],255);
    }
    control.cancelled=cancel;control.context=&calls;
    work.used=test<2 ? limit-256-active-256-10 : 0;
    CHECK(exr_composite_frame(&target,&source,1,EXR_BLEND_NORMAL,NULL,NULL,NULL,NULL,2,2,&work,test<2 ? NULL : &control,&error)==(test<2 ? EXR_LIMIT : EXR_CANCELLED));
    CHECK(work.used==(test<2 ? limit : 256+active));CHECK(!memcmp(target.pixels,expected.pixels,bytes));
    if(test>=2) CHECK(calls==3);
  }
  free(source.pixels);free(target.pixels);free(expected.pixels);free(clip.pixels);
}
/* The scanline keeps an active edge list, coverage blocks and interior runs.
   Each must reproduce a direct transcription of the all-edge scan, including
   its work charge, for gray, mask and RGBA targets with and without a clip. */
typedef struct { double x; int winding; } reference_crossing;
static int reference_compare(const void *a,const void *b) {
  const reference_crossing *x=a,*y=b; return x->x<y->x ? -1 : x->x>y->x;
}
static void reference_span(float *coverage,int origin,uint32_t width,double left,double right) {
  int x,first,last; double end=origin+(double)width;
  if(left<origin) left=origin;
  if(right>end) right=end;
  if(right<=left) return;
  first=(int)left;last=(int)right;
  if(right==last) last--;
  if(first==last) { coverage[first-origin]+=(float)(right-left);return; }
  coverage[first-origin]+=(float)(first+1-left);
  for(x=first+1;x<last;x++) coverage[x-origin]+=1.f;
  coverage[last-origin]+=(float)(right-last);
}
static void reference_fill(exr_bitmap *bitmap,const exr_vector_edge *edges,size_t count,exr_vector_rule rule,uint32_t color,
                           const exr_bitmap *clip,size_t *work) {
  double low=1e300,high=-1e300,left_bound=1e300,right_bound=-1e300; size_t i; int y,top,bottom,left,right; uint32_t row_width,x;
  reference_crossing *crossings=malloc(count*sizeof(*crossings)); float *coverage;
  for(i=0;i<count;i++) {
    left_bound=fmin(left_bound,fmin(edges[i].x0,edges[i].x1)); right_bound=fmax(right_bound,fmax(edges[i].x0,edges[i].x1));
    if(edges[i].y0!=edges[i].y1) { low=fmin(low,fmin(edges[i].y0,edges[i].y1)); high=fmax(high,fmax(edges[i].y0,edges[i].y1)); }
  }
  *work+=count;
  if(high<=0 || low>=bitmap->height || low>=high || right_bound<=0 || left_bound>=bitmap->width || left_bound>=right_bound) { free(crossings); return; }
  top=(int)fmax(0,floor(low)); bottom=(int)fmin(bitmap->height,ceil(high));
  left=(int)fmax(0,floor(left_bound)); right=(int)fmin(bitmap->width,ceil(right_bound)); row_width=(uint32_t)(right-left);
  coverage=calloc(row_width,sizeof(*coverage)); CHECK(crossings && coverage);
  for(y=top;y<bottom;y++) {
    unsigned sample;
    memset(coverage,0,row_width*sizeof(*coverage));
    for(sample=0;sample<4;sample++) {
      double scan=y+(sample+.5)/4,previous=0; size_t n=0,at=0,levels=0; int winding=0;
      *work+=count;
      for(i=0;i<count;i++) {
        const exr_vector_edge *e=&edges[i]; int upward=e->y1>e->y0;
        double minimum=upward ? e->y0 : e->y1,maximum=upward ? e->y1 : e->y0;
        if(scan>=minimum && scan<maximum) crossings[n++]=(reference_crossing){e->x0+(scan-e->y0)/(e->y1-e->y0)*(e->x1-e->x0),upward ? 1 : -1};
      }
      for(i=n;i>1;i=(i+1)/2) levels++;
      *work+=n*(levels+1)+row_width;
      qsort(crossings,n,sizeof(*crossings),reference_compare);
      while(at<n) {
        double current=crossings[at].x; int delta=0;
        if(winding) reference_span(coverage,left,row_width,previous,current);
        do { delta+=rule==EXR_VECTOR_EVENODD ? 1 : crossings[at].winding; at++; } while(at<n && crossings[at].x==current);
        winding=rule==EXR_VECTOR_EVENODD ? (winding+delta)&1 : winding+delta;
        previous=current;
      }
    }
    *work+=row_width;
    for(x=0;x<row_width;x++) {
      unsigned alpha=coverage[x]>=4 ? 255u : (unsigned)(coverage[x]*255/4+.5);
      if(clip) alpha=(alpha*clip->pixels[(size_t)y*clip->stride+(unsigned)left+x]+127)/255;
      if(bitmap->channels==1 && color==0xffffffffu) {
        unsigned char *t=bitmap->pixels+(size_t)y*bitmap->stride+(unsigned)left+x;
        if(!*t || alpha==255) *t=(unsigned char)alpha; else *t=(unsigned char)(*t+((255-*t)*alpha+127)/255);
      } else if(alpha) exr_pixel(bitmap,left+(int)x,y,color,alpha);
    }
  }
  free(crossings); free(coverage);
}
static double scan_random(unsigned *state) { *state=*state*1103515245u+12345u; return (*state>>8)/16777216.; }
static void scanline_reference(void) {
  enum { W=70,H=30,MAX_EDGES=256 };
  exr_vector_edge edges[MAX_EDGES]; unsigned state=7,shape;
  unsigned char start[W*H*4],clip_pixels[W*H];
  const uint32_t colors[]={0xffffffffu,0x2a6fd3ffu,0x80402080u,0x000000ffu};
  for(size_t i=0;i<sizeof(start);i++) start[i]=(unsigned char)(scan_random(&state)*256);
  for(size_t i=0;i<sizeof(clip_pixels);i++) clip_pixels[i]=i%5==0 ? 255 : i%7==0 ? 0 : (unsigned char)(scan_random(&state)*256);
  for(shape=0;shape<400;shape++) {
    size_t count=0,k; unsigned contours=1+shape%3,contour,variant;
    for(contour=0;contour<contours;contour++) {
      unsigned points=shape%4==3 ? 4+(unsigned)(scan_random(&state)*20) : 5+(unsigned)(scan_random(&state)*14);
      double cx=-8+scan_random(&state)*(W+16),cy=-4+scan_random(&state)*(H+8),r=1+scan_random(&state)*30,inner=.2+scan_random(&state)*.7;
      exr_vector_point p[64];
      if(count+2*points>MAX_EDGES) break;
      for(k=0;k<2*points && shape%4!=3;k++) {
        double angle=k*3.14159265358979/points,rad=k%2 ? r*inner : r;
        p[k]=(exr_vector_point){cx+rad*cos(angle),cy+rad*sin(angle)*(contour%2 ? -1 : 1)};
        if(shape%5==1) p[k].x=floor(p[k].x),p[k].y=floor(p[k].y);
        if(shape%7==2 && k%3==0 && k) p[k].x=p[k-1].x;
      }
      /* A thin band along a wave, shaped like a stroke outline. */
      if(shape%4==3) for(k=0;k<points;k++) {
        double t=k/(points-1.),x=cx-r+2*r*t,wave=cy+r*.3*sin(t*6.283);
        p[k]=(exr_vector_point){x,wave-.4}; p[2*points-1-k]=(exr_vector_point){x,wave+.4+(shape%3)*.3};
      }
      for(k=0;k<2*points;k++) edges[count++]=(exr_vector_edge){p[k].x,p[k].y,p[(k+1)%(2*points)].x,p[(k+1)%(2*points)].y};
    }
    for(variant=0;variant<8;variant++) {
      unsigned channels=variant<4 ? 1 : 4; uint32_t color=channels==1 ? (variant&2 ? 0x000000ffu : 0xffffffffu) : colors[variant&3];
      exr_vector_rule rule=shape%2 ? EXR_VECTOR_EVENODD : EXR_VECTOR_NONZERO;
      unsigned char actual_pixels[W*H*4],reference_pixels[W*H*4];
      exr_bitmap actual={W,H,W*channels,actual_pixels,channels},reference={W,H,W*channels,reference_pixels,channels};
      const exr_bitmap clip={W,H,W,clip_pixels,1};
      exr_raster_work a={0};size_t b=0;
      memcpy(actual_pixels,start,sizeof(start)); memcpy(reference_pixels,start,sizeof(start));
      if(channels==1 && color==0xffffffffu && variant&4) { memset(actual_pixels,0,W*H); memset(reference_pixels,0,W*H); }
      OK(exr_vector_fill(&actual,edges,count,rule,color,variant&1 ? &clip : NULL,&a,NULL,&error));
      reference_fill(&reference,edges,count,rule,color,variant&1 ? &clip : NULL,&b);
      CHECK(a.used==b && !memcmp(actual_pixels,reference_pixels,(size_t)W*H*channels));
    }
  }
}
/* A cancel callback that always continues keeps the reference on the
   generic four-sample loop. Include reflections, clipped image edges,
   unaligned texels, a translucent footprint and pre-painted pixels. */
static void quarter_turns(void) {
  enum { W=53,H=39,S=4*W+3,R=87,C=64,L=4*R+5 };
  unsigned char src[L*C+1],a[S*H+3],b[sizeof(a)],mask[W*H];
  exr_bitmap input={R,C,L,src+1,4},actual={W,H,S,a+1,4},reference={W,H,S,b+1,4},clip={W,H,W,mask,1};
  exr_control control={.cancelled=keep_drawing};
  unsigned seed=117;
  for(unsigned i=0;i<32;i++) {
    for(size_t k=0;k<sizeof(src);k++) { seed=1664525u*seed+1013904223u;src[k]=(unsigned char)(seed>>24); }
    for(unsigned y=0;y<C;y++) for(unsigned x=0;x<R;x++) input.pixels[y*L+4*x+3]=255;
    if(i&4) input.pixels[31*L+4*26+3]=111;
    if(i>=24) input.width=input.height=1;
    for(unsigned k=0;k<sizeof(mask);k++) mask[k]=k%4 ? 255 : (unsigned char)(i+k);
    for(unsigned k=0;k<sizeof(a);k++) a[k]=(unsigned char)(i*37+k);
    memcpy(b,a,sizeof(a));
    double w=i&16 ? 49.75 : 53,h=i&16 ? 39.125 : 37;
    double m[6]={0,i&1 ? -h : h,i&2 ? -w : w,0,(i&2 ? w : 0)+1.25,(i&1 ? h : 0)-.375};
    exr_raster_work u={0},v={0};
    exr_bitmap *coverage=i&8 ? &clip : NULL;
    OK(exr_vector_image(&actual,&input,m,1,1,coverage,&u,NULL,&error));
    OK(exr_vector_image(&reference,&input,m,1,1,coverage,&v,&control,&error));
    CHECK(u.used==v.used && !memcmp(a,b,sizeof(a)));
    u.limit=v.limit=u.used-1;u.used=v.used=0;
    CHECK(exr_vector_image(&actual,&input,m,1,1,coverage,&u,NULL,&error)==EXR_LIMIT);
    CHECK(exr_vector_image(&reference,&input,m,1,1,coverage,&v,&control,&error)==EXR_LIMIT);
    CHECK(u.used==v.used && !memcmp(a,b,sizeof(a)));
  }
}
/* A full, noncompact clip keeps the reference image on the original
   floating sampler. Include padded rows, half-byte ties, both orientations,
   partial alpha, a nonzero integer translation, and source edges. */
static void unit_image_equivalence(void) {
  /* Translating a three-pixel image by two makes the middle pixel's
     red channel exactly 4/8. Fusing scale and translation in one path
     previously moved it just below the half-byte boundary. */
  {
    unsigned char row[]={0,0,0,255,0,0,0,255,4,0,0,255};
    unsigned char dst[5*4]={0},ref[5*4]={0},mask[]={255,255,255,255,255};
    exr_bitmap src={3,1,12,row,4},a={5,1,20,dst,4},b={5,1,20,ref,4},clip={5,1,5,mask,1};
    exr_raster_work u={0},v={0};
    const double m[6]={3,0,0,1,2,0};
    OK(exr_vector_image(&a,&src,m,1,1,NULL,&u,NULL,&error));
    OK(exr_vector_image(&b,&src,m,1,1,&clip,&v,NULL,&error));
    CHECK(dst[3*4]==1 && ref[3*4]==1);
    CHECK(u.used==v.used && !memcmp(dst,ref,sizeof(dst)));
  }
  enum { W=79,H=67,D=4*W+12,S=4*(W-6)+7 };
  unsigned char src[S*(H-4)],a[D*H],b[D*H],mask[W*H];
  exr_bitmap input={W-6,H-4,S,src,4},actual={W,H,D,a,4},reference={W,H,D,b,4},clip={W,H,W,mask,1};
  unsigned seed=4093;
  memset(mask,255,sizeof(mask));
  for(unsigned i=0;i<8;i++) {
    for(size_t k=0;k<sizeof(src);k++) { seed=1664525u*seed+1013904223u;src[k]=(unsigned char)(seed>>24); }
    for(unsigned y=0;y<input.height;y++) for(unsigned x=0;x<input.width;x++) src[y*S+x*4+3]=255;
    if(i&2) src[5*S+19]=128;
    if(i&4) input.width=input.height=1;
    memset(a,91,sizeof(a));memcpy(b,a,sizeof(a));
    double m[6]={W-6,0,0,(i&1) ? 4-H : H-4,3,(i&1) ? H-2 : 2};
    exr_raster_work u={0},v={0};
    OK(exr_vector_image(&actual,&input,m,1,1,NULL,&u,NULL,&error));
    OK(exr_vector_image(&reference,&input,m,1,1,&clip,&v,NULL,&error));
    CHECK(u.used==v.used && !memcmp(a,b,sizeof(a)));
    u.limit=u.used-1;u.used=0;
    CHECK(exr_vector_image(&actual,&input,m,1,1,NULL,&u,NULL,&error)==EXR_LIMIT);
  }
}
/* A nearest opaque alpha mask is an identity. It keeps the reference on
   the original four-sample path, adding 12 work units to the image's 24.
   Short plateaus in a low-contrast gradient and wide bands should both
   match it, including at half-byte ties and partially covered edges. */
static void interpolated_runs(void) {
  enum { SW=320,SH=160,S=SW*4+3,W=164,H=84,D=W*4+5 };
  static unsigned char src[SH*S+1],a[H*D+1],b[sizeof(a)],mask[W*H];
  unsigned char opaque[]={255,255,255,255};
  exr_vector_texture unit={.bitmap={1,1,4,opaque,4}};
  exr_vector_texture image={.bitmap={SW,SH,S,src+1,4},.interpolate=1},ref=image;
  exr_bitmap actual={W,H,D,a+1,4},reference={W,H,D,b+1,4},clip={W,H,W,mask,1};
  ref.mask=&unit;ref.mask_mode=2;
  for(size_t i=0;i<sizeof(mask);i++) mask[i]=i%9 ? 255 : (unsigned char)(i%251);
  for(unsigned trial=0;trial<32;trial++) {
    unsigned run=trial&8 ? 32 : 4;
    for(unsigned y=0;y<SH;y++) for(unsigned x=0;x<SW;x++) {
      unsigned char *p=image.bitmap.pixels+y*S+x*4;
      unsigned u=(x+1)/run,v=(y+1)/run;
      p[0]=(unsigned char)(120+u%4);p[1]=(unsigned char)(94+v%5);
      p[2]=(unsigned char)(180+(u^v)%7);p[3]=255;
    }
    /* A translucent texel partway through a row forces a lossless retry. */
    if(trial&4) image.bitmap.pixels[81*S+155*4+3]=117;
    double m[6]={trial&1 ? 161.5 : 160,0,0,trial&2 ? -80 : 80,
                 trial&1 ? .375 : 2,trial&2 ? 82.125 : 2};
    const exr_bitmap *coverage=trial&16 ? &clip : NULL;
    for(unsigned pass=0;pass<3;pass++) {
      unsigned ca=0,cb=0;exr_control ac={.cancelled=cancel,.context=&ca},bc={.cancelled=cancel,.context=&cb};
      exr_raster_work u={0},v={0};
      exr_status expected=pass==0 ? EXR_OK : pass==1 ? EXR_LIMIT : EXR_CANCELLED;
      if(pass==1) { u.limit=24*W*55;v.limit=36*W*55; }
      for(size_t i=0;i<sizeof(a);i++) a[i]=b[i]=(unsigned char)(31*i+trial);
      CHECK(exr_vector_texture_paint(&actual,&image,m,1,coverage,&u,pass==2 ? &ac : NULL,&error)==expected);
      CHECK(exr_vector_texture_paint(&reference,&ref,m,1,coverage,&v,pass==2 ? &bc : NULL,&error)==expected);
      CHECK(3*u.used==2*v.used && ca==cb && !memcmp(a,b,sizeof(a)));
    }
  }
}
/* A fully visible graphics-state soft mask forces scalar ink compositing,
   with identical coverage, source mask arithmetic and work per row. Compare
   all six floats before any conversion to a display color space. */
static void magnified_ink_equivalence(void) {
  enum { W=17,H=7,N=W*H };
  unsigned char src[]={7,21,43,128,9,8,7,201},ink[]={180,120,80,90,7,31,240,20};
  unsigned char gray[]={64,31,13,254,212,18,14,29},white[N],coverage[N],a[N*4],b[N*4];
  float actual[N*6],reference[N*6];
  exr_bitmap dst={W,H,W*4,a,4},ref={W,H,W*4,b,4};
  exr_clip_mask clip={.bitmap={W,H,W,coverage,1},.dirty_right=W,.dirty_bottom=H};
  const double matrices[][6]={{W,0,0,H,0,0},{-W,0,0,-H,W,H},{W-.5,0,0,H,.25,0},
    {W,0,0,H,0,.5},{W+1,0,2,H,-1,0},{W,0,0,H,.25,0},{W,0,0,1e-307,0,0}};
  /* The first tap cancels the rounded translation at u=0. Contracting
     the product and sum can leave a small negative residual instead. */
  const exr_image_grid boundary={4194305.25,0,4194305,0};
  /* The last grid overflows v at the first tap, with a finite inverse. */
  const exr_image_grid tile={41,23.5,41,23},extreme={0,0,0,20};
  memset(white,255,sizeof(white));memset(coverage,255,sizeof(coverage));
  coverage[1]=0;coverage[W+3]=128;
  for(unsigned kind=0;kind<7;kind++) for(unsigned trial=0;trial<10;trial++) {
    exr_vector_texture inner={.bitmap={1,1,8,src,4},.interpolate=1};
    exr_vector_texture mask={.bitmap={kind==4 ? 2u : 1u,1,8,gray,4},.interpolate=kind&1,
      .mask=kind==3 ? &inner : NULL,.mask_mode=2};
    exr_vector_texture image={.bitmap={kind==5 ? 2u : 1u,1,8,src,4},.interpolate=kind>=2,
      .mask=kind && kind<5 ? &mask : NULL,.mask_mode=kind==2 ? 2 : 1};
    exr_bitmap inks={image.bitmap.width,1,8,ink,4};
    exr_blend_mode mode=kind==2 ? EXR_BLEND_MULTIPLY : kind==3 ? EXR_BLEND_SCREEN : EXR_BLEND_NORMAL;
    /* With mask red=64, mask alpha=254 and image alpha=128, normalizing
       before multiplying the opacity changes the last bit of float alpha. */
    double alpha=kind==1 ? .9961091282357625 : .5;
    src[3]=kind==0 ? 255 : kind==6 ? 0 : 128;
    exr_composite_state s={.isolated=1,.cmyk_pixels=actual,.left=W,.top=H},t=s;
    t.cmyk_pixels=reference;t.soft_mask=white;t.soft_mask_width=W;t.soft_mask_height=H;
    memset(a,0x5a,sizeof(a));memcpy(b,a,sizeof(a));
    memset(actual,0,sizeof(actual));
    if(trial) for(unsigned i=0;i<N;i++) {
      float *q=actual+6*i;
      q[0]=(float)(i/W+1)/16;q[1]=.25f;q[2]=.125f;q[3]=.5f;q[4]=q[5]=.75f;
      if(i==W+2) q[0]=.625f; /* Only this row has a nonuniform backdrop. */
    }
    memcpy(reference,actual,sizeof(actual));
    const double *m=matrices[trial<7 ? trial : 0];
    const exr_image_grid *grid=trial==3 ? &tile : trial==5 ? &boundary : trial==6 ? &extreme : NULL;
    const exr_clip_mask *c=trial==4 && (kind&1) ? &clip : NULL;
    size_t row=W*(mode==EXR_BLEND_NORMAL ? 60 : 84);
    for(const exr_vector_texture *p=&image;p;p=p->mask) row+=W*(p->interpolate ? 24 : 12);
    exr_raster_work u={.limit=trial==7 ? row-1 : trial==8 ? row*H-1 : 0},v=u;
    unsigned calls=0,other=0;
    exr_control stop={.cancelled=cancel,.context=&calls},second={.cancelled=cancel,.context=&other};
    exr_status expected=trial==9 ? EXR_CANCELLED : trial>=6 ? EXR_LIMIT : EXR_OK;
    CHECK(exr_vector_texture_blend_inks(&dst,&image,&inks,m,alpha,c,mode,&s,NULL,0,grid,&u,trial==9 ? &stop : NULL,&error)==expected);
    CHECK(exr_vector_texture_blend_inks(&ref,&image,&inks,m,alpha,c,mode,&t,NULL,0,grid,&v,trial==9 ? &second : NULL,&error)==expected);
    CHECK(u.used==v.used && u.used==row*(trial==6 || trial==9 ? 1 : trial==7 ? 0 : trial==8 ? H-1 : H));
    if(trial==9) CHECK(calls==3 && other==3);
    CHECK(s.left==t.left && s.top==t.top && s.right==t.right && s.bottom==t.bottom);
    CHECK(!memcmp(a,b,sizeof(a)) && !memcmp(actual,reference,sizeof(actual)));
  }
}
/* A white clip disables row copying. A cancellation callback also forces
   the general four-tap sampler for paired masks. Use different backgrounds
   on every destination row to detect invalid copies of blended pixels. */
static void magnified_nearest_equivalence(void) {
  enum { W=29,H=37,D=4*W+5,S=4*5+3 };
  unsigned char input[4*S],gray[4*S],a[D*H],b[D*H],white[W*H];
  exr_bitmap dst={W,H,D,a,4},ref={W,H,D,b,4},clip={W,H,W,white,1};
  exr_vector_texture mask={.bitmap={5,4,S,gray,4}},image={.bitmap={5,4,S,input,4}};
  exr_control control={0};
  control.cancelled=keep_drawing;
  memset(white,255,sizeof(white));
  for(unsigned kind=0;kind<8;kind++) for(unsigned trial=0;trial<32;trial++) {
    double sx=trial&1 ? -1 : 1,sy=trial&2 ? -1 : 1;
    double m[6]={sx*23,0,0,sy*31,(sx<0 ? 24 : 1)+(trial&4 ? .4 : 0),
                 (sy<0 ? 33 : 2)+(trial&8 ? .6 : 0)};
    double opacity=trial&16 ? .63 : 1;
    image.mask=kind>=2 ? &mask : NULL;
    image.mask_mode=kind==7 ? 2 : 1;
    for(unsigned y=0;y<4;y++) for(unsigned x=0;x<5;x++) {
      unsigned char *p=input+y*S+x*4,*q=gray+y*S+x*4;
      q[0]=q[1]=q[2]=!y || kind==3 ? 0 : (unsigned char)(x*57+y*11);
      q[3]=kind==4 && x==3 ? 185 : 255;
      p[0]=(unsigned char)(kind<2 || !y || kind==5 ? x*43+y*19 : 53);
      p[1]=132;p[2]=11;p[3]=(kind==1 || kind==6) && x==2 ? 91 : 255;
    }
    for(size_t i=0;i<sizeof(a);i++) a[i]=b[i]=(unsigned char)(31*i+trial);
    exr_raster_work u={0},v={0};
    OK(exr_vector_texture_paint(&dst,&image,m,opacity,NULL,&u,NULL,&error));
    OK(exr_vector_texture_paint(&ref,&image,m,opacity,&clip,&v,&control,&error));
    CHECK(u.used==v.used && u.used>0 && !memcmp(a,b,sizeof(a)));
    u.limit=u.used-1;u.used=0;
    CHECK(exr_vector_texture_paint(&dst,&image,m,opacity,NULL,&u,NULL,&error)==EXR_LIMIT);
    if(kind<2) continue;
    /* An opaque mask on the mask requires the general sampler. Flat
       backdrops and runs of equal partial coverage may reuse a pixel. */
    unsigned char solid[4]={255,255,255,255};
    exr_vector_texture unit={.bitmap={1,1,4,solid,4}};
    for(size_t i=0;i<sizeof(a);i++)
      a[i]=b[i]=(unsigned char)(trial&16 ? (i%D%4==3 ? 255 : 90) : trial&1 ? 0 : 31*(i/24));
    for(unsigned i=0;i<W*H;i++) white[i]=(unsigned char)(i%W<4 ? 0 : i/W%3 ? i%W/9*80+15 : 255);
    OK(exr_vector_texture_paint(&dst,&image,m,1,&clip,NULL,NULL,&error));
    mask.mask=&unit;mask.mask_mode=2;
    OK(exr_vector_texture_paint(&ref,&image,m,1,&clip,NULL,NULL,&error));
    mask.mask=NULL;memset(white,255,sizeof(white));
    CHECK(!memcmp(a,b,sizeof(a)));
  }
}
/* An opaque one-pixel mask leaves every sample unchanged but requires the
   general sampler. Cover rotation, skew, slivers, images that cross or
   miss the target, and sources with and without translucent texels. */
static void skewed_image_equivalence(void) {
  enum { W=61,H=47,D=4*W+3,TW=9,TH=7,S=4*TW+2 };
  static unsigned char a[D*H],b[D*H],before[D*H],cover[W*H];
  unsigned char input[S*TH],white[4]={255,255,255,255};
  exr_bitmap dst={W,H,D,a,4},ref={W,H,D,b,4},clip={W,H,W,cover,1};
  exr_vector_texture unit={.bitmap={1,1,4,white,4}},image={.bitmap={TW,TH,S,input,4},.interpolate=1},masked;
  uint32_t seed=2463534242u;unsigned painted=0;
#define NEXT() (seed^=seed<<13,seed^=seed>>17,seed^=seed<<5,seed)
  for(unsigned trial=0;trial<1200;trial++) {
    unsigned kind=trial%6;
    image.bitmap.width=trial%11==3 ? 1 : TW;image.bitmap.height=trial%11==5 ? 1 : TH;
    for(unsigned i=0;i<sizeof(input);i++) input[i]=(unsigned char)(kind==2 ? 90+i%4 : kind==3 ? i/4*3 : NEXT()>>9);
    for(unsigned y=0;y<TH;y++) for(unsigned x=0;x<TW;x++)
      if(kind!=4 || (x+y)%5) input[y*S+4*x+3]=(unsigned char)(kind==5 && x==4 ? 254 : 255);
    for(unsigned i=0;i<sizeof(a);i++) a[i]=b[i]=(unsigned char)(i%D%4==3 && trial%3 ? 255 : 7*i+trial);
    for(unsigned i=0;i<W*H;i++) cover[i]=(unsigned char)(i%W<7 ? 0 : i%W<20 ? 30*(i/W%8) : 255);
    double m[6];
    for(unsigned k=0;k<4;k++) m[k]=(double)(NEXT()%2001)/1000-1;
    double size=trial%7==1 ? 400 : trial%7==2 ? 5 : 60;
    for(unsigned k=0;k<4;k++) m[k]*=size;
    if(trial%13==0) m[0]=0;
    if(trial%17==0) m[2]=m[0]*1.001,m[3]=m[1]*1.0005;
    /* Place the centre in or just outside the target. */
    m[4]=(double)(NEXT()%770)/10-8-(m[0]+m[2])/2;m[5]=(double)(NEXT()%630)/10-8-(m[1]+m[3])/2;
    if(!(fabs(m[0]*m[3]-m[1]*m[2])>1e-6)) continue;
    masked=image;masked.mask=&unit;masked.mask_mode=2;
    const exr_bitmap *use=trial&1 ? &clip : NULL;
    memcpy(before,a,sizeof(a));
    OK(exr_vector_texture_paint(&dst,&image,m,1,use,NULL,NULL,&error));
    OK(exr_vector_texture_paint(&ref,&masked,m,1,use,NULL,NULL,&error));
    CHECK(!memcmp(a,b,sizeof(a)));
    painted+=memcmp(before,a,sizeof(a))!=0;
  }
#undef NEXT
  CHECK(painted>1000);
}
static void nearest_stencil_equivalence(void) {
  unsigned char white[4]={255,255,255,255};
  exr_vector_texture unit={.bitmap={1,1,4,white,4}};
  /* Exhaustive check of all 4-tap alpha sums 0..1020 with identical RGB
     (including asum=1 rounding to alpha 0) over varied dst alphas. */
  {
    enum { SW=128,SH=32,TW=64,TH=16,SS=SW*4+3,TD=TW*4+5 };
    unsigned char src[SH*SS],a[TH*TD],b[TH*TD],initial[TH*TD];
    exr_bitmap dst={TW,TH,TD,a,4},ref={TW,TH,TD,b,4};
    exr_vector_texture image={.bitmap={SW,SH,SS,src,4}};
    const double m[6]={TW,0,0,TH,0,0};
    memset(initial,0x5a,sizeof(initial));
    for(unsigned y=0;y<TH;y++) for(unsigned x=0;x<TW;x++) {
      unsigned sum=y*TW+x,rem=sum<=1020 ? sum : 1020;
      unsigned char r=(unsigned char)((x*17+y*29+13)&255);
      unsigned char g=(unsigned char)((x*43+y*7+91)&255);
      unsigned char bl=(unsigned char)((x*3+y*53+211)&255);
      for(unsigned sy=0;sy<2;sy++) for(unsigned sx=0;sx<2;sx++) {
        unsigned take=rem>255 ? 255 : rem; rem-=take;
        unsigned char *p=src+(size_t)(2*y+sy)*SS+(size_t)(2*x+sx)*4;
        p[0]=r; p[1]=g; p[2]=bl; p[3]=(unsigned char)take;
      }
      unsigned char *d=initial+(size_t)y*TD+(size_t)x*4;
      d[0]=(unsigned char)(x*31+y*11); d[1]=(unsigned char)(x*7+y*41); d[2]=(unsigned char)(x*59+y*19);
      d[3]=x%3==0 ? 255 : x%3==1 ? 0 : (unsigned char)(1+((x*17+y*23)%254));
    }
    memcpy(a,initial,sizeof(a)); memcpy(b,initial,sizeof(b));
    exr_raster_work u={0},v={0};
    image.mask=NULL;
    OK(exr_vector_texture_blend(&dst,&image,m,1,NULL,EXR_BLEND_NORMAL,NULL,&u,NULL,&error));
    image.mask=&unit; image.mask_mode=2;
    OK(exr_vector_texture_blend(&ref,&image,m,1,NULL,EXR_BLEND_NORMAL,NULL,&v,NULL,&error));
    CHECK(u.used>0 && v.used==u.used+(size_t)TW*TH*12 && !memcmp(a,b,sizeof(a)));
  }
  /* Minified halftone stencils (0xAA, 0x55, 0x11), magnified repeated rows
     over row-varying backgrounds, clips, flips, off-target edges, alpha<1,
     non-normal blend mode, non-stencil mixed RGB (including transparent tap
     with different RGB), opaque photo, budget limit and cancellation order. */
  {
    enum { SW=24,SH=12,TW=29,TH=21,SS=SW*4+3,TD=TW*4+5 };
    static const unsigned char halftone[3]={0xAA,0x55,0x11};
    static const double placements[][4]={{6,3,0,0},{-6.2,3.1,12.4,1.2},{48,42,-2.5,-3.5},{11.5,-9.5,4.25,18.75}};
    unsigned char src[SH*SS],a[TH*TD],b[TH*TD],initial[TH*TD],mask[TW*TH];
    exr_bitmap dst={TW,TH,TD,a,4},ref={TW,TH,TD,b,4},clip={TW,TH,TW,mask,1};
    exr_vector_texture image={.bitmap={SW,SH,SS,src,4}};
    for(unsigned i=0;i<TW*TH;i++) mask[i]=i%5==0 ? 255 : i%5==1 ? 0 : (unsigned char)(1+(i*53)%254);
    for(unsigned kind=0;kind<5;kind++) for(unsigned trial=0;trial<16;trial++) {
      const double *p=placements[trial&3],m[6]={p[0],0,0,p[1],p[2],p[3]};
      double opacity=trial&4 ? .63 : 1;
      exr_blend_mode mode=trial&8 ? EXR_BLEND_MULTIPLY : EXR_BLEND_NORMAL;
      const exr_bitmap *cover=(trial&1) && !(kind==2 && !(trial&4)) ? &clip : NULL;
      for(unsigned y=0;y<SH;y++) for(unsigned x=0;x<SW;x++) {
        unsigned char *q=src+(size_t)y*SS+(size_t)x*4;
        if(kind<2) {
          /* Stencil: constant RGB with 0/255 halftone alpha (including zero-alpha row). */
          unsigned byte=kind==0 ? halftone[(x/8+y)%3] : ((y&2) ? 0x00 : 0xFF);
          unsigned bit=(byte>>(7-(x&7)))&1;
          q[0]=17; q[1]=139; q[2]=223; q[3]=bit ? 255 : 0;
        } else if(kind==2) {
          /* Magnified mixed stencil + partial alpha with transparent bands. */
          q[0]=93; q[1]=41; q[2]=207;
          q[3]=y<3 ? 0 : y<6 ? 255 : (unsigned char)((x*37+y*61)%256);
        } else if(kind==3) {
          /* Non-stencil: different RGB including transparent tap with distinct RGB. */
          q[0]=(unsigned char)(x*43+y*19); q[1]=(unsigned char)(x*11+y*71); q[2]=(unsigned char)(x*29+y*5);
          q[3]=(x+y)%3==0 ? 0 : (x+y)%3==1 ? 255 : (unsigned char)(1+((x*17+y*31)%254));
        } else {
          /* Non-stencil fully opaque photo. */
          q[0]=(unsigned char)(x*17+y*53); q[1]=(unsigned char)(x*67+y*13); q[2]=(unsigned char)(x*31+y*97);
          q[3]=255;
        }
      }
      /* Distinct background per row so invalid row copying is caught. */
      memset(initial,0x5a,sizeof(initial));
      for(unsigned y=0;y<TH;y++) for(unsigned x=0;x<TW;x++) {
        unsigned char *d=initial+(size_t)y*TD+(size_t)x*4;
        d[0]=(unsigned char)(y*11+x*29+trial); d[1]=(unsigned char)(y*37+x*7+trial*3);
        d[2]=(unsigned char)(y*53+x*13+trial*7);
        d[3]=y%4==0 ? 0 : y%4==1 ? 255 : (unsigned char)(1+((y*19+x*41)%254));
      }
      memcpy(a,initial,sizeof(a)); memcpy(b,initial,sizeof(b));
      exr_raster_work u={0},v={0};
      image.mask=NULL;
      OK(exr_vector_texture_blend(&dst,&image,m,opacity,cover,mode,NULL,&u,NULL,&error));
      image.mask=&unit; image.mask_mode=2;
      OK(exr_vector_texture_blend(&ref,&image,m,opacity,cover,mode,NULL,&v,NULL,&error));
      CHECK(u.used>0 && v.used>u.used && (v.used-u.used)%12==0 && !memcmp(a,b,sizeof(a)));
      if(kind==0 && trial==0) {
        u.limit=u.used-1; u.used=0; image.mask=NULL;
        CHECK(exr_vector_texture_blend(&dst,&image,m,opacity,cover,mode,NULL,&u,NULL,&error)==EXR_LIMIT);
        unsigned calls=0; exr_control control={.cancelled=cancel,.context=&calls};
        memcpy(a,initial,sizeof(a)); u=(exr_raster_work){0};
        CHECK(exr_vector_texture_blend(&dst,&image,m,opacity,cover,mode,NULL,&u,&control,&error)==EXR_CANCELLED);
        CHECK(calls==3 && u.used==6*12 && !memcmp(a,b,TD) && !memcmp(a+TD,initial+TD,(TH-1)*TD));
      }
    }
  }
}
static void softlight_fast_equivalence(void) {
  enum {W=16,H=8};
  unsigned char target_pixels[W*H*4],expected_pixels[W*H*4],backup[W*H*4],source_pixels[W*H*4]={0};
  float fast_plane[W*H*5],slow_plane[W*H*5];
  static const double alphas[]={0,.25,.5,.75,1};
  for(unsigned y=0;y<H;y++) for(unsigned x=0;x<W;x++) {
    size_t i=(size_t)y*W+x; unsigned char px=(unsigned char)(x*17+y*3+1);
    target_pixels[4*i]=px; target_pixels[4*i+1]=(unsigned char)(px^0x5a);
    target_pixels[4*i+2]=(unsigned char)(px*3+7);
    target_pixels[4*i+3]=(unsigned char)(x%3==0 ? 255 : (px|1));
    memcpy(expected_pixels+4*i,target_pixels+4*i,4);
    memcpy(backup+4*i,target_pixels+4*i,4);
    double ag=alphas[(x+y)%5],src[3]={0.1+x/31.0,0.2+y/23.0,0.7-x/41.0};
    for(unsigned k=0;k<3;k++) {
      double b=target_pixels[4*i+k]/255.;
      fast_plane[5*i+k]=slow_plane[5*i+k]=(float)((1-ag)*b+ag*src[k]);
    }
    fast_plane[5*i+3]=slow_plane[5*i+3]=1.0f;
    fast_plane[5*i+4]=slow_plane[5*i+4]=(float)ag;
  }
  exr_bitmap fast_target={W,H,W*4,target_pixels,4},slow_target={W,H,W*4,expected_pixels,4};
  exr_bitmap fast_backdrop={W,H,W*4,target_pixels,4},slow_backdrop={W,H,W*4,backup,4};
  exr_bitmap source={W,H,W*4,source_pixels,4};
  exr_composite_state fast={0},slow={0};
  fast.pixels=fast_plane;fast.backdrop=fast_backdrop;fast.left=0;fast.top=0;fast.right=W;fast.bottom=H;fast.depth=1;
  slow.pixels=slow_plane;slow.backdrop=slow_backdrop;slow.left=0;slow.top=0;slow.right=W;slow.bottom=H;slow.depth=1;
  exr_raster_work fast_work={0},slow_work={0};
  OK(exr_composite_frame(&fast_target,&source,1,EXR_BLEND_SOFT_LIGHT,NULL,NULL,&fast,NULL,0,0,&fast_work,NULL,&error));
  OK(exr_composite_frame(&slow_target,&source,1,EXR_BLEND_SOFT_LIGHT,NULL,NULL,&slow,NULL,0,0,&slow_work,NULL,&error));
  CHECK(fast_work.used==slow_work.used && !memcmp(target_pixels,expected_pixels,sizeof(target_pixels)));
}
/* A diagonal inside a non-isolated group spans a large box but shades a
   short interval on each row. A solid clip forces the reference rasterizer. */
static void diagonal_group_budget(void) {
  enum { W=112,H=64,S=4*W+3 };
  static unsigned char a[H*S],b[H*S],white[H*S],mask[W*H];
  static float active[W*H*5],ref[W*H*5];
  exr_bitmap dst={W,H,S,a,4},expected={W,H,S,b,4},bg={W,H,S,white,4};
  exr_clip_mask clip={.bitmap={W,H,W,mask,1}};
  memset(white,255,sizeof(white));memset(mask,255,sizeof(mask));
  const unsigned widths[]={1,2,3,4,31,32,45};
  for(size_t i=0;i<sizeof(widths)/sizeof(*widths);i++) {
    unsigned k=widths[i];
    exr_vector_edge edges[]={{0,0,H,H},{H,H,H+k,H},{H+k,H,k,0},{k,0,0,0}};
    /* Two crossings per sample. Each row touches k+1 pixels, including
       both partial edge pixels. Group depth one costs 25 per composite. */
    size_t row=4*(4+4)+(k+1)*(4+25),total=4+H*row;
    exr_composite_state slow={.pixels=ref,.backdrop=bg,.depth=1,.left=W,.top=H};
    exr_raster_work full={0};
    memcpy(b,white,sizeof(b));memset(ref,0,sizeof(ref));
    OK(exr_vector_fill_blend(&expected,edges,4,EXR_VECTOR_NONZERO,0x674523ff,&clip,
        EXR_BLEND_NORMAL,&slow,&full,NULL,&error));
    CHECK(full.used>total && slow.bottom==H);
    for(unsigned trial=0;trial<3;trial++) {
      exr_composite_state fast={.pixels=active,.backdrop=bg,.depth=1,.left=W,.top=H};
      exr_raster_work work={.limit=total-(trial==1)};
      unsigned calls=0;
      exr_control control={.context=&calls,.cancelled=cancel};
      memcpy(a,white,sizeof(a));memset(active,0,sizeof(active));
      exr_status status=exr_vector_fill_blend(&dst,edges,4,EXR_VECTOR_NONZERO,0x674523ff,NULL,
        EXR_BLEND_NORMAL,&fast,&work,trial==2 ? &control : NULL,&error);
      unsigned rows=trial==0 ? H : trial==1 ? H-1 : 1;
      CHECK(status==(trial==0 ? EXR_OK : trial==1 ? EXR_LIMIT : EXR_CANCELLED));
      CHECK(work.used==4+rows*row && work.used<=work.limit && fast.bottom==rows);
      CHECK(trial!=2 || calls==3);
      CHECK(!memcmp(a,b,rows*S) && !memcmp(a+rows*S,white+rows*S,(H-rows)*S));
      CHECK(!memcmp(active,ref,rows*W*5*sizeof(float)));
      if(!trial) CHECK(fast.left==slow.left && fast.right==slow.right && fast.top==slow.top);
    }
  }
}
static void diagonal_groups(void) {
  enum { W=72,H=43,S=4*W+1 };
  static unsigned char a[H*S],b[H*S],white[H*S],mask[W*H];
  static float active[W*H*5],ref[W*H*5];
  exr_bitmap dst={W,H,S,a,4},expected={W,H,S,b,4},bg={W,H,S,white,4};
  exr_clip_mask clip={.bitmap={W,H,W,mask,1}};
  memset(white,255,sizeof(white));memset(mask,255,sizeof(mask));
  for(unsigned t=0;t<256;t++) {
    /* Include fractional coverage thresholds, exact grid intersections,
       both slopes, crossed sides, clipped rows and the four-pixel cutoff. */
    double k=(t%5)+(t+.5)/255.,x=(int)(t%15)-7,y=(t%4)*.25+.125;
    double end=x+42.75+(t%3)*.125;
    if(t&1) { double tmp=x;x=end;end=tmp; }
    double right=t%7 ? end+k : end-k;
    exr_vector_edge e[]={{x,y,end,H},{end,H,right,H},{right,H,x+k,y},{x+k,y,x,y}};
    exr_composite_state fast={.pixels=active,.backdrop=bg,.depth=1,.left=W,.top=H};
    exr_composite_state slow={.pixels=ref,.backdrop=bg,.depth=1,.left=W,.top=H};
    exr_raster_work work={0},full={0};
    memcpy(a,white,sizeof(a));memcpy(b,white,sizeof(b));
    memset(active,0,sizeof(active));memset(ref,0,sizeof(ref));
    OK(exr_vector_fill_blend(&dst,e,4,EXR_VECTOR_NONZERO,0x674523ff,NULL,
        EXR_BLEND_NORMAL,&fast,&work,NULL,&error));
    OK(exr_vector_fill_blend(&expected,e,4,EXR_VECTOR_NONZERO,0x674523ff,&clip,
        EXR_BLEND_NORMAL,&slow,&full,NULL,&error));
    CHECK(!memcmp(a,b,sizeof(a)) && !memcmp(active,ref,sizeof(active)));
    CHECK(fast.left==slow.left && fast.right==slow.right && fast.top==slow.top && fast.bottom==slow.bottom);
  }
}
static void span_state_equivalence(void) {
  enum {W=8,H=8};
  unsigned char target_pixels[W*H*4],expected_pixels[W*H*4],backup[W*H*4],backup2[W*H*4],clip_data[W*H];
  float fast_plane[W*H*5],slow_plane[W*H*5];
  exr_vector_edge edges[5]={{1.25,1.125,6.75,2.375},{6.75,2.375,4.5,6.875},
    {4.5,6.875,2.25,5.5},{2.25,5.5,.75,3.25},{.75,3.25,1.25,1.125}};
  for(unsigned i=0;i<W*H;i++) {
    for(unsigned k=0;k<4;k++) target_pixels[4*i+k]=(unsigned char)(i*29+k*47+11);
    if(!(i%5)) target_pixels[4*i+3]=255;
    else if(!(i%7)) target_pixels[4*i+3]=0;
    memcpy(expected_pixels+4*i,target_pixels+4*i,4);
    memcpy(backup+4*i,target_pixels+4*i,4);
    memcpy(backup2+4*i,target_pixels+4*i,4);
    clip_data[i]=255;
    double ag=(double)(i%4)*.25;
    for(unsigned k=0;k<3;k++)
      fast_plane[5*i+k]=slow_plane[5*i+k]=(float)(((i*13+k*37)%211)/255.0*ag);
    fast_plane[5*i+3]=slow_plane[5*i+3]=1.0f;
    fast_plane[5*i+4]=slow_plane[5*i+4]=(float)ag;
  }
  exr_bitmap target={W,H,W*4,target_pixels,4},expected={W,H,W*4,expected_pixels,4};
  exr_bitmap fast_backdrop={W,H,W*4,backup,4},slow_backdrop={W,H,W*4,backup2,4};
  exr_bitmap clip={W,H,W,clip_data,1};
  exr_composite_state fast={0},slow={0};
  fast.pixels=fast_plane;fast.backdrop=fast_backdrop;fast.left=W;fast.top=H;fast.depth=1;
  slow.pixels=slow_plane;slow.backdrop=slow_backdrop;slow.left=W;slow.top=H;slow.depth=1;
  exr_raster_work fast_work={0},slow_work={0};
  OK(exr_vector_fill_blend(&target,edges,5,EXR_VECTOR_NONZERO,0x336699ff,NULL,EXR_BLEND_NORMAL,
    &fast,&fast_work,NULL,&error));
  OK(exr_vector_fill_blend(&expected,edges,5,EXR_VECTOR_NONZERO,0x336699ff,&(exr_clip_mask){.bitmap=clip},
    EXR_BLEND_NORMAL,&slow,&slow_work,NULL,&error));
  CHECK(!memcmp(target_pixels,expected_pixels,sizeof(target_pixels)));
  CHECK(!memcmp(fast_plane,slow_plane,sizeof(fast_plane)));
  CHECK(fast.left==slow.left && fast.top==slow.top && fast.right==slow.right && fast.bottom==slow.bottom);
  (void)fast_work;(void)slow_work;
}
static void small_fill_tiny_equivalence(void) {
  enum { W=12, H=10 };
  const unsigned widths[]={1,2,3,4,5,6,8,9};
  const unsigned heights[]={1,2,2,4,5,7,8,9};
  const uint32_t colors[]={0x0c0013ff,0x000000ff,0xffffffff,0x357bd1ff};
  unsigned char a_px[W*H*4],b_px[W*H*4],clip_px[W*H];
  exr_bitmap a={W,H,W*4,a_px,4},b={W,H,W*4,b_px,4},clip={W,H,W,clip_px,1};
  memset(clip_px,255,sizeof(clip_px));
  for(size_t wi=0;wi<sizeof(widths)/sizeof(widths[0]);wi++) {
    unsigned w=widths[wi],h=heights[wi];
    for(unsigned mode=0;mode<3;mode++) {
      /* mode 0: negative/fractional origin clipped at (0,0) (5 edges)
         mode 1: fractional positive origin (5 edges)
         mode 2: overlapping contour + vertical edges (12 edges) */
      double ox=mode==0 ? -.375 : 1.125+(wi%3)*.125;
      double oy=mode==0 ? -.25 : .375;
      double x1=mode==0 ? (double)w-.25 : 1.0+(double)w-(wi&1 ? 0.0 : .125);
      double y1=(double)h-.125;
      exr_vector_edge edges[12];
      size_t count=5;
      edges[0]=(exr_vector_edge){ox,oy+.125,x1,oy};
      edges[1]=(exr_vector_edge){x1,oy,x1-.125,y1};
      edges[2]=(exr_vector_edge){x1-.125,y1,(ox+x1)*.5,y1-.0625};
      edges[3]=(exr_vector_edge){(ox+x1)*.5,y1-.0625,ox+.0625,y1};
      edges[4]=(exr_vector_edge){ox+.0625,y1,ox,oy+.125};
      if(mode==2) {
        double ix0=ox+.25,ix1=x1-.25,iy0=oy+.25,iy1=y1-.25;
        if(ix1>ix0 && iy1>iy0) {
          rectangle(edges+5,ix0,iy0,ix1,iy1,1);
          edges[9]=(exr_vector_edge){ox+.125,oy,ox+.125,y1};
          edges[10]=(exr_vector_edge){ox+.125,y1,ox+.5,y1};
          edges[11]=(exr_vector_edge){ox+.5,y1,ox+.125,oy};
          count=12;
        }
      }
      for(size_t ci=0;ci<sizeof(colors)/sizeof(colors[0]);ci++) {
        for(unsigned bg=0;bg<4;bg++) {
          for(unsigned i=0;i<W*H;i++) {
            unsigned char px[4];
            if(bg==0) { px[0]=px[1]=px[2]=px[3]=0; }
            else if(bg==1) { px[0]=px[1]=px[2]=px[3]=255; }
            else if(bg==2) { unsigned char v=(i&1) ? 255 : 0; px[0]=px[1]=px[2]=px[3]=v; }
            else {
              px[0]=(unsigned char)(i*37+13);px[1]=(unsigned char)(i*53+7);
              px[2]=(unsigned char)(i*71+29);
              px[3]=(i%5)==0 ? 0 : (i%5)==1 ? 255 : (unsigned char)((i*41+1)%255);
            }
            memcpy(a_px+4*i,px,4);memcpy(b_px+4*i,px,4);
          }
          exr_raster_work fast={0},reference={0};
          OK(exr_vector_fill(&a,edges,count,EXR_VECTOR_NONZERO,colors[ci],NULL,&fast,NULL,&error));
          OK(exr_vector_fill(&b,edges,count,EXR_VECTOR_NONZERO,colors[ci],&clip,&reference,NULL,&error));
          CHECK(fast.used==reference.used && !memcmp(a_px,b_px,sizeof(a_px)));
        }
      }
    }
  }
}
static void prepared_crossings_equivalence(void) {
  enum { MAX_EDGES=8192 };
  exr_vector_edge *edges=malloc(MAX_EDGES*sizeof(*edges));
  exr_vector_scratch scratch={0};
  exr_control force_stream={.cancelled=keep_drawing};
  CHECK(edges);
  for(unsigned sub=0;sub<6;sub++) {
    unsigned w=16,h=sub==4 ? 42u : sub==2 ? 32u : sub==5 ? 16u : 12u;
    size_t count=sub==5 ? 8192u : 4097u;
    size_t mask_sz=(size_t)w*h,rgba_sz=mask_sz*4;
    unsigned char *a_buf=malloc(rgba_sz),*b_buf=malloc(rgba_sz);
    CHECK(a_buf && b_buf);
    if(sub==0) {
      /* Negative coords, clipped top, horizontal, vertical, exact sample and
         row-drop boundaries, edges ending <= row+0.125 on their start row,
         and near-endpoint offsets (both +/- 2^-40). */
      size_t k=0;
      double eps=ldexp(1.0,-40);
      edges[k++]=(exr_vector_edge){-2.5,-5.0,8.5,-1.0};
      edges[k++]=(exr_vector_edge){1.0,-2.25,3.0,1.125};
      edges[k++]=(exr_vector_edge){3.0,1.125,3.0,1.125+eps};
      edges[k++]=(exr_vector_edge){3.0,1.125+eps,4.5,2.125-eps};
      edges[k++]=(exr_vector_edge){4.5,2.125-eps,4.5,2.125};
      edges[k++]=(exr_vector_edge){4.5,2.125,6.0,3.125+eps};
      edges[k++]=(exr_vector_edge){6.0,3.125+eps,1.0,-2.25};
      /* Horizontal edges are ignored. Other edges can be charged even
         when they hit no sample lines. */
      edges[k++]=(exr_vector_edge){0.5,2.5,14.5,2.5};
      edges[k++]=(exr_vector_edge){2.25,0.0,2.25,0.125};
      edges[k++]=(exr_vector_edge){5.25,0.125,5.25,0.375};
      edges[k++]=(exr_vector_edge){7.25,0.9,7.5,0.95};
      edges[k++]=(exr_vector_edge){9.0,1.0,9.0,1.125};
      edges[k++]=(exr_vector_edge){11.0,1.125,11.0,1.125+eps};
      while(k+4<=count) {
        size_t idx=(k-13)/4;
        double oy=(double)(idx%10)+(idx%4)*0.25-0.5;
        double ox=0.5+(double)((idx*3)%13);
        double dh=(idx%5==0) ? 0.125 : (idx%5==1) ? 0.125+eps : (idx%5==2) ? 0.25 : (idx%5==3) ? 1.125 : 1.125-eps;
        rectangle(edges+k,ox,oy,ox+1.25,oy+dh,(int)(idx&1));
        k+=4;
      }
      while(k<count) {
        edges[k]=(exr_vector_edge){2.5,0.2,2.5,0.3};
        k++;
      }
    } else if(sub==1) {
      /* Dense ties at exact vertical coordinates plus tiny sub-pixel triangles. */
      size_t k=0;
      double xs[4]={2.5,5.25,8.0,12.75};
      while(k+3<=count) {
        size_t idx=k/3;
        double x=xs[idx&3];
        double y=(double)(idx%11)+(idx%4)*0.25-0.25;
        double hspan=(idx%7==0) ? 0.0625 : (idx%3==0) ? 0.5 : 0.25;
        double x2=x+((idx&4) ? 0.75 : -0.75);
        if(idx&1) {
          edges[k++]=(exr_vector_edge){x,y,x,y+hspan};
          edges[k++]=(exr_vector_edge){x,y+hspan,x2,y+hspan*0.5};
          edges[k++]=(exr_vector_edge){x2,y+hspan*0.5,x,y};
        } else {
          edges[k++]=(exr_vector_edge){x,y+hspan,x,y};
          edges[k++]=(exr_vector_edge){x,y,x2,y+hspan*0.5};
          edges[k++]=(exr_vector_edge){x2,y+hspan*0.5,x,y+hspan};
        }
      }
      while(k<count) {
        edges[k]=(exr_vector_edge){5.25,0.0,5.25,11.5};
        k++;
      }
    } else if(sub==2) {
      /* High hit count (>4*count) forcing fallback from prepared to streaming. */
      size_t k=0;
      while(k+4<=count) {
        size_t idx=k/4;
        double ox=0.25+(double)(idx%12);
        rectangle(edges+k,ox,-0.5,ox+2.5,32.5,(int)(idx&1));
        k+=4;
      }
      while(k<count) {
        edges[k]=(exr_vector_edge){1.0,0.0,1.0,32.0};
        k++;
      }
    } else if(sub==3) {
      /* Zero quarter-row hits across all edges while keeping active_count > 0. */
      size_t k=0;
      while(k<count) {
        double row=(double)(k%10);
        double off=(k&1) ? 0.90 : 0.20;
        edges[k]=(exr_vector_edge){(double)(k%14)+0.25,row+off,(double)(k%14)+0.75,row+off+0.05};
        k++;
      }
      edges[0]=(exr_vector_edge){-2.0,-3.0,1.0,-1.0};
    } else if(sub==4) {
      /* Positive clipped top (top=10) and clipped bottom (bottom=42, height_rows=32). */
      size_t k=0;
      double eps=ldexp(1.0,-40);
      while(k+4<=count) {
        size_t idx=k/4;
        double oy=10.25+(double)(idx%34);
        double ox=1.0+(double)(idx%13);
        double dh=(idx%3==0) ? 0.875 : (idx%3==1) ? 1.125+eps : 1.125;
        rectangle(edges+k,ox,oy,ox+1.5,oy+dh,(int)(idx&1));
        k+=4;
      }
      while(k<count) {
        edges[k]=(exr_vector_edge){3.5,10.5,3.5,44.0};
        k++;
      }
    } else {
      /* Marker-like 8192-edge 16x16 stroke cluster (<=4 hits/edge average). */
      size_t k=0;
      uint32_t seed=0x51f15eedu;
      while(k+4<=count) {
        seed=1664525u*seed+1013904223u;
        double ox=((double)(seed&255))/256.0*14.0+0.25;
        seed=1664525u*seed+1013904223u;
        double oy=((double)(seed&255))/256.0*14.0+0.25;
        seed=1664525u*seed+1013904223u;
        double dx=0.125+((double)(seed&63))/64.0*1.25;
        seed=1664525u*seed+1013904223u;
        double dy=0.0625+((double)(seed&63))/64.0*0.625;
        edges[k++]=(exr_vector_edge){ox,oy,ox+dx,oy+0.03125};
        edges[k++]=(exr_vector_edge){ox+dx,oy+0.03125,ox+dx*0.75,oy+dy};
        edges[k++]=(exr_vector_edge){ox+dx*0.75,oy+dy,ox+0.0625,oy+dy*0.875};
        edges[k++]=(exr_vector_edge){ox+0.0625,oy+dy*0.875,ox,oy};
      }
      while(k<count) {
        edges[k]=(exr_vector_edge){2.0,2.0,2.0,2.5};
        k++;
      }
    }
    for(unsigned rule_i=0;rule_i<2;rule_i++) {
      exr_vector_rule rule=rule_i ? EXR_VECTOR_EVENODD : EXR_VECTOR_NONZERO;
      for(unsigned is_mask=0;is_mask<2;is_mask++) {
        size_t bytes=is_mask ? mask_sz : rgba_sz;
        unsigned ch=is_mask ? 1u : 4u;
        uint32_t col=is_mask ? 0xffffffffu : 0x357bd1ffu;
        exr_bitmap a={w,h,w*ch,a_buf,ch},b={w,h,w*ch,b_buf,ch};
        exr_raster_work wf={0},ws={0};
        uint16_t *sp_a=NULL,*sp_b=NULL;
        exr_solid_out so_a={.spans=&sp_a},so_b={.spans=&sp_b};
        memset(a_buf,is_mask ? 25 : 200,bytes);
        memset(b_buf,is_mask ? 25 : 200,bytes);
        OK(exr_vector_fill_blend_ex(&a,edges,count,rule,col,NULL,0,NULL,EXR_BLEND_NORMAL,
                                    NULL,&scratch,is_mask ? &so_a : NULL,NULL,&wf,NULL,&error));
        OK(exr_vector_fill_blend_ex(&b,edges,count,rule,col,NULL,0,NULL,EXR_BLEND_NORMAL,
                                    NULL,NULL,is_mask ? &so_b : NULL,NULL,&ws,&force_stream,&error));
        CHECK(wf.used==ws.used && !memcmp(a_buf,b_buf,bytes));
        if(is_mask) {
          CHECK(so_a.used_spans==so_b.used_spans);
          if(so_a.used_spans) CHECK(sp_a && sp_b && !memcmp(sp_a,sp_b,(size_t)h*2*sizeof(uint16_t)));
        }
        free(sp_a); free(sp_b);
        /* Low-work cases on sub 0 (prepared eligible) and sub 2 (fallback). */
        if(rule_i==0 && (sub==0 || sub==2)) {
          size_t full_used=wf.used;
          size_t limits[5]={count-1,count+100,count*2+10,full_used>0 ? full_used-1 : 0,full_used};
          for(size_t li=0;li<5;li++) {
            exr_raster_work lf={.limit=limits[li]},ls={.limit=limits[li]};
            memset(a_buf,is_mask ? 25 : 200,bytes);
            memset(b_buf,is_mask ? 25 : 200,bytes);
            exr_status sf=exr_vector_fill_blend_ex(&a,edges,count,rule,col,NULL,0,NULL,EXR_BLEND_NORMAL,
                                                   NULL,&scratch,NULL,NULL,&lf,NULL,&error);
            exr_status ss=exr_vector_fill_blend_ex(&b,edges,count,rule,col,NULL,0,NULL,EXR_BLEND_NORMAL,
                                                   NULL,NULL,NULL,NULL,&ls,&force_stream,&error);
            CHECK(sf==ss && lf.used==ls.used && !memcmp(a_buf,b_buf,bytes));
          }
        }
      }
    }
    free(a_buf); free(b_buf);
  }
  exr_vector_scratch_free(&scratch);
  free(edges);
}
static int cancel_after_one(void *context) { unsigned *calls=context; return ++*calls>=2; }
static void small_fill_five_edge_rect_equivalence(void) {
  enum { W=6, H=6, S=W*4+5 };
  static const double boxes[][4]={
    {-.375,-.25,.875,.75},
    {-.25,-.375,1.5,1.25},
    {1.25,1.2,1.75,1.3},
    {1.125,1.125,2.375,1.375},
    {1.1,1.125,1.4,1.875},
    {1.25,4.5,2.5,6.5},
    {4.75,1.25,6.5,2.75},
    {5.25,5.375,6.5,6.25},
    {0.0,0.0,1.0,1.0},
    {2.0,3.0,4.0,5.0},
    {1.0,1.125-1e-12,2.0,1.375+1e-12}
  };
  static const uint32_t colors[]={0x357bd1ff,0x0c0013ff,0xffffffff,0x000000ff};
  unsigned char a_buf[H*S+2],b_buf[sizeof(a_buf)],clip_px[W*H];
  exr_bitmap a={W,H,S,a_buf+1,4},b={W,H,S,b_buf+1,4},clip={W,H,W,clip_px,1};
  memset(clip_px,255,sizeof(clip_px));
  for(size_t bi=0;bi<sizeof(boxes)/sizeof(boxes[0]);bi++) {
    const double *box=boxes[bi];
    double px[4]={box[0],box[2],box[2],box[0]},py[4]={box[1],box[1],box[3],box[3]};
    for(unsigned reverse=0;reverse<2;reverse++) for(unsigned start=0;start<2;start++) {
      exr_vector_edge edges[5];
      for(unsigned i=0;i<4;i++) {
        unsigned u=(start+(reverse ? 4-i : i))%4;
        unsigned v=(start+(reverse ? 3-i : i+1))%4;
        edges[i]=(exr_vector_edge){px[u],py[u],px[v],py[v]};
      }
      edges[4]=(exr_vector_edge){edges[3].x1,edges[3].y1,edges[0].x0,edges[0].y0};
      for(size_t ci=0;ci<sizeof(colors)/sizeof(colors[0]);ci++) for(unsigned bg=0;bg<4;bg++) {
        for(unsigned i=0;i<sizeof(a_buf);i++) a_buf[i]=(unsigned char)(0xa5+i);
        for(unsigned y=0;y<H;y++) for(unsigned x=0;x<W;x++) {
          unsigned idx=y*W+x;
          unsigned char p[4];
          if(bg==0) { p[0]=p[1]=p[2]=p[3]=0; }
          else if(bg==1) { p[0]=p[1]=p[2]=p[3]=255; }
          else if(bg==2) { unsigned char v=(idx&1) ? 255 : 0; p[0]=p[1]=p[2]=p[3]=v; }
          else {
            p[0]=(unsigned char)(idx*37+13); p[1]=(unsigned char)(idx*53+7);
            p[2]=(unsigned char)(idx*71+29);
            p[3]=(idx%5)==0 ? 0 : (idx%5)==1 ? 255 : (unsigned char)((idx*41+1)%255);
          }
          memcpy(a.pixels+(size_t)y*S+4*x,p,4);
        }
        memcpy(b_buf,a_buf,sizeof(a_buf));
        exr_raster_work fast={0},reference={0};
        exr_status status=EXR_OK;
        CHECK(exr_vector_fill_small_direct(&a,edges,5,box,colors[ci],&fast,NULL,&error,&status));
        OK(status);
        OK(exr_vector_fill(&b,edges,5,EXR_VECTOR_NONZERO,colors[ci],&clip,&reference,NULL,&error));
        CHECK(fast.used==reference.used && !memcmp(a_buf,b_buf,sizeof(a_buf)));
      }
    }
  }
  /* Conservative work-budget fallback and per-row cancellation on a 2x2 rect. */
  {
    const double box[4]={1.1,1.125,3.0,2.875};
    exr_vector_edge edges[5]={
      {1.1,1.125,3.0,1.125},{3.0,1.125,3.0,2.875},
      {3.0,2.875,1.1,2.875},{1.1,2.875,1.1,1.125},
      {1.1,1.125,1.1,1.125}
    };
    unsigned char ref_buf[sizeof(a_buf)];
    exr_bitmap ref={W,H,S,ref_buf+1,4};
    exr_raster_work fast={0},reference={0};
    exr_status status=EXR_OK;
    size_t threshold=2*(4*5+2*5+4*32);
    memset(a_buf,0,sizeof(a_buf));
    memset(b_buf,0,sizeof(b_buf));
    memset(ref_buf,0,sizeof(ref_buf));
    fast.limit=5+threshold-1;
    CHECK(!exr_vector_fill_small_direct(&a,edges,5,box,0x357bd1ff,&fast,NULL,&error,&status));
    CHECK(fast.used==0 && !memcmp(a_buf,b_buf,sizeof(a_buf)));
    fast=(exr_raster_work){.limit=5+threshold};
    CHECK(exr_vector_fill_small_direct(&a,edges,5,box,0x357bd1ff,&fast,NULL,&error,&status));
    OK(status);
    OK(exr_vector_fill(&ref,edges,5,EXR_VECTOR_NONZERO,0x357bd1ff,&clip,&reference,NULL,&error));
    CHECK(fast.used==reference.used && !memcmp(a_buf,ref_buf,sizeof(a_buf)));
    unsigned calls=0;
    exr_control control={.cancelled=cancel_after_one,.context=&calls};
    memset(a_buf,0,sizeof(a_buf));
    fast=(exr_raster_work){0};
    CHECK(exr_vector_fill_small_direct(&a,edges,5,box,0x357bd1ff,&fast,&control,&error,&status));
    CHECK(status==EXR_CANCELLED && calls==2 && fast.used==5+(4*5+2*5+4*4));
    CHECK(!memcmp(a.pixels+S,ref.pixels+S,S) && !memcmp(a.pixels+2*S,b.pixels+2*S,S));
  }
}
/* A full 32-pixel block selects SIMD over opaque paper. Split the same
   row to force the scalar tail. Compare pixels and transparent work refunds
   for every source and destination alignment, including unoptimized builds. */
static void opaque_block_alignment(void) {
  unsigned char in[160],actual[160],expected[160];
  for(unsigned shift=0;shift<32;shift++) {
    exr_bitmap source={32,1,128,in+shift,4},dst={32,1,128,actual+31-shift,4};
    exr_bitmap ref={16,1,128,expected+31-shift,4};
    exr_raster_work fast={0},scalar={0};
    for(unsigned i=0;i<128;i++) {
      source.pixels[i]=(unsigned char)(i*37+shift);
      ref.pixels[i]=dst.pixels[i]=i%4==3 ? 255 : (unsigned char)(i*61+7);
    }
    source.pixels[3]=0;source.pixels[7]=255;
    OK(exr_composite_frame(&dst,&source,1,EXR_BLEND_NORMAL,NULL,NULL,NULL,NULL,0,0,&fast,NULL,&error));
    source.width=16;
    for(unsigned half=0;half<2;half++) {
      if(half) { source.pixels+=64;ref.pixels+=64; }
      OK(exr_composite_frame(&ref,&source,1,EXR_BLEND_NORMAL,NULL,NULL,NULL,NULL,0,0,&scalar,NULL,&error));
    }
    CHECK(!memcmp(dst.pixels,expected+31-shift,128) && fast.used==scalar.used);
  }
}

int main(void) {
  opaque_block_alignment();
  {
    exr_vector_point p[]={{1,1},{4,1},{4,3},{1,3},{1,1}};
    exr_vector_polyline line={0}; double box[4];
    line.points=p; line.point_count=5; line.contour_count=1;
    CHECK(exr_vector_rectangle_bounds(&line,box));
    CHECK(box[0]==1 && box[1]==1 && box[2]==4 && box[3]==3);
    p[4].y=1.000001;
    CHECK(!exr_vector_rectangle_bounds(&line,box));
    p[4]=p[0]; p[2].x+=1e-10;
    CHECK(!exr_vector_rectangle_bounds(&line,box));
  }
  magnified_ink_equivalence();
  magnified_nearest_equivalence();skewed_image_equivalence();nearest_stencil_equivalence();small_path_equivalence();small_fill_tiny_equivalence();four_crossings();
  small_fill_five_edge_rect_equivalence();
  prepared_crossings_equivalence();
  softlight_fast_equivalence();span_state_equivalence();diagonal_group_budget();diagonal_groups();
  narrow_rows();segment_charges();compact_fill_edges();axis_fill_edges_differential();subdivision_boundaries();
  composite_rows(); scanline_reference();unit_image_equivalence();quarter_turns();interpolated_runs();
  exr_vector_edge edges[8]; exr_bitmap gray=bitmap(1,255),rgba=bitmap(4,0),clip=bitmap(1,255); size_t i;exr_raster_work work={0}; unsigned x,y;
  curves(); strokes(); dashes(); mask_fill_equivalence(); compound_spans(); stable_clip_rows(); rectangle_fill_equivalence(); rectangle_area(); rectangle(edges,1,1,5,5,0); OK(exr_vector_fill(&gray,edges,4,EXR_VECTOR_NONZERO,0x000000ff,NULL,&work,NULL,&error)); CHECK(work.used>0);
  for(y=0;y<8;y++) for(x=0;x<8;x++) CHECK(pixel(&gray,x,y,0)==(x>=1 && x<5 && y>=1 && y<5 ? 0 : 255));
  memset(gray.pixels,255,64); rectangle(edges,1.25,1.25,4.75,4.75,0);
  OK(exr_vector_fill(&gray,edges,4,EXR_VECTOR_NONZERO,0x000000ff,NULL,&work,NULL,&error)); CHECK(pixel(&gray,1,1,0)==112 && pixel(&gray,2,2,0)==0 && pixel(&gray,0,0,0)==255);
  for(i=0;i<3;i++) {
    memset(gray.pixels,255,64); rectangle(edges,0,0,8,8,0); rectangle(edges+4,2,2,6,6,i==0);
    OK(exr_vector_fill(&gray,edges,8,i==1 ? EXR_VECTOR_EVENODD : EXR_VECTOR_NONZERO,0x000000ff,NULL,&work,NULL,&error));
    CHECK(pixel(&gray,0,0,0)==0 && pixel(&gray,3,3,0)==(i==2 ? 0 : 255));
  }
  rectangle(edges,0,0,8,8,0);
  OK(exr_vector_fill(&rgba,edges,4,EXR_VECTOR_NONZERO,0xff000080,NULL,&work,NULL,&error));
  CHECK(pixel(&rgba,3,3,0)==255 && pixel(&rgba,3,3,1)==0 && pixel(&rgba,3,3,3)==128);
  OK(exr_vector_fill(&rgba,edges,4,EXR_VECTOR_NONZERO,0x0000ff80,NULL,&work,NULL,&error));
  CHECK(pixel(&rgba,3,3,0)==85 && pixel(&rgba,3,3,2)==170 && pixel(&rgba,3,3,3)==192);
  memset(rgba.pixels,255,256); for(i=0;i<64;i++) rgba.pixels[i*4+3]=1;
  OK(exr_vector_fill(&rgba,edges,4,EXR_VECTOR_NONZERO,0xffffff80,NULL,&work,NULL,&error));
  CHECK(pixel(&rgba,3,3,0)==255 && pixel(&rgba,3,3,1)==255 && pixel(&rgba,3,3,2)==255 && pixel(&rgba,3,3,3)==128);
  memset(gray.pixels,255,64); memset(clip.pixels,128,64); clip.pixels[0]=0; clip.pixels[1]=255;
  OK(exr_vector_fill(&gray,edges,4,EXR_VECTOR_NONZERO,0x000000ff,&clip,&work,NULL,&error)); CHECK(gray.pixels[0]==255 && gray.pixels[1]==0 && gray.pixels[2]==127);
  memset(gray.pixels,255,64); memset(clip.pixels,0,64); for(y=0;y<8;y++) clip.pixels[y*8+4]=255; rectangle(edges,3,1,6,5,0);
  OK(exr_vector_fill(&gray,edges,4,EXR_VECTOR_NONZERO,0x000000ff,&clip,&work,NULL,&error)); CHECK(pixel(&gray,4,2,0)==0 && pixel(&gray,3,2,0)==255 && pixel(&gray,5,2,0)==255);
  rectangle(edges,0,0,8,8,0);
  { exr_vector_edge triangles[6]={{0,0,8,0},{8,0,8,8},{8,8,0,0},{0,0,8,8},{8,8,0,8},{0,8,0,0}};
    memset(gray.pixels,255,64); OK(exr_vector_fill(&gray,triangles,6,EXR_VECTOR_NONZERO,0x000000ff,NULL,&work,NULL,&error));
    for(i=0;i<64;i++) CHECK(!gray.pixels[i]);
  }
  { exr_control control={0}; unsigned calls=0; control.cancelled=cancel; control.context=&calls;
    CHECK(exr_vector_fill(&gray,edges,4,EXR_VECTOR_NONZERO,0x000000ff,NULL,&work,&control,&error)==EXR_CANCELLED);
  }
  { exr_raster_work limited={.used=(size_t)256*1024*1024-1};
    CHECK(exr_vector_fill(&gray,edges,4,EXR_VECTOR_NONZERO,0x000000ff,NULL,&limited,NULL,&error)==EXR_LIMIT);
  }
  edges[0].x0=NAN; CHECK(exr_vector_fill(&gray,edges,4,EXR_VECTOR_NONZERO,0x000000ff,NULL,NULL,NULL,&error)==EXR_ARGUMENT); edges[0].x0=0;
  CHECK(exr_vector_fill(&gray,edges,1048577,EXR_VECTOR_NONZERO,0x000000ff,NULL,NULL,NULL,&error)==EXR_LIMIT);
  CHECK(exr_vector_fill(&gray,edges,4,EXR_VECTOR_NONZERO,0x000000ff,&gray,NULL,NULL,&error)==EXR_ARGUMENT);
  { exr_bitmap alias=gray; alias.pixels++; CHECK(exr_vector_fill(&gray,edges,4,EXR_VECTOR_NONZERO,0x000000ff,&alias,NULL,NULL,&error)==EXR_ARGUMENT); }
  OK(exr_vector_fill(&gray,NULL,0,EXR_VECTOR_NONZERO,0x000000ff,NULL,NULL,NULL,&error));
  { exr_bitmap large={0}; exr_raster_work small_work={0}; large.width=large.height=large.stride=512; large.channels=1; large.pixels=malloc(512*512); CHECK(large.pixels); memset(large.pixels,255,512*512);
    rectangle(edges,200,100,204,104,0); OK(exr_vector_fill(&large,edges,4,EXR_VECTOR_NONZERO,0x000000ff,NULL,&small_work,NULL,&error));
    CHECK(small_work.used<1000 && pixel(&large,202,102,0)==0 && pixel(&large,100,100,0)==255); free(large.pixels);
  }
  /* A chart with many disjoint short edges. Only two edges are active
     on each row. The full path is charged once when building buckets. */
  { exr_vector_edge *strips=malloc(8192*sizeof(*strips)); unsigned char pixels[8*4096];
    exr_bitmap chart={8,4096,8,pixels,1}; exr_raster_work bounded={.limit=400000}; CHECK(strips);
    memset(pixels,255,sizeof(pixels));
    for(i=0;i<2048;i++) rectangle(strips+4*i,1,2*i,7,2*i+1,0);
    OK(exr_vector_fill(&chart,strips,8192,EXR_VECTOR_NONZERO,0x000000ff,NULL,&bounded,NULL,&error));
    for(i=0;i<4096;i++) CHECK(pixel(&chart,4,i,0)==(i%2 ? 255 : 0));
    bounded.used=0; bounded.limit=8192;
    CHECK(exr_vector_fill(&chart,strips,8192,EXR_VECTOR_NONZERO,0x000000ff,NULL,&bounded,NULL,&error)==EXR_LIMIT);
    free(strips);
  }
  free(gray.pixels); free(rgba.pixels); free(clip.pixels); printf("%u native vector fill checks passed\n",checks); return 0;
}
