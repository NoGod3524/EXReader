/* SPDX-License-Identifier: MIT */
/* Transparency group color spaces: DeviceGray uses luminance, DeviceRGB
   preserves RGB, and DeviceCMYK blends native inks before ICC conversion. */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "cmyk_reference.h"
#include <math.h>
static unsigned checks; static exr_error error;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
#include "pdf_sample.h"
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
static void group_flags(void) {
  static const char *names[]={"group-k-true.pdf","group-k-false.pdf","group-k-default.pdf","group-k-null.pdf"};
  static const unsigned expected[][3]={{127,127,255},{127,0,128},{127,0,128},{127,0,128}};
  unsigned i,k;
  for(i=0;i<4;i++) {
    exr_bitmap b=render(names[i]);const unsigned char *p=b.pixels+8*b.stride+8*4;
    for(k=0;k<3;k++) CHECK(abs((int)p[k]-(int)expected[i][k])<=1);
    CHECK(p[3]==255);exr_bitmap_free(&b);
  }
}
/* Separate inverse CMS transform: RGB groups convert once when committing into
   the CMYK parent, whereas inherited groups convert every painted source. */
static void inverse_reference(const double rgb[3],double out[4]) {
  unsigned k;
#ifdef EXR_ENABLE_ICC
  mz_ulong size=EXR_DEFAULT_CMYK_PROFILE_SIZE;unsigned char *raw=malloc((size_t)size);
  cmsHPROFILE cmyk,srgb;cmsHTRANSFORM transform;
  CHECK(raw && mz_uncompress(raw,&size,default_cmyk_data,sizeof(default_cmyk_data))==MZ_OK);
  cmyk=cmsOpenProfileFromMem(raw,(cmsUInt32Number)size);srgb=cmsCreate_sRGBProfile();
  transform=cmsCreateTransform(srgb,TYPE_RGB_DBL,cmyk,TYPE_CMYK_DBL,INTENT_RELATIVE_COLORIMETRIC,
    cmsFLAGS_NOOPTIMIZE|cmsFLAGS_NOCACHE|cmsFLAGS_BLACKPOINTCOMPENSATION);
  CHECK(transform);cmsDoTransform(transform,rgb,out,1);
  for(k=0;k<4;k++) out[k]=fmax(0,fmin(1,out[k]/100));
  cmsDeleteTransform(transform);cmsCloseProfile(cmyk);cmsCloseProfile(srgb);free(raw);
#else
  out[3]=1-fmax(rgb[0],fmax(rgb[1],rgb[2]));
  for(k=0;k<3;k++) out[k]=fmax(0,1-rgb[k]-out[3]);
#endif
}
static void mixed_groups(void) {
  static const char *names[]={"mixed-rgb-form.pdf","mixed-rgb-page.pdf","mixed-rgb-appearance.pdf","mixed-rgb-nested.pdf"};
  const double base[4]={.2,.4,.6,.1},gray[3]={170./255,170./255,170./255};
  double source[4],inks[4];unsigned rgb[3],i,k;
  inverse_reference(gray,source);
  for(k=0;k<4;k++) inks[k]=base[k]*(1-192./255)+source[k]*(192./255);
  cmyk_reference(inks,rgb);
  for(i=0;i<4;i++) {
    exr_bitmap b=render(names[i]);const unsigned char *p=b.pixels+8*b.stride+8*4;
    for(k=0;k<3;k++) CHECK(abs((int)p[k]-(int)rgb[k])<=2);
    CHECK(p[3]==255);exr_bitmap_free(&b);
  }
  /* An omitted /CS deliberately stays in CMYK. */
  { double black[4],white[4],a=128./255;exr_bitmap b;const unsigned char *p;
    inverse_reference((const double[3]){0,0,0},black);inverse_reference((const double[3]){1,1,1},white);
    for(k=0;k<4;k++) inks[k]=(base[k]*(1-a)+black[k]*a)*(1-a)+white[k]*a;
    cmyk_reference(inks,rgb);b=render("mixed-rgb-inherit.pdf");p=b.pixels+8*b.stride+8*4;
    for(k=0;k<3;k++) CHECK(abs((int)p[k]-(int)rgb[k])<=2);
    exr_bitmap_free(&b);
  }
  { exr_bitmap b=render("mixed-rgb-gray-parent.pdf");const unsigned char *p=b.pixels+8*b.stride+8*4;
    double linear=pow((170./255+.055)/1.055,2.4);
    double luminance=1.055*pow(.2126+(.7152+.0722)*linear,1/2.4)-.055;
    unsigned gray_byte=(unsigned)floor(luminance*255+.5);
    unsigned expected=(unsigned)floor(gray_byte*(192./255)+255*(1-192./255)+.5);
    for(k=0;k<3;k++) CHECK(abs((int)p[k]-(int)expected)<=1);
    exr_bitmap_free(&b);
  }
}
static void rejected_groups(void) {
  static const char *names[]={"group-k-bad.pdf","mixed-rgb-nonisolated.pdf","mixed-rgb-bad-space.pdf"};
  static const exr_status want[]={EXR_FORMAT,EXR_FORMAT,EXR_UNSUPPORTED};unsigned i;
  for(i=0;i<3;i++) {
    char path[4096];exr_fixed_document *d=NULL;exr_bitmap b={0};
    snprintf(path,sizeof(path),"%s/pdf-color/%s",directory,names[i]);
    OK(exr_fixed_open(path,NULL,&d,&error));
    CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==want[i]);CHECK(!b.pixels);exr_fixed_free(d);
  }
}
static void canvas_boundaries(void) {
  const double base[4]={.2,.4,.6,.1},black[4]={0,0,0,1};unsigned scenario,k;
  exr_path_segment rect[5]={ {.verb=EXR_PATH_MOVE,.points={{0,0}}},
    {.verb=EXR_PATH_LINE,.points={{16,0}}}, {.verb=EXR_PATH_LINE,.points={{16,16}}},
    {.verb=EXR_PATH_LINE,.points={{0,16}}}, {.verb=EXR_PATH_CLOSE} };
  for(scenario=0;scenario<6;scenario++) {
    exr_canvas_config cfg={0};exr_canvas *c=NULL;exr_bitmap b={0};exr_draw_style style=exr_draw_style_defaults();
    double source[4],inks[4],alpha=(scenario==3 ? 128./255 : 192./255)*.625;
    double gray=scenario==3 ? 1 : 170./255;unsigned rgb[3];const unsigned char *p;
    cfg.width=cfg.height=16;cfg.channels=4;cfg.background=0xffffffff;
    OK(exr_canvas_create(&cfg,&c,&error));
    OK(exr_canvas_begin_group(c,1,EXR_BLEND_NORMAL,EXR_GROUP_ISOLATED|EXR_GROUP_CMYK|
      (scenario==2 ? EXR_GROUP_KNOCKOUT : 0),&error));
    OK(exr_canvas_path_cmyk(c,rect,5,NULL,&style,base,base,&error));
    if(scenario==5) {
      char path[4096];exr_fixed_document *d=NULL;exr_draw_sink_ex sink={0};alpha=192./255;
      snprintf(path,sizeof(path),"%s/pdf-color/mixed-rgb-appearance-direct.pdf",directory);
      OK(exr_fixed_open(path,NULL,&d,&error));sink.struct_size=sizeof(sink);
      OK(exr_canvas_get_sink_ex(c,&sink,&error));OK(exr_fixed_draw_ex(d,0,NULL,&sink,NULL,&error));exr_fixed_free(d);
    } else {
      OK(exr_canvas_begin_group(c,.625,scenario==1 ? EXR_BLEND_MULTIPLY : EXR_BLEND_NORMAL,
      EXR_GROUP_ISOLATED|EXR_GROUP_RGB|(scenario==3 ? EXR_GROUP_KNOCKOUT : 0),&error));
      style.fill=0x00000080;OK(exr_canvas_path(c,rect,5,NULL,&style,&error));
      style.fill=0xffffff80;OK(exr_canvas_path(c,rect,5,NULL,&style,&error));
      OK(exr_canvas_end_layer(c,scenario!=4,&error));
    }
    /* Native ink painting after the child checks restoration of the parent. */
    rect[1].points[0].x=rect[2].points[0].x=8;style.fill=0x000000ff;
    OK(exr_canvas_path_cmyk(c,rect,5,NULL,&style,black,black,&error));
    rect[1].points[0].x=rect[2].points[0].x=16;
    OK(exr_canvas_end_layer(c,1,&error));OK(exr_canvas_take(c,&b,&error));exr_canvas_free(c);
    inverse_reference((const double[3]){gray,gray,gray},source);
    for(k=0;k<4;k++) {
      double blend=scenario==1 ? base[k]+source[k]-base[k]*source[k] : source[k];
      inks[k]=scenario==4 ? base[k] : scenario==2 ? source[k] : base[k]*(1-alpha)+blend*alpha;
    }
    cmyk_reference(inks,rgb);p=b.pixels+8*b.stride+12*4;
    for(k=0;k<3;k++) {
      double expected=scenario==2 ? rgb[k]*alpha+255*(1-alpha) : rgb[k];
      CHECK(abs((int)p[k]-(int)floor(expected+.5))<=2);
    }
    CHECK(p[3]==255);cmyk_reference(black,rgb);p=b.pixels+8*b.stride+4*4;
    for(k=0;k<3;k++) CHECK(abs((int)p[k]-(int)rgb[k])<=1);
    exr_bitmap_free(&b);
  }
  for(scenario=0;scenario<2;scenario++) {
    exr_canvas_config cfg={0};exr_canvas *c=NULL;cfg.width=cfg.height=1;
    OK(exr_canvas_create(&cfg,&c,&error));
    OK(exr_canvas_begin_group(c,1,EXR_BLEND_NORMAL,EXR_GROUP_ISOLATED|EXR_GROUP_CMYK,&error));
    CHECK(exr_canvas_begin_group(c,1,EXR_BLEND_NORMAL,EXR_GROUP_RGB|
      (scenario ? EXR_GROUP_CMYK : 0),&error)==(scenario ? EXR_ARGUMENT : EXR_UNSUPPORTED));
    /* Failure unwinds the existing group and does not publish partial pixels. */
    CHECK(exr_canvas_end_layer(c,0,&error)!=EXR_OK);CHECK(!exr_canvas_bitmap(c));exr_canvas_free(c);
  }
}
/* A varied reference row repeats the four backdrops above it. Compare
   against those flat rows after the same translucent inks are applied.
   The last row changes ink only at the right edge. */
