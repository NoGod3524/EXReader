/* SPDX-License-Identifier: MIT */
/* PDF axial and radial shading, including subpixel coverage and colour. */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static unsigned checks; static exr_error error;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
static const char *directory;

static exr_bitmap render(const char *name) {
  char path[4096]; exr_fixed_document *d=NULL; exr_bitmap out={0}; exr_fixed_render_options options={0};
  snprintf(path,sizeof(path),"%s/pdf-color/%s",directory,name);
  OK(exr_fixed_open(path,NULL,&d,&error)); CHECK(d);
  options.channels=4; options.background=0xffffffff;
  OK(exr_fixed_render(d,0,1,&options,&out,&error));
  exr_fixed_free(d);
  return out;
}
static void near(const exr_bitmap *b,size_t x,size_t y,unsigned r,unsigned g,unsigned bl,unsigned tolerance,const char *what) {
  const unsigned char *p=b->pixels+y*b->stride+x*4; unsigned k, want[3]={r,g,bl};
  CHECK(p[3]==255);
  for(k=0;k<3;k++) {
    int diff=(int)p[k]-(int)want[k]; if(diff<0) diff=-diff;
    if(diff>(int)tolerance) fprintf(stderr,"%s channel %u got %u want %u\n",what,k,p[k],want[k]);
    CHECK(diff<=(int)tolerance);
  }
}
static void rejected(const char *name,exr_status expected) {
  char path[4096]; exr_fixed_document *d=NULL; exr_bitmap out={0}; exr_fixed_render_options options={0};
  snprintf(path,sizeof(path),"%s/pdf-color/%s",directory,name);
  OK(exr_fixed_open(path,NULL,&d,&error)); CHECK(d);
  options.channels=4; options.background=0xffffffff;
  CHECK(exr_fixed_render(d,0,1,&options,&out,&error)==expected);
  CHECK(!out.pixels);
  exr_fixed_free(d);
}
static void domains(void) {
  unsigned char expected[9][4];char path[4096];FILE *f;unsigned i;
  snprintf(path,sizeof(path),"%s/pdf-color/shading-domain-oracle.bin",directory);f=fopen(path,"rb");CHECK(f);
  CHECK(fread(expected,1,sizeof(expected),f)==sizeof(expected));CHECK(fgetc(f)==EOF);fclose(f);
  for(i=0;i<9;i++) {
    exr_bitmap b;snprintf(path,sizeof(path),"shading-domain-%u.pdf",i);b=render(path);
    near(&b,8,8,expected[i][0],expected[i][1],expected[i][2],1,path);exr_bitmap_free(&b);
  }
  for(i=0;i<11;i++) { snprintf(path,sizeof(path),"shading-domain-bad-%u.pdf",i);rejected(path,EXR_FORMAT); }
}
static void geometry(void) {
  unsigned char probe[8];char path[4096];FILE *f;size_t n;
  snprintf(path,sizeof(path),"%s/pdf-color/shading-geometry-oracle.bin",directory);f=fopen(path,"rb");CHECK(f);
  while((n=fread(probe,1,sizeof(probe),f))!=0) {
    exr_bitmap b;CHECK(n==sizeof(probe));snprintf(path,sizeof(path),"shading-geometry-%u.pdf",probe[0]);b=render(path);
    near(&b,probe[1],probe[2],probe[3],probe[4],probe[5],probe[7],path);exr_bitmap_free(&b);
  }
  CHECK(!ferror(f));fclose(f);
  for(unsigned i=0;i<4;i++) { snprintf(path,sizeof(path),"shading-geometry-bad-%u.pdf",i);rejected(path,EXR_FORMAT); }
}
static void functions(void) {
  unsigned char probe[6];char path[4096];FILE *f;size_t n;
  snprintf(path,sizeof(path),"%s/pdf-color/shading-function-oracle.bin",directory);f=fopen(path,"rb");CHECK(f);
  while((n=fread(probe,1,sizeof(probe),f))!=0) {
    CHECK(n==sizeof(probe));snprintf(path,sizeof(path),"shading-function-%u.pdf",probe[0]);
    if(probe[1]) rejected(path,(exr_status)probe[1]);
    else { exr_bitmap b=render(path);near(&b,8,8,probe[2],probe[3],probe[4],2,path);exr_bitmap_free(&b); }
  }
  CHECK(!ferror(f));fclose(f);
}
static void extents(void) {
  unsigned char expected[16*16*4];char path[4096];FILE *f;size_t n;unsigned index=0;
  snprintf(path,sizeof(path),"%s/pdf-color/shading-extent-oracle.rgba",directory);f=fopen(path,"rb");CHECK(f);
  while((n=fread(expected,1,sizeof(expected),f))!=0) {
    exr_fixed_document *d=NULL;exr_bitmap b={0};exr_fixed_render_options options={0};CHECK(n==sizeof(expected));
    snprintf(path,sizeof(path),"%s/pdf-color/shading-extent-%u.pdf",directory,index++);
    OK(exr_fixed_open(path,NULL,&d,&error));options.channels=4;OK(exr_fixed_render(d,0,1,&options,&b,&error));
    CHECK(b.width==16 && b.height==16);
    for(unsigned y=0;y<16;y++) for(unsigned x=0;x<16;x++) for(unsigned k=0;k<4;k++) {
      unsigned char got=b.pixels[y*b.stride+x*4+k],want=expected[(y*16+x)*4+k];
      if(abs((int)got-want)>2) fprintf(stderr,"%s (%u,%u) channel %u: %u != %u\n",path,x,y,k,got,want);
      CHECK(abs((int)got-want)<=2);
    }
    exr_bitmap_free(&b);exr_fixed_free(d);
  }
  CHECK(index==40 && !ferror(f));fclose(f);
  {
    exr_fixed_document *d=NULL;exr_canvas *c=NULL;exr_canvas_config config={0};exr_draw_sink_ex sink={0};
    snprintf(path,sizeof(path),"%s/pdf-color/shading-extent-5.pdf",directory);OK(exr_fixed_open(path,NULL,&d,&error));
    config.width=config.height=16;OK(exr_canvas_create(&config,&c,&error));
    sink.struct_size=offsetof(exr_draw_sink_ex,paint)+1;
    ((unsigned char *)&sink)[offsetof(exr_draw_sink_ex,paint)]=1;
    CHECK(exr_fixed_draw_ex(d,0,NULL,&sink,NULL,&error)==EXR_ARGUMENT);
    memset(&sink,0,sizeof(sink));sink.struct_size=offsetof(exr_draw_sink_ex,paint);OK(exr_canvas_get_sink_ex(c,&sink,&error));CHECK(!sink.paint);
    OK(exr_fixed_draw_ex(d,0,NULL,&sink,NULL,&error));CHECK(exr_canvas_bitmap(c)->pixels[8*64+8*4+3]==0);
    sink.struct_size=sizeof(sink);OK(exr_canvas_get_sink_ex(c,&sink,&error));
    OK(exr_fixed_draw_ex(d,0,NULL,&sink,NULL,&error));CHECK(exr_canvas_bitmap(c)->pixels[8*64+8*4+3]==255);
    exr_canvas_free(c);exr_fixed_free(d);
  }
}
/* Forward samples through the public callback to force the generic
   four-sample compositor, independent of the native gradient shortcuts. */
