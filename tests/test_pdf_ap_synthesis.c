/* SPDX-License-Identifier: MIT */
/* Self-contained documents. Pixel probes use lower-left PDF coordinates. */
#include "exreader.h"
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static exr_error error;
static unsigned checks;
#define CHECK(expr) do { ++checks; if(!(expr)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#expr,error.code,error.message); exit(1); } } while(0)
#define OK(expr) CHECK((expr)==EXR_OK)

static char pdf[2*1024*1024];
static size_t length,offsets[64];
static unsigned last;
static void add(const char *fmt,...) {
  va_list args;
  va_start(args,fmt);
  int n=vsnprintf(pdf+length,sizeof(pdf)-length,fmt,args);
  va_end(args);
  if(n<0 || (size_t)n>=sizeof(pdf)-length) abort();
  length+=(size_t)n;
}
static void begin_object(unsigned id) {
  if(id!=last+1 || id>=sizeof(offsets)/sizeof(*offsets)) abort();
  offsets[last=id]=length;
  add("%u 0 obj\n",id);
}
static void object(unsigned id,const char *body) {
  begin_object(id);
  add("%s\nendobj\n",body);
}
static void stream(unsigned id,const char *dict,const char *content) {
  begin_object(id);
  add("<< %s /Length %zu >>\nstream\n%s\nendstream\nendobj\n",dict,strlen(content),content);
}
static void page(const char *annots,const char *content,const char *resources,const char *extra,const char *catalog) {
  length=last=0;
  add("%%PDF-1.7\n");
  begin_object(1);
  add("<< /Type /Catalog /Pages 2 0 R %s >>\nendobj\n",catalog);
  object(2,"<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
  begin_object(3);
  add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Annots [%s] "
      "/Contents 4 0 R /Resources << %s >> %s >>\nendobj\n",annots,resources,extra);
  stream(4,"",content);
}
static exr_fixed_document *open_pdf(void) {
  exr_fixed_document *d=NULL;
  size_t xref=length;
  add("xref\n0 %u\n0000000000 65535 f \n",last+1);
  for(unsigned i=1;i<=last;i++) add("%010zu 00000 n \n",offsets[i]);
  add("trailer\n<< /Size %u /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",last+1,xref);
  OK(exr_fixed_open_memory(EXR_PDF,pdf,length,NULL,&d,&error));
  return d;
}
static exr_bitmap render_page(double scale,int compare_tile) {
  exr_fixed_document *d=open_pdf();
  exr_bitmap b={0};
  OK(exr_fixed_render(d,0,scale,NULL,&b,&error));
  CHECK(b.channels==4 && b.width && b.height);
  if(compare_tile) {
    /* Non-aligned tile origins must preserve the pattern phase and the
       anchors of annotations that are independent of zoom or rotation. */
    unsigned x=13,y=11,w=b.width-2*x,h=b.height-2*y;
    exr_bitmap tile={0};
    OK(exr_fixed_render_tile(d,0,scale,x,y,w,h,NULL,&tile,&error));
    CHECK(tile.channels==4 && tile.width==w && tile.height==h);
    for(unsigned row=0;row<h;row++) {
      if(memcmp(tile.pixels+row*tile.stride,b.pixels+(row+y)*b.stride+4*x,4*w)) {
        fprintf(stderr,"Tile disagrees with full page at row %u\n",row);
        CHECK(0);
      }
    }
    exr_bitmap_free(&tile);
  }
  exr_fixed_free(d);
  return b;
}
static exr_bitmap render(void) { return render_page(1,0); }
static void reject(exr_status want) {
  exr_fixed_document *d=open_pdf();
  exr_bitmap b={0};
  CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==want && !b.pixels && !b.width && !b.height);
  exr_fixed_free(d);
}
static unsigned pixel(const exr_bitmap *b,unsigned x,unsigned y) {
  if(x>=b->width || y>=b->height) abort();
  const unsigned char *p=b->pixels+(b->height-1-y)*b->stride+4*x;
  return ((unsigned)p[0]<<16)|((unsigned)p[1]<<8)|p[2];
}
static void near_color(const exr_bitmap *b,unsigned x,unsigned y,unsigned rgb,unsigned tol) {
  unsigned got=pixel(b,x,y);
  for(unsigned shift=0;shift<24;shift+=8) {
    unsigned delta=(unsigned)abs((int)((rgb>>shift)&255)-(int)((got>>shift)&255));
    if(delta>tol) fprintf(stderr,"pixel (%u,%u) is #%06x, expected #%06x +/- %u\n",x,y,got,rgb,tol);
    CHECK(delta<=tol);
  }
}
static unsigned ink(const exr_bitmap *b,unsigned x0,unsigned y0,unsigned x1,unsigned y1) {
  unsigned n=0;
  for(unsigned y=y0;y<y1;y++) for(unsigned x=x0;x<x1;x++) if(pixel(b,x,y)!=0xffffff) n++;
  return n;
}
static void markup(void) {
  page("<< /Subtype /Highlight /Rect [6 70 95 111] /C [1 1 0] /CA .5 /QuadPoints 5 0 R >>"
       "<< /Subtype /Underline /Rect [8 40 95 62] /C [1 0 0] /QuadPoints [10 60 90 60 90 40 10 40] >>"
       "<< /Subtype /StrikeOut /Rect [100 40 185 60] /C [0 0 1] /QuadPoints [102 60 182 60 102 40 182 40] >>"
       "<< /Subtype /Squiggly /Rect [10 10 90 30] /C [1 0 0] /QuadPoints [10 30 90 30 10 10 90 10] >>"
       "<< /Subtype /Underline /Rect [100 10 185 39] /QuadPoints [102 25 182 37 102 10 182 22] >>",
       "0 g 40 70 10 40 re f BT /F 14 Tf 18 95 Td (H) Tj ET 0 0 1 1 re W n",
       "/Font << /F 6 0 R >>","","");
  object(5,"[10 110 90 110 10 94 90 94 10 88 90 88 90 72 10 72]");
  object(6,"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 800 900] /FontMatrix [.001 0 0 .001 0 0] "
           "/FirstChar 72 /LastChar 72 /Widths [800] /Encoding << /Differences [72 /H] >> /CharProcs << /H 7 0 R >> >>");
  stream(7,"","800 0 d0 0 0 180 900 re 620 0 180 900 re 0 350 800 180 re f");
  exr_bitmap b=render_page(2,1);
  near_color(&b,37,200,0,0); /* Glyph stem under the highlight. */
  near_color(&b,47,203,0,0); /* Crossbar. */
  near_color(&b,47,210,0xffff80,1);
  near_color(&b,66,200,0xffff80,1);
  near_color(&b,40,160,0xffff80,1);
  near_color(&b,40,182,0xffffff,0);
  near_color(&b,90,200,0,0); /* Multiply preserves even fully black ink. */
  CHECK(ink(&b,20,80,180,88)>140 && !ink(&b,20,90,180,118));
  CHECK(ink(&b,205,97,360,104)>140 && !ink(&b,205,80,360,94));
  CHECK(ink(&b,210,20,220,30) && ink(&b,345,40,358,51) && !ink(&b,345,20,358,30));
  unsigned changes=0,min=100,max=0,prev=0;
  for(unsigned x=24;x<176;x++) {
    unsigned y=20;
    while(y<34 && pixel(&b,x,y)==0xffffff) y++;
    CHECK(y<34);
    if(y<min) min=y;
    if(y>max) max=y;
    if(prev && prev!=y) changes++;
    prev=y;
  }
  CHECK(max-min>=2 && changes>24);
  exr_bitmap_free(&b);
}
static void geometry(void) {
  page("<< /Subtype /Square /Rect [50 110 10 70] /BS << /W 4 >> /C [1 0 0] /IC [0 1 0] /AP << >> >>"
       "<< /Subtype /Circle /Rect [60 70 130 110] /C [0 0 1] /IC [.5] /BS << /W 4 >> >>"
       "<< /Subtype /Polygon /Vertices [140 72 190 72 165 108] /Rect [135 70 195 110] /IC [1 0 1] /C [0] >>"
       "<< /Subtype /PolyLine /Rect [10 5 55 55] /Vertices [12 8 30 50 50 8] /C [1 0 0] /BS << /W 4 >> >>"
       "<< /Subtype /Ink /Rect [60 5 120 55] /InkList [[65 10 80 45 110 45] 5 0 R] /C [0 0 1] /BS << /W 6 >> >>"
       "<< /Subtype /Line /Rect [125 5 199 55] /L [132 30 192 30] /LE [/OpenArrow /ClosedArrow] /C [1 0 0] /IC [0 1 0] /BS << /W 2 >> >>",
       "","","","");
  object(5,"[90 10 110 10]");
  exr_bitmap b=render();
  near_color(&b,11,90,0xff0000,0);
  near_color(&b,30,90,0x00ff00,0);
  near_color(&b,95,108,0x0000ff,2);
  near_color(&b,95,90,0x808080,1);
  near_color(&b,63,74,0xffffff,0);
  near_color(&b,165,85,0xff00ff,0);
  near_color(&b,145,100,0xffffff,0);
  near_color(&b,30,9,0xffffff,0);
  near_color(&b,21,30,0xff0000,2);
  near_color(&b,95,45,0x0000ff,0);
  near_color(&b,88,10,0x0000ff,0);
  near_color(&b,103,25,0xffffff,0);
  near_color(&b,160,30,0xff0000,0);
  CHECK(ink(&b,132,32,145,42)>3 && ink(&b,132,18,145,28)>3);
  CHECK(ink(&b,178,32,192,42)>3 && ink(&b,178,18,192,28)>3);
  exr_bitmap_free(&b);
}
static void labels_and_forms(void) {
  page("5 0 R 6 0 R 8 0 R 9 0 R 10 0 R 11 0 R 12 0 R 13 0 R 14 0 R","","","",
       "/AcroForm << /NeedAppearances true /DA (/Helv 14 Tf 0 0 1 rg) /Fields [7 0 R 9 0 R 10 0 R 11 0 R 12 0 R 13 0 R 14 0 R] >>");
  object(5,"<< /Subtype /FreeText /Rect [5 65 97 115] /Contents (Free text\\n2nd line) /DA (/Helvetica 14 Tf 1 0 0 rg) /C [0] /IC [1 1 0] /BS << /W 2 >> >>");
  object(6,"<< /Subtype /Stamp /Rect [105 65 195 115] /Name /Approved /C [0 .5 0] >>");
  object(7,"<< /FT /Tx /V <FEFF00480065006C006C006F> /Kids [8 0 R] /Q 1 >>");
  object(8,"<< /Subtype /Widget /Rect [5 35 97 60] /Parent 7 0 R /MK << /BC [1 0 0] /BG [1 1 1] >> >>");
  object(9,"<< /Subtype /Widget /Rect [105 35 195 60] /FT /Ch /Opt [[(a) (Selected)]] /V (a) /AP << /N null >> >>");
  object(10,"<< /Subtype /Widget /Rect [5 5 25 25] /FT /Btn /V /Yes >>");
  object(11,"<< /Subtype /Widget /Rect [35 5 55 25] /FT /Btn /V /Off >>");
  object(12,"<< /Subtype /Widget /Rect [65 5 85 25] /FT /Btn /Ff 32768 /AS /On >>");
  object(13,"<< /Subtype /Widget /Rect [95 5 115 25] /FT /Btn /Ff 32768 /AS /Off /V /Other >>");
  object(14,"<< /Subtype /Widget /Rect [125 5 195 25] /FT /Tx /V () >>");
  exr_bitmap b=render();
  near_color(&b,5,90,0,0);
  near_color(&b,90,86,0xffff00,0);
  unsigned red_top=0,red_bottom=0,blue=0;
  for(unsigned y=68;y<112;y++) for(unsigned x=8;x<94;x++) {
    if((pixel(&b,x,y)&0xffff00)==0xff0000) {
      if(y>94) red_top++;
      else red_bottom++;
    }
  }
  CHECK(red_top>8 && red_bottom>8);
  CHECK(ink(&b,115,74,185,106)>55 && ink(&b,105,75,110,105)>5);
  CHECK(!ink(&b,109,74,112,106) && !ink(&b,188,74,191,106));
  near_color(&b,5,48,0xff0000,0);
  for(unsigned y=38;y<57;y++) for(unsigned x=30;x<72;x++) {
    unsigned rgb=pixel(&b,x,y);
    if((rgb&255)>200 && (rgb>>16)<150) blue++;
  }
  CHECK(blue>18 && !ink(&b,10,39,25,56));
  CHECK(ink(&b,130,38,175,57)>32); /* Display label, longer than the export value. */
  CHECK(ink(&b,9,9,21,21)>10 && !ink(&b,39,9,51,21));
  CHECK(ink(&b,35,5,55,25)>30 && ink(&b,125,5,195,25)>60);
  near_color(&b,75,15,0,0);
  near_color(&b,105,15,0xffffff,0);
  near_color(&b,65,5,0xffffff,0);
  CHECK(ink(&b,95,5,115,25)>25);
  exr_bitmap_free(&b);
  /* Borderless widgets over a preprinted rule must not add a default box.
     Suppressing the border must leave a present value visible. */
  page("<< /Subtype /Widget /FT /Tx /F 4 /MK << >> /Rect [5 5 95 25] >>"
       "<< /Subtype /Widget /FT /Tx /F 4 /MK << >> /Rect [105 5 195 25] /V (entry) >>",
       "0 g 5 5 190 1 re f","","","");
  b=render();
  CHECK(ink(&b,5,5,95,25)==90 && !ink(&b,105,24,195,25) && ink(&b,106,7,193,23)>40);
  exr_bitmap_free(&b);
}
static void styles_and_flags(void) {
  page("<< /Subtype /Square /Rect [5 5 95 35] /BS << /W 2 /S /D /D [6 4] >> /C [0 0 1] >>"
       "<< /Subtype /Square /Rect [105 5 195 35] /BS << /W 0 >> /C [1 0 0] /IC [0] /CA .25 >>"
       "<< /Subtype /Ink /F 2 /Rect /bad /InkList /bad >>"
       "<< /Subtype /Highlight /F 32 /Rect [5 45 95 100] /C [1 0 0] >>"
       "<< /Subtype /PrivateNote /F 1 /Rect [5 45 95 100] /AP << /N 5 0 R >> >>"
       "<< /Subtype /Square /F 1 /Rect [100 45 195 100] /IC [0] >>"
       "<< /Subtype /Link /F 1 /Rect [120 105 130 115] /AP << /N 5 0 R >> >>"
       "<< /Subtype /Square /F 4 /Rect [100 105 110 115] /IC [1 1 0] /AP << /N 5 0 R >> >>",
       "","","","");
  stream(5,"/BBox [0 0 10 10]","0 1 0 rg 0 0 10 10 re f");
  exr_bitmap b=render();
  unsigned n=ink(&b,10,5,90,7);
  CHECK(n>55 && n<130);
  near_color(&b,105,20,0xbfbfbf,1);
  CHECK(!ink(&b,0,40,100,102));
  near_color(&b,135,65,0,0);
  near_color(&b,125,110,0x00ff00,0);
  near_color(&b,105,110,0x00ff00,0);
  exr_bitmap_free(&b);
  page("<< /Subtype /Square /Rect [10 20 50 40] /IC [1 0 0] >>","","","/Rotate 90","");
  b=render_page(2,1);
  CHECK(b.width==240 && b.height==400);
  near_color(&b,60,340,0xff0000,0);
  near_color(&b,59,250,0xffffff,0);
  exr_bitmap_free(&b);
  /* The upper-left anchor remains fixed with NoRotate and NoZoom. */
  page("<< /Subtype /Square /Rect [10 20 50 40] /IC [1 0 0] /F 16 >>"
       "<< /Subtype /Square /Rect [60 20 100 40] /IC [0 1 0] /F 8 >>"
       "<< /Subtype /Square /Rect [110 20 150 40] /IC [0 0 1] /F 24 >>","","","/Rotate 90","");
  b=render_page(2,1);
  near_color(&b,151,355,0xff0000,0);
  near_color(&b,58,354,0xffffff,0);
  near_color(&b,65,256,0x00ff00,0);
  near_color(&b,65,225,0xffffff,0);
  near_color(&b,115,165,0x0000ff,0);
  near_color(&b,135,165,0xffffff,0);
  exr_bitmap_free(&b);
}
static void malformed(void) {
  const char *bad[]={
    "/Subtype /Ink /InkList [[1 2 3]]",
    "/Subtype /Line /L [1 2 3]",
    "/Subtype /Square /C [1 0]",
    "/Subtype /Circle /BS << /S /D /D [0 0] >>",
    "/Subtype /Highlight /QuadPoints [1 2 3]",
    "/Subtype /Polygon /Vertices [10 10 30 30]",
    "/Subtype /PolyLine /Vertices [10 10 (x) 30]"
  };
  for(size_t i=0;i<sizeof(bad)/sizeof(*bad);i++) {
    page("5 0 R","","","","");
    begin_object(5);
    add("<< /Rect [1 2 100 110] %s >>\nendobj\n",bad[i]);
    reject(EXR_FORMAT);
  }
  page("5 0 R","","","","");
  object(5,"<< /Subtype /Widget /Rect [0 0 10 10] /Parent 5 0 R >>");
  reject(EXR_FORMAT);
  page("<< /Subtype /Line /Rect [0 0 100 100] /L [0 0 10000001 2] >>","","","","");
  reject(EXR_LIMIT);
  page("<< /Subtype /Squiggly /Rect [0 0 100 100] /QuadPoints [0 2 90000 2 0 1 90000 1] >>","","","","");
  reject(EXR_LIMIT);
  page("5 0 R","","","","");
  begin_object(5);
  add("<< /Subtype /Widget /FT /Tx /Ff 16777216 /Rect [0 0 100 20] /MaxLen 20000 /V (");
  for(unsigned i=0;i<16385;i++) add("X");
  add(") >>\nendobj\n");
  reject(EXR_LIMIT);
  page("<< /Subtype /Ink /Rect [0 0 100 100] /InkList [5 0 R] >>","","","","");
  begin_object(5);
  add("[");
  for(unsigned i=0;i<70000;i++) add("1 1 ");
  add("]\nendobj\n");
  reject(EXR_LIMIT);
}

