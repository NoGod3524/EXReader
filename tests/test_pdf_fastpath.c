/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static exr_error error;
static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
#include "pdf_reader_fixture.h"

static const unsigned char *pixel(const exr_bitmap *b,unsigned x,unsigned y) {
  return b->pixels+(size_t)y*b->stride+x*4;
}

static void expect_rgb(const exr_bitmap *b,unsigned x,unsigned y,const unsigned char rgb[3]) {
  const unsigned char *p=pixel(b,x,y);
  for(unsigned k=0;k<3;k++) CHECK(abs((int)p[k]-rgb[k])<=1);
  CHECK(p[3]==255);
}

static exr_bitmap render(exr_fixed_document *doc,double scale,unsigned background) {
  exr_bitmap b={0};
  exr_fixed_render_options options={0};
  options.channels=4;options.background=background;
  OK(exr_fixed_render(doc,0,scale,&options,&b,&error));
  exr_fixed_free(doc);
  CHECK(b.channels==4);
  return b;
}

static exr_bitmap draw_mesh(unsigned side,double scale,const char *ops,const char *dict,
                            const unsigned char *data,size_t size) {
  exr_fixed_document *doc=NULL;
  char page[256];
  snprintf(page,sizeof(page),"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 %u %u] /Contents 4 0 R "
           "/Resources << /Shading << /S 5 0 R >> >> >>",side,side);
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R >>");
  sample_object(2,"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
  sample_object(3,page);
  sample_stream(4,"",ops);
  sample_offsets[5]=sample_length;
  sample_print("5 0 obj\n<< /ColorSpace /DeviceRGB /BitsPerComponent 8 %s /Length %zu >>\nstream\n",dict,size);
  for(size_t i=0;i<size;i++) sample_print("%c",data[i]);
  sample_print("\nendstream\nendobj\n");
  sample_end();
  OK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
  return render(doc,scale,0xffffffff);
}

/* Same four corners, encoded as a triangle strip, lattice, Coons or tensor
   patch. The second variant also bends the edge and a tensor control point. */
static exr_bitmap mesh(unsigned type,unsigned variant) {
  static const char *ops[]={
    "1 0 0 1 4 4 cm /S sh",
    "7 5 25 28 re W n .75 .3125 -.25 .8125 12 2 cm /S sh",
    "6 8 28 22 re W n 0 1 -1 0 36 4 cm /S sh"
  };
  static const unsigned char corners[4][2]={{0,0},{255,0},{0,255},{255,255}};
  static const unsigned char colors[4][3]={{17,23,213},{18,194,169},{235,45,65},{252,211,97}};
  static const unsigned char solid[3]={37,72,173},order[4]={0,2,3,1};
  unsigned char patch[16][2]={{0,0},{0,85},{0,170},{0,255},{85,255},{170,255},{255,255},{255,170},
    {255,85},{255,0},{170,0},{85,0},{85,85},{85,170},{170,170},{170,85}};
  unsigned char data[48];
  size_t n=0;
  char dict[192];
  if(variant==1) {
    patch[1][0]=30;patch[1][1]=77;patch[5][1]=220;patch[14][0]=208;patch[14][1]=129;
  }
  if(type>=6) {
    data[n++]=0;
    size_t length=type==6 ? 24 : 32;
    memcpy(data+n,patch,length);n+=length;
  }
  for(unsigned i=0;i<4;i++) {
    if(type==4) data[n++]=(unsigned char)(i==3);
    if(type<6) { memcpy(data+n,corners[i],2);n+=2; }
    memcpy(data+n,variant==2 ? solid : colors[type<6 ? i : order[i]],3);n+=3;
  }
  snprintf(dict,sizeof(dict),"/ShadingType %u /BitsPerCoordinate 8 /Decode [0 32 0 32 0 1 0 1 0 1] %s",
           type,type==5 ? "/VerticesPerRow 2" : "/BitsPerFlag 8");
  return draw_mesh(40,1,ops[variant],dict,data,n);
}

/* A shallow curve can still move a bilinear tap across the silhouette.
   A stitching function can also turn tiny parameter errors into a jump.
   Reference samples are from the unoptimized raster at 257 and 79 px. */
static void shallow_patches(void) {
  static const unsigned short points[2][16][2]={
    {{0,0},{486,21845},{397,43690},{0,65535},{21845,65051},{43690,65394},{65535,65535},{65254,43690},
     {65038,21845},{65535,0},{43690,437},{21845,80},{21845,21845},{21845,43690},{43690,43690},{43690,21845}},
    {{0,0},{233,21845},{397,43690},{0,65535},{21845,65463},{43690,65532},{65535,65535},{65228,43690},
     {65502,21845},{65535,0},{43690,69},{21845,176},{21845,21845},{21845,43690},{43690,43690},{43690,21845}}
  };
  static const char *dict[]={
    "/ShadingType 7 /BitsPerFlag 8 /BitsPerCoordinate 16 /Decode [0 64 0 64 0 1 0 1 0 1]",
    "/ShadingType 7 /BitsPerFlag 8 /BitsPerCoordinate 16 /Decode [0 64 0 64 0 1] "
    "/Function << /FunctionType 3 /Domain [0 1] /Bounds [.5] /Encode [0 1 0 1] /Functions ["
    "<< /FunctionType 2 /Domain [0 1] /N 1 /C0 [1 0 0] /C1 [1 0 0] >> "
    "<< /FunctionType 2 /Domain [0 1] /N 1 /C0 [0 0 1] /C1 [0 0 1] >>] >>"
  };
  for(unsigned t=0;t<2;t++) {
    unsigned char data[77]={0};
    size_t n=1;
    for(unsigned i=0;i<16;i++) for(unsigned j=0;j<2;j++) {
      unsigned v=points[t][i][j];
      data[n++]=(unsigned char)(v>>8);data[n++]=(unsigned char)v;
    }
    if(t) { memcpy(data+n,"\0\xff\xff\x1d",4);n+=4; }
    else for(unsigned i=0;i<4;i++) { memcpy(data+n,"\xd8\x3f\x01",3);n+=3; }
    unsigned size=t ? 79 : 257;
    exr_bitmap b=draw_mesh(64,size/64.,"/S sh",dict[t],data,n);
    CHECK(b.width==size && b.height==size);
    if(t) {
      expect_rgb(&b,36,41,(const unsigned char[]){128,0,128});
      expect_rgb(&b,14,40,(const unsigned char[]){139,0,116});
    } else {
      expect_rgb(&b,234,256,(const unsigned char[]){235,159,128});
      expect_rgb(&b,137,0,(const unsigned char[]){253,247,244});
    }
    exr_bitmap_free(&b);
  }
}

static void meshes(void) {
  /* Pixel probes from 179838178, on both sides of the shared diagonal. */
  static const unsigned char expected[2][4][3][3]={
    {{{130,117,116},{123,122,119},{144,97,112}},{{130,117,116},{123,122,119},{144,97,112}},
     {{134,116,134},{127,121,138},{147,96,127}},{{134,116,134},{127,121,138},{147,96,127}}},
    {{{132,118,115},{121,121,120},{159,99,102}},{{132,118,115},{121,121,120},{159,99,102}},
     {{143,114,130},{132,117,135},{169,96,116}},{{143,113,130},{132,116,136},{169,95,116}}}
  };
  for(unsigned type=4;type<=7;type++) for(unsigned v=0;v<3;v++) {
    exr_bitmap b=mesh(type,v);
    CHECK(b.width==40 && b.height==40);
    if(v==2) {
      /* Every pixel of the rotated, clipped solid, including all four
         boundaries and the seam, must be exact. */
      for(unsigned y=0;y<40;y++) for(unsigned x=0;x<40;x++) {
        int inside=x>=6 && x<34 && y>=10 && y<32;
        CHECK(!memcmp(pixel(&b,x,y),inside ? "\x25\x48\xad\xff" : "\xff\xff\xff\xff",4));
      }
    } else {
      const unsigned char (*ref)[3]=expected[v][type-4];
      expect_rgb(&b,19,19,ref[0]);expect_rgb(&b,20,20,ref[1]);expect_rgb(&b,15,17,ref[2]);
      CHECK(!memcmp(pixel(&b,0,0),"\xff\xff\xff\xff",4));
      if(v) CHECK(!memcmp(pixel(&b,31,30),"\xff\xff\xff\xff",4));
    }
    exr_bitmap_free(&b);
  }
}

static exr_bitmap fixture(const char *dir,const char *name,unsigned background) {
  char path[4096];exr_fixed_document *doc=NULL;
  snprintf(path,sizeof(path),"%s/pdf-color/%s.pdf",dir,name);
  OK(exr_fixed_open(path,NULL,&doc,&error));
  return render(doc,2.5,background);
}

static void shading_boundaries(const char *dir) {
  /* Zero-width domain and singular Matrix must leave the backdrop intact. */
  const char *names[]={"shading-function-54","shading-function-55"};
  for(unsigned i=0;i<2;i++) {
    exr_bitmap b=fixture(dir,names[i],0x234567ff);
    for(unsigned y=0;y<b.height;y++) for(unsigned x=0;x<b.width;x++)
      CHECK(!memcmp(pixel(&b,x,y),"\x23\x45\x67\xff",4));
    exr_bitmap_free(&b);
  }
  /* The three full native CMYK meshes agree with the inside of type 4
     for both ICC and the built-in fallback color conversion. */
  exr_bitmap tri=fixture(dir,"native-mesh4-1-normal",0xffffffff);
  CHECK(tri.width==40 && tri.height==40);
  CHECK(memcmp(pixel(&tri,15,17),pixel(&tri,31,30),4));
  for(unsigned t=5;t<=7;t++) {
    char name[40];
    snprintf(name,sizeof(name),"native-mesh%u-1-normal",t);
    exr_bitmap b=fixture(dir,name,0xffffffff);
    CHECK(b.width==40 && b.height==40);
    for(unsigned y=0;y<40;y++) for(unsigned x=0;x<40;x++)
      CHECK(!memcmp(pixel(&b,x,y),pixel(&tri,15,17),4));
    exr_bitmap_free(&b);
  }
  exr_bitmap_free(&tri);
}

static int count_polls(void *context) {
  (*(unsigned *)context)++;
  return 0;
}

/* The first canvas can lend its profile to the mesh. A controlled render
   uses the generic sampler and builds the document's own forward profile.
   A third canvas must preserve it. Compare every pixel, including edge AA. */
static void repeated_groups(const char *dir) {
  const char *names[]={"native-mesh4-1-normal","native-mesh7-1-screen","mixed-rgb-inherit"};
  /* At 320 pixels a constant mesh also has long flat runs on both sides of
     its diagonal. */
  for(unsigned i=0;i<6;i++) {
    const double scale=i<3 ? 2.5 : 20;
    const unsigned side=i<3 ? 40 : 320;
    exr_fixed_document *doc=NULL;
    exr_fixed_render_options options={0};
    exr_bitmap first={0},controlled={0},last={0};
    unsigned polls=0;
    char path[4096];
    snprintf(path,sizeof(path),"%s/pdf-color/%s.pdf",dir,names[i%3]);
    OK(exr_fixed_open(path,NULL,&doc,&error));
    options.channels=4;options.background=0xffffffff;
    OK(exr_fixed_render(doc,0,scale,&options,&first,&error));
    options.control.cancelled=count_polls;options.control.context=&polls;
    OK(exr_fixed_render(doc,0,scale,&options,&controlled,&error));
    CHECK(polls>0);
    last=render(doc,scale,options.background);
    CHECK(first.width==side && first.height==side && controlled.width==side && controlled.height==side);
    CHECK(last.width==side && last.height==side);
    for(unsigned y=0;y<side;y++) {
      CHECK(!memcmp(pixel(&first,0,y),pixel(&controlled,0,y),side*4));
      CHECK(!memcmp(pixel(&first,0,y),pixel(&last,0,y),side*4));
    }
    exr_bitmap_free(&first);exr_bitmap_free(&controlled);exr_bitmap_free(&last);
  }
}

/* Consecutive marks reuse one mask. Setting the same mask after a CTM
   change must move it, including its partially covered transfer values. */
static void repeated_mask(void) {
  exr_fixed_document *doc=NULL;
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R >>");
  sample_object(2,"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
  sample_object(3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 48 32] /Contents 4 0 R "
                  "/Resources << /ExtGState << /M << /SMask 6 0 R >> >> >> >>");
  sample_stream(4,"","q /M gs 1 0 0 rg 0 0 16 16 re f 0 1 0 rg 0 16 16 16 re f Q "
                     "q 1 0 0 1 24 0 cm /M gs 0 0 1 rg 0 0 16 32 re f Q");
  sample_stream(5,"/Type /XObject /Subtype /Form /BBox [0 0 16 32] "
                  "/Group << /S /Transparency /I true /CS /DeviceGray >> "
                  "/Resources << /ExtGState << /H << /ca .5 >> >> >>",
                  "1 g 0 0 8 32 re f /H gs 8 0 8 32 re f");
  sample_object(6,"<< /S /Alpha /G 5 0 R /TR << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 2 >> >>");
  sample_end();
  OK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
  exr_bitmap b=render(doc,1,0xffffffff);
  CHECK(b.width==48 && b.height==32);
  expect_rgb(&b,4,24,(const unsigned char[]){255,0,0});
  expect_rgb(&b,4,8,(const unsigned char[]){0,255,0});
  expect_rgb(&b,12,8,(const unsigned char[]){191,255,191});
  expect_rgb(&b,20,8,(const unsigned char[]){255,255,255});
  expect_rgb(&b,28,8,(const unsigned char[]){0,0,255});
  expect_rgb(&b,36,24,(const unsigned char[]){191,191,255});
  exr_bitmap_free(&b);
}

static void rect(exr_canvas *c,int x,int y,int w,int h,unsigned color) {
  exr_path_segment path[5]={0};
  const int dx[4]={0,1,1,0},dy[4]={0,0,1,1};
  for(unsigned i=0;i<4;i++) {
    path[i].verb=i ? EXR_PATH_LINE : EXR_PATH_MOVE;
    path[i].points[0]=(exr_path_point){x+dx[i]*w,y+dy[i]*h};
  }
  path[4].verb=EXR_PATH_CLOSE;
  if(!color) { OK(exr_canvas_clip(c,path,5,NULL,EXR_FILL_NONZERO,&error));return; }
  exr_draw_style style=exr_draw_style_defaults();
  style.fill=color;
  OK(exr_canvas_path(c,path,5,NULL,&style,&error));
}

static exr_canvas *canvas(void) {
  exr_canvas_config config={0};exr_canvas *c=NULL;
  config.width=128;config.height=96;config.background=0x204060ff;
  OK(exr_canvas_create(&config,&c,&error));
  return c;
}

/* Observing a layer's bitmap forces the conservative full scan. */
static exr_bitmap sparse(int observe) {
  exr_canvas *c=canvas();
  exr_bitmap b={0};
  unsigned char rgba[4]={72,144,216,200};
  exr_image_layer image={0};
  image.bitmap=(exr_bitmap){1,1,4,rgba,4};
  const double transform[6]={0,8,-11,0,126,85};
  OK(exr_canvas_begin_layer(c,.75,EXR_BLEND_SCREEN,&error));
  if(observe) CHECK(exr_canvas_bitmap(c));
  OK(exr_canvas_begin_layer(c,1,EXR_BLEND_NORMAL,&error));
  if(observe) CHECK(exr_canvas_bitmap(c));
  rect(c,1,3,7,4,0xd06080bf);
  OK(exr_canvas_image(c,&image,transform,1,&error));
  OK(exr_canvas_end_layer(c,1,&error));
  OK(exr_canvas_begin_group(c,.5,EXR_BLEND_MULTIPLY,0,&error));
  rect(c,60,30,3,9,0x60f090ff);
  OK(exr_canvas_end_layer(c,1,&error));
  OK(exr_canvas_begin_layer(c,.5,EXR_BLEND_HUE,&error));
  OK(exr_canvas_end_layer(c,1,&error));
  OK(exr_canvas_begin_layer(c,1,EXR_BLEND_NORMAL,&error));
  rect(c,0,0,128,96,0xffffffff);
  OK(exr_canvas_end_layer(c,0,&error));
  OK(exr_canvas_end_layer(c,1,&error));
  OK(exr_canvas_take(c,&b,&error));exr_canvas_free(c);
  return b;
}

static void groups(void) {
  exr_bitmap a=sparse(0),b=sparse(1);
  for(unsigned y=0;y<96;y++) for(unsigned x=0;x<128;x++) {
    int touched=(x>=1 && x<8 && y>=3 && y<7) || (x>=60 && x<63 && y>=30 && y<39) ||
                (x>=115 && x<126 && y>=85 && y<93);
    CHECK(!memcmp(pixel(&a,x,y),pixel(&b,x,y),4));
    CHECK((memcmp(pixel(&a,x,y),"\x20\x40\x60\xff",4)!=0)==touched);
  }
  exr_bitmap_free(&a);exr_bitmap_free(&b);

  /* A full-sized parent mask must be applied once at commit. Neither
     nested group can fit a full canvas in this budget. */
  exr_canvas *c=canvas();
  exr_draw_sink_ex sink={0};
  unsigned char mask[128*96]={0};
  sink.struct_size=sizeof(sink);
  OK(exr_canvas_get_sink_ex(c,&sink,&error));
  OK(exr_canvas_set_layer_budget(c,2*8*7*4,&error));
  rect(c,51,62,8,7,0);
  for(int y=60;y<70;y++) memset(mask+y*128+54,255,7);
  OK(sink.soft_mask(c,mask,128,96,&error));
  OK(exr_canvas_begin_layer(c,1,EXR_BLEND_NORMAL,&error));
  OK(exr_canvas_begin_layer(c,1,EXR_BLEND_NORMAL,&error));
  rect(c,0,0,128,96,0xff0000ff);
  OK(exr_canvas_end_layer(c,1,&error));
  OK(exr_canvas_end_layer(c,1,&error));
  OK(sink.soft_mask(c,NULL,0,0,&error));
  OK(exr_canvas_take(c,&a,&error));exr_canvas_free(c);
  for(unsigned y=0;y<96;y++) for(unsigned x=0;x<128;x++) {
    int inside=x>=54 && x<59 && y>=62 && y<69;
    CHECK(!memcmp(pixel(&a,x,y),inside ? "\xff\0\0\xff" : "\x20\x40\x60\xff",4));
  }
  exr_bitmap_free(&a);
}

static void tile_images(void) {
  exr_fixed_document *doc=NULL;exr_bitmap page={0},part={0};
  exr_fixed_render_options low={0};
  char samples[128*128+1];memset(samples,'@',sizeof(samples)-1);samples[sizeof(samples)-1]=0;
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R >>");
  sample_object(2,"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
  sample_object(3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 96 72] /Contents 4 0 R "
                  "/Resources << /XObject << /I 5 0 R /F 6 0 R >> >> >>");
  sample_stream(4,"","q 0 24 -24 0 96 0 cm /I Do Q q 12 0 0 12 12 42 cm /F Do Q");
  sample_stream(5,"/Type /XObject /Subtype /Image /Width 128 /Height 128 /BitsPerComponent 8 /ColorSpace /DeviceGray",samples);
  sample_stream(6,"/Type /XObject /Subtype /Form /BBox [0 0 3 2] /Group << /S /Transparency /I true >> "
                  "/Resources << /XObject << /Im 7 0 R >> >>","q .25 0 2 2 re W n -3 0 .5 2 3 0 cm /Im Do Q");
  sample_stream(7,"/Type /XObject /Subtype /Image /Width 2 /Height 2 /BitsPerComponent 8 /ColorSpace /DeviceRGB",
                  "ABCDEFGHIJKL");
  sample_end();
  OK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
  low.channels=4;low.background=0xffffffff;low.work_budget=8192;
  /* A cropped viewport spends no image work on the remote 128x128 source.
     The same budget still rejects it when it falls inside the viewport. */
  OK(exr_fixed_render_tile(doc,0,1,0,0,8,8,&low,&part,&error));
  expect_rgb(&part,2,2,(const unsigned char[3]){255,255,255});exr_bitmap_free(&part);
  CHECK(exr_fixed_render_tile(doc,0,1,76,52,8,8,&low,&part,&error)==EXR_LIMIT && !part.pixels);
  CHECK(exr_fixed_render_tile(doc,0,1,0,0,96,72,&low,&part,&error)==EXR_LIMIT && !part.pixels);
  OK(exr_fixed_render(doc,0,1,NULL,&page,&error));
  expect_rgb(&page,80,58,(const unsigned char[3]){64,64,64});
  CHECK(pixel(&page,21,17)[0]<128);
  for(unsigned y=0;y<72;y+=24) for(unsigned x=0;x<96;x+=24) {
    OK(exr_fixed_render_tile(doc,0,1,x,y,24,24,NULL,&part,&error));
    for(unsigned row=0;row<24;row++) CHECK(!memcmp(pixel(&page,x,y+row),pixel(&part,0,row),24*4));
    exr_bitmap_free(&part);
  }
  exr_bitmap_free(&page);exr_fixed_free(doc);
}

static void compare_tiles(exr_fixed_document *doc,double scale,unsigned width,unsigned height) {
  exr_bitmap page={0},part={0};
  OK(exr_fixed_render_ex(doc,0,scale,NULL,&page,&error));
  CHECK(page.width==width && page.height==height);
  for(unsigned y=0;y<height;y+=512) for(unsigned x=0;x<width;x+=512) {
    unsigned w=width-x<512 ? width-x : 512,h=height-y<512 ? height-y : 512;
    OK(exr_fixed_render_tile(doc,0,scale,x,y,w,h,NULL,&part,&error));
    CHECK(part.width==w && part.height==h);
    for(unsigned row=0;row<h;row++) CHECK(!memcmp(pixel(&page,x,y+row),pixel(&part,0,row),w*4));
    exr_bitmap_free(&part);
  }
  exr_bitmap_free(&page);
}

/* Scaled nearest images put many subsamples exactly on a texel boundary.
   The tile origin must not decide which side of it they fall on. */
static void tile_boundaries(const char *dir) {
  enum { ROW=1920/8,ROWS=1080 };
  exr_fixed_document *doc=NULL;
  char path[4096];
  snprintf(path,sizeof(path),"%s/pdf-hybrid-real/image-only.pdf",dir);
  OK(exr_fixed_open(path,NULL,&doc,&error));
  compare_tiles(doc,1.75,1680,945);
  exr_fixed_free(doc);

  char *samples=malloc(ROW*ROWS+1);
  CHECK(samples);
  for(unsigned y=0;y<ROWS;y++) memset(samples+y*ROW,y&1 ? 0xaa : 0x55,ROW);
  samples[ROW*ROWS]=0;
  /* Upright, then a quarter turn through the general affine sampler. */
  const char *ops[]={"960 0 0 540 0 0 cm /I Do","0 540 -960 0 960 0 cm /I Do"};
  for(unsigned i=0;i<2;i++) {
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Pages 2 0 R >>");
    sample_object(2,"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    sample_object(3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 960 540] /Contents 4 0 R "
                    "/Resources << /XObject << /I 5 0 R >> >> >>");
    sample_stream(4,"",ops[i]);
    sample_stream(5,"/Type /XObject /Subtype /Image /Width 1920 /Height 1080 /BitsPerComponent 1 /ColorSpace /DeviceGray",samples);
    sample_end();
    OK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
    compare_tiles(doc,1.5,1440,810);
    exr_fixed_free(doc);
  }
  /* Tiles cut a bounded group whose own origin defines the page's sampling
     grid. Its decimal CTM also loses low bits when translated to a tile. */
  for(unsigned y=0;y<ROWS;y++) for(unsigned x=0;x<ROW;x++)
    samples[y*ROW+x]=(char)(33+(x*x*7+y*13+x*y)%90);
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R >>");
  sample_object(2,"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
  sample_object(3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1200 900] /Contents 4 0 R "
                  "/Resources << /XObject << /F 6 0 R >> >> >>");
  sample_stream(4,"","q .8 0 0 .8 100.2 50.2 cm /F Do Q");
  sample_stream(5,"/Type /XObject /Subtype /Image /Width 1920 /Height 1080 /BitsPerComponent 1 /ColorSpace /DeviceGray",samples);
  sample_stream(6,"/Type /XObject /Subtype /Form /BBox [60 60 1200 640] /Group << /S /Transparency /I true >> "
                  "/Resources << /XObject << /I 5 0 R >> >>","1280 0 0 720 40 40 cm /I Do");
  sample_end();
  OK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
  compare_tiles(doc,1.25,1500,1125);
  exr_fixed_free(doc);
  free(samples);
}

typedef struct { const exr_image_layer *image;const double *placement; } placed_image;
static exr_status draw_placed(void *context,size_t page,const double m[6],const exr_draw_sink *sink,
                              const exr_control *control,exr_error *e) {
  const placed_image *p=context;const double *a=p->placement;
  const double t[6]={m[0]*a[0]+m[2]*a[1],m[1]*a[0]+m[3]*a[1],m[0]*a[2]+m[2]*a[3],m[1]*a[2]+m[3]*a[3],
                     m[0]*a[4]+m[2]*a[5]+m[4],m[1]*a[4]+m[3]*a[5]+m[5]};
  (void)page;(void)control;
  return sink->image(sink->context,p->image,t,1,e);
}

/* A sample just outside the image stays outside. No tolerance may widen the
   half-open image rectangle, which would change whole-page pixels. */
static void image_edge(void) {
  unsigned char white[4]={255,255,255,255};
  const double m[6]={96,0,0,72,10.25+2e-9,7};
  exr_image_layer image={0};exr_bitmap b={0};
  image.bitmap=(exr_bitmap){1,1,4,white,4};
  exr_canvas *c=canvas();
  OK(exr_canvas_image(c,&image,m,1,&error));
  OK(exr_canvas_take(c,&b,&error));exr_canvas_free(c);
  CHECK(pixel(&b,10,48)[0]>0x20 && pixel(&b,10,48)[0]<255);
  CHECK(pixel(&b,11,48)[0]==255);
  exr_bitmap_free(&b);
}

/* Page and tile agree for each nearest sampling path: unmasked, solid colour
   under a gray mask, varying colours under a gray or alpha mask, and the
   general loop reached through a nested mask. Upright, mirrored, turned and
   sheared placements all have samples on texel boundaries. */
static void translated_images(void) {
  enum { W=128,H=96,DX=37,DY=29 };
  static const double placements[][6]={
    {96,0,0,72,10,7},{-96,0,0,-72,106,79},{0,72,-96,0,106,7},{96,0,24,72,4,7}
  };
  static unsigned char colors[W*H*4],masks[W*H*4];
  unsigned char white[4]={255,255,255,255};
  exr_image_layer image={0},mask={0},unit={0};
  image.bitmap=(exr_bitmap){W,H,W*4,colors,4};
  mask.bitmap=(exr_bitmap){W,H,W*4,masks,4};
  unit.bitmap=(exr_bitmap){1,1,4,white,4};
  for(unsigned kind=0;kind<5;kind++) {
    for(unsigned y=0;y<H;y++) for(unsigned x=0;x<W;x++) {
      unsigned char *p=colors+(y*W+x)*4,*q=masks+(y*W+x)*4;
      unsigned odd=(x+y)&1;
      p[0]=kind==1 ? 200 : odd ? 255 : 0;p[1]=kind==1 ? 40 : (unsigned char)(x*37);p[2]=90;p[3]=255;
      q[0]=q[1]=q[2]=kind==3 ? 255 : odd ? 255 : 60;q[3]=kind==3 && odd ? 80 : 255;
    }
    image.mask=kind ? &mask : NULL;image.mask_mode=kind==3 ? EXR_MASK_ALPHA : EXR_MASK_GRAY;
    mask.mask=kind==4 ? &unit : NULL;mask.mask_mode=EXR_MASK_ALPHA;
    for(unsigned i=0;i<sizeof(placements)/sizeof(*placements);i++) {
      placed_image placed={&image,placements[i]};
      exr_bitmap page={0},part={0};
      exr_fixed_page sheet={0};exr_fixed_input input={0};exr_fixed_document *doc=NULL;
      exr_fixed_render_options options={0};
      sheet.geometry=(exr_page_geometry){{0,0,W,H},1,0,1};
      input.struct_size=sizeof(input);input.pages=&sheet;input.page_count=1;
      input.draw=draw_placed;input.context=&placed;
      options.channels=4;options.background=0x204060ff;
      OK(exr_fixed_create(&input,&doc,&error));
      OK(exr_fixed_render(doc,0,1,&options,&page,&error));
      OK(exr_fixed_render_tile(doc,0,1,DX,DY,W-DX,H-DY,&options,&part,&error));
      exr_fixed_free(doc);
      CHECK(page.width==W && page.height==H && part.width==W-DX && part.height==H-DY);
      for(unsigned y=0;y<H-DY;y++) CHECK(!memcmp(pixel(&page,DX,y+DY),pixel(&part,0,y),(W-DX)*4));
      CHECK(memcmp(pixel(&page,64,48),"\x20\x40\x60\xff",4));
      exr_bitmap_free(&page);exr_bitmap_free(&part);
    }
  }
}

int main(int argc,char **argv) {
  CHECK(argc==2);
  tile_images();tile_boundaries(argv[1]);image_edge();translated_images();
  meshes();shallow_patches();shading_boundaries(argv[1]);repeated_groups(argv[1]);repeated_mask();groups();
  printf("%u PDF fast path checks passed\n",checks);
  return 0;
}