static exr_status reference_sample(void *context,double x,double y,unsigned space,double color[4],
                                   double *shape,double *opacity,exr_error *e) {
  const exr_paint_source *s=context;
  return s->sample(s->context,x,y,space,color,shape,opacity,e);
}
static exr_status reference_paint(void *context,const exr_paint_source *s,const double m[6],double alpha,exr_error *e) {
  exr_paint_source copy=*s,ref={sizeof(ref),reference_sample,&copy};
  return exr_canvas_paint(context,&ref,m,alpha,e);
}
static exr_status backdrop_sample(void *context,double x,double y,unsigned space,double color[4],
                                  double *shape,double *opacity,exr_error *e) {
  (void)space;(void)e;
  color[0]=.25;color[1]=.5;color[2]=.75;
  *opacity=1;*shape=x<(*(const unsigned *)context)/3. && y>x;
  return EXR_OK;
}
static void compare_rows(exr_fixed_document *doc,const double transform[6],unsigned side,unsigned center_alpha,int partial) {
  exr_canvas_config config={0};
  exr_canvas *c[2]={0};
  config.width=config.height=side;
  for(unsigned j=0;j<2;j++) {
    exr_draw_sink_ex sink={0};sink.struct_size=sizeof(sink);
    OK(exr_canvas_create(&config,&c[j],&error));
    /* Put a triangle behind translucent ramps, leaving the center clear. */
    if(center_alpha>0 && center_alpha<255) {
      exr_paint_source back={sizeof(back),backdrop_sample,&side};
      OK(exr_canvas_paint(c[j],&back,NULL,1,&error));
    }
    OK(exr_canvas_get_sink_ex(c[j],&sink,&error));
    if(j) sink.paint=reference_paint;
    OK(exr_fixed_draw_ex(doc,0,transform,&sink,NULL,&error));
  }
  const exr_bitmap *a=exr_canvas_bitmap(c[0]),*b=exr_canvas_bitmap(c[1]);
  if(center_alpha<=255) CHECK(a->pixels[(side/2)*a->stride+(side/2)*4+3]==center_alpha);
  unsigned edges=0;
  for(unsigned y=0;y<config.height;y++) {
    CHECK(!memcmp(a->pixels+y*a->stride,b->pixels+y*b->stride,4*config.width));
    if(partial) for(unsigned x=0;x<config.width;x++) {
      unsigned alpha=a->pixels[y*a->stride+4*x+3];
      if(alpha && alpha<255) edges++;
    }
  }
  if(partial) CHECK(edges>0);
  exr_canvas_free(c[0]);exr_canvas_free(c[1]);
}
static void radial_compare(exr_fixed_document *doc,const double transform[6],int partial) {
  compare_rows(doc,transform,256,255,partial);
}
static int cancel_radial(void *ctx) { return ++*(unsigned *)ctx>=64; }
static void radial_limits(exr_fixed_document *doc,const double transform[6]) {
  exr_fixed_render_options opts={0};exr_bitmap b={0};
  opts.work_budget=65536;
  CHECK(exr_fixed_render_ex(doc,0,16,&opts,&b,&error)==EXR_LIMIT && !b.pixels);
  /* Cancel on the canvas, after the sample table is already available. */
  exr_canvas_config config={0};exr_canvas *c=NULL;unsigned calls=0;
  exr_draw_sink_ex sink={0};sink.struct_size=sizeof(sink);
  config.width=config.height=256;
  config.control.cancelled=cancel_radial;config.control.context=&calls;
  OK(exr_canvas_create(&config,&c,&error));
  OK(exr_canvas_get_sink_ex(c,&sink,&error));
  CHECK(exr_fixed_draw_ex(doc,0,transform,&sink,NULL,&error)==EXR_CANCELLED && calls>=64);
  exr_canvas_free(c);
}
static void exterior_rows(void) {
  static const double page[6]={20,0,0,-20,0,320},zoom[6]={40,0,0,-40,0,640};
  static const struct { unsigned id,alpha; } cases[]={
    {0,0},{3,255},{5,255},{8,255},{12,0},{14,255},{17,255},{18,0},{28,255},{29,255},
    {30,64},{33,255},{34,255},{35,255},{36,64},{39,255}
  };
  for(size_t i=0;i<sizeof(cases)/sizeof(*cases);i++) {
    char path[4096];exr_fixed_document *doc=NULL;
    unsigned id=cases[i].id;
    snprintf(path,sizeof(path),"%s/pdf-color/shading-extent-%u.pdf",directory,id);
    OK(exr_fixed_open(path,NULL,&doc,&error));
    compare_rows(doc,page,320,cases[i].alpha,0);
    if(id==0 || id==12) {
      /* A completely empty row at 320 pixels gains a partial edge at 640. */
      compare_rows(doc,zoom,640,0,1);
      radial_limits(doc,page);
    }
    if(id==12) {
      /* Both ends of the row miss the disk but its interior intersects. */
      const double centered[6]={400,0,0,-400,160,6560};
      compare_rows(doc,centered,320,255,1);
    }
    exr_fixed_free(doc);
  }
  /* The 100-unit page contains a short 16-unit ramp. Compare a sharp
     edge and a partially covered edge against the callback. */
  const double short_axis[6]={3.2,0,0,-3.2,0,320},fractional[6]={3.21875,0,0,-3.2,0,320};
  char path[4096];exr_fixed_document *doc=NULL;
  snprintf(path,sizeof(path),"%s/pdf-color/shading-domain-0.pdf",directory);
  OK(exr_fixed_open(path,NULL,&doc,&error));
  compare_rows(doc,short_axis,320,0,0);
  compare_rows(doc,fractional,320,0,1);
  exr_fixed_free(doc);
}
/* Cones whose circles are not nested, contracting circles and an axis far
   from the origin. Rewrite one fixture in memory, keeping its offsets. */