#define MASK_RES "/ExtGState << /M << /SMask 5 0 R >> >>"
#define MASK_PAINT "/M gs 0 g 0 0 200 120 re f"
#define MASK_FORM "/Type /XObject /Subtype /Form /BBox [0 0 60 40] /Matrix [0 1 -1 0 90 20] "
#define MASK_GROUP "/Group << /S /Transparency /CS /DeviceRGB /I true >>"
#define INVERT "<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>"
static void soft_masks(void) {
  page("",MASK_PAINT,MASK_RES,"","");
  object(5,"<< /S /Alpha /G 6 0 R /BC [1 0] /TR " INVERT " >>");
  stream(6,MASK_FORM MASK_GROUP " /Resources << /ExtGState << /H << /ca .5 >> >> >>",
         "/H gs 0 g 0 0 60 40 re f");
  exr_bitmap b=render();
  near_color(&b,60,40,0x808080,1);
  near_color(&b,40,40,0,0); /* TR also applies outside the transformed BBox. */
  exr_bitmap_free(&b);

  page("",MASK_PAINT,MASK_RES,"","");
  object(5,"<< /S /Luminosity /G 6 0 R /BC [1 0 0] /TR " INVERT " >>");
  stream(6,MASK_FORM MASK_GROUP,"0 1 0 rg 0 0 60 40 re f");
  b=render();
  near_color(&b,60,40,0x969696,1);
  near_color(&b,40,40,0x4d4d4d,1);
  exr_bitmap_free(&b);

  for(unsigned direct=0;direct<2;direct++) {
    page("",MASK_PAINT,MASK_RES,"","");
    object(5,"<< /S /Luminosity /G 6 0 R /TR 7 0 R >>");
    stream(6,"/BBox [0 0 100 100] " MASK_GROUP
             " /Resources << /Shading << /W << /ShadingType 2 /ColorSpace /DeviceGray "
             "/Coords [0 0 0 100] /Function << /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [1] /N 1 >> >> >> >>",
           direct ? "/W sh" : "1 g 0 0 100 100 re f");
    stream(7,"/FunctionType 4 /Domain [0 1] /Range [0 1]","{ 1 eq { 1 } { 0 } ifelse }");
    b=render();
    near_color(&b,50,50,0,0);
    near_color(&b,125,50,0xffffff,0);
    exr_bitmap_free(&b);
  }
  page("",MASK_PAINT,MASK_RES,"","");
  object(5,"<< /S /Luminosity /G 6 0 R /BC [.5] >>");
  stream(6,MASK_FORM MASK_GROUP,"");
  reject(EXR_FORMAT);
}


