/* SPDX-License-Identifier: MIT */
#include "../src/pdf_face_internal.h"
#include "../src/pdf_raster_internal.h"
#include "miniz.h"
#include <stdarg.h>
#include <stdio.h>

static exr_error error;
static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
#define NEAR(a,b) CHECK(fabs((a)-(b))<1e-6)

/* Single-page fixtures with contiguous object numbers. Keep binary streams
   byte-exact and avoid large automatic arrays in the nesting tests. */
static unsigned char pdf[131072];
static size_t used,offsets[80];
static unsigned objects;
static void put(const char *fmt,...) {
  va_list args;
  va_start(args,fmt);
  int n=vsnprintf((char *)pdf+used,sizeof(pdf)-used,fmt,args);
  va_end(args);
  CHECK(n>=0 && (size_t)n<sizeof(pdf)-used);
  used+=(size_t)n;
}
static void object(void) {
  CHECK(++objects<sizeof(offsets)/sizeof(*offsets));
  offsets[objects]=used;
  put("%u 0 obj\n",objects);
}
static void stream(const char *attributes,const void *bytes,size_t size) {
  object();
  put("<< %s /Length %zu >>\nstream\n",attributes,size);
  CHECK(size<sizeof(pdf)-used);
  memcpy(pdf+used,bytes,size); used+=size;
  put("\nendstream\nendobj\n");
}
static void page(unsigned w,unsigned h,const char *resources,const char *content) {
  used=objects=0;
  put("%%PDF-1.7\n");
  object(); put("<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
  object(); put("<< /Type /Pages /Count 1 /Kids [3 0 R] >>\nendobj\n");
  object(); put("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 %u %u] /Resources << %s >> /Contents 4 0 R >>\nendobj\n",w,h,resources);
  stream("",content,strlen(content));
}
static void finish(void) {
  size_t xref=used;
  put("xref\n0 %u\n0000000000 65535 f \n",objects+1);
  for(unsigned i=1;i<=objects;i++) put("%010zu 00000 n \n",offsets[i]);
  put("trailer\n<< /Root 1 0 R /Size %u >>\nstartxref\n%zu\n%%%%EOF\n",objects+1,xref);
}
static exr_fixed_document *open_page(exr_font *font) {
  exr_fixed_open_options options={0};
  exr_fixed_document *d=NULL;
  options.struct_size=sizeof(options); options.fallback_font=font;
  OK(exr_fixed_open_memory(EXR_PDF,pdf,used,&options,&d,&error));
  return d;
}
static exr_font *fixture(const char *dir,const char *name) {
  char path[1024];
  exr_font *font=NULL;
  int n=snprintf(path,sizeof(path),"%s/%s",dir,name);
  CHECK(n>0 && (size_t)n<sizeof(path));
  FILE *f=fopen(path,"rb");
  CHECK(f && !fseek(f,0,SEEK_END));
  long size=ftell(f);
  CHECK(size>0 && !fseek(f,0,SEEK_SET));
  unsigned char *data=malloc((size_t)size);
  CHECK(data && fread(data,1,(size_t)size,f)==(size_t)size && !fclose(f));
  exr_font_input source={data,(size_t)size,0};
  OK(exr_font_create_glyphs(&source,1,&font,&error));
  free(data);
  return font;
}
static exr_bitmap render(exr_fixed_document *d) {
  exr_bitmap b={0};
  OK(exr_fixed_render(d,0,1,NULL,&b,&error));
  CHECK(b.pixels && b.channels==4);
  return b;
}
static exr_fixed_text *extract(exr_fixed_document *d,const char *expected,size_t count) {
  exr_fixed_text *t=NULL;
  size_t n;
  OK(exr_fixed_load_text(d,0,NULL,&t,&error));
  const char *s=exr_fixed_text_string(t,&n);
  if(strcmp(s,expected)) fprintf(stderr,"got '%s', expected '%s'\n",s,expected);
  CHECK(n==strlen(expected) && !strcmp(s,expected));
  const exr_text_region *r=exr_fixed_text_regions(t,&n);
  CHECK(n==count);
  for(size_t i=0;i<n;i++) {
    CHECK(r[i].start<r[i].end && (!i || r[i-1].end<=r[i].start));
    CHECK(r[i].end<=strlen(expected));
  }
  return t;
}
static int black(const exr_bitmap *b,unsigned x,unsigned y) {
  const unsigned char *p=b->pixels+y*b->stride+4*x;
  return p[0]<128 && p[1]<128 && p[2]<128;
}
/* Same four solid edges and empty center as the benchmark control. */
static int hollow(const exr_bitmap *b,unsigned left,unsigned top,unsigned right,unsigned bottom) {
  unsigned x0=right,x1=0,y0=bottom,y1=0,ink=0;
  CHECK(right<=b->width && bottom<=b->height);
  for(unsigned y=top;y<bottom;y++) for(unsigned x=left;x<right;x++) if(black(b,x,y)) {
    if(x<x0) x0=x;
    if(x>=x1) x1=x+1;
    if(y<y0) y0=y;
    if(y>=y1) y1=y+1;
    ink++;
  }
  CHECK(ink>=4);
  if(x1-x0<8 || y1-y0<8) return 0;
  for(unsigned x=x0;x<x1;x++) if(!black(b,x,y0) || !black(b,x,y1-1)) return 0;
  for(unsigned y=y0;y<y1;y++) if(!black(b,x0,y) || !black(b,x1-1,y)) return 0;
  for(unsigned y=y0+(y1-y0)/4;y<y0+3*(y1-y0)/4;y++)
    for(unsigned x=x0+(x1-x0)/4;x<x0+3*(x1-x0)/4;x++) if(black(b,x,y)) return 0;
  return 1;
}
static void symbol_page(const char *name,const char *content,unsigned w,unsigned h) {
  page(w,h,"/Font << /F 5 0 R >>",content);
  object(); put("<< /Type /Font /Subtype /Type1 /BaseFont /%s >>\nendobj\n",name);
  finish();
}
static void alphabet(int dingbats,exr_font *font) {
  const char *name=dingbats ? "ZapfDingbats" : "Symbol";
  const char *encoding=dingbats ? "ZapfDingbatsEncoding" : "SymbolSetEncoding";
  const char *expected=dingbats ?
    "\xe2\x9c\xa1\xe2\x9c\xa2\xe2\x9c\xa3\xe2\x9c\xa4\xe2\x9c\xa5\xe2\x9c\xa6\n"
    "\xe2\x9d\x81\xe2\x9d\x82\xe2\x9d\x83\xe2\x9d\x84\xe2\x9d\x85\xe2\x9d\x86" :
    "\xce\x91\xce\x92\xce\xa7\xe2\x88\x86\xce\x95\xce\xa6\n\xce\xb1\xce\xb2\xcf\x87\xce\xb4\xce\xb5\xcf\x86";
  symbol_page(name,"BT /F 66 Tf 30 186 Td (ABCDEF) Tj ET BT /F 59 Tf 30 80 Td (abcdef) Tj ET",480,320);
  exr_fixed_document *d=open_page(font);
  exr_fixed_text *t=extract(d,expected,12);
  size_t count;
  const exr_text_region *r=exr_fixed_text_regions(t,&count);
  exr_bitmap b=render(d);
  for(size_t i=0;i<count;i++)
    CHECK(!hollow(&b,(unsigned)r[i].quad[0],i<6 ? 0 : 170,(unsigned)r[i].quad[2],i<6 ? 170 : 320));
  exr_fixed_text_free(t); exr_bitmap_free(&b); exr_fixed_free(d);

  /* A cell for every defined printing code, including the high bytes. */
  static char commands[16384];
  size_t len=0;
  for(unsigned i=33;i<256;i++) if(exr_pdf_encoding_glyph(encoding,i)) {
    int n=snprintf(commands+len,sizeof(commands)-len,"BT /F 40 Tf %u %u Td <%02X> Tj ET\n",6+64*(i%16),19+64*(15-i/16),i);
    CHECK(n>0 && (size_t)n<sizeof(commands)-len);
    len+=(size_t)n;
  }
  if(font) {
    page(1024,1024,"/Font << /F 5 0 R >>",commands);
    object(); put("<< /Type /Font /Subtype /Type1 /BaseFont /%s /Encoding /%s >>\nendobj\n",
                  name,dingbats ? encoding : "SymbolEncoding");
    finish();
  } else symbol_page(name,commands,1024,1024);
  d=open_page(font); b=render(d);
  OK(exr_fixed_load_text(d,0,NULL,&t,&error));
  const char *text=exr_fixed_text_string(t,&len);
  r=exr_fixed_text_regions(t,&count);
  CHECK(count==(dingbats ? 201u : 188u));
  size_t pos=0;
  for(unsigned i=33;i<256;i++) {
    const char *glyph=exr_pdf_encoding_glyph(encoding,i);
    if(!glyph) continue;
    unsigned x=64*(i%16),y=64*(i/16);
    CHECK(!hollow(&b,x,y,x+64,y+64));
    char utf8[256];
    size_t size=exr_pdf_glyph_unicode(glyph,dingbats,utf8);
    CHECK(size && r[pos].end-r[pos].start==size && !memcmp(text+r[pos].start,utf8,size));
    pos++;
  }
  CHECK(pos==count);
  exr_fixed_text_free(t); exr_bitmap_free(&b); exr_fixed_free(d);
}
static void differences(exr_font *font) {
  /* /a1 selects scissors, even when the host can paint the ToUnicode A. */
  const char *map="begincmap /CMapType 2 def 1 begincodespacerange <00> <ff> endcodespacerange "
                  "1 beginbfchar <41> <0041> endbfchar endcmap";
  page(128,64,"/Font << /F 5 0 R >>","BT /F 48 Tf 4 12 Td (!) Tj 64 0 Td (A) Tj ET");
  object(); put("<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats /Encoding "
                "<< /BaseEncoding /ZapfDingbatsEncoding /Differences [65 /a1] >> /ToUnicode 6 0 R >>\nendobj\n");
  stream("",map,strlen(map));
  finish();
  exr_fixed_document *d=open_page(font);
  exr_bitmap b=render(d);
  CHECK(!hollow(&b,0,0,64,64));
  for(unsigned i=0;i<b.height;i++) CHECK(!memcmp(b.pixels+i*b.stride,b.pixels+i*b.stride+64*4,64*4));
  exr_fixed_text *t=NULL;
  size_t len;
  OK(exr_fixed_load_text(d,0,NULL,&t,&error));
  const char *s=exr_fixed_text_string(t,&len);
  CHECK(len && s[len-1]=='A');
  exr_fixed_text_free(t); exr_bitmap_free(&b); exr_fixed_free(d);
}
static void type3(void) {
  const char *proc="300 0 d0 0 0 250 600 re f";
  page(480,320,"/Font << /F 5 0 R >>",
    "BT /F 102 Tf 38 174 Td (EXR) Tj ET BT /F 37 Tf 38 70 Td (EXR) Tj ET "
    "BT /F 20 Tf 20 32 Td [(E) -40 (X) -210 (R)] TJ 40.9 0 Td (E) Tj ET");
  object();
  put("<< /Type /Font /Subtype /Type3 /FirstChar 69 /LastChar 88 "
      "/Widths [300 0 0 0 0 0 0 0 0 0 0 0 0 300 0 0 0 0 0 300] "
      "/FontMatrix [.002 0 0 .001 0 0] /FontBBox [0 0 300 700] "
      "/Encoding << /Differences [69 /E 82 /R 88 /X] >> /CharProcs << /E 6 0 R /R 6 0 R /X 6 0 R >> >>\nendobj\n");
  stream("",proc,strlen(proc));
  finish();
  exr_fixed_document *d=open_page(NULL);
  exr_fixed_text *t=extract(d,"EXR\nEXR\nEX RE",10);
  size_t count;
  const exr_text_region *r=exr_fixed_text_regions(t,&count);
  NEAR(r[1].quad[0],99.2); NEAR(r[3].quad[1],70); NEAR(r[8].quad[0],49);
  CHECK(r[3].start==4 && r[8].start==11);
  exr_bitmap b=render(d);
  CHECK(black(&b,100,110) && black(&b,62,240));
  exr_bitmap_free(&b); exr_fixed_text_free(t); exr_fixed_free(d);
}
static void positioned_spaces(void) {
  page(160,80,"/Font << /F << /Subtype /Type1 /BaseFont /Courier >> >>",
    "BT /F 10 Tf 10 40 Td /P << /MCID 0 >> BDC /P << /MCID 1 >> BDC (A ) Tj EMC "
    "/P << /MCID 2 >> BDC 6.2 0 Td (B ) Tj EMC /P << /MCID 3 >> BDC 12 0 Td (C D) Tj EMC EMC ET");
  finish();
  exr_fixed_document *d=open_page(NULL);
  exr_fixed_text *t=extract(d,"AB C D",6);
  size_t n;
  const exr_pdf_mcid_range *m=exr_pdf_text_mcids(t,&n);
  CHECK(n==4);
  CHECK(m[0].start==0 && m[0].end==6 && m[1].start==0 && m[1].end==1);
  CHECK(m[2].start==1 && m[2].end==3 && m[3].start==3 && m[3].end==6);
  exr_fixed_text_free(t); exr_fixed_free(d);
}
enum chain_kind { FORMS, CYCLE, GLYPH_LEAF, RESUME };
static void depth(unsigned levels,enum chain_kind kind) {
  page(24,24,"/XObject << /G 5 0 R >>","/G Do");
  for(unsigned i=0;i<levels;i++) {
    char dict[512];
    const char *ops=kind==RESUME ? "q /G Do Q 1 0 0 rg 10 10 4 4 re f" : "q /G Do Q";
    if(kind==GLYPH_LEAF && i+1==levels) {
      ops="1000 0 d0 0 0 1000 1000 re f";
      stream("",ops,strlen(ops));
      break;
    }
    if(kind==GLYPH_LEAF && i+2==levels) {
      snprintf(dict,sizeof(dict),"/Type /XObject /Subtype /Form /BBox [0 0 24 24] /Resources << /Font << /F << "
        "/Subtype /Type3 /FontMatrix [.001 0 0 .001 0 0] /FontBBox [0 0 1000 1000] "
        "/Encoding << /Differences [65 /A] >> /FirstChar 65 /LastChar 65 /Widths [1000] /CharProcs << /A %u 0 R >> >> >> >>",6+i);
      ops="BT /F 20 Tf 2 2 Td (A) Tj ET";
    } else if(i+1<levels || kind==CYCLE) {
      snprintf(dict,sizeof(dict),"/Type /XObject /Subtype /Form /BBox [0 0 24 24] /Resources << /XObject << /G %u 0 R >> >>",
               i+1==levels ? 5u : 6+i);
    } else {
      strcpy(dict,"/Type /XObject /Subtype /Form /BBox [0 0 24 24]");
      ops="2 2 20 20 re f";
    }
    stream(dict,ops,strlen(ops));
  }
  finish();
  exr_fixed_document *d=open_page(NULL);
  exr_bitmap b={0};
  exr_status expected=kind==CYCLE ? EXR_FORMAT : levels>64 ? EXR_LIMIT : EXR_OK;
  CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==expected);
  if(expected==EXR_OK) {
    CHECK(b.pixels && black(&b,6,6) && !black(&b,1,1));
    if(kind==RESUME) {
      const unsigned char *p=b.pixels+12*b.stride+12*4;
      CHECK(p[0]==255 && !p[1] && !p[2]);
    } else CHECK(black(&b,12,12));
  } else CHECK(!b.pixels);
  if(levels>64) CHECK(strstr(error.message,"64"));
  exr_bitmap_free(&b);
  if(kind!=GLYPH_LEAF) {
    exr_fixed_text *t=NULL;
    CHECK(exr_fixed_load_text(d,0,NULL,&t,&error)==expected);
    CHECK((t!=NULL)==(expected==EXR_OK));
    exr_fixed_text_free(t);
  }
  exr_fixed_free(d);
}
static void nested_glyphs(unsigned levels) {
  /* Each CharProc selects the next glyph in the same Type 3 font. */
  page(24,24,"/Font << /F 5 0 R >>","BT /F 1 Tf <21> Tj ET");
  object();
  put("<< /Subtype /Type3 /FontMatrix [1 0 0 1 0 0] /FontBBox [0 0 24 24] "
      "/FirstChar 33 /LastChar %u /Widths [",32+levels);
  for(unsigned i=0;i<levels;i++) put("1 ");
  put("] /Encoding << /Differences [33 ");
  for(unsigned i=0;i<levels;i++) put("/g%u ",i);
  put("] >> /CharProcs << ");
  for(unsigned i=0;i<levels;i++) put("/g%u %u 0 R ",i,6+i);
  put(">> >>\nendobj\n");
  for(unsigned i=0;i<levels;i++) {
    char ops[80];
    if(i+1<levels) snprintf(ops,sizeof(ops),"1 0 d0 BT /F 1 Tf <%02X> Tj ET",34+i);
    else strcpy(ops,"1 0 d0 2 2 20 20 re f");
    stream("",ops,strlen(ops));
  }
  finish();
  exr_fixed_document *d=open_page(NULL);
  exr_bitmap b={0};
  CHECK(exr_fixed_render(d,0,1,NULL,&b,&error)==(levels>64 ? EXR_LIMIT : EXR_OK));
  if(levels>64) CHECK(!b.pixels && strstr(error.message,"64"));
  else CHECK(b.pixels && black(&b,12,12) && !black(&b,1,1));
  exr_bitmap_free(&b); exr_fixed_free(d);
}
/* Pack MSB first with deliberately nonzero padding at the end of each
   odd-width row. The first 256 pixels span every combination of 2-bit inks. */
