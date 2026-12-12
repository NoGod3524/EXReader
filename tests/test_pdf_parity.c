/* SPDX-License-Identifier: MIT */
/* Exercise the public PDF reader without a JS runtime or host fonts. */
#include "exreader.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static exr_error error;
#define CHECK(x) do { if(!(x)) { fprintf(stderr,"line %d: %s (%d, %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)

static exr_fixed_document *make_page(const char *resources,const char *content,const char *form,exr_font *font) {
  char pdf[4096];
  size_t offsets[6],xref,n=0;
  unsigned count=form ? 6 : 5;
  exr_fixed_document *doc=NULL;
  exr_fixed_open_options options={0};
#define ADD(...) do { int len=snprintf(pdf+n,sizeof(pdf)-n,__VA_ARGS__); CHECK(len>0 && (size_t)len<sizeof(pdf)-n); n+=(size_t)len; } while(0)
  ADD("%%PDF-1.7\n");
  offsets[1]=n; ADD("1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n");
  offsets[2]=n; ADD("2 0 obj << /Type /Pages /Count 1 /Kids [3 0 R] >> endobj\n");
  offsets[3]=n; ADD("3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 64 64] "
                    "/Resources << %s >> /Contents 4 0 R >> endobj\n",resources);
  offsets[4]=n; ADD("4 0 obj << /Length %zu >>\nstream\n%s\nendstream\nendobj\n",strlen(content),content);
  if(form) {
    offsets[5]=n; ADD("5 0 obj << /Type /XObject /Subtype /Form /BBox [0 0 64 64] "
                      "/Length %zu >>\nstream\n%s\nendstream\nendobj\n",strlen(form),form);
  }
  xref=n; ADD("xref\n0 %u\n0000000000 65535 f \n",count);
  for(unsigned i=1;i<count;i++) ADD("%010zu 00000 n \n",offsets[i]);
  ADD("trailer << /Root 1 0 R /Size %u >>\nstartxref\n%zu\n%%%%EOF\n",count,xref);
#undef ADD
  options.struct_size=sizeof(options);
  options.fallback_font=font;
  CHECK(exr_fixed_open_memory(EXR_PDF,pdf,n,&options,&doc,&error)==EXR_OK);
  return doc;
}

static exr_fixed_document *open_page(const char *resources,const char *content,exr_font *font) {
  return make_page(resources,content,NULL,font);
}

static exr_fixed_text *snapshot(const char *content,const char *expected) {
  exr_fixed_document *d=open_page("/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica "
                                  "/Encoding /WinAnsiEncoding >> >>",content,NULL);
  exr_fixed_text *t=NULL;
  size_t n;
  CHECK(exr_fixed_load_text(d,0,NULL,&t,&error)==EXR_OK);
  exr_fixed_free(d);
  const char *s=exr_fixed_text_string(t,&n);
  if(n!=strlen(expected) || memcmp(s,expected,n)) {
    fprintf(stderr,"expected [%s], got [%.*s]\n",expected,(int)n,s);
    exit(1);
  }
  return t;
}