typedef struct { unsigned calls,stop,paint; } transfer_control;
static transfer_control reference;
static unsigned forwarded_paints;
static int transfer_cancel(void *context) {
  transfer_control *p=context;
  p->calls++;
  return p->stop && p->calls>=p->stop;
}
/* A public paint sink must receive the original pointwise filter.
   Compare its canvas with the ordinary fixed-page render, including
   the viewport clip installed before drawing page content. */
static exr_status filtered_paint(void *ctx,const exr_paint_source *source,const double m[6],
                                 double alpha,exr_error *e) {
  forwarded_paints++;
  if(!reference.paint) reference.paint=reference.calls;
  return exr_canvas_paint(ctx,source,m,alpha,e);
}
/* Providers may copy a fixed-page sink and replace just its paint
   callback. Keep all other native callbacks and the original context. */
static exr_status forward_page(void *doc,size_t page,const double m[6],const exr_draw_sink *sink,
                               const exr_control *control,exr_error *e) {
  return exr_fixed_draw(doc,page,m,sink,control,e);
}
static exr_status forward_page_ex(void *doc,size_t page,const double m[6],const exr_draw_sink_ex *sink,
                                  const exr_control *control,exr_error *e) {
  exr_draw_sink_ex copy=*sink;
  copy.paint=filtered_paint;
  return exr_fixed_draw_ex(doc,page,m,&copy,control,e);
}
static void check_paint_provider(exr_fixed_document *doc,unsigned expected) {
  exr_fixed_input input={0};exr_fixed_document *proxy=NULL;exr_bitmap b={0};
  input.struct_size=sizeof(input);input.pages=exr_fixed_pages(doc,&input.page_count);
  input.context=doc;input.draw=forward_page;input.draw_ex=forward_page_ex;
  OK(exr_fixed_create(&input,&proxy,&error));
  forwarded_paints=0;
  OK(exr_fixed_render(proxy,0,1,NULL,&b,&error));
  CHECK(forwarded_paints==expected);
  exr_bitmap_free(&b);
  exr_fixed_render_options opts={0};opts.work_budget=65536;
  CHECK(exr_fixed_render_ex(proxy,0,1,&opts,&b,&error)==EXR_LIMIT && !b.pixels);
  exr_fixed_free(proxy);
}
static unsigned compare_transfer(exr_fixed_document *doc,double scale,unsigned stop) {
  const double w=200*scale,h=120*scale,m[6]={scale,0,0,-scale,0,h};
  const exr_path_segment clip[5]={
    {.verb=EXR_PATH_MOVE,.points={{0,0}}}, {.verb=EXR_PATH_LINE,.points={{w,0}}},
    {.verb=EXR_PATH_LINE,.points={{w,h}}}, {.verb=EXR_PATH_LINE,.points={{0,h}}},
    {.verb=EXR_PATH_CLOSE}
  };
  exr_canvas *canvas=NULL;exr_canvas_config config={0};exr_draw_sink_ex sink={0};
  exr_bitmap actual={0};exr_fixed_render_options options={0};
  transfer_control native={0,stop,0};
  config.width=(unsigned)w;config.height=(unsigned)h;
  config.background=options.background=0x274064ff;
  config.channels=options.channels=4;
  config.control.cancelled=options.control.cancelled=transfer_cancel;
  reference=(transfer_control){0,stop,0};
  config.control.context=&reference;options.control.context=&native;
  exr_status expected=stop ? EXR_CANCELLED : EXR_OK;
  CHECK(exr_fixed_pages(doc,NULL)!=NULL);
  CHECK(exr_fixed_render(doc,0,scale,&options,&actual,&error)==expected);
  /* The fixed render entry point checks cancellation before creating the canvas. */
  CHECK(!transfer_cancel(&reference));
  OK(exr_canvas_create(&config,&canvas,&error));
  OK(exr_canvas_clip(canvas,clip,5,NULL,EXR_FILL_NONZERO,&error));
  sink.struct_size=sizeof(sink);OK(exr_canvas_get_sink_ex(canvas,&sink,&error));
  sink.paint=filtered_paint;
  CHECK(exr_fixed_draw_ex(doc,0,m,&sink,&config.control,&error)==expected);
  if(!stop) {
    exr_bitmap ref={0};OK(exr_canvas_take(canvas,&ref,&error));
    CHECK(ref.width==actual.width && ref.height==actual.height && reference.paint);
    for(unsigned y=0;y<actual.height;y++)
      CHECK(!memcmp(actual.pixels+y*actual.stride,ref.pixels+y*ref.stride,4*actual.width));
    exr_bitmap_free(&ref);
  } else CHECK(!actual.pixels && reference.paint && native.calls>=stop);
  CHECK(native.calls==reference.calls);
  exr_bitmap_free(&actual);exr_canvas_free(canvas);
  return reference.paint;
}
static void transfer_rows(void) {
  /* Mix horizontal, vertical and diagonal axes, including variable
     scanline bounds and a nonextended gradient with transparent ends. */
  page("","/M gs q 0 80 200 40 re W n /H sh Q q 0 40 50 40 re W n /V sh Q "
       "q 50 40 70 40 re W n 0 1 -1 0 130 0 cm /V sh Q "
       "q 120 40 80 40 re W n 1 .13 .15 1 -25 -20 cm /H sh Q "
       "q 0 0 50 40 re 50 15 50 25 re W n -1 0 0 1 100 0 cm /H sh Q "
       "q 100 0 m 200 0 l 178 40 l 100 40 l h W n /D sh Q",
       "/ExtGState << /M << /TR << /FunctionType 2 /Domain [0 1] /N 2 >> >> >> "
       "/Shading << /H << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [14 0 185 0] /Function 5 0 R /Extend [true true] >> "
       "/V << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 44 0 78] /Function 5 0 R /Extend [true true] >> "
       "/D << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [122 5 170 29] /Function 5 0 R >> >>","","");
  object(5,"<< /FunctionType 2 /Domain [0 1] /C0 [.1 .85 .5] /C1 [.7 .1 .95] /N 1 >>");
  exr_fixed_document *doc=open_pdf();
  check_paint_provider(doc,6);
  unsigned first=compare_transfer(doc,1,0);
  compare_transfer(doc,1.5,0);
  compare_transfer(doc,1,first+20);
  exr_bitmap b={0};exr_fixed_render_options opts={0};opts.work_budget=65536;
  CHECK(exr_fixed_render_ex(doc,0,1,&opts,&b,&error)==EXR_LIMIT && !b.pixels);
  exr_fixed_free(doc);

  /* Soft mask, blend and constant opacity depend on the destination.
     The stencil tint is constant even where cell coverage varies. */
  page("",".1 .4 .6 rg 0 0 200 60 re f /M gs "
       "q /Half gs 0 0 40 120 re W n /H sh Q q /Mix gs 40 0 40 120 re W n /H sh Q "
       "q /Mask gs 80 0 40 120 re W n /H sh Q "
       "q /CS cs .5 .25 .75 /Stencil scn 120 0 40 120 re f Q "
       "q /Pattern cs /Colour scn 160 0 40 120 re f Q",
       "/ExtGState << /M << /TR 5 0 R >> /Half << /ca .4 >> /Mix << /BM /Multiply >> "
       "/Mask << /SMask << /S /Luminosity /G 6 0 R >> >> >> "
       "/ColorSpace << /CS [/Pattern /DeviceRGB] >> /Pattern << /Stencil 7 0 R /Colour 8 0 R >> "
       "/Shading << /H << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 200 0] /Extend [true true] "
       "/Function << /FunctionType 2 /Domain [0 1] /C0 [0 .5 1] /C1 [1 .5 0] /N 1 >> >> >>","","");
  object(5,INVERT);
  stream(6,"/BBox [0 0 200 120] " MASK_GROUP,".3 g 0 0 200 60 re f .8 g 0 60 200 60 re f");
  stream(7,"/PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 "
           "/Resources << >>","0 0 8.5 7.5 re f");
  stream(8,"/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 "
           "/Resources << >>",".2 .3 .4 rg 0 0 7.5 6 re f");
  doc=open_pdf();
  check_paint_provider(doc,5);
  compare_transfer(doc,1,0);
  compare_transfer(doc,1.5,0);
  exr_fixed_free(doc);
}
static void graphics_transfers(void) {
  /* Set the colour before gs. Identity and Default reset an existing
     map. TR2 takes precedence in either key order, even over invalid TR. */
  page("","1 0 0 rg q /Inv gs 0 0 20 120 re f q /Reset gs 20 0 20 120 re f "
       "/Force gs 40 0 20 120 re f Q 60 0 20 120 re f /Off gs 80 0 20 120 re f "
       "Q 100 0 20 120 re f q /Inv2 gs 120 0 20 120 re f /Clear gs 140 0 20 120 re f "
       "/Channels gs 160 0 20 120 re f /Half gs 180 0 20 120 re f Q",
       "/ExtGState << /Inv << /TR 5 0 R >> /Reset << /TR 5 0 R /TR2 /Default >> "
       "/Force << /TR2 5 0 R /TR /Invalid >> /Off << /TR /Identity >> /Inv2 << /TR2 5 0 R >> "
       "/Clear << /TR2 /Identity /TR 5 0 R >> /Channels << /TR [/Identity 5 0 R /Identity 5 0 R] >> "
       "/Half << /ca .5 /TR2 null /TR 5 0 R >> >>","","");
  object(5,INVERT);
  exr_bitmap b=render_page(1,1);
  static const unsigned expected[]={0x00ffff,0xff0000,0x00ffff,0x00ffff,0xff0000,
                                    0xff0000,0x00ffff,0xff0000,0xffff00,0x7fffff};
  for(unsigned i=0;i<10;i++) near_color(&b,i*20+10,60,expected[i],1);
  exr_bitmap_free(&b);

  /* Repaint a cached image without TR, exercise an image mask, a stroke,
     a Form, a tile, and a nonlinear transfer on an interpolated gradient. */
  page("","/Inv gs q 40 0 0 40 0 70 cm /Im Do Q "
       "q /Off gs 40 0 0 40 40 70 cm /Im Do Q "
       "q 1 0 0 rg 40 0 0 40 80 70 cm BI /IM true /W 1 /H 1 /BPC 1 /F /AHx ID\n00>\nEI Q "
       "q 0 0 1 RG 10 w 125 90 m 155 90 l S Q q 1 0 0 1 160 70 cm /G Do Q "
       "q /Pattern cs /Tile scn 0 10 40 40 re f Q "
       "q /Square gs 50 10 100 40 re W n /Ramp sh Q "
       "q /Pattern cs /Shade scn 160 10 40 40 re f Q",
       "/ExtGState << /Inv << /TR 5 0 R >> /Off << /TR2 /Default >> /Square << /TR 10 0 R >> >> "
       "/XObject << /Im 6 0 R /G 7 0 R >> /Shading << /Ramp 8 0 R >> "
       "/Pattern << /Tile 9 0 R /Shade << /PatternType 2 /Shading 8 0 R >> >>","","");
  object(5,INVERT);
  stream(6,"/Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 "
           "/Filter /ASCIIHexDecode","ff0000>");
  stream(7,"/Subtype /Form /BBox [0 0 40 40] " MASK_GROUP,"0 0 1 rg 0 0 40 40 re f");
  object(8,"<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [50 30 150 30] /Extend [true true] "
           "/Function << /FunctionType 2 /Domain [0 1] /C0 [0 0 0] /C1 [1 1 1] /N 1 >> >>");
  stream(9,"/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 "
           "/Resources << >>","0 0 1 rg 0 0 10 10 re f");
  stream(10,"/FunctionType 4 /Domain [0 1] /Range [0 1]","{ dup mul }");
  b=render_page(1,1);
  near_color(&b,20,90,0x00ffff,0);
  near_color(&b,60,90,0xff0000,0);
  near_color(&b,100,90,0x00ffff,0);
  near_color(&b,140,90,0xffff00,0);
  near_color(&b,180,90,0xffff00,0);
  near_color(&b,20,30,0xffff00,0);
  near_color(&b,74,30,0x0f0f0f,2);
  near_color(&b,99,30,0x3e3e3e,2);
  near_color(&b,124,30,0x8e8e8e,2);
  near_color(&b,180,30,0,0);
  exr_bitmap_free(&b);

  /* The group resolves white plus 50% black to grey before squaring it.
     A coloured pattern can explicitly reset its inherited map. */
  page("","/S gs /G Do q /Pattern cs /P scn 80 0 40 120 re f Q .5 g 120 0 40 120 re f",
       "/ExtGState << /S << /TR << /FunctionType 2 /Domain [0 1] /N 2 >> >> >> "
       "/XObject << /G 5 0 R >> /Pattern << /P 6 0 R >>","","");
  stream(5,"/Subtype /Form /BBox [0 0 80 120] " MASK_GROUP
           " /Resources << /ExtGState << /Half << /ca .5 >> >> >>",
         "1 g 0 0 80 120 re f /Half gs 0 g 0 0 80 120 re f");
  stream(6,"/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 "
           "/Resources << /ExtGState << /Off << /TR /Identity >> >> >>",
         "/Off gs .5 g 0 0 10 10 re f");
  b=render_page(1,1);
  near_color(&b,40,60,0x3f3f3f,1);
  near_color(&b,100,60,0x808080,1);
  near_color(&b,140,60,0x404040,1);
  exr_bitmap_free(&b);

  /* The mask form's ordinary TR squares the grey. The mask dictionary
     inverts its luminosity. The page's independent TR inverts only RGB. */
  page("","/M gs 1 0 0 rg 0 0 200 120 re f",
       "/ExtGState << /M << /TR2 5 0 R /SMask << /S /Luminosity /G 6 0 R /TR 5 0 R >> >> >>","","");
  object(5,INVERT);
  stream(6,"/BBox [0 0 200 120] " MASK_GROUP " /Resources << "
           "/ExtGState << /Square << /TR << /FunctionType 2 /Domain [0 1] /N 2 >> >> >> "
           "/Shading << /S << /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 0 120] "
           "/Function << /FunctionType 2 /Domain [0 1] /C0 [.5] /C1 [.5] /N 1 >> >> >> >>",
         "/Square gs /S sh");
  b=render_page(1,1);
  near_color(&b,80,60,0x40ffff,1);
  exr_bitmap_free(&b);

  static const char *bad[]={
    "/Unknown","[]","[/Identity /Identity]","[/Identity /Identity /Identity /Identity /Identity]",
    "[/Identity 0 /Identity /Identity]",
    "<< /FunctionType 2 /Domain [0 1] /C0 [1 0] /C1 [0 1] /N 1 >>"
  };
  for(unsigned i=0;i<sizeof(bad)/sizeof(*bad);i++) {
    char resources[256];
    snprintf(resources,sizeof(resources),"/ExtGState << /M << /TR %s >> >>",bad[i]);
    page("",MASK_PAINT,resources,"","");
    reject(EXR_FORMAT);
  }
}