static void repeated_ink_rows(void) {
  static const unsigned char bg[4][4]={{241,220,210,255},{44,91,123,95},{44,91,123,222},{0,0,0,0}};
  const double rich[4]={.75,.6,.4,.8},white[4]={0},black[4]={0,0,0,1};
  for(unsigned trial=0;trial<3;trial++) {
    exr_path_segment box[5]={{.verb=EXR_PATH_MOVE,.points={{0,0}}},
      {.verb=EXR_PATH_LINE,.points={{19,0}}},{.verb=EXR_PATH_LINE,.points={{19,6}}},
      {.verb=EXR_PATH_LINE,.points={{0,6}}},{.verb=EXR_PATH_CLOSE}};
    exr_canvas_config cfg={0};exr_canvas *c=NULL;exr_draw_style style=exr_draw_style_defaults();
    cfg.width=19;cfg.height=6;cfg.channels=4;
    OK(exr_canvas_create(&cfg,&c,&error));
    const exr_bitmap *b=exr_canvas_bitmap(c);CHECK(b);
    for(unsigned y=0;y<6;y++) for(unsigned x=0;x<19;x++)
      memcpy(b->pixels+y*b->stride+x*4,bg[y<4 ? y : y==4 ? x%4 : 2],4);
    if(trial==2) {
      box[1].points[0].x=box[2].points[0].x=18.5;
      OK(exr_canvas_clip(c,box,5,NULL,EXR_FILL_NONZERO,&error));
      box[1].points[0].x=box[2].points[0].x=19;
    }
    OK(exr_canvas_begin_group(c,.625,trial==1 ? EXR_BLEND_MULTIPLY : EXR_BLEND_NORMAL,
      EXR_GROUP_ISOLATED|EXR_GROUP_CMYK,&error));
    style.fill=0x00000080;OK(exr_canvas_path_cmyk(c,box,5,NULL,&style,rich,rich,&error));
    style.fill=0xffffff80;OK(exr_canvas_path_cmyk(c,box,5,NULL,&style,white,white,&error));
    box[0].points[0].x=box[3].points[0].x=18;box[0].points[0].y=box[1].points[0].y=4;
    style.fill=0x000000ff;OK(exr_canvas_path_cmyk(c,box,5,NULL,&style,black,black,&error));
    OK(exr_canvas_end_layer(c,1,&error));b=exr_canvas_bitmap(c);CHECK(b);
    const unsigned char *mixed=b->pixels+4*b->stride,*edge=mixed+b->stride;
    for(unsigned x=0;x<18;x++) {
      for(unsigned y=0;y<4;y++) CHECK(!memcmp(b->pixels+y*b->stride+4*x,mixed+4*y,4));
      CHECK(!memcmp(mixed+4*x,mixed+4*(x%4),4));
      CHECK(!memcmp(edge+4*x,mixed+4*2,4));
    }
    CHECK(!memcmp(edge+4*18,mixed+4*18,4));
    CHECK(memcmp(edge+4*18,edge+4*17,4));
    if(trial==2) CHECK(memcmp(b->pixels+4*18,b->pixels+4*17,4));
    exr_canvas_free(c);
  }
}
static int keep_painting(void *context) { (void)context;return 0; }
static void repeated_ink_planes(void) {
  /* Compare private page rendering with the row-by-row path used when
     a caller requests cancellation checks. Start with fractional-width
     vertical strips, then make the rows diverge in different ways. */
  static const char *tail[]={"","1 0 0 0 k 3 2 11 8 re f","0 1 0 0 k 1 1 m 15 7 l 4 11 l h f",
    "1 0 0 0 k 0 1 0 0 K 3 2 10 8 re B","/Child Do","","/Child Do"};
  for(unsigned i=0;i<sizeof(tail)/sizeof(tail[0]);i++) {
    char pdf[4096],paint[384];size_t used=0,offset[7],xref;
    const char *page=i==5 ? "1.125 .75 13.75 14.25 re W n /F Do" : "/F Do";
    const char *child="0 1 0 0 k 0 2 16 8 re f";
    int count=snprintf(paint,sizeof(paint),"/A gs 1 1 0 1 k .25 0 10.5 16 re f 0 0 0 0 k 3.5 0 12.5 16 re f %s",tail[i]);
    CHECK(count>0 && (size_t)count<sizeof(paint));
#define PUT(...) do { int n=snprintf(pdf+used,sizeof(pdf)-used,__VA_ARGS__); \
    CHECK(n>0 && (size_t)n<sizeof(pdf)-used);used+=(size_t)n; } while(0)
    PUT("%%PDF-1.7\n");
    offset[1]=used;PUT("1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    offset[2]=used;PUT("2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] >>\nendobj\n");
    offset[3]=used;PUT("3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 16 16] /Contents 4 0 R "
      "/Resources << /XObject << /F 5 0 R >> >> >>\nendobj\n");
    offset[4]=used;PUT("4 0 obj\n<< /Length %zu >>\nstream\n%s\nendstream\nendobj\n",strlen(page),page);
    offset[5]=used;PUT("5 0 obj\n<< /Type /XObject /Subtype /Form /BBox [0 0 16 16] "
      "/Group << /S /Transparency /I true /CS /DeviceCMYK /K %s >> /Resources << /ExtGState << /A << /ca .5 >> >> "
      "/XObject << /Child 6 0 R >> >> /Length %zu >>\nstream\n%s\nendstream\nendobj\n",i==6?"true":"false",strlen(paint),paint);
    offset[6]=used;PUT("6 0 obj\n<< /Type /XObject /Subtype /Form /BBox [0 0 16 16] "
      "/Group << /S /Transparency /I %s /CS /DeviceCMYK >> /Length %zu >>\nstream\n%s\nendstream\nendobj\n",
      i==6?"true":"false",strlen(child),child);
    xref=used;PUT("xref\n0 7\n0000000000 65535 f \n");
    for(unsigned j=1;j<=6;j++) PUT("%010zu 00000 n \n",offset[j]);
    PUT("trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",xref);
#undef PUT
    exr_fixed_document *d=NULL;exr_fixed_render_options options={0};exr_bitmap a={0},b={0};
    OK(exr_fixed_open_memory(EXR_PDF,pdf,used,NULL,&d,&error));options.channels=4;
    OK(exr_fixed_render_ex(d,0,2,&options,&a,&error));
    options.control.cancelled=keep_painting;
    OK(exr_fixed_render_ex(d,0,2,&options,&b,&error));
    CHECK(a.width==32 && a.height==32 && b.width==a.width && b.height==a.height);
    CHECK(a.pixels[16*a.stride+16*4+3]>0);
    for(unsigned y=0;y<a.height;y++) CHECK(!memcmp(a.pixels+y*a.stride,b.pixels+y*b.stride,a.width*4));
    exr_bitmap_free(&a);exr_bitmap_free(&b);
    if(!i) {
      options.control.cancelled=NULL;options.layer_budget=32*32*28-1;
      CHECK(exr_fixed_render_ex(d,0,2,&options,&a,&error)==EXR_LIMIT && !a.pixels);
      options.layer_budget=0;options.work_budget=32*32*30;
      CHECK(exr_fixed_render_ex(d,0,2,&options,&a,&error)==EXR_LIMIT && !a.pixels);
    }
    exr_fixed_free(d);
  }
}
static int cancel_ink_axis(void *context) { return ++*(unsigned *)context>=520; }
static void axial_ink_rows(void) {
  /* The public canvas maintains a live RGB preview and always composites
     each CMYK pixel. Compare both private paths, including requests that
     disable rectangle sharing. The second scene changes just the last
     backdrop column for a few rows. */
  static const struct { const char *before,*axis,*extend,*blend; } scenes[]={
    {"","0 0 31 0","false false","Normal"},
    {"0 0 0 1 k 30 3 1 4 re f","0 0 31 0","false false","Multiply"},
    {"2 1 25 8 re W n","25.25 0 3.5 0","false true","Screen"},
    {"2.5 .5 24.25 9.25 re W n","2 0 24 0","false false","Multiply"},
    {"1 0 .25 1 -1 0 cm","0 0 31 0","false false","Normal"},
    {"","0 0 31 6","false false","Normal"},
    {"","0 0 4 0","false true","Normal"},
    {"/Mask gs","0 0 31 0","false false","Normal"}
  };
  const double view[6]={1,0,0,-1,0,11};
  for(unsigned i=0;i<sizeof(scenes)/sizeof(*scenes);i++) {
    char dict[512],paint[256];
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Pages 2 0 R >>");
    sample_object(2,"<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
    sample_object(3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 31 11] /Contents 4 0 R "
                    "/Resources << /XObject << /F 5 0 R >> >> >>");
    sample_stream(4,"","/F Do");
    snprintf(dict,sizeof(dict),"/Type /XObject /Subtype /Form /BBox [0 0 31 11] "
      "/Group << /S /Transparency /I true /CS /DeviceCMYK >> /Resources << /Shading << /S 6 0 R >> "
      "/ExtGState << /A << /ca .625 /BM /%s >> /Mask << /SMask << /S /Alpha /G 7 0 R >> >> >> >>",scenes[i].blend);
    snprintf(paint,sizeof(paint),".2 .4 .6 .1 k 0 0 19 11 re f .7 .1 .4 0 k 6 0 6 11 re f /A gs %s /S sh",scenes[i].before);
    sample_stream(5,dict,paint);
    snprintf(dict,sizeof(dict),"<< /ShadingType 2 /ColorSpace /DeviceCMYK /Coords [%s] /Extend [%s] "
      "/Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0 0] /C1 [0 .5 .2 .7] /N 1 >> >>",
      scenes[i].axis,scenes[i].extend);
    sample_object(6,dict);
    sample_stream(7,"/Type /XObject /Subtype /Form /BBox [0 0 31 11] /Resources << >> "
      "/Group << /S /Transparency /I true /CS /DeviceGray >>","1 g 0 0 31 4 re f");
    sample_end();
    exr_fixed_document *doc=NULL;
    exr_canvas_config cfg={0};exr_canvas *canvas=NULL;exr_draw_sink_ex sink={0};
    cfg.width=31;cfg.height=11;cfg.channels=4;sink.struct_size=sizeof(sink);
    OK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
    OK(exr_canvas_create(&cfg,&canvas,&error));
    OK(exr_canvas_get_sink_ex(canvas,&sink,&error));
    OK(exr_fixed_draw_ex(doc,0,view,&sink,NULL,&error));
    const exr_bitmap *ref=exr_canvas_bitmap(canvas);
    CHECK(ref && ref->width==31 && ref->height==11);
    if(!i) CHECK(ref->pixels[30*4+3] && memcmp(ref->pixels+20*4,ref->pixels+30*4,4));
    if(i==1) CHECK(memcmp(ref->pixels+30*4,ref->pixels+5*ref->stride+30*4,4));
    exr_fixed_render_options opts={0};exr_bitmap b={0};opts.channels=4;
    if(!i) {
      unsigned calls=0;
      opts.control.cancelled=cancel_ink_axis;opts.control.context=&calls;
      CHECK(exr_fixed_render_ex(doc,0,1,&opts,&b,&error)==EXR_CANCELLED && !b.pixels);
      opts.control=(exr_control){0};opts.work_budget=31*11*30;
      CHECK(exr_fixed_render_ex(doc,0,1,&opts,&b,&error)==EXR_LIMIT && !b.pixels);
      opts.work_budget=0;
    }
    for(unsigned controlled=0;controlled<2;controlled++) {
      opts.control.cancelled=controlled ? keep_painting : NULL;
      OK(exr_fixed_render_ex(doc,0,1,&opts,&b,&error));
      CHECK(b.width==31 && b.height==11);
      for(unsigned y=0;y<11;y++) CHECK(!memcmp(b.pixels+y*b.stride,ref->pixels+y*ref->stride,31*4));
      exr_bitmap_free(&b);
    }
    if(!i) {
      OK(exr_fixed_render_tile(doc,0,1,3,2,19,6,&opts,&b,&error));
      CHECK(b.width==19 && b.height==6);
      for(unsigned y=0;y<6;y++) CHECK(!memcmp(b.pixels+y*b.stride,ref->pixels+(y+2)*ref->stride+3*4,19*4));
      exr_bitmap_free(&b);
    }
    exr_canvas_free(canvas);exr_fixed_free(doc);
  }
}
/* Images and isolated children over an ink plane whose rows agree, and
   over one whose rows do not. A cancellation callback disables sharing. */