static void positioned_text(void) {
  size_t n,start,end;
  exr_text_region *selected=NULL;
  exr_fixed_text *t=snapshot("BT /F 8 Tf 2 54 Td (A) Tj ET BT /F 8 Tf 39 54 Td (B) Tj ET "
                             "BT /F 14 Tf 2 38 Td (C) Tj ET BT /F 6 Tf 3 32 Td (D) Tj ET "
                             "BT /F 8 Tf 2 13 Td (E) Tj ET","A B\nCD\nE");
  const exr_text_region *r=exr_fixed_text_regions(t,&n);
  CHECK(n==5 && r[0].end==1 && r[1].start==2 && r[2].start==4 && r[4].start==7);
  CHECK(exr_fixed_text_select(t,1,2,NULL,&selected,&n,&error)==EXR_OK && !selected && !n);
  CHECK(exr_fixed_text_find(t,"B\nC",3,0,NULL,&start,&end,&error)==EXR_OK && start==2 && end==5);
  CHECK(exr_fixed_text_select(t,start,end,NULL,&selected,&n,&error)==EXR_OK && n==2);
  CHECK(selected[0].start==2 && selected[1].end==5);
  exr_free(selected);
  exr_fixed_text_free(t);

  /* Repositioning in a rotated coordinate system, and a UTF-8 mapping. */
  t=snapshot("BT /F 10 Tf 0 1 -1 0 20 4 Tm (\\351) Tj 0 1 -1 0 20 36 Tm (B) Tj "
             "0 1 -1 0 27 4 Tm (C) Tj ET","\xc3\xa9 B\nC");
  r=exr_fixed_text_regions(t,&n);
  CHECK(n==3 && r[0].end==2 && r[1].start==3 && r[2].start==5);
  exr_fixed_text_free(t);

  /* Keep explicit whitespace, kerning, tracking and text rise intact. */
  exr_fixed_text_free(snapshot("BT /F 9 Tf 1 55 Td (A ) Tj 32 0 Td (B) Tj -32 -14 Td ( C) Tj "
                               "[(D) 30 (E) -300 (F)] TJ 4 Tc (GH) Tj 6 Ts (I) Tj ET",
                               "A B CDE FGHI"));
  exr_fixed_text_free(snapshot("BT /F 10 Tf 80 Tz 1 .25 .1 1 4 8 Tm "
                               "[(A) -100 (B) -150 (C) 30 (D)] TJ ET","AB CD"));
  exr_fixed_text_free(snapshot("BT /F 10 Tf 4 Tc 2 40 Td [(A) 20 (B) -150 (C)] TJ ET","AB C"));
  exr_fixed_text_free(snapshot("BT /F 8 Tf 3 20 Td (A) Tj 12 Ts [30 (B)] TJ "
                               "0 Ts 18 0 Td (C) Tj ET","AB C"));

  /* A nested Form starts with its own pen and leaves the outer one intact. */
  exr_fixed_document *d=make_page("/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> "
                                  "/XObject << /Fm 5 0 R >>",
                                  "BT /F 10 Tf 4 10 Td (A) Tj ET /Fm Do BT /F 10 Tf 32 10 Td (D) Tj ET",
                                  "BT /F 10 Tf 12 41 Td (B) Tj 22 0 Td (C) Tj ET",NULL);
  CHECK(exr_fixed_load_text(d,0,NULL,&t,&error)==EXR_OK);
  const char *s=exr_fixed_text_string(t,&n);
  CHECK(n==6 && !memcmp(s,"AB C D",6));
  exr_fixed_text_free(t);
  exr_fixed_free(d);
}

static unsigned rgb(const exr_bitmap *b,unsigned x,unsigned y) {
  CHECK(x<b->width && y<b->height && b->channels==4);
  const unsigned char *p=b->pixels+y*b->stride+x*4;
  CHECK(p[3]==255);
  return (unsigned)p[0]<<16 | (unsigned)p[1]<<8 | p[2];
}

static void check_tile(exr_fixed_document *d,double scale,const exr_fixed_render_options *options,
                       const exr_bitmap *full,unsigned x,unsigned y,unsigned w,unsigned h) {
  exr_bitmap tile={0};
  CHECK(exr_fixed_render_tile(d,0,scale,x,y,w,h,options,&tile,&error)==EXR_OK);
  CHECK(tile.width==w && tile.height==h && tile.channels==4);
  for(unsigned j=0;j<h;j++)
    CHECK(!memcmp(tile.pixels+tile.stride*j,full->pixels+full->stride*(j+y)+x*4,4*w));
  exr_bitmap_free(&tile);
}

