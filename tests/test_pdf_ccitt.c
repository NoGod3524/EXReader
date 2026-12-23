/* SPDX-License-Identifier: MIT */
/* WP4a image filters: CCITT Group 4 decoding against a Pillow-produced strip. */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static unsigned checks; static exr_error error;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
static const char *directory;

static void path_of(char *out,size_t size,const char *name) { snprintf(out,size,"%s/pdf-color/%s",directory,name); }
typedef struct { unsigned char *data; size_t size,cap; } buf;
static void buf_add(buf *b,const void *p,size_t n) {
  if(n>b->cap-b->size) { size_t c=b->cap ? b->cap : 1024; while(c-b->size<n) c*=2; b->data=realloc(b->data,c); CHECK(b->data); b->cap=c; }
  if(n) memcpy(b->data+b->size,p,n); b->size+=n;
}
static void buf_str(buf *b,const char *s) { buf_add(b,s,strlen(s)); }
static buf make_ccitt(unsigned w,unsigned h,const char *parms,const unsigned char *stream_data,size_t stream_len,int inline_image) {
  buf b={0}; size_t off[6],xref; char row[512],cs[64]; unsigned i;
  snprintf(cs,sizeof(cs),"q %u 0 0 %u 0 0 cm /Im Do Q",w,h);
  buf_str(&b,"%PDF-1.7\n");
  off[1]=b.size; buf_str(&b,"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
  off[2]=b.size; buf_str(&b,"2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] >>\nendobj\n");
  off[3]=b.size; snprintf(row,sizeof(row),"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 %u %u] /Contents 4 0 R /Resources << /XObject << /Im 5 0 R >> >> >>\nendobj\n",w,h); buf_str(&b,row);
  buf content={0};
  if(inline_image) {
    snprintf(row,sizeof(row),"q %u 0 0 %u 0 0 cm BI /W %u /H %u /BPC 1 /CS /G /F /CCF /DP << %s >> ID\n",w,h,w,h,parms);
    buf_str(&content,row);buf_add(&content,stream_data,stream_len);
    buf_str(&content,"\nEI Q 1 0 0 rg 4 0 4 1 re f");
  } else buf_str(&content,cs);
  off[4]=b.size;snprintf(row,sizeof(row),"4 0 obj\n<< /Length %zu >>\nstream\n",content.size);
  buf_str(&b,row);buf_add(&b,content.data,content.size);free(content.data);buf_str(&b,"\nendstream\nendobj\n");
  off[5]=b.size; snprintf(row,sizeof(row),"5 0 obj\n<< /Type /XObject /Subtype /Image /Width %u /Height %u /BitsPerComponent 1 /ColorSpace /DeviceGray /Filter /CCITTFaxDecode /DecodeParms << %s >> /Length %zu >>\nstream\n",w,h,parms,stream_len); buf_str(&b,row);
  buf_add(&b,stream_data,stream_len); buf_str(&b,"\nendstream\nendobj\n");
  xref=b.size; buf_str(&b,"xref\n0 6\n0000000000 65535 f \n");
  for(i=1;i<6;i++) { snprintf(row,sizeof(row),"%010zu 00000 n \n",off[i]); buf_str(&b,row); }
  snprintf(row,sizeof(row),"trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",xref); buf_str(&b,row);
  return b;
}
static buf make_ccitt_pdf(unsigned w,unsigned h,const char *parms,const unsigned char *data,size_t size) {
  return make_ccitt(w,h,parms,data,size,0);
}
static void fax_bits(unsigned char *bytes,size_t capacity,size_t *bit,const char *code) {
  for(;*code;code++,(*bit)++) {
    CHECK(*bit/8<capacity);
    if(*code=='1') bytes[*bit/8]|=(unsigned char)(128u>>(*bit%8));
  }
}
/* Cross byte and word boundaries, including the last partial byte.
   The seven-row unit ends in white, so the reference row repeats. */
static void wide_strips(const exr_fixed_render_options *render) {
  enum { W=101,H=42 };
  for(int aligned=0;aligned<2;aligned++) {
    unsigned char bytes[1024]={0};size_t at=0;
    for(unsigned y=0;y<H;y++) {
      if(aligned) at=(at+7)&~(size_t)7;
      switch(y%7) {
      case 0: /* 48 horizontal pairs of white 1 and black 1, then V(0). */
        for(unsigned i=0;i<48;i++) fax_bits(bytes,sizeof(bytes),&at,"001000111010");
        fax_bits(bytes,sizeof(bytes),&at,"1");break;
      case 1: /* Reproduce all 96 changes, then the right edge. */
        for(unsigned i=0;i<97;i++) fax_bits(bytes,sizeof(bytes),&at,"1");
        break;
      case 2: /* Pass over every black run and finish in white. */
        for(unsigned i=0;i<48;i++) fax_bits(bytes,sizeof(bytes),&at,"0001");
        fax_bits(bytes,sizeof(bytes),&at,"1");break;
      case 3: /* Horizontal pair with a zero-length initial white run. */
        fax_bits(bytes,sizeof(bytes),&at,"001001101010101");break;
      case 4: fax_bits(bytes,sizeof(bytes),&at,"0000111");break; /* VR(2), V(0) */
      case 5: fax_bits(bytes,sizeof(bytes),&at,"0101");break;    /* VL(1), V(0) */
      case 6: fax_bits(bytes,sizeof(bytes),&at,"0001");break;    /* pass */
      }
    }
    for(int invert=0;invert<2;invert++) {
      char parms[160];
      snprintf(parms,sizeof(parms),"/K -1 /Columns %d /Rows %d /BlackIs1 %s /EncodedByteAlign %s /EndOfBlock false",
               W,H,invert ? "true" : "false",aligned ? "true" : "false");
      exr_fixed_open_options options={.struct_size=sizeof(options)};
      exr_fixed_document *doc=NULL;exr_bitmap page={0};
      size_t size=(at+7)/8;
      buf b=make_ccitt_pdf(W,H,parms,bytes,size);
      OK(exr_fixed_open_memory(EXR_PDF,b.data,b.size,&options,&doc,&error));
      OK(exr_fixed_render(doc,0,1,render,&page,&error));
      CHECK(page.width==W && page.height==H && page.channels==4);
      for(unsigned y=0;y<H;y++) for(unsigned x=0;x<W;x++) {
        unsigned row=y%7;
        int black=row<2 ? x<96 && (x&1) : row==3 ? x==0 : row==4 ? x>=2 : row==5 ? x>=1 : 0;
        unsigned value=black==invert ? 255 : 0;
        const unsigned char *p=page.pixels+(size_t)y*page.stride+4*x;
        CHECK(p[0]==value && p[1]==value && p[2]==value && p[3]==255);
      }
      exr_bitmap_free(&page);exr_fixed_free(doc);free(b.data);
      b=make_ccitt_pdf(W,H,parms,bytes,size-1);
      OK(exr_fixed_open_memory(EXR_PDF,b.data,b.size,&options,&doc,&error));
      CHECK(exr_fixed_render(doc,0,1,render,&page,&error)==EXR_FORMAT && !page.pixels);
      exr_fixed_free(doc);free(b.data);
    }
  }
}
static void extra_ccitt_cases(const exr_fixed_render_options *render) {
  exr_fixed_open_options options={0}; exr_fixed_document *d=NULL; exr_bitmap page={0};
  options.struct_size=sizeof(options);
  /* Inline fax rows end before the red rectangle that follows EI. */
  static const struct { int k,eob;size_t size;unsigned char data[12]; } inline_cases[]={
    {-1,0,1,{0x80}},
    {-1,1,4,{0x80,0x08,0x00,0x80}},
    {0,1,10,{0x98,0x00,0x80,0x08,0x00,0x80,0x08,0x00,0x80,0x08}},
    {1,1,11,{0xcc,0x00,0x60,0x03,0x00,0x18,0x00,0xc0,0x06,0x00,0x30}}
  };
  for(size_t i=0;i<sizeof(inline_cases)/sizeof(*inline_cases);i++) {
    char parms[100];snprintf(parms,sizeof(parms),"/K %d /Columns 8 /BlackIs1 true /EndOfBlock %s",
                             inline_cases[i].k,inline_cases[i].eob ? "true" : "false");
    buf b=make_ccitt(8,1,parms,inline_cases[i].data,inline_cases[i].size,1);
    OK(exr_fixed_open_memory(EXR_PDF,b.data,b.size,&options,&d,&error));
    OK(exr_fixed_render(d,0,1,render,&page,&error));
    CHECK(page.width==8 && page.height==1 && page.pixels[0]==0 && page.pixels[1]==0);
    CHECK(page.pixels[24]==255 && page.pixels[25]==0 && page.pixels[26]==0);
    exr_bitmap_free(&page);exr_fixed_free(d);free(b.data);
  }
  /* 1. Boolean /BlackIs1 true & false and /EncodedByteAlign true on a 1-row G4 stream (all-white via V(0)=bit 1). */
  { const unsigned char g4_white[1]={0x80}; unsigned black_is_1;
    for(black_is_1=0;black_is_1<2;black_is_1++) {
      buf b=make_ccitt_pdf(8,1,black_is_1 ? "/K -1 /Columns 8 /Rows 1 /BlackIs1 true /EncodedByteAlign true" : "/K -1 /Columns 8 /Rows 1 /BlackIs1 false /EncodedByteAlign false",g4_white,sizeof(g4_white));
      OK(exr_fixed_open_memory(EXR_PDF,b.data,b.size,&options,&d,&error));
      OK(exr_fixed_render(d,0,1,render,&page,&error));
      CHECK(page.width==8 && page.height==1);
      /* All-white fax pixels: BlackIs1=false -> sample 1 (white 255), BlackIs1=true -> sample 0 (black 0). */
      CHECK(page.pixels[0]==(black_is_1 ? 0 : 255));
      exr_bitmap_free(&page); exr_fixed_free(d); free(b.data);
    }
  }
  /* 2. Group 3 1D (/K 0) without EOLs (/EndOfLine false): white-15 (110101) + black-23 (00000101000)
     is 17 bits/row; two packed rows = 34 bits (5 bytes) with no EOLs between rows. */
  { const unsigned char g3_noeol[5]={0xd4,0x14,0x6a,0x0a,0x00};
    buf b=make_ccitt_pdf(38,2,"/K 0 /Columns 38 /Rows 2 /EndOfLine false",g3_noeol,sizeof(g3_noeol));
    unsigned y,x;
    OK(exr_fixed_open_memory(EXR_PDF,b.data,b.size,&options,&d,&error));
    OK(exr_fixed_render(d,0,1,render,&page,&error));
    CHECK(page.width==38 && page.height==2);
    for(y=0;y<2;y++) for(x=0;x<38;x++) {
      const unsigned char *p=page.pixels+(size_t)y*page.stride+x*4;
      int expected=x<15 ? 255 : 0; /* white-15 then black-23, BlackIs1=false */
      CHECK(p[0]==expected && p[1]==expected && p[2]==expected);
    }
    exr_bitmap_free(&page); exr_fixed_free(d); free(b.data);
    /* Same stream must be rejected when /EndOfLine true requires EOL markers. */
    b=make_ccitt_pdf(38,2,"/K 0 /Columns 38 /Rows 2 /EndOfLine true",g3_noeol,sizeof(g3_noeol));
    OK(exr_fixed_open_memory(EXR_PDF,b.data,b.size,&options,&d,&error));
    CHECK(exr_fixed_render(d,0,1,render,&page,&error)==EXR_FORMAT && !page.pixels);
    exr_fixed_free(d); free(b.data);
  }
  /* 2b. Group 3 1D with /EndOfLine true and explicit 12-bit EOL (000000000001) before each row. */
  { const unsigned char g3_eol[8]={0x00,0x1d,0x41,0x40,0x00,0xea,0x0a,0x00};
    buf b=make_ccitt_pdf(38,2,"/K 0 /Columns 38 /Rows 2 /EndOfLine true",g3_eol,sizeof(g3_eol));
    unsigned y,x;
    OK(exr_fixed_open_memory(EXR_PDF,b.data,b.size,&options,&d,&error));
    OK(exr_fixed_render(d,0,1,render,&page,&error));
    CHECK(page.width==38 && page.height==2);
    for(y=0;y<2;y++) for(x=0;x<38;x++) {
      const unsigned char *p=page.pixels+(size_t)y*page.stride+x*4;
      int expected=x<15 ? 255 : 0;
      CHECK(p[0]==expected);
    }
    exr_bitmap_free(&page); exr_fixed_free(d); free(b.data);
  }
  /* 3. Group 3 1D with /EncodedByteAlign true (2 rows, each 17 bits padded to 3 bytes = 6 bytes). */
  { const unsigned char g3_aligned[6]={0xd4,0x14,0x00,0xd4,0x14,0x00};
    buf b=make_ccitt_pdf(38,2,"/K 0 /Columns 38 /Rows 2 /EndOfLine false /EncodedByteAlign true",g3_aligned,sizeof(g3_aligned));
    unsigned y,x;
    OK(exr_fixed_open_memory(EXR_PDF,b.data,b.size,&options,&d,&error));
    OK(exr_fixed_render(d,0,1,render,&page,&error));
    CHECK(page.width==38 && page.height==2);
    for(y=0;y<2;y++) for(x=0;x<38;x++) {
      const unsigned char *p=page.pixels+(size_t)y*page.stride+x*4;
      int expected=x<15 ? 255 : 0;
      CHECK(p[0]==expected);
    }
    exr_bitmap_free(&page); exr_fixed_free(d); free(b.data);
  }
  /* 4. 512 MiB OOM bomb (/Columns 65535 /Rows 65535 with 8 KiB of 0xFF) must hit EXR_LIMIT before allocating. */
  { unsigned char *ones=malloc(8192); CHECK(ones); memset(ones,0xff,8192);
    buf b=make_ccitt_pdf(8,8,"/K -1 /Columns 65535 /Rows 65535",ones,8192);
    free(ones);
    OK(exr_fixed_open_memory(EXR_PDF,b.data,b.size,&options,&d,&error));
    CHECK(exr_fixed_render(d,0,1,render,&page,&error)==EXR_LIMIT && !page.pixels);
    exr_fixed_free(d); free(b.data);
  }
  /* 5. Real /K (out-of-range float) and int64 /K (> INT_MAX) must fail with EXR_FORMAT without UB. */
  { const unsigned char g4_white[1]={0x80};
    const char *bad_k[]={"/K 99999999999999999999999.0 /Columns 8 /Rows 1","/K 3000000000 /Columns 8 /Rows 1"};
    size_t i;
    for(i=0;i<sizeof(bad_k)/sizeof(*bad_k);i++) {
      buf b=make_ccitt_pdf(8,1,bad_k[i],g4_white,sizeof(g4_white));
      OK(exr_fixed_open_memory(EXR_PDF,b.data,b.size,&options,&d,&error));
      CHECK(exr_fixed_render(d,0,1,render,&page,&error)==EXR_FORMAT && !page.pixels);
      exr_fixed_free(d); free(b.data);
    }
  }
  /* 6. Inline /CCF image must fail cleanly instead of rewinding stream cursor to offset 0. */
  { buf b={0}; size_t off[5],xref; char row[256]; unsigned i;
    const char *cs="BI /W 8 /H 1 /BPC 1 /CS /G /F /CCF /DP << /K -1 /Columns 8 /Rows 1 >> ID \x80 EI";
    buf_str(&b,"%PDF-1.7\n");
    off[1]=b.size; buf_str(&b,"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    off[2]=b.size; buf_str(&b,"2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] >>\nendobj\n");
    off[3]=b.size; buf_str(&b,"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 8 8] /Contents 4 0 R >>\nendobj\n");
    off[4]=b.size; snprintf(row,sizeof(row),"4 0 obj\n<< /Length %zu >>\nstream\n%s\nendstream\nendobj\n",strlen(cs),cs); buf_str(&b,row);
    xref=b.size; buf_str(&b,"xref\n0 5\n0000000000 65535 f \n");
    for(i=1;i<5;i++) { snprintf(row,sizeof(row),"%010zu 00000 n \n",off[i]); buf_str(&b,row); }
    snprintf(row,sizeof(row),"trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",xref); buf_str(&b,row);
    OK(exr_fixed_open_memory(EXR_PDF,b.data,b.size,&options,&d,&error));
    CHECK(exr_fixed_render(d,0,1,render,&page,&error)==EXR_FORMAT && !page.pixels);
    exr_fixed_free(d); free(b.data);
  }
}
int main(int argc,char **argv) {
  char path[4096]; exr_fixed_document *d=NULL; exr_fixed_open_options options={0};
  exr_fixed_render_options render={0}; exr_bitmap page={0}; unsigned x,y;
  CHECK(argc==2); directory=argv[1];
  options.struct_size=sizeof(options); render.channels=4; render.background=0xffffffff;
  /* The same picture is encoded once as Group 4 and once as Group 3; both must
     decode to the reference polarity. */
  { const char *names[]={"ccitt-g4.pdf","ccitt-g3.pdf"}; size_t n;
    for(n=0;n<sizeof(names)/sizeof(*names);n++) {
      path_of(path,sizeof(path),names[n]);
      OK(exr_fixed_open(path,&options,&d,&error));
      OK(exr_fixed_render(d,0,1,&render,&page,&error));
      CHECK(page.width==32 && page.height==8);
      /* A white page with a black rectangle in rows 2..5, columns 4..19. Polarity
         follows the reference renderer: the rectangle is white, the rest black. */
      for(y=0;y<8;y++) for(x=0;x<32;x++) {
        int inside=y>=2 && y<=5 && x>=4 && x<=19;
        const unsigned char *p=page.pixels+(size_t)y*page.stride+x*4;
        int white=p[0]==255 && p[1]==255 && p[2]==255;
        CHECK(white==inside);
      }
      exr_bitmap_free(&page); exr_fixed_free(d);
    }
  }
  /* Rows may be omitted; the image height then bounds the decode. */
  path_of(path,sizeof(path),"ccitt-g4-norows.pdf");
  OK(exr_fixed_open(path,&options,&d,&error));
  OK(exr_fixed_render(d,0,1,&render,&page,&error));
  CHECK(page.width==32 && page.height==8);
  { const unsigned char *p=page.pixels+(size_t)3*page.stride+8*4;
    CHECK(p[0]==255 && p[1]==255 && p[2]==255);
    p=page.pixels+(size_t)3*page.stride+0*4;
    CHECK(p[0]==0 && p[1]==0 && p[2]==0); }
  exr_bitmap_free(&page); exr_fixed_free(d);
  /* A truncated Group 4 stream is rejected, not silently drawn. */
  path_of(path,sizeof(path),"ccitt-g4-truncated.pdf");
  OK(exr_fixed_open(path,&options,&d,&error)); CHECK(d);
  CHECK(exr_fixed_render(d,0,1,&render,&page,&error)==EXR_FORMAT && !page.pixels);
  exr_fixed_free(d);
  wide_strips(&render);
  extra_ccitt_cases(&render);
  printf("%u native PDF CCITT checks passed\n",checks);
  return 0;
}