static void shared_ink_children(void) {
  static const char *paint[]={
    "/A gs q 23 0 0 11 0 0 cm /I Do Q","/M gs q 23 0 0 11 0 0 cm /I Do Q","/S gs q 23 0 0 11 0 0 cm /J Do Q",
    "q 23 0 0 6 0 0 cm /I Do Q","q 20 0 0 11 2 0 cm /I Do Q","q 23 2 -2 11 0 0 cm /I Do Q",
    "q 23 0 0 11 0 0 cm /K Do Q","q 0 2 23 5 re W n 23 0 0 11 0 0 cm /I Do Q",
    "/A gs /R Do","/M gs /R Do","/V Do","/A gs /C Do","/S gs /C Do","/D Do","/N Do",
    "/Soft gs /R Do","/Soft gs q 23 0 0 11 0 0 cm /I Do Q","3 1 9 4 re W n /R Do","/E Do"
  };
  static const char *before[]={"0 0 23 11 re f","2.5 0 17.25 11 re f","0 0 23 11 re f 1 0 0 0 k 5 3 4 2 re f",""};
  const char *isolated="/Type /XObject /Subtype /Form /BBox [0 0 23 11] /Group << /S /Transparency /I true /CS /%s >> "
    "/Resources << /ExtGState << /A << /ca .5 >> >> /XObject << /R 7 0 R >> >>";
  const char *pixel="/Type /XObject /Subtype /Image /Width 1 /BitsPerComponent 8";
  for(unsigned i=0;i<sizeof(paint)/sizeof(*paint);i++) for(unsigned j=0;j<4;j++) {
    char ops[256],dict[512];
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Pages 2 0 R >>");
    sample_object(2,"<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
    sample_object(3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 23 11] /Contents 4 0 R "
      "/Resources << /XObject << /F 5 0 R >> >> >>");
    sample_stream(4,"","/F Do");
    snprintf(ops,sizeof(ops),".2 .4 .6 .1 k %s %s",before[j],paint[i]);
    sample_stream(5,"/Type /XObject /Subtype /Form /BBox [0 0 23 11] /Group << /S /Transparency /I true /CS /DeviceCMYK >> "
      "/Resources << /ExtGState << /A << /ca .5 >> /M << /ca .7 /BM /Multiply >> /S << /ca .4 /BM /Screen >> "
      "/Soft << /SMask << /S /Alpha /G 13 0 R >> >> >> /XObject << /I 6 0 R /J 14 0 R /K 15 0 R "
      "/R 7 0 R /V 8 0 R /C 9 0 R /D 10 0 R /N 11 0 R /E 12 0 R >> >>",ops);
    snprintf(dict,sizeof(dict),"%s /Height 1 /ColorSpace /DeviceCMYK",pixel);
    sample_stream(6,dict,"xPZ#");
    snprintf(dict,sizeof(dict),isolated,"DeviceRGB");
    sample_stream(7,dict,"/A gs 1 0 0 rg 0 0 23 11 re f 0 .5 1 rg 7 0 9 11 re f");
    sample_stream(8,dict,"1 0 0 rg 0 0 23 11 re f 0 0 1 rg 4 5 6 3 re f");
    snprintf(dict,sizeof(dict),isolated,"DeviceCMYK");
    sample_stream(9,dict,"/A gs 1 0 0 0 k 0 0 23 11 re f 0 1 0 0 k 7 0 9.5 11 re f");
    sample_stream(10,dict,"0 1 0 0 k 0 0 23 11 re f /R Do 0 0 0 1 k 1 1 3 3 re f");
    /* Nonisolated: the parent plane is this child's backdrop. */
    sample_stream(11,"/Type /XObject /Subtype /Form /BBox [0 0 23 11] /Group << /S /Transparency /CS /DeviceCMYK >>",
      "0 0 1 0 k 3 2 12 6 re f");
    sample_stream(12,dict,"");
    sample_stream(13,"/Type /XObject /Subtype /Form /BBox [0 0 23 11] /Resources << >> "
      "/Group << /S /Transparency /I true /CS /DeviceGray >>","1 g 0 0 23 4 re f");
    snprintf(dict,sizeof(dict),"%s /Height 1 /ColorSpace /DeviceCMYK /SMask 16 0 R",pixel);
    sample_stream(14,dict,"xPZ#");
    snprintf(dict,sizeof(dict),"%s /Height 2 /ColorSpace /DeviceCMYK",pixel);
    sample_stream(15,dict,"xPZ#Zx#P");
    snprintf(dict,sizeof(dict),"%s /Height 1 /ColorSpace /DeviceGray",pixel);
    sample_stream(16,dict,"x");
    sample_end();
    exr_fixed_document *d=NULL;exr_fixed_render_options opts={0};exr_bitmap a={0},b={0};
    OK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&d,&error));opts.channels=4;
    for(unsigned scale=1;scale<=2;scale++) {
      opts.control.cancelled=NULL;OK(exr_fixed_render_ex(d,0,scale,&opts,&a,&error));
      opts.control.cancelled=keep_painting;OK(exr_fixed_render_ex(d,0,scale,&opts,&b,&error));
      CHECK(a.width==23*scale && a.height==11*scale && b.width==a.width && b.height==a.height);
      CHECK(a.pixels[5*a.stride+5*4+3]>0 || j==3);
      for(unsigned y=0;y<a.height;y++) CHECK(!memcmp(a.pixels+y*a.stride,b.pixels+y*b.stride,a.width*4));
      exr_bitmap_free(&a);exr_bitmap_free(&b);
    }
    /* A shared row still pays for the whole plane. */
    opts.control.cancelled=NULL;opts.work_budget=23*11*80;
    if(!j) CHECK(exr_fixed_render_ex(d,0,1,&opts,&a,&error)==EXR_LIMIT && !a.pixels);
    exr_fixed_free(d);
  }
}
/* Each column of a striped child must match a child painted in that
   column's colour alone. Runs and remembered grays may not leak across. */