static void cone_rows(void) {
  static const double transforms[][6]={
    {20,0,0,-20,0,320}, {19,3,-2,-17,7,301.25}, {0,20,20,0,0,0}, {5,0,0,5,120.5,120.5}
  };
  static const struct { const char *coords;unsigned center; } cones[]={
    {"0 8.5 4 16 8.5 4",255}, {"0 8.5 10 16 8.5 10",255}, {"0 8.5 20 1 8.5 20",255},
    {"0 8 .01 1 8 .01",256}, {"0 8.5 0 16 8.5 16",255}, {"16 8 16 0 8 0",255},
    {"2 8 1 14 8 5",255}, {"14 9 5 2 7 0",255}, {"3 3 2 13 12 2",255},
    {"8.5 8.5 12 8 8 4",255}, {"7 8 9 8 8 0",255}, {"8 8 12 8 8 0",255}, {"0 0 8 7.999 0 0",256}
  };
  static const char *extend[]={"false false","true false ","false true ","true true  "};
  char path[4096],data[4096],text[32];
  snprintf(path,sizeof(path),"%s/pdf-color/shading-geometry-4.pdf",directory);
  FILE *f=fopen(path,"rb");CHECK(f);
  size_t size=fread(data,1,sizeof(data)-1,f);
  CHECK(size && feof(f) && !ferror(f));fclose(f);data[size]=0;
  char *coords=strstr(data,"[0 8.5 0 16 8.5 16]"),*ends=strstr(data,"false false"),*power=strstr(data,"/N 1 >>");
  CHECK(coords && ends && power);
  for(size_t i=0;i<sizeof(cones)/sizeof(*cones);i++) for(unsigned k=0;k<5;k++) {
    unsigned ext=k<4 ? k : 3;
    exr_fixed_document *doc=NULL;
    size_t length=strlen(cones[i].coords);
    CHECK(length<=18);
    /* The longest entry borrows the space that follows the array. */
    snprintf(text,sizeof(text),"[%s]%*s",cones[i].coords,(int)(18-length),"");
    memcpy(coords,text,20);memcpy(ends,extend[ext],11);power[3]=k<4 ? '1' : '3';
    OK(exr_fixed_open_memory(EXR_PDF,data,size,NULL,&doc,&error));
    /* Alternate the page views between the extension pairs. */
    for(size_t j=(i+k)&1;j<sizeof(transforms)/sizeof(*transforms);j+=2)
      compare_rows(doc,transforms[j],320,ext==3 && !j ? cones[i].center : 256,0);
    if(!k) radial_limits(doc,transforms[0]);
    exr_fixed_free(doc);
  }
  for(unsigned i=8;i<12;i++) {
    exr_fixed_document *doc=NULL;
    snprintf(path,sizeof(path),"%s/pdf-color/shading-extent-%u.pdf",directory,i);
    OK(exr_fixed_open(path,NULL,&doc,&error));
    for(size_t j=0;j<sizeof(transforms)/sizeof(*transforms);j++) compare_rows(doc,transforms[j],320,256,0);
    exr_fixed_free(doc);
  }
}
static void radial_transforms(void) {
  static const double transforms[][6]={
    {16,0,0,-16,0,256}, {17,3,-2,-15,0,238.25}, {16,0,0,16,0,0},
    /* On a centre line, pixels at offsets 32, 64 and 96 fall on
       shared boundaries of the linear and squared colour tables. */
    {16,0,0,16,.5,.5}, {16,0,0,16,.5-1e-11,.5}, {16,0,0,16,.5+1e-11,.5}
  };
  char path[4096];exr_fixed_document *doc=NULL;
  snprintf(path,sizeof(path),"%s/pdf-color/shading-radial.pdf",directory);
  OK(exr_fixed_open(path,NULL,&doc,&error));
  for(size_t i=0;i<sizeof(transforms)/sizeof(transforms[0]);i++)
    radial_compare(doc,transforms[i],0);
  radial_limits(doc,transforms[0]);
  exr_fixed_free(doc);
  /* Exercise a nonlinear ramp with extension disabled. Change the
     exponent of the first RGB function in memory, leaving offsets intact. */
  snprintf(path,sizeof(path),"%s/pdf-color/shading-function-8.pdf",directory);
  FILE *f=fopen(path,"rb");CHECK(f);
  char data[4096];size_t size=fread(data,1,sizeof(data)-1,f);
  CHECK(size && feof(f) && !ferror(f));fclose(f);data[size]=0;
  char *power=strstr(data,"/N 1 >>");CHECK(power);power[3]='2';
  OK(exr_fixed_open_memory(EXR_PDF,data,size,NULL,&doc,&error));
  radial_compare(doc,transforms[2],1);
  exr_fixed_free(doc);
  /* An extreme radius paired with a reciprocal CTM matches the full
     precision path, including the partially covered outer edge. */
  snprintf(path,sizeof(path),"%s/pdf-color/shading-geometry-7.pdf",directory);
  OK(exr_fixed_open(path,NULL,&doc,&error));
  radial_compare(doc,transforms[2],1);
  exr_fixed_free(doc);
}
int main(int argc,char **argv) {
  exr_bitmap page;
  CHECK(argc==2); directory=argv[1];domains();geometry();functions();extents();
  exterior_rows();
  cone_rows();
  page=render("shading-axial.pdf");
  near(&page,0,8,247,0,8,3,"axial left");
  near(&page,8,8,120,0,135,3,"axial middle");
  near(&page,15,8,8,0,247,3,"axial right");
  exr_bitmap_free(&page);
  page=render("shading-axial-noextend.pdf");
  /* The opaque page background shows through where the segment does not cover. */
  near(&page,0,8,255,255,255,0,"noextend outside");
  near(&page,15,8,255,255,255,0,"noextend right outside");
  near(&page,8,8,112,0,144,3,"noextend middle");
  exr_bitmap_free(&page);
  radial_transforms();
  page=render("shading-radial.pdf");
  near(&page,8,8,231,0,24,4,"radial centre");
  near(&page,8,2,79,0,176,4,"radial outer");
  exr_bitmap_free(&page);
  rejected("shading-freeform.pdf",EXR_UNSUPPORTED);
  rejected("shading-bad-coords.pdf",EXR_FORMAT);
  rejected("shading-degenerate.pdf",EXR_FORMAT);
  printf("%u native PDF shading checks passed\n",checks);
  return 0;
}