static void blend_modes(void) {
  /* Opaque backdrop (51,102,204), source (178,230,26). Quantize the
     operands before blending. Several modes amplify a one-byte input error. */
  static const struct { const char *name; unsigned r,g,b; } modes[]={
    {"Normal",178,230,26},{"Multiply",36,92,21},{"Screen",193,240,209},{"Overlay",71,184,163},
    {"Darken",51,102,26},{"Lighten",178,230,204},{"ColorDodge",169,255,227},{"ColorBurn",0,85,0},
    {"HardLight",132,225,42},{"SoftLight",76,150,172},{"Difference",127,128,178},{"Exclusion",157,148,188},
    {"Hue",90,120,0},{"Saturation",35,103,239},{"Color",90,120,0},{"Luminosity",164,194,255}
  };
  for(unsigned i=0;i<sizeof(modes)/sizeof(*modes);i++) {
    char resources[96];
    exr_bitmap b={0};
    snprintf(resources,sizeof(resources),"/ExtGState << /B << /BM /%s >> >>",modes[i].name);
    exr_fixed_document *d=open_page(resources,".2 .4 .8 rg 0 0 64 64 re f /B gs .7 .9 .1 rg 8 8 48 48 re f",NULL);
    CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==EXR_OK);
    CHECK(rgb(&b,1,1)==0x3366cc);
    unsigned expected=modes[i].r<<16 | modes[i].g<<8 | modes[i].b;
    if(rgb(&b,32,32)!=expected) fprintf(stderr,"%s: %06x != %06x\n",modes[i].name,rgb(&b,32,32),expected);
    CHECK(rgb(&b,32,32)==expected);
    exr_bitmap_free(&b);
    exr_fixed_free(d);
  }
  exr_fixed_document *d=open_page("",".3 .5 .7 rg 0 0 64 64 re f .3 G 4 w 0 32 m 64 32 l S "
                                    ".2999 .3001 .6999 rg 8 8 8 8 re f",NULL);
  exr_bitmap b={0};
  CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==EXR_OK);
  CHECK(rgb(&b,1,1)==0x4c80b2 && rgb(&b,32,32)==0x4c4c4c && rgb(&b,12,52)==0x4c4db2);
  exr_bitmap_free(&b);
  exr_fixed_free(d);
  /* Exercise low products, the midpoint and both Exclusion identities. */
  d=open_page("/ExtGState << /B << /BM /Exclusion >> >>",
              ".004 .502 .996 rg 0 0 64 64 re f /B gs 0 0 16 64 re f "
              "0 g 16 0 16 64 re f 1 g 32 0 16 64 re f",NULL);
  CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==EXR_OK);
  CHECK(rgb(&b,8,32)==0x008002 && rgb(&b,24,32)==0x0180fe);
  CHECK(rgb(&b,40,32)==0xfe7f01 && rgb(&b,56,32)==0x0180fe);
  exr_bitmap_free(&b);
  exr_fixed_free(d);
}

static exr_status inspect_stroke(void *context,const exr_path_segment *segments,size_t count,
                                 const double transform[6],const exr_draw_style *style,exr_error *e) {
  unsigned *calls=context;
  (void)segments; (void)count; (void)transform; (void)e;
  CHECK(style->line.width==.25);
  (*calls)++;
  return EXR_OK;
}

static void thin_strokes(void) {
  exr_fixed_document *d=open_page("",".25 w 4 40.5 m 40 40.5 l S "
                                    "q 0 2 -2 0 55.5 0 cm 4 0 m 24 0 l S Q",NULL);
  exr_bitmap b={0};
  unsigned calls=0;
  exr_draw_sink sink={0};
  sink.context=&calls; sink.path=inspect_stroke;
  CHECK(exr_fixed_draw(d,0,NULL,&sink,NULL,&error)==EXR_OK && calls==2);
  CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==EXR_OK);
  CHECK(rgb(&b,24,23)==0 && rgb(&b,24,22)==0xffffff && rgb(&b,24,24)==0xffffff);
  CHECK(rgb(&b,55,31)==0 && rgb(&b,54,31)==0xffffff && rgb(&b,56,31)==0xffffff);
  exr_bitmap_free(&b);
  CHECK(exr_fixed_render(d,0,8,NULL,&b,&error)==EXR_OK);
  CHECK(rgb(&b,192,187)==0 && rgb(&b,192,188)==0 && rgb(&b,192,189)==0xffffff);
  exr_bitmap_free(&b);
  exr_fixed_free(d);

  /* Fractional coverage, reversed and transposed segments, a clip and
     each possible end cap. The clip crosses both edges of a tile. */
  d=open_page("","0 w 8 60 m 40 44 l S 40 20 m 8 36 l S 44 56 m 60 24 l S "
                 "q 12 0 22 64 re W n -5 39.5 m 71 39.5 l S Q "
                 "8 11.5 m 25 11.5 l S 1 J 8 7.5 m 25 7.5 l S 2 J 8 3.5 m 25 3.5 l S",NULL);
  CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==EXR_OK);
  CHECK(rgb(&b,16,7)==0xc0c0c0 && rgb(&b,16,8)==0x3f3f3f);
  for(unsigned y=3;y<=20;y++) for(unsigned x=8;x<40;x++) {
    CHECK(rgb(&b,x,y)==rgb(&b,x,y+24));
    CHECK(rgb(&b,x,y)==rgb(&b,y+40,x));
  }
  CHECK(rgb(&b,11,24)==0xffffff && !rgb(&b,12,24) && !rgb(&b,33,24) && rgb(&b,34,24)==0xffffff);
  CHECK(rgb(&b,7,52)==0xffffff && rgb(&b,7,56)<0xffffff);
  CHECK(rgb(&b,7,56)>rgb(&b,7,60) && rgb(&b,7,60)>0);
  check_tile(d,1,NULL,&b,5,7,49,54);
  check_tile(d,1,NULL,&b,17,9,28,36);
  exr_bitmap_free(&b);
  exr_fixed_free(d);

  /* Repeated coverage over the same opaque color must stay constant. */
  d=open_page("",".2 .4 .8 rg 0 0 64 64 re f .2 .4 .8 RG .1 w "
                 "4 56 m 25 40 l 47 48 l S 4 56 m 25 40 l 47 48 l S",NULL);
  CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==EXR_OK);
  for(unsigned y=0;y<64;y++) for(unsigned x=0;x<64;x++) CHECK(rgb(&b,x,y)==0x3366cc);
  exr_bitmap_free(&b);
  exr_fixed_free(d);
}