static void gray_parent_runs(void) {
  static const char *ink[]={"/A gs 1 0 0 rg","/B gs 0 0 0 rg","/A gs 0 0 1 rg","/A gs 1 1 1 rg","/B gs .1 .9 .6 rg","/A gs .1 .9 .6 rg"};
  enum { N=sizeof(ink)/sizeof(*ink),W=4*N };
  exr_bitmap first={0};
  for(unsigned pass=0;pass<=N;pass++) {
    char ops[2048];size_t used=0;
    for(unsigned x=0;x<W;x++) {
      /* Single columns first, then runs of three. */
      unsigned k=pass ? pass-1 : x<N ? x : (x-N)/3;
      used+=(size_t)snprintf(ops+used,sizeof(ops)-used,"%s %u 0 1 6 re f ",ink[k],x);CHECK(used<sizeof(ops));
    }
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Pages 2 0 R >>");
    sample_object(2,"<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
    sample_object(3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 24 6] /Contents 4 0 R /Resources << /XObject << /F 5 0 R >> >> >>");
    sample_stream(4,"",".3 .7 .2 rg 5 0 9 6 re f /F Do");
    sample_stream(5,"/Type /XObject /Subtype /Form /BBox [0 0 24 6] /Group << /S /Transparency /I true /CS /DeviceGray >> "
      "/Resources << /ExtGState << /M << /ca .75 /BM /Multiply >> >> /XObject << /C 6 0 R >> >>",
      ".25 .4 .5 rg 0 3 24 3 re f /M gs /C Do");
    sample_stream(6,"/Type /XObject /Subtype /Form /BBox [0 0 24 6] /Group << /S /Transparency /I true /CS /DeviceRGB >> "
      "/Resources << /ExtGState << /A << /ca .5 >> /B << /ca 1 >> >> >>",ops);
    sample_end();
    exr_fixed_document *d=NULL;exr_fixed_render_options opts={0};exr_bitmap b={0};opts.channels=4;
    OK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&d,&error));
    OK(exr_fixed_render_ex(d,0,1,&opts,&b,&error));exr_fixed_free(d);
    CHECK(b.width==W && b.height==6);
    if(!pass) {
      CHECK(memcmp(b.pixels,b.pixels+4,4));
      first=b;continue;
    }
    for(unsigned x=0;x<W;x++) if((x<N ? x : (x-N)/3)==pass-1)
      for(unsigned y=0;y<6;y++) CHECK(!memcmp(first.pixels+y*first.stride+4*x,b.pixels+y*b.stride+4*x,4));
    exr_bitmap_free(&b);
  }
  exr_bitmap_free(&first);
}
/* The same document pool alternates a dirty plane, full and narrow repeated
   rows, a sparse diagonal pair, an empty clip and a group with no marks.
   A second document renders without row sharing as an independent pool. */