static void calibrated_masks(void) {
  /* Device paints in a calibrated group are already in display RGB. */
  page("","/M gs 1 0 0 rg 0 0 200 120 re f",MASK_RES,"","");
  object(5,"<< /S /Luminosity /G 6 0 R >>");
  stream(6,"/BBox [0 0 200 120] /Group << /S /Transparency /I true "
           "/CS [/CalRGB << /WhitePoint [.95047 1 1.08883] >>] >>",
         "1 1 1 rg 0 0 60 120 re f 0 0 0 rg 60 0 60 120 re f 0 1 0 rg 120 0 80 120 re f");
  exr_bitmap b=render_page(1,1);
  near_color(&b,30,60,0xff0000,0);
  near_color(&b,90,60,0xffffff,0);
  near_color(&b,150,60,0xff6969,1);
  exr_bitmap_free(&b);

  /* The sRGB primary matrix and Gamma [2 1 1] give linear grey .25 for
     [.5 .25 .25]. Its sRGB value is 137/255. Exercise both the backdrop
     and calibrated paint, followed by the mask's own inversion. */
  page("",MASK_PAINT,MASK_RES,"","");
  object(5,"<< /S /Luminosity /G 6 0 R /BC [.5 .25 .25] /TR " INVERT " >>");
  stream(6,"/BBox [0 0 120 120] /Group << /S /Transparency /CS 7 0 R >> "
           "/Resources << /ColorSpace << /C 7 0 R >> >>",
         "/C cs .5 .25 .25 sc 0 0 60 120 re f .25 g 60 0 60 120 re f");
  object(7,"[/CalRGB << /WhitePoint [.95047 1 1.08883] /Gamma [2 1 1] "
           "/Matrix [.4124564 .2126729 .0193339 .3575761 .7151522 .1191920 .1804375 .0721750 .9503041] >>]");
  b=render_page(1,1);
  near_color(&b,30,60,0x898989,1);
  near_color(&b,90,60,0x404040,1);
  near_color(&b,150,60,0x898989,1);
  exr_bitmap_free(&b);

  static const char *invalid[]={
    "[/CalRGB << /WhitePoint [1 0 1] >>]",
    "[/CalRGB << /WhitePoint [1 1 1] /Gamma [1 0 1] >>]",
    "[/CalRGB << /WhitePoint [1 1 1] /Matrix [1 0 0] >>]",
    "[/CalRGB << /WhitePoint [1 1 1] >>]"
  };
  for(unsigned i=0;i<sizeof(invalid)/sizeof(*invalid);i++) {
    page("",MASK_PAINT,MASK_RES,"","");
    object(5,i==3 ? "<< /S /Luminosity /G 6 0 R /BC [.5] >>" : "<< /S /Luminosity /G 6 0 R >>");
    stream(6,MASK_FORM "/Group << /S /Transparency /I true /CS 7 0 R >>","");
    object(7,invalid[i]);
    reject(EXR_FORMAT);
  }
}