static void gradient(int vertical) {
  char resources[320];
  snprintf(resources,sizeof(resources),
           "/Shading << /S << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [%s] "
           "/Function << /FunctionType 2 /Domain [0 1] /C0 [0 0 0] /C1 [1 1 1] /N 1 >> >> >>",
           vertical ? "0 64 0 0" : "0 0 64 0");
  exr_fixed_document *d=open_page(resources,"/S sh",NULL);
  exr_bitmap full={0};
  CHECK(exr_fixed_render(d,0,8,NULL,&full,&error)==EXR_OK);
  /* Quantization should preserve the mean of a shallow ramp. Each code
     stays within one level of its pixel-centre value, with neutral greys. */
  double sum=0;
  unsigned changes=0;
  for(unsigned i=0;i<full.width;i++) {
    double ideal=(i+.5)*255/full.width;
    unsigned total=0,first=0;
    for(unsigned j=0;j<8;j++) {
      unsigned v=vertical ? rgb(&full,j,i) : rgb(&full,i,j);
      CHECK(v==(v&255)*0x010101 && fabs((v&255)-ideal)<1);
      if(!j) first=v;
      else if(v!=first) changes++;
      total+=v&255;
    }
    sum+=fabs(total/8.-ideal);
  }
  CHECK(changes>0 && sum/full.width<1./6);
  check_tile(d,8,NULL,&full,19,27,41,37);
  exr_bitmap_free(&full);
  exr_fixed_free(d);
}

static exr_font_input test_face(const char *path,unsigned char *data,size_t capacity) {
  FILE *f=fopen(path,"rb");
  CHECK(f);
  size_t n=fread(data,1,capacity,f);
  CHECK(n && feof(f) && !ferror(f));
  fclose(f);
  return (exr_font_input){data,n,0};
}