static void recycled_ink_planes(void) {
  const char *paint[]={
    "/A gs 1 1 0 1 k 0 0 23 11 re f 0 1 0 0 k 4 2 9 3 re f",
    "/A gs 1 0 1 0 k 0 0 23 11 re f",
    "0 0 0 1 k 0 0 2 2 re f 21 9 2 2 re f",
    "/A gs 0 1 1 0 k 2 0 17 11 re f",
    "1 1 1 1 re W n 1 0 0 1 k 9 5 1 1 re f",
    "q Q"
  };
  static const unsigned order[]={0,1,2,3,2,1,4,5,3,0};
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R >>");
  sample_object(2,"<< /Type /Pages /Count 6 /Kids [3 0 R 4 0 R 5 0 R 6 0 R 7 0 R 8 0 R] >>");
  for(unsigned i=0;i<6;i++) {
    char page[256];
    snprintf(page,sizeof(page),"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 23 11] /Contents %u 0 R "
      "/Resources << /XObject << /F %u 0 R >> >> >>",9+i,15+i);
    sample_object(3+i,page);
    sample_stream(9+i,"",i==1 ? "0 .25 23 10.25 re W n /F Do" : "/F Do");
    sample_stream(15+i,"/Type /XObject /Subtype /Form /BBox [0 0 23 11] "
      "/Group << /S /Transparency /I true /CS /DeviceCMYK >> "
      "/Resources << /ExtGState << /A << /ca .5 >> >> >>",paint[i]);
  }
  sample_end();
  exr_fixed_document *d=NULL,*ref=NULL;
  OK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&d,&error));
  OK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&ref,&error));
  for(unsigned j=0;j<sizeof(order)/sizeof(*order);j++) {
    unsigned page=order[j];exr_bitmap a={0},b={0};exr_fixed_render_options opts={0};
    opts.channels=4;
    OK(exr_fixed_render_ex(d,page,1,&opts,&a,&error));
    opts.control.cancelled=keep_painting;
    OK(exr_fixed_render_ex(ref,page,1,&opts,&b,&error));
    CHECK(a.width==23 && b.width==23 && a.height==11 && b.height==11);
    for(unsigned y=0;y<11;y++) CHECK(!memcmp(a.pixels+y*a.stride,b.pixels+y*b.stride,23*4));
    if(page==2 || page>=4) CHECK(!a.pixels[11*4+3] && !a.pixels[5*a.stride+11*4+3]);
    exr_bitmap_free(&a);exr_bitmap_free(&b);
  }
  exr_fixed_free(d);exr_fixed_free(ref);
}
static int cancel_mask(void *context) { (void)context;return 1; }
static void cmyk_soft_masks(void) {
  /* Two translucent ink sources must blend in CMYK before conversion. The
     independent CMS reference makes RGB blending fail this check. */
  const double a=128./255,total=a+a-a*a;
  unsigned rgb[3],scenario,k;
  for(scenario=0;scenario<10;scenario++) {
    char pdf[8192],row[2048];size_t used=0,offset[9],xref;unsigned id;
    exr_fixed_document *document=NULL;exr_bitmap bitmap={0};exr_fixed_render_options options={0};
    const char *paint="/M gs 1 0 0 rg 0 0 16 16 re f";
    const char *mask="/Half gs 1 0 0 0 k 0 0 16 16 re f 0 1 0 0 k 0 0 16 16 re f";
    const char *group_paint=scenario>=6 ? "/Child Do" : mask;
    const char *bc=scenario==2 ? "/BC [0 0 0 0]" : scenario==3 ? "/BC [1 0 0 0]" : scenario==5 ? "/BC [0 0 0]" : "";
    const char *space=scenario==4 ? "[/CalRGB << /WhitePoint [.95047 1 1.08883] >>]" : "/DeviceCMYK";
    const char *box=scenario==9 ? "[0 16 16 0]" : "[0 0 16 16]";
    double coverage=scenario==8 ? 1 : total,expected=coverage;
#define APPEND(text) do { size_t length=strlen(text);CHECK(length<sizeof(pdf)-used);memcpy(pdf+used,text,length);used+=length; } while(0)
    APPEND("%PDF-1.7\n");
    for(id=1;id<=8;id++) {
      offset[id]=used;snprintf(row,sizeof(row),"%u 0 obj\n",id);APPEND(row);
      switch(id) {
        case 1: APPEND("<< /Type /Catalog /Pages 2 0 R >>");break;
        case 2: APPEND("<< /Type /Pages /Count 1 /Kids [3 0 R] >>");break;
        case 3: APPEND("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 16 16] /Contents 4 0 R /Resources << /ExtGState << /M << /SMask 6 0 R >> >> >> >>");break;
        case 4: snprintf(row,sizeof(row),"<< /Length %zu >>\nstream\n%s\nendstream",strlen(paint),paint);APPEND(row);break;
        case 5:
          snprintf(row,sizeof(row),"<< /Type /XObject /Subtype /Form /BBox %s /Group << /S /Transparency /I true /CS %s >> /Resources << /ExtGState << /Half 7 0 R >> /XObject << /Child 8 0 R >> >> /Length %zu >>\nstream\n%s\nendstream",box,space,strlen(group_paint),group_paint);APPEND(row);break;
        case 6: snprintf(row,sizeof(row),"<< /S /%s /G 5 0 R %s >>",scenario ? "Luminosity" : "Alpha",bc);APPEND(row);break;
        case 7: APPEND(scenario==8 ? "<< /ca 1 >>" : "<< /ca .5 >>");break;
        case 8:
          snprintf(row,sizeof(row),"<< /Type /XObject /Subtype /Form /BBox [0 0 16 16] /Group << /S /Transparency /I false /CS /%s >> /Length %zu >>\nstream\n%s\nendstream",scenario==7 ? "DeviceRGB" : "DeviceCMYK",strlen(mask),mask);APPEND(row);break;
      }
      APPEND("\nendobj\n");
    }
    xref=used;APPEND("xref\n0 9\n0000000000 65535 f \n");
    for(id=1;id<=8;id++) { snprintf(row,sizeof(row),"%010zu 00000 n \n",offset[id]);APPEND(row); }
    snprintf(row,sizeof(row),"trailer\n<< /Size 9 /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",xref);APPEND(row);
#undef APPEND
    OK(exr_fixed_open_memory(EXR_PDF,pdf,used,NULL,&document,&error));options.channels=4;
    if(scenario==5 || scenario==7) CHECK(exr_fixed_render(document,0,1,&options,&bitmap,&error)==EXR_FORMAT && !bitmap.pixels);
    else {
      const unsigned char *p;
      OK(exr_fixed_render(document,0,1,&options,&bitmap,&error));p=bitmap.pixels+8*bitmap.stride+8*4;
      if(scenario==4) {
        /* CMYK paint in a CalRGB mask converts before display RGB compositing. */
        unsigned cyan[3],magenta[3];
        const double weight[3]={.3,.59,.11};
        cmyk_reference((const double[4]){1,0,0,0},cyan);
        cmyk_reference((const double[4]){0,1,0,0},magenta);
        expected=0;
        for(k=0;k<3;k++) expected+=weight[k]*(cyan[k]*a*(1-a)+magenta[k]*a)/255;
      } else if(scenario) {
        const double source[4]={scenario==8 ? 0 : a*(1-a)/total,scenario==8 ? 1 : a/total,0,0};
        const double back[4]={scenario==3 ? 1 : 0,0,0,(scenario==1 || scenario>=6) ? 1 : 0};
        double inks[4];
        /* Composite in the declared ink space before the nonlinear CMS. */
        for(k=0;k<4;k++) inks[k]=source[k]*coverage+back[k]*(1-coverage);
        cmyk_reference(inks,rgb);
        expected=(.3*rgb[0]+.59*rgb[1]+.11*rgb[2])/255;
      }
      CHECK(p[0]==255 && p[1]==0 && p[2]==0);
      CHECK(abs((int)p[3]-(int)floor(expected*255+.5))<=2);
      for(k=0;k<4;k++) CHECK(bitmap.pixels[k]==p[k]);
    }
    exr_bitmap_free(&bitmap);
    if(scenario==1) {
      /* The page clip covers the whole canvas, so it allocates no mask and cannot
         exhaust a 1-byte budget; a plain page render must therefore succeed. A clip
         that really allocates is still refused, which native-canvas and
         native-pdf-raster cover with a partial rectangle. */
      options.mask_budget=1;
      CHECK(exr_fixed_render(document,0,1,&options,&bitmap,&error)==EXR_OK && bitmap.pixels);
      exr_bitmap_free(&bitmap);
      options.mask_budget=0;options.control.cancelled=cancel_mask;
      CHECK(exr_fixed_render(document,0,1,&options,&bitmap,&error)==EXR_CANCELLED && !bitmap.pixels);
    }
    exr_fixed_free(document);
  }
}
int main(int argc,char **argv) {
  exr_bitmap page; const unsigned char *p;
  CHECK(argc==2); directory=argv[1];
  group_flags();mixed_groups();rejected_groups();canvas_boundaries();repeated_ink_rows();repeated_ink_planes();recycled_ink_planes();cmyk_soft_masks();
  axial_ink_rows();shared_ink_children();gray_parent_runs();
  page=render("groupgray.pdf");
  p=page.pixels+8*page.stride+8*4;
  CHECK(p[0]==p[1] && p[1]==p[2]);          /* grey, not red */
  CHECK(p[0]>=124 && p[0]<=134);            /* MuPDF renders 129 */
  exr_bitmap_free(&page);
  page=render("grouprgb.pdf");
  p=page.pixels+8*page.stride+8*4;
  CHECK(p[0]==255 && p[1]==0 && p[2]==0);   /* RGB group untouched */
  exr_bitmap_free(&page);
  /* Compare the same inks with an independently constructed ICC transform. */
  page=render("groupcmyk.pdf");
  p=page.pixels+8*page.stride+8*4;
  { unsigned rgb[3],k;cmyk_reference((const double[4]){0,1,1,0},rgb);for(k=0;k<3;k++) CHECK(abs((int)p[k]-(int)rgb[k])<=1); }
  exr_bitmap_free(&page);
  /* Translucent rich black then white, both 50%, blended in DeviceCMYK:
     (1/3,1/3,0,1/3) at alpha 0.75. The blue cast checks the ink-space path. */
  page=render("groupcmyk-blend.pdf");
  p=page.pixels+8*page.stride+8*4;
  { unsigned rgb[3],k;double a=.5,total=a+a-a*a,v=a*(1-a)/total;
    cmyk_reference((const double[4]){v,v,0,v},rgb);for(k=0;k<3;k++) CHECK(abs((int)p[k]-(int)floor(total*rgb[k]+(1-total)*255+.5))<=2); }
  CHECK(p[2]>p[0]+10);
  exr_bitmap_free(&page);
  printf("%u native PDF group colour-space checks passed\n",checks);
  return 0;
}