#define TILES "/Pattern << /P 5 0 R >>"
#define COLORED "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 "
#define FILL_PATTERN "/Pattern cs /P scn 0 0 200 120 re f"
#define RAMP "<< /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >>"
static void masked_tiles(void) {
  /* A pattern inside the mask Form uses the Form's own resources. */
  page("",MASK_PAINT,MASK_RES,"","");
  object(5,"<< /S /Alpha /G 6 0 R >>");
  stream(6,"/BBox [0 0 60 40] " MASK_GROUP " /Resources << /Pattern << /P 7 0 R >> >>",FILL_PATTERN);
  stream(7,COLORED "/BBox [0 0 4 8] /XStep 8 /YStep 8 /Resources << >>","1 g 0 0 4 8 re f");
  exr_bitmap b=render_page(1,1);
  near_color(&b,2,2,0,0);
  near_color(&b,6,2,0xffffff,0);
  near_color(&b,10,33,0,0);
  near_color(&b,10,45,0xffffff,0);
  exr_bitmap_free(&b);

  /* A mask on a stencil pattern is in page space, not repeated per cell. */
  page("","q /M gs /PC cs .25 /P scn 0 0 200 120 re f Q",
       MASK_RES " /Pattern << /P 7 0 R >> /ColorSpace << /PC [/Pattern /DeviceGray] >>","","");
  object(5,"<< /S /Alpha /G 6 0 R >>");
  stream(6,"/BBox [0 0 160 70] " MASK_GROUP,"1 g 40 5 50 60 re f");
  stream(7,"/PatternType 1 /PaintType 2 /TilingType 3 /BBox [0 0 5 10] /XStep 10 /YStep 10 /Resources << >>",
           "0 0 5 10 re f");
  b=render_page(1,1);
  near_color(&b,12,10,0xffffff,0);
  near_color(&b,42,10,0x404040,1);
  near_color(&b,48,10,0xffffff,0);
  near_color(&b,82,10,0x404040,1);
  near_color(&b,92,10,0xffffff,0);
  exr_bitmap_free(&b);
}
static void tiles(void) {
  page("","/Pattern cs /P scn 0 0 70 50 re f "
          "q /PC cs 0 0 1 /S scn 80 0 60 50 re f Q 0 60 70 50 re f "
          "/Pattern CS /P SCN 8 w 90 64 m 180 64 l S "
          "0 1 0 rg 150 0 30 45 re f",
       "/Pattern << /P 5 0 R /S 6 0 R >> /ColorSpace << /PC [/Pattern /DeviceRGB] >>","","");
  stream(5,COLORED "/BBox [1 2 7 6] /XStep -10 /YStep -8 /Matrix [0 1 -1 0 20 0] /Resources << >>",
         "1 0 0 rg -20 -20 60 60 re f");
  stream(6,"/PatternType 1 /PaintType 2 /TilingType 2 /BBox [0 0 10 10] /XStep 10 /YStep 10 "
           "/Matrix [-1 0 0 1 0 0] /Resources << >>","0 0 6 6 re f");
  exr_bitmap b=render_page(1,1);
  near_color(&b,15,4,0xff0000,0);
  near_color(&b,55,44,0xff0000,0);
  near_color(&b,11,4,0xffffff,0);
  near_color(&b,15,9,0xffffff,0);
  near_color(&b,86,4,0x0000ff,0);
  near_color(&b,82,4,0xffffff,0);
  near_color(&b,86,9,0xffffff,0);
  near_color(&b,15,64,0xff0000,0); /* Restored nonstroking selector. */
  near_color(&b,111,64,0xff0000,0);
  near_color(&b,111,72,0xffffff,0);
  near_color(&b,160,20,0x00ff00,0);
  exr_bitmap_free(&b);

  page("",FILL_PATTERN,TILES,"","");
  stream(5,COLORED "/BBox [0 0 16 16] /XStep 16 /YStep 16 /Resources << /Pattern << /P 6 0 R >> >>",
         "/Pattern cs /P scn 0 0 16 8 re f");
  stream(6,COLORED "/BBox [0 0 4 8] /XStep 8 /YStep 8 /Resources << >>","0 1 0 rg 0 0 4 8 re f");
  b=render_page(1,1);
  near_color(&b,2,2,0x00ff00,0);
  near_color(&b,6,2,0xffffff,0);
  near_color(&b,10,2,0x00ff00,0);
  near_color(&b,2,12,0xffffff,0);
  near_color(&b,98,34,0x00ff00,0);
  exr_bitmap_free(&b);

  page("","/Outer Do","/XObject << /Outer 6 0 R >>","","");
  stream(5,COLORED "/BBox [0 0 5 10] /XStep 10 /YStep 10 /Resources << >>","0 0 1 rg 0 0 5 10 re f");
  stream(6,"/Subtype /Form /BBox [0 0 60 60] /Matrix [1 0 0 1 5 20] /Resources << " TILES " >>",FILL_PATTERN);
  b=render();
  near_color(&b,7,25,0x0000ff,0);
  near_color(&b,12,25,0xffffff,0);
  near_color(&b,67,25,0xffffff,0);
  exr_bitmap_free(&b);

  /* The local cm moves the path, not the tiling origin. The first half
     of each step is covered by two translucent red cells. */
  page("","q 2 0 0 2 3 1 cm /Pattern cs /P scn 0 0 30 20 re f Q",TILES,"","");
  stream(5,COLORED "/BBox [0 0 12 8] /XStep 8 /YStep -8 "
           "/Resources << /ExtGState << /H << /ca .5 >> >> >>","/H gs 1 0 0 rg 0 0 12 8 re f");
  b=render();
  near_color(&b,2,5,0xffffff,0);
  near_color(&b,4,5,0xff7f7f,1);
  near_color(&b,10,5,0xff3f3f,1);
  near_color(&b,60,38,0xff7f7f,1);
  near_color(&b,65,38,0xffffff,0);
  exr_bitmap_free(&b);

  /* The two patterns have identical painted pixels. Empty trailing cell
     area can be skipped, but the second translucent copy in each axis
     still contributes, including at an exact step boundary. */
  exr_bitmap reference={0};
  for(unsigned wide=0;wide<2;wide++) {
    page("",FILL_PATTERN,TILES,"","");
    const char *body="/H gs 1 0 0 rg 0 0 9 9 re f 0 0 1 rg 8 8 1 1 re f";
    const char *small=COLORED "/BBox [0 0 9 9] /XStep -8 /YStep 8 "
       "/Resources << /ExtGState << /H << /ca .5 >> >> >>";
    const char *large=COLORED "/BBox [0 0 64 64] /XStep -8 /YStep 8 "
       "/Resources << /ExtGState << /H << /ca .5 >> >> >>";
    stream(5,wide ? large : small,body);
    b=render();
    if(!wide) reference=b;
    else {
      CHECK(b.width==reference.width && b.height==reference.height && b.stride==reference.stride);
      CHECK(!memcmp(b.pixels,reference.pixels,(size_t)b.height*b.stride));
      near_color(&b,3,3,0xff7f7f,1);
      near_color(&b,8,3,0xff3f3f,1);
      exr_bitmap_free(&b);
      exr_bitmap_free(&reference);
    }
  }
  page("",FILL_PATTERN,TILES,"","");
  stream(5,COLORED "/BBox [0 0 8 8] /XStep 0 /YStep 8","0 0 8 8 re f");
  reject(EXR_FORMAT);
  page("",FILL_PATTERN,TILES,"","");
  stream(5,COLORED "/BBox [0 0 8 8] /XStep .001 /YStep .001","0 0 8 8 re f");
  reject(EXR_LIMIT);
  page("",FILL_PATTERN,TILES,"","");
  stream(5,COLORED "/BBox [0 0 8 8] /XStep 8 /YStep 8 /Resources << " TILES " >>",FILL_PATTERN);
  reject(EXR_FORMAT);
  page("",FILL_PATTERN,TILES,"","");
  for(unsigned id=5;id<13;id++) {
    char dict[200];
    snprintf(dict,sizeof(dict),COLORED "/BBox [0 0 8 8] /XStep 8 /YStep 8 /Resources << /Pattern << /P %u 0 R >> >>",id+1);
    stream(id,dict,FILL_PATTERN);
  }
  stream(13,COLORED "/BBox [0 0 8 8] /XStep 8 /YStep 8 /Resources << >>","0 0 8 8 re f");
  reject(EXR_LIMIT);
}
static void shading_patterns(void) {
  page("","/Pattern cs /P scn 0 0 100 60 re f q 1 0 0 1 100 0 cm /A sh Q",
       TILES " /Shading << /A 6 0 R >>","","");
  object(5,"<< /PatternType 2 /Shading 6 0 R >>");
  object(6,"<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [20 0 60 0] /Domain [.25 .75] "
           "/Background [0 1 0] /BBox [90 55 5 5] /Extend [false true] /Function " RAMP " >>");
  exr_bitmap b=render();
  near_color(&b,10,15,0x00ff00,0);
  near_color(&b,40,15,0x7e0081,2);
  near_color(&b,80,15,0x4000bf,1);
  near_color(&b,95,15,0xffffff,0);
  near_color(&b,110,15,0xffffff,0); /* Direct sh ignores Background. */
  near_color(&b,180,15,0x4000bf,1);
  exr_bitmap_free(&b);

  page("","/H gs " FILL_PATTERN,TILES " /ExtGState << /H << /ca .5 >> >>","","");
  object(5,"<< /PatternType 2 /Matrix [0 1 -1 0 100 0] /Shading 6 0 R >>");
  object(6,"<< /ShadingType 3 /ColorSpace /DeviceRGB /Coords [30 20 5 30 20 20] "
           "/Background [0 1 0] /Extend [true false] /Function " RAMP " >>");
  b=render();
  near_color(&b,80,30,0xff8080,1);
  near_color(&b,110,30,0x80ff80,1);
  exr_bitmap_free(&b);
}