static void fallback_styles(const char *primary,const char *fallback) {
  /* The regular test face maps A to a rectangle. Reuse its font program
     across different PDF font dictionaries in one paint operation. */
  unsigned char data[65536],other[65536];
  exr_font_input inputs[]={test_face(primary,data,sizeof(data)),test_face(fallback,other,sizeof(other))};
  exr_font *font=NULL;
  CHECK(exr_font_create_glyphs(inputs,1,&font,&error)==EXR_OK);
  exr_fixed_document *d=open_page(
    "/Font << /R << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> "
    "/B << /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >> "
    "/I << /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Oblique >> >>",
    "BT 4 36 Td /R 20 Tf (A) Tj 20 0 Td /B 20 Tf (A) Tj 20 0 Td /I 20 Tf (A) Tj "
    "-40 -24 Td /R 20 Tf (A) Tj ET",font);
  exr_bitmap b={0};
  CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==EXR_OK);
  unsigned regular=0,bold=0;
  for(unsigned y=10;y<32;y++) for(unsigned x=0;x<20;x++) {
    regular+=255-(rgb(&b,x,y)&255);
    bold+=255-(rgb(&b,x+20,y)&255);
    CHECK(rgb(&b,x,y)==rgb(&b,x,y+24));
  }
  CHECK(regular && bold>regular);
  CHECK(rgb(&b,45,16)==0xffffff && rgb(&b,45,27)!=0xffffff);
  CHECK(rgb(&b,54,16)!=0xffffff && rgb(&b,54,27)==0xffffff);
  check_tile(d,1,NULL,&b,9,15,43,31);
  exr_bitmap_free(&b);
  exr_fixed_free(d);

  /* The requested advance is 6px on the left and 16px on the right.
     Fit the 10px substitute only when it would crowd the next letter. */
  d=open_page("/Font << /N << /Type /Font /Subtype /Type1 /BaseFont /Helvetica "
              "/FirstChar 65 /LastChar 65 /Widths [300] >> "
              "/W << /Type /Font /Subtype /Type1 /BaseFont /Helvetica "
              "/FirstChar 65 /LastChar 65 /Widths [800] >> >>",
              "BT /N 20 Tf 3 19 Td (AA) Tj /W 20 Tf 32 0 Td (AA) Tj ET",font);
  CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==EXR_OK);
  CHECK(!rgb(&b,11,36) && rgb(&b,15,36)==0xffffff);
  CHECK(!rgb(&b,41,36) && rgb(&b,45,36)==0xffffff && !rgb(&b,55,36));
  exr_fixed_text *t=NULL;
  size_t count;
  CHECK(exr_fixed_load_text(d,0,NULL,&t,&error)==EXR_OK);
  const exr_text_region *r=exr_fixed_text_regions(t,&count);
  CHECK(count==4 && r[0].quad[0]==3 && r[1].quad[0]==9 && r[2].quad[0]==35 && r[3].quad[0]==51);
  exr_fixed_text_free(t);
  exr_bitmap_free(&b);
  exr_fixed_free(d);

  /* Two placements in the same quarter-pixel phase, plus a clipped copy.
     Preserve the geometric edge alpha on transparent exports. */
  d=open_page("/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>",
              "BT /F 20 Tf 4.25 36.33 Td (A) Tj .04 -24.33 Td (A) Tj ET "
              "q 28 0 36 64 re W n BT /F 20 Tf 24.25 36.33 Td (A) Tj ET Q",font);
  exr_font_free(font);
  exr_fixed_render_options options={0};
  exr_bitmap transparent={0};
  options.work_budget=1;
  CHECK(exr_fixed_render_ex(d,0,1,&options,&b,&error)==EXR_LIMIT && !b.pixels);
  options.work_budget=0;
  CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==EXR_OK);
  CHECK(exr_fixed_render_ex(d,0,1,&options,&transparent,&error)==EXR_OK);
  unsigned edges=0;
  for(unsigned y=10;y<32;y++) for(unsigned x=0;x<20;x++) {
    unsigned a=transparent.pixels[y*transparent.stride+4*x+3];
    CHECK(rgb(&b,x,y)==rgb(&b,x,y+24));
    CHECK(rgb(&b,x+20,y)==(x<8 ? 0xffffff : rgb(&b,x,y)));
    if(a && a<255) {
      CHECK((rgb(&b,x,y)&255)>255-a);
      edges++;
    }
  }
  CHECK(edges>0);
  check_tile(d,1,NULL,&b,7,11,24,39);
  check_tile(d,1,&options,&transparent,8,13,25,42);
  exr_bitmap_free(&transparent);
  exr_bitmap_free(&b);
  exr_fixed_free(d);

  /* Both fallback faces are regular. Prefer the requested family before
     applying the missing style. The second face has a much wider A. */
  CHECK(exr_font_create_glyphs(inputs,2,&font,&error)==EXR_OK);
  d=open_page("/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+EXRTestFallback-Bold "
              "/Encoding /WinAnsiEncoding /FirstChar 65 /LastChar 65 /Widths [950] >> "
              "/P << /Type /Font /Subtype /Type1 /BaseFont /EXR#20Test#20Primary,Bold "
              "/Encoding /WinAnsiEncoding /FirstChar 65 /LastChar 65 /Widths [550] >> >>",
              "BT /F 20 Tf 3 23 Td (A) Tj /P 20 Tf 32 0 Td (A) Tj ET",font);
  exr_font_free(font);
  CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==EXR_OK);
  CHECK(rgb(&b,17,33)==0 && rgb(&b,49,33)==0xffffff && rgb(&b,39,33)==0);
  exr_bitmap_free(&b);
  exr_fixed_free(d);
}

int main(int argc,char **argv) {
  CHECK(argc==3);
  positioned_text();
  blend_modes();
  thin_strokes();
  gradient(0);
  gradient(1);
  fallback_styles(argv[1],argv[2]);
  return 0;
}