static unsigned sample(unsigned index,unsigned component,unsigned bits) {
  unsigned v=(index>>(2*component))&3;
  return bits==1 ? (v&1)*3 : v;
}
static void image_page(unsigned channels,unsigned bits,int inverted) {
  unsigned char raw[17*16*8],compressed[4096];
  mz_ulong length=sizeof(compressed);
  unsigned row=(17*bits*channels+7)/8;
  const char *space=channels==4 ? "DeviceCMYK" : channels==3 ? "DeviceRGB" : "DeviceGray";
  const char *decode=channels==4 ? "[1 0 1 0 1 0 1 0]" : channels==3 ? "[1 0 1 0 1 0]" : "[1 0]";
  char dict[256];
  memset(raw,255,sizeof(raw));
  for(unsigned y=0;y<16;y++) {
    unsigned pos=y*row*8;
    for(unsigned x=0;x<17;x++) for(unsigned c=0;c<channels;c++) {
      unsigned v=sample(17*y+x,c,bits);
      if(inverted) v=3-v;
      unsigned value=v*((1u<<bits)-1)/3;
      for(unsigned bit=bits;bit;bit--,pos++)
        if(!(value&(1u<<(bit-1)))) raw[pos/8]&=(unsigned char)~(128u>>(pos%8));
    }
  }
  CHECK(mz_compress(compressed,&length,raw,16*row)==MZ_OK);
  page(17,16,"/XObject << /Im 5 0 R >>","q 17 0 0 16 0 0 cm /Im Do Q");
  snprintf(dict,sizeof(dict),"/Subtype /Image /Width 17 /Height 16 /ColorSpace /%s /BitsPerComponent %u "
    "/Filter /FlateDecode %s%s",space,bits,inverted ? "/Decode " : "",inverted ? decode : "");
  stream(dict,compressed,length);
  finish();
}
static void ink_samples(void) {
  exr_pdf_file *f=NULL;
  exr_pdf_page_info *pages=NULL;
  size_t count;
  uint32_t dict;
  exr_vector_texture *source=NULL,*display=NULL,*separations=NULL;
  exr_bitmap inks={0};
  OK(exr_pdf_open(pdf,used,&f,&error));
  OK(exr_pdf_pages(f,&pages,&count,&error)); CHECK(count==1);
  uint32_t res=pages[0].resources;
  OK(exr_pdf_resolve(f,exr_pdf_get(f,res,"XObject"),&dict,&error));
  uint32_t id=exr_pdf_get(f,dict,"Im");
  OK(exr_pdf_image_load_from(f,id,f,res,0,1,&source,NULL,NULL,&error));
  OK(exr_pdf_image_load_inks(f,id,f,res,0,1,&display,NULL,NULL,NULL,&error));
  OK(exr_pdf_image_load_inks(f,id,f,res,0,1,&separations,&inks,NULL,NULL,&error));
  CHECK(inks.pixels && inks.channels==4 && source!=display && display!=separations);
  for(unsigned y=0;y<16;y++) {
    CHECK(!memcmp(source->bitmap.pixels+y*source->bitmap.stride,separations->bitmap.pixels+y*separations->bitmap.stride,17*4));
    for(unsigned x=0;x<17;x++) for(unsigned c=0;c<4;c++)
      CHECK(inks.pixels[y*inks.stride+4*x+c]==85*sample(17*y+x,c,2));
  }
  exr_pdf_image_release(source); exr_pdf_image_release(display); exr_pdf_image_release(separations);
  free(inks.pixels); free(pages); exr_pdf_close(f);
}
static void flate(unsigned channels) {
  const unsigned depths[]={8,1,2,4,16};
  unsigned char reference[256][4];
  for(unsigned k=0;k<5;k++) for(int inv=0;inv<2;inv++) {
    unsigned bits=depths[k];
    image_page(channels,bits,inv);
    if(channels==4 && bits==2) ink_samples();
    exr_fixed_document *d=open_page(NULL);
    exr_bitmap b=render(d);
    CHECK(b.width==17 && b.height==16);
    for(unsigned y=0;y<16;y++) for(unsigned x=0;x<17;x++) {
      const unsigned char *p=b.pixels+b.stride*y+4*x;
      unsigned i=17*y+x,idx=0;
      for(unsigned c=0;c<channels;c++) idx|=sample(i,c,bits)<<(2*c);
      if(!k && !inv) memcpy(reference[idx],p,4);
      CHECK(!memcmp(reference[idx],p,4) && p[3]==255);
      if(channels!=4) for(unsigned c=0;c<3;c++) CHECK(p[c]==85*sample(i,channels==1 ? 0 : c,bits));
      else if(!idx) CHECK(p[0]==255 && p[1]==255 && p[2]==255);
      else if(idx==3) CHECK(p[0]==0 && p[1]==185 && p[2]==242);
      else if(idx==255) CHECK(p[0]==6 && p[1]==6 && p[2]==12);
    }
    exr_bitmap_free(&b); exr_fixed_free(d);
  }
}
static double centroid(const exr_bitmap *b,unsigned x0,unsigned x1,unsigned y0,unsigned y1,unsigned height,double *cx) {
  double sum=0,moment=0,horizontal=0;
  unsigned first=y1,last=0;
  for(unsigned y=y0;y<y1;y++) for(unsigned x=x0;x<x1;x++) {
    unsigned ink=255-b->pixels[y*b->stride+4*x];
    sum+=ink; moment+=ink*(y+.5); horizontal+=ink*(x+.5);
    if(ink>32) {
      if(y<first) first=y;
      last=y;
    }
  }
  CHECK(sum>255 && first<=last && last-first+1<=height);
  if(cx) *cx=horizontal/sum;
  return moment/sum;
}
static void small_text(const char *dir) {
  /* The Noto subset has proportional Latin digits and OS/2 design heights. */
  exr_font *font=fixture(dir,"wp7/fonts/thai-real.ttf");
  page(80,64,"/Font << /C << /Subtype /Type1 /BaseFont /Courier >> /T << /Subtype /Type1 /BaseFont /Times-Roman >> >>",
       "BT /C 12 Tf 10 48.125 Td (00) Tj 0 -14.5 Td (00) Tj ET "
       "BT /T 12 Tf 40 48.125 Td (xx) Tj 0 -14.5 Td (xx) Tj ET");
  finish();
  exr_fixed_document *d=open_page(font);
  exr_fixed_text *t=extract(d,"00\n00\nxx\nxx",8);
  size_t n;
  const exr_text_region *r=exr_fixed_text_regions(t,&n);
  NEAR(r[1].quad[0],17.2); NEAR(r[2].quad[1]-r[0].quad[1],-14.5); NEAR(r[5].quad[0],46);
  exr_bitmap b=render(d),tile={0};
  double a=centroid(&b,9,26,0,21,9,NULL),c=centroid(&b,9,26,21,36,9,NULL);
  CHECK(fabs(c-a-14.5)<.15 && fabs(64-48.125-a-3.65)<.35);
  a=centroid(&b,39,54,0,21,7,NULL); c=centroid(&b,39,54,21,36,7,NULL);
  CHECK(fabs(c-a-14.5)<.15 && fabs(64-48.125-a-2.7)<.3);
  OK(exr_fixed_render_tile(d,0,1,13,5,38,30,NULL,&tile,&error));
  for(unsigned y=0;y<30;y++) CHECK(!memcmp(tile.pixels+y*tile.stride,b.pixels+(y+5)*b.stride+13*4,38*4));
  exr_bitmap_free(&tile); exr_bitmap_free(&b);
  exr_fixed_text_free(t); exr_fixed_free(d);

  /* Synthetic shear must leave the figure centered. The rotated copy
     exercises the vector path independently of the axis-aligned mask. */
  page(80,64,"/Font << /O << /Subtype /Type1 /BaseFont /Courier-Oblique >> >>",
       "BT /O 12 Tf 10 48 Td (0) Tj 0 1 -1 0 72 12 Tm (0) Tj ET");
  finish();
  d=open_page(font);
  exr_font_free(font);
  b=render(d);
  double x;
  a=centroid(&b,6,22,3,20,9,&x);
  CHECK(fabs(x-13.6)<.25 && fabs(a-(16-3.37))<.3);
  c=centroid(&b,60,76,40,56,8,&x);
  CHECK(fabs(c-(52-3.6))<.25 && fabs(x-(72-3.37))<.3);
  exr_bitmap_free(&b); exr_fixed_free(d);
}
int main(int argc,char **argv) {
  CHECK(argc==2);
  exr_font *sparse=fixture(argv[1],"fonts/primary.ttf");
  for(int dingbats=0;dingbats<=1;dingbats++) {
    alphabet(dingbats,NULL);
    alphabet(dingbats,sparse);
  }
  differences(sparse);
  exr_font_free(sparse);
  type3(); positioned_spaces(); small_text(argv[1]);
  flate(1); flate(3); flate(4);
  depth(48,FORMS); depth(64,FORMS); depth(65,FORMS); depth(3,CYCLE);
  depth(64,GLYPH_LEAF); depth(65,GLYPH_LEAF);
  depth(64,RESUME); depth(65,RESUME);
  nested_glyphs(64); nested_glyphs(65);
  printf("PDF symbols, metrics, CMYK and stream nesting: %u checks\n",checks);
  return 0;
}