static void mesh(unsigned type,int collapsed) {
  char dict[512];
  page("","q .000025 0 0 1 10 10 cm /Mesh sh Q","/Shading << /Mesh 5 0 R >>","","");
  snprintf(dict,sizeof(dict),"/ShadingType %u /ColorSpace /DeviceRGB "
           "/BitsPerCoordinate 8 /BitsPerComponent 8 %s "
           "/Decode [0 %u 0 100 0 1 0 1 0 1] /Filter /ASCIIHexDecode",
           type,type==5 ? "/VerticesPerRow 2" : "/BitsPerFlag 8",collapsed ? 0 : 4000000);
  /* The view is 100x100 pixels, although the decoded mesh is 40000:1. */
  const char *patch="00 0000 5500 aa00 ff00 ff55 ffaa ffff aaff 55ff 00ff 00aa 0055 ";
  const char *corners="ff0000 ff0000 ff0000 ff0000 >";
  char hex[256];
  if(type==4) stream(5,dict,"00 0000 ff0000 00 ff00 ff0000 00 00ff ff0000 >");
  else if(type==5) stream(5,dict,"0000 ff0000 ff00 ff0000 00ff ff0000 ffff ff0000 >");
  else {
    snprintf(hex,sizeof(hex),"%s%s%s",patch,type==7 ? "5555 aa55 aaaa 55aa " : "",corners);
    stream(5,dict,hex);
  }
  exr_bitmap b=render();
  near_color(&b,75,25,collapsed ? 0xffffff : 0xff0000,0);
  near_color(&b,75,80,collapsed || type==4 ? 0xffffff : 0xff0000,0);
  near_color(&b,115,25,0xffffff,0);
  exr_bitmap_free(&b);
}
static void shading_geometry(void) {
  for(unsigned i=4;i<=7;i++) { mesh(i,0);mesh(i,1); }
  page("","0 1 -1 0 90 -20 cm /S sh","/Shading << /S 5 0 R >>","","");
  object(5,"<< /ShadingType 1 /ColorSpace /DeviceGray /Domain [.25 .75 0 1] "
           "/Matrix [160 0 0 40 0 0] /Function 6 0 R >>");
  stream(6,"/FunctionType 4 /Domain [0 1 0 1] /Range [0 1]","{ pop }");
  exr_bitmap b=render();
  near_color(&b,70,60,0x808080,2);
  near_color(&b,70,10,0xffffff,0);
  near_color(&b,95,60,0xffffff,0);
  exr_bitmap_free(&b);
  /* Align one of the four subpixel samples with the common tangent.
     The last circle contributes blue there. Only one sample is uncovered. */
  page("","1 0 0 1 20.25 20.25 cm /S sh","/Shading << /S 5 0 R >>","","");
  object(5,"<< /ShadingType 3 /ColorSpace /DeviceRGB /Coords [0 0 0 4 0 4] /Function " RAMP " >>");
  b=render();
  near_color(&b,20,20,0xb3408b,2);
  exr_bitmap_free(&b);
  page("","/S sh","/Shading << /S 5 0 R >>","","");
  object(5,"<< /ShadingType 3 /ColorSpace /DeviceRGB /Coords [20.25 20.25 4 20.25 20.25 4] /Function " RAMP " >>");
  b=render();
  CHECK(!ink(&b,0,0,200,120));
  exr_bitmap_free(&b);
}

static void field_groups(void) {
  page("6 0 R 7 0 R 9 0 R 10 0 R 11 0 R 12 0 R 13 0 R","","","",
       "/AcroForm << /NeedAppearances true /Fields [5 0 R 8 0 R 11 0 R 12 0 R 13 0 R] >>");
  object(5,"<< /FT /Btn /Ff 32768 /Kids [6 0 R 7 0 R] /Opt [(Left) (Right)] /V /Right >>");
  object(6,"<< /Subtype /Widget /Parent 5 0 R /Rect [10 80 30 100] >>");
  object(7,"<< /Subtype /Widget /Parent 5 0 R /Rect [40 80 60 100] /C [0 0 1] >>");
  object(8,"<< /FT /Btn /Ff 32768 /Kids [9 0 R 10 0 R] /V /0 >>");
  object(9,"<< /Subtype /Widget /Parent 8 0 R /Rect [70 80 90 100] /AP << /N << >> >> >>");
  object(10,"<< /Subtype /Widget /Parent 8 0 R /Rect [100 80 120 100] >>");
  object(11,"<< /Subtype /Widget /FT /Ch /Rect [125 80 195 100] /Opt [(A) (Longer)] /I [1] >>");
  object(12,"<< /Subtype /Widget /FT /Tx /Rect [10 10 70 55] /BS << /S /B /W 3 >> /IC [.75] >>");
  object(13,"<< /Subtype /Widget /FT /Tx /Rect [90 10 150 55] /BS << /S /I /W 3 >> /IC [.75] >>");
  exr_bitmap b=render();
  near_color(&b,20,90,0xffffff,0);
  near_color(&b,50,90,0x0000ff,0);
  near_color(&b,80,90,0,0);
  near_color(&b,110,90,0xffffff,0);
  CHECK(ink(&b,145,83,181,97)>20);
  near_color(&b,14,30,0xffffff,0);
  near_color(&b,65,30,0x808080,0);
  near_color(&b,94,30,0x808080,0);
  near_color(&b,145,30,0xffffff,0);
  near_color(&b,117,30,0xbfbfbf,1);
  exr_bitmap_free(&b);

  /* Stale appearance states on a regenerated form. Preserve an existing
     normal stream selected by the inherited value when AS is absent. */
  page("5 0 R 6 0 R 8 0 R << /Subtype /Square /Rect [120 10 160 50] /C [] /IC [0 1 0] >>",
       "","","","/AcroForm << /NeedAppearances true /Fields [5 0 R 6 0 R 7 0 R] >>");
  object(5,"<< /Subtype /Widget /Rect [10 10 30 30] /FT /Btn /AS /Off /V /Yes >>");
  object(6,"<< /Subtype /Widget /Rect [40 10 60 30] /FT /Btn /AS /Yes /V /Off >>");
  object(7,"<< /FT /Btn /V /Active /Kids [8 0 R] >>");
  object(8,"<< /Subtype /Widget /Rect [70 10 90 30] /Parent 7 0 R /AP << /N << /Active 9 0 R >> >> >>");
  stream(9,"/BBox [0 0 1 1]","1 0 1 rg 0 0 1 1 re f");
  b=render();
  CHECK(ink(&b,14,14,26,26)>10 && !ink(&b,44,14,56,26));
  near_color(&b,80,20,0xff00ff,0);
  near_color(&b,120,25,0x00ff00,0);
  exr_bitmap_free(&b);

  /* Comb cells are based on the full widget width, including when the
     field and MaxLen are inherited. Keep f/i on opposite sides of a rule. */
  page("6 0 R 7 0 R","","","","/AcroForm << /NeedAppearances true /DA (/F 12 Tf 0 g) /Fields [5 0 R 7 0 R] >>");
  object(5,"<< /FT /Tx /Ff 25165824 /MaxLen 4 /V (fifi) /Kids [6 0 R] >>");
  object(6,"<< /Subtype /Widget /Parent 5 0 R /Rect [10 65 130 85] /MK << >> >>");
  object(7,"<< /Subtype /Widget /FT /Tx /Ff 16777216 /MaxLen 4 /Q 2 /V <FEFF03A90041> /Rect [10 25 130 45] /MK << >> >>");
  b=render();
  for(unsigned i=0;i<4;i++) {
    unsigned x=10+i*30;
    CHECK(ink(&b,x+9,65,x+21,85)>8);
    CHECK(!ink(&b,x,65,x+8,85) && !ink(&b,x+22,65,x+30,85));
    CHECK((ink(&b,x+8,25,x+22,45)>8)==(i>=2));
  }
  exr_bitmap_free(&b);
}

static void appearance_colors(void) {
  /* Half-byte colour operands use the page renderer's quantization.
     An InkList may contain a tap or a repeated point, and overlapping runs
     within one highlight must not accumulate alpha twice. */
  page("<< /Subtype /Square /Rect [25 80 45 100] /C [] /IC [0 .6 .8 .1] >>"
       "<< /Subtype /Circle /Rect [75 80 95 100] /C [] /IC [.3] >>"
       "<< /Subtype /Square /Rect [75 105 95 115] /C [] /IC [.3 .7 .5] >>"
       "<< /Subtype /Ink /Rect [0 40 80 70] /InkList [[15 55] [35 55 35 55] [55 55 75 55]] /BS << /W 6 >> /C [1 0 0] >>"
       "<< /Subtype /Highlight /Rect [0 10 190 35] /C [0 1 1] /CA .5 /QuadPoints [5 35 100 35 5 10 100 10 80 35 180 35 80 10 180 10] >>"
       "<< /Subtype /Widget /FT /Tx /Ff 8192 /V (ABCD) /Rect [110 80 195 100] /DA (/Helv 12 Tf 0 g) >>"
       "<< /Subtype /Widget /FT /Tx /V (****) /Rect [110 50 195 70] /DA (/Helv 12 Tf 0 g) >>",
       "0 .6 .8 .1 k 0 80 20 20 re f .3 g 50 80 20 20 re f .3 .7 .5 rg 50 105 20 10 re f","","","");
  exr_bitmap b=render();
  near_color(&b,35,90,pixel(&b,10,90),0);
  near_color(&b,85,90,pixel(&b,60,90),0);
  near_color(&b,85,110,pixel(&b,60,110),0);
  near_color(&b,15,55,0xff0000,0);
  near_color(&b,35,55,0xff0000,0);
  near_color(&b,65,55,0xff0000,0);
  near_color(&b,90,25,pixel(&b,20,25),0);
  near_color(&b,90,25,0x80ffff,1);
  CHECK(ink(&b,113,83,165,97)>10);
  for(unsigned row=0;row<20;row++)
    CHECK(!memcmp(b.pixels+(20+row)*b.stride+4*110,b.pixels+(50+row)*b.stride+4*110,4*85));
  exr_bitmap_free(&b);
}

int main(void) {
  markup();
  geometry();
  labels_and_forms();
  styles_and_flags();
  malformed();
  appearance_colors();
  field_groups();
  shading_geometry();
  tiles();shading_patterns();
  soft_masks();
  calibrated_masks();
  graphics_transfers(); transfer_rows();
  masked_tiles();
  printf("%u PDF synthesis and graphics checks passed\n",checks);
  return 0;
}
