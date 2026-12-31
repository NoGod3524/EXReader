/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include "../src/pdf_face_internal.h"
#include "../src/pdf_latin.h"
#include "../src/pdf_glyph_grid.h"
#include "../src/canvas_internal.h"
#include <float.h>

static unsigned checks;
static exr_error error;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
#define COUNT(a) (sizeof(a)/sizeof(*(a)))
#define NEAR(a,b) CHECK(fabs((a)-(b))<1e-7)

typedef struct {
  unsigned char *data;
  size_t size;
  exr_pdf_file *file;
  exr_pdf_font *font;
} document;

/* One real page, with optional binary font, ToUnicode and CIDToGID streams.
   Both the internal decoder and public renderer read exactly these bytes. */
static document page(const char *dict,const char *content,const void *program,size_t length,
                     const char *unicode,const unsigned char *gids,size_t gid_size) {
  document d={0};
  const void *streams[]={content,program,unicode,gids};
  size_t sizes[]={strlen(content),length,unicode ? strlen(unicode) : 0,gid_size};
  size_t capacity=8192+strlen(dict)+sizes[0]+length+sizes[2]+gid_size,offset[9],xref;
  d.data=malloc(capacity); CHECK(d.data);
#define PRINT(...) do { int n_=snprintf((char *)d.data+d.size,capacity-d.size,__VA_ARGS__); CHECK(n_>0 && (size_t)n_<capacity-d.size); d.size+=(size_t)n_; } while(0)
  PRINT("%%PDF-1.7\n");
  offset[1]=d.size; PRINT("1 0 obj\n<< /Type /Catalog /Pages 2 0 R /F 4 0 R >>\nendobj\n");
  offset[2]=d.size; PRINT("2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] >>\nendobj\n");
  offset[3]=d.size; PRINT("3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 120] "
    "/Resources << /Font << /F 4 0 R >> >> /Contents 5 0 R >>\nendobj\n");
  offset[4]=d.size; PRINT("4 0 obj\n<< /Type /Font %s >>\nendobj\n",dict);
  for(unsigned i=0;i<4;i++) {
    const char *type=i==1 && length>=4 && !memcmp(program,"OTTO",4) ? "/Subtype /OpenType " : "";
    offset[i+5]=d.size; PRINT("%u 0 obj\n<< %s/Length %zu >>\nstream\n",i+5,type,sizes[i]);
    if(sizes[i]) { CHECK(sizes[i]<capacity-d.size); memcpy(d.data+d.size,streams[i],sizes[i]); d.size+=sizes[i]; }
    PRINT("\nendstream\nendobj\n");
  }
  xref=d.size; PRINT("xref\n0 9\n0000000000 65535 f \n");
  for(unsigned i=1;i<=8;i++) PRINT("%010zu 00000 n \n",offset[i]);
  PRINT("trailer\n<< /Size 9 /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",xref);
#undef PRINT
  OK(exr_pdf_open(d.data,d.size,&d.file,&error));
  return d;
}
static exr_status open_font(document *d) {
  return exr_pdf_font_open(d->file,exr_pdf_get(d->file,exr_pdf_root(d->file),"F"),NULL,&d->font,&error);
}
static void release(document *d) {
  exr_pdf_font_close(d->font); exr_pdf_close(d->file); free(d->data);
}
static document composite(const char *encoding,const char *metrics) {
  char dict[1024];
  snprintf(dict,sizeof(dict),"/Subtype /Type0 /Encoding /%s /DescendantFonts [<< /Subtype /CIDFontType2 %s >>]",encoding,metrics);
  return page(dict,"",NULL,0,NULL,NULL,0);
}
static exr_pdf_character one(const document *d,const void *data,size_t n) {
  exr_pdf_character ch;
  size_t at=0;
  OK(exr_pdf_font_next(d->font,data,n,&at,&ch,&error));
  CHECK(at==n && ch.text.code_bytes==n && !ch.text.utf8[ch.text.size]);
  return ch;
}
static void invalid(const document *d,const void *data,size_t n) {
  size_t at=1;
  unsigned char buf[8]={0};
  exr_pdf_character ch;
  CHECK(n<sizeof(buf)); memcpy(buf+1,data,n);
  CHECK(exr_pdf_font_next(d->font,buf,n+1,&at,&ch,&error)==EXR_FORMAT);
  CHECK(at==1 && !ch.text.size && !ch.text.code_bytes && !ch.cid && !ch.glyph_known);
}
static unsigned encode(unsigned char data[4],uint32_t code,int unicode) {
  if(!unicode && code<256) { data[0]=(unsigned char)code; return 1; }
  if(code<65536) {
    data[0]=(unsigned char)(code>>8); data[1]=(unsigned char)code; return 2;
  }
  code-=0x10000;
  data[0]=(unsigned char)(0xd8+(code>>18)); data[1]=(unsigned char)(code>>10);
  data[2]=(unsigned char)(0xdc+((code>>8)&3)); data[3]=(unsigned char)code; return 4;
}
static uint32_t mix(uint32_t h,uint32_t v) { return (h^v)*16777619u; }

/* Independently computed from Adobe cidchar/cidrange records after
   usecmap expansion. Hash sorted (scalar or legacy code, CID) pairs.
   The UCS2 extension accepts the corresponding UTF16 supplementary set. */
static uint32_t mapping_hash(const document *d,int unicode) {
  uint32_t h=2166136261u;
  for(uint32_t code=0;code<(unicode ? 0x40000u : 0x10000u);code++) {
    unsigned char raw[4];
    unsigned n=encode(raw,code,unicode);
    size_t at=0;
    exr_pdf_character ch;
    if(exr_pdf_font_next(d->font,raw,n,&at,&ch,NULL)==EXR_OK && at==n && ch.cid) {
      h=mix(mix(h,code),ch.cid);
    }
  }
  return h;
}
static void predefined(void) {
  static const struct { const char *name; uint32_t checksum; } japanese[]={
    {"V",0x9d995abbu},
    {"EUC-H",0xc5776a54u},
    {"EUC-V",0x88e66442u},
    {"90msp-RKSJ-H",0x3ef0756fu},
    {"90msp-RKSJ-V",0x970c6bb5u},
    {"90pv-RKSJ-H",0xe1143b2cu},
    {"Add-RKSJ-H",0x4951017cu},
    {"Add-RKSJ-V",0xcdac4d94u},
    {"Ext-RKSJ-H",0x9dd52d93u},
    {"Ext-RKSJ-V",0xe636e961u},
  };
  for(size_t i=0;i<sizeof(japanese)/sizeof(*japanese);i++) {
    document d=composite(japanese[i].name,"/DW 980");
    OK(open_font(&d));
    CHECK(mapping_hash(&d,0)==japanese[i].checksum);
    release(&d);
  }
  {
    document d=composite("H","/DW 980");
    const unsigned char bytes[]={0x24,0x22,0x74,0x26,0x24};
    size_t at=0; exr_pdf_character ch;
    OK(open_font(&d));
    OK(exr_pdf_font_next(d.font,bytes,sizeof(bytes),&at,&ch,&error));
    CHECK(at==2 && ch.cid==843 && ch.text.code==0x2422 && !strcmp(ch.text.utf8,"あ"));
    OK(exr_pdf_font_next(d.font,bytes,sizeof(bytes),&at,&ch,&error));
    CHECK(at==4 && ch.cid==8285);
    CHECK(exr_pdf_font_next(d.font,bytes,sizeof(bytes),&at,&ch,&error)==EXR_FORMAT);
    release(&d);
  }
  static const struct {
    const char *name;
    unsigned ascii,code,cid,bracket,horizontal,vertical;
    const char *text;
    uint32_t hash[2];
  } cases[]={
    {"UniGB-UTF16",34,0x4e2d,4559,0xff08,269,580,"中",{0x5f234546u,0x43a3c774u}},
    {"UniGB-UCS2",34,0x4e2d,4559,0xff08,269,580,"中",{0xd2a569dbu,0x99d2040au}},
    {"UniCNS-UTF16",34,0x570b,2615,0xff08,128,130,"國",{0xd2004d4bu,0xba20f324u}},
    {"UniCNS-UCS2",34,0x570b,2615,0xff08,128,130,"國",{0x4d02efe4u,0x0c36e4dfu}},
    {"UniJIS-UTF16",34,0x65e5,3284,0xff08,674,7899,"日",{0xd654df36u,0x9e1b2a04u}},
    {"UniJIS-UCS2",34,0x65e5,3284,0xff08,674,7899,"日",{0x9d2d683du,0xfe14ed5au}},
    {"UniJIS-UCS2-HW",264,0x65e5,3284,0xff08,674,7899,"日",{0xfb1bd305u,0x8e977bd2u}},
    {"UniKS-UTF16",34,0xd55c,3296,0xff08,271,8077,"한",{0xb3f86928u,0x641c9437u}},
    {"UniKS-UCS2",34,0xd55c,3296,0xff08,271,8077,"한",{0x70bf608fu,0xc3c1e304u}},
    {"GBK2K",34,0xd6d0,4559,0xa3a8,269,580,"中",{0x31c1ae63u,0xa107c28au}},
    {"GBK-EUC",846,0xd6d0,4559,0xa3a8,269,580,"中",{0xe6f00b4cu,0xaef3d1f4u}},
    {"GB-EUC",846,0xb9fa,1875,0xa3a8,269,580,"国",{0x69c268e8u,0xf5fd9804u}},
    {"B5pc",34,0xa4a4,661,0xa15d,128,130,"中",{0x748e502fu,0xc2032a5au}},
    {"ETen-B5",13681,0xb0ea,2615,0xa15d,128,130,"國",{0x779acc11u,0x2864ee56u}},
    {"90ms-RKSJ",264,0x82a0,843,0x8169,674,7899,"あ",{0x1b0b6d77u,0x50a4951du}},
    {"83pv-RKSJ",34,0x8341,926,0x8169,674,0,"ア",{0xd2c445aau,0}},
    {"KSCms-UHC",34,0xc7d1,3296,0xa3a8,271,8077,"한",{0xf4395abau,0x91a2e1e3u}}
  };
  for(size_t i=0;i<COUNT(cases);i++) for(unsigned v=0;v<2;v++) {
    char name[64],metrics[200];
    int uni=!strncmp(cases[i].name,"Uni",3);
    unsigned char data[16];
    size_t at=0,n=0;
    exr_pdf_character ch;
    unsigned bracket=v ? cases[i].vertical : cases[i].horizontal;
    snprintf(name,sizeof(name),"%s-%c",cases[i].name,v ? 'V' : 'H');
    snprintf(metrics,sizeof(metrics),"/DW 980 /W [%u [615]] /W2 [%u [-970 290 850]]",bracket,bracket);
    document d=composite(name,metrics);
    if(!bracket) { CHECK(open_font(&d)==EXR_FORMAT && !d.font); release(&d); continue; }
    OK(open_font(&d));
    const exr_pdf_font_info *info=exr_pdf_font_description(d.font);
    CHECK(info->composite && info->vertical==v && !strcmp(info->encoding_name,name));
    n+=encode(data+n,65,uni);
    n+=encode(data+n,cases[i].code,uni);
    n+=encode(data+n,cases[i].bracket,uni);
    if(uni) n+=encode(data+n,0x1f600,1);
    OK(exr_pdf_font_next(d.font,data,n,&at,&ch,&error));
    CHECK(ch.cid==cases[i].ascii && ch.text.code==65 && !strcmp(ch.text.utf8,"A") && at==(uni ? 2u : 1u));
    OK(exr_pdf_font_next(d.font,data,n,&at,&ch,&error));
    CHECK(ch.text.code==cases[i].code && ch.cid==cases[i].cid && ch.glyph==ch.cid && ch.width==980);
    CHECK(!strcmp(ch.text.utf8,cases[i].text));
    OK(exr_pdf_font_next(d.font,data,n,&at,&ch,&error));
    CHECK(ch.text.code==cases[i].bracket && ch.cid==bracket && !strcmp(ch.text.utf8,"（"));
    CHECK(ch.width==615 && ch.vertical_advance==-970 && ch.vertical_x==290 && ch.vertical_y==850);
    if(uni) {
      OK(exr_pdf_font_next(d.font,data,n,&at,&ch,&error));
      CHECK(ch.text.code==0xd83dde00 && ch.text.code_bytes==4 && ch.text.size==4 && !strcmp(ch.text.utf8,"😀"));
      invalid(&d,"\x00",1); invalid(&d,"\xd8\x00",2); invalid(&d,"\xdb\xff\xdc",3);
      invalid(&d,"\xd8\x00\x00\x41",4); invalid(&d,"\xdc\x00",2);
      ch=one(&d,"\xdb\xff\xdf\xff",4); CHECK(!strcmp(ch.text.utf8,"\xf4\x8f\xbf\xbf") && !ch.cid);
      if(!strcmp(cases[i].name,"UniJIS-UTF16")) {
        ch=one(&d,"\xd8\x2c\xdd\x32",4); CHECK(ch.cid==(v ? 12270u : 12269u));
      }
    } else {
      unsigned char bad[2]={(unsigned char)(cases[i].code>>8),0x7f};
      invalid(&d,bad,1); invalid(&d,bad,2); bad[1]=0; invalid(&d,bad,2);
      if(strstr(name,"RKSJ")) { ch=one(&d,"\xb1",1); CHECK(!strcmp(ch.text.utf8,"ｱ") && ch.cid==343); }
      if(strstr(name,"GBK")) { ch=one(&d,"\x81\x40",2); CHECK(!strcmp(ch.text.utf8,"丂") && ch.cid==10072); }
      if(strstr(name,"UHC")) { ch=one(&d,"\x81\x41",2); CHECK(!strcmp(ch.text.utf8,"갂") && ch.cid==9333); }
    }
    CHECK(at==n);
    uint32_t hash=mapping_hash(&d,uni);
    if(hash!=cases[i].hash[v]) fprintf(stderr,"%s mapped codes checksum %08x\n",name,hash);
    CHECK(hash==cases[i].hash[v]);
    release(&d);
  }
}
static void gbk2k(void) {
  for(unsigned v=0;v<2;v++) {
    document d=composite(v ? "GBK2K-V" : "GBK2K-H","/DW 950");
    const unsigned char mixed[]={0xd6,0xd0,0xce,0xc4,0x81,0x30,0x84,0x36,'A',0xa4,0xa1};
    size_t at=0;
    exr_pdf_character ch;
    OK(open_font(&d));
    OK(exr_pdf_font_next(d.font,mixed,sizeof(mixed),&at,&ch,&error));
    CHECK(at==2 && ch.cid==4559 && !strcmp(ch.text.utf8,"中"));
    OK(exr_pdf_font_next(d.font,mixed,sizeof(mixed),&at,&ch,&error));
    CHECK(at==4 && ch.cid==3795 && !strcmp(ch.text.utf8,"文"));
    OK(exr_pdf_font_next(d.font,mixed,sizeof(mixed),&at,&ch,&error));
    CHECK(at==8 && ch.cid==22354 && ch.text.code==0x81308436 && !strcmp(ch.text.utf8,"¥"));
    OK(exr_pdf_font_next(d.font,mixed,sizeof(mixed),&at,&ch,&error));
    CHECK(at==9 && ch.cid==34 && !strcmp(ch.text.utf8,"A"));
    OK(exr_pdf_font_next(d.font,mixed,sizeof(mixed),&at,&ch,&error));
    CHECK(at==sizeof(mixed) && ch.cid==(v ? 22359u : 356u) && !strcmp(ch.text.utf8,"ぁ"));
    ch=one(&d,"\xa2\xe3",2); CHECK(ch.cid==22353 && !strcmp(ch.text.utf8,"€"));
    ch=one(&d,"\x81\x39\xee\x39",4); CHECK(ch.cid==22529 && !strcmp(ch.text.utf8,"㐀"));
    ch=one(&d,"\x82\x35\x8f\x33",4); CHECK(ch.cid==30284 && !strcmp(ch.text.utf8,"龦"));
    ch=one(&d,"\x99\x33\xfc\x39",4); CHECK(ch.cid==30571 && !strcmp(ch.text.utf8,"\xf0\xac\xba\x93"));
    invalid(&d,"\x80",1); invalid(&d,"\xff",1);
    invalid(&d,"\x81\x30",2); invalid(&d,"\x81\x30\x81",3);
    invalid(&d,"\x81\x30\x80\x30",4); invalid(&d,"\x81\x30\xff\x30",4);
    invalid(&d,"\x81\x30\x81\x2f",4); invalid(&d,"\x81\x30\x81\x3a",4);
    invalid(&d,"\x81\x2f\x81\x30",4); invalid(&d,"\x81\x3a\x81\x30",4);
    /* Check every valid four-byte sequence, including holes. The reference
       hashes Adobe GBK2K-H code, CID and GB1-UCS2 bytes (UniGB for the
       supplement 6 additions). No vertical overrides are four bytes long. */
    uint32_t h=2166136261u;
    for(unsigned a=0x81;a<=0xfe;a++) for(unsigned b=0x30;b<=0x39;b++)
      for(unsigned c=0x81;c<=0xfe;c++) for(unsigned e=0x30;e<=0x39;e++) {
        const unsigned char raw[]={(unsigned char)a,(unsigned char)b,(unsigned char)c,(unsigned char)e};
        uint32_t code=(a<<24)|(b<<16)|(c<<8)|e;
        ch=one(&d,raw,4);
        CHECK(ch.text.code==code);
        if(!ch.cid) { CHECK(!strcmp(ch.text.utf8,"\xef\xbf\xbd")); continue; }
        h=mix(mix(h,code),ch.cid);
        for(size_t j=0;j<ch.text.size;j++) h=mix(h,(unsigned char)ch.text.utf8[j]);
      }
    CHECK(h==0x5fd5a09au);
    release(&d);
  }
  document d=page("/Subtype /Type0 /Encoding /GBK2K-V /ToUnicode 7 0 R "
                  "/DescendantFonts [<< /Subtype /CIDFontType0 /W [30284 [455]] >>]","",NULL,0,
                  "begincmap /CMapType 2 def 3 begincodespacerange <00><7f> <81308130><fe39fe39> "
                  "<8140><fefe> endcodespacerange 1 beginbfchar <82358f33> <0058> endbfchar endcmap",NULL,0);
  OK(open_font(&d));
  exr_pdf_character ch=one(&d,"\x82\x35\x8f\x33",4);
  CHECK(ch.text.code==0x82358f33 && ch.cid==30284 && ch.width==455 && !strcmp(ch.text.utf8,"X"));
  CHECK(!strcmp(one(&d,"\xd6\xd0",2).text.utf8,"中"));
  release(&d);
}
static void unijis_utf8(void) {
  static const uint32_t checksum[]={0x711c5336u,0xe7c0b504u};
  for(unsigned v=0;v<2;v++) {
    document d=composite(v ? "UniJIS-UTF8-V" : "UniJIS-UTF8-H",
                         "/DW 980 /W [7899 [615]] /W2 [7899 [-970 290 850]]");
    OK(open_font(&d));
    CHECK(exr_pdf_font_description(d.font)->vertical==v);
    const unsigned char mixed[]="A¥日本（\xf0\x9b\x84\xb2";
    const unsigned cids[]={34,61,3284,3722,v ? 7899u : 674u,v ? 12270u : 12269u};
    const unsigned ends[]={1,3,6,9,12,16};
    size_t at=0;
    for(size_t i=0;i<COUNT(cids);i++) {
      exr_pdf_character ch;
      OK(exr_pdf_font_next(d.font,mixed,sizeof(mixed)-1,&at,&ch,&error));
      CHECK(at==ends[i] && ch.cid==cids[i] && ch.glyph==ch.cid);
      if(i==4 && v) CHECK(ch.width==615 && ch.vertical_advance==-970 && ch.vertical_x==290 && ch.vertical_y==850);
    }
    invalid(&d,"\x80",1); invalid(&d,"\xc2",1); invalid(&d,"\xe6\x97",2); invalid(&d,"\xf0\x9b\x84",3);
    invalid(&d,"\xc2\x41",2); invalid(&d,"\xe6\x97\x41",3); invalid(&d,"\xf0\x9b\x84\x41",4);
    invalid(&d,"\xc0\x80",2); invalid(&d,"\xe0\x9f\xbf",3); invalid(&d,"\xf0\x8f\xbf\xbf",4);
    invalid(&d,"\xed\xa0\x80",3); invalid(&d,"\xf4\x90\x80\x80",4); invalid(&d,"\xf5\x80\x80\x80",4);
    /* Hash the raw UTF-8 keys and CIDs from Adobe's UniJIS-UTF8-H/V.
       Unassigned scalars still preserve their Unicode text with CID 0. */
    uint32_t h=2166136261u;
    for(uint32_t cp=0;cp<=0x10ffff;cp++) {
      if(cp>=0xd800 && cp<=0xdfff) continue;
      char raw[256];
      size_t n=exr_pdf_encode_scalar(cp,raw);
      exr_pdf_character ch=one(&d,raw,n);
      uint32_t code=0;
      for(size_t j=0;j<n;j++) code=(code<<8)|(unsigned char)raw[j];
      CHECK(ch.text.code==code && ch.text.size==n && !memcmp(ch.text.utf8,raw,n));
      if(ch.cid) h=mix(mix(h,code),ch.cid);
    }
    CHECK(h==checksum[v]);
    release(&d);
  }
  document d=page("/Subtype /Type0 /Encoding /UniJIS-UTF8-V /ToUnicode 7 0 R "
                  "/DescendantFonts [<< /Subtype /CIDFontType0 >>]","",NULL,0,
                  "begincmap /CMapType 2 def 4 begincodespacerange <00><7f> <c080><dfbf> "
                  "<e08080><efbfbf> <f0808080><f7bfbfbf> endcodespacerange "
                  "2 beginbfchar <e697a5> <0058> <f09b84b2> <0059> endbfchar endcmap",NULL,0);
  OK(open_font(&d));
  exr_pdf_character ch=one(&d,"日",3); CHECK(ch.cid==3284 && !strcmp(ch.text.utf8,"X"));
  ch=one(&d,"\xf0\x9b\x84\xb2",4); CHECK(ch.cid==12270 && !strcmp(ch.text.utf8,"Y"));
  CHECK(!strcmp(one(&d,"本",3).text.utf8,"本"));
  release(&d);
}
static void collections(void) {
  static const struct { const char *ordering; unsigned cid; const char *expected; uint32_t hash; } rows[]={
    {"GB1",4559,"中",0x6522a68fu},{"CNS1",2615,"國",0xf9858dfau},
    {"Japan1",3284,"日",0x70b3a4b0u},{"Korea1",3296,"한",0x05e085d0u}
  };
  for(size_t i=0;i<COUNT(rows);i++) for(unsigned v=0;v<2;v++) {
    char metrics[200]; unsigned char buf[4];
    snprintf(metrics,sizeof(metrics),"/CIDSystemInfo << /Registry (Adobe) /Ordering (%s) /Supplement 0 >>",rows[i].ordering);
    document d=composite(v ? "Identity-V" : "Identity-H",metrics);
    OK(open_font(&d)); CHECK(exr_pdf_font_description(d.font)->vertical==v);
    encode(buf,rows[i].cid,1);
    exr_pdf_character ch=one(&d,buf,2);
    CHECK(ch.cid==rows[i].cid && !strcmp(ch.text.utf8,rows[i].expected));
    if(!v) {
      /* bfchar/bfrange targets, including sequences, holes and the final CID. */
      uint32_t h=2166136261u;
      for(unsigned cid=0;cid<=65535;cid++) {
        encode(buf,cid,1); ch=one(&d,buf,2); h=mix(h,cid);
        for(size_t j=0;j<ch.text.size;j++) h=mix(h,(unsigned char)ch.text.utf8[j]);
      }
      CHECK(h==rows[i].hash);
    }
    release(&d);
  }
  document d=composite("Identity-H","/CIDSystemInfo << /Registry (Other) /Ordering (GB1) >>");
  OK(open_font(&d)); CHECK(!strcmp(one(&d,"\0\x22",2).text.utf8,"\xef\xbf\xbd")); release(&d);
  d=composite("UniJIS-UTF16-H-extra",""); CHECK(open_font(&d)==EXR_FORMAT && !d.font); release(&d);
}
static void overrides(void) {
  static const char unicode[]="begincmap /CMapType 2 def "
    "3 begincodespacerange <0000> <d7ff> <e000> <ffff> <d800dc00> <dbffdfff> endcodespacerange "
    "5 beginbfchar <0041> <00660069> <7532> <4e59> <d842dfb7> <0042> <0042> <> <0043> <fffd> endbfchar endcmap";
  unsigned char gids[70]={0};
  gids[69]=3;
  document d=page("/Subtype /Type0 /Encoding /UniJIS-UTF16-H /ToUnicode 7 0 R "
                  "/DescendantFonts [<< /Subtype /CIDFontType2 /CIDToGIDMap 8 0 R /DW 900 /W [34 [510] 13706 [770]] >>]",
                  "",NULL,0,unicode,gids,sizeof(gids));
  OK(open_font(&d));
  exr_pdf_character ch=one(&d,"\0A",2);
  CHECK(ch.text.code==65 && ch.cid==34 && ch.glyph==3 && ch.width==510 && !strcmp(ch.text.utf8,"fi"));
  /* A hole preserves the predefined mapping. An explicit empty target
     or U+FFFD must still win, including for a known character. */
  CHECK(!strcmp(one(&d,"\x4e\x2d",2).text.utf8,"中"));
  CHECK(one(&d,"\0B",2).text.size==0);
  CHECK(!strcmp(one(&d,"\0C",2).text.utf8,"\xef\xbf\xbd"));
  ch=one(&d,"\x75\x32",2); CHECK(ch.cid==2005 && ch.glyph==0 && ch.width==900 && !strcmp(ch.text.utf8,"乙"));
  ch=one(&d,"\xd8\x42\xdf\xb7",4);
  CHECK(ch.cid==13706 && ch.width==770 && ch.text.code==0xd842dfb7 && !strcmp(ch.text.utf8,"B"));
  release(&d);
  d=page("/Subtype /Type0 /Encoding /GBK-EUC-V /ToUnicode 7 0 R "
         "/DescendantFonts [<< /Subtype /CIDFontType0 /W [580 [550]] >>]","",NULL,0,
         "begincmap /CMapType 2 def 2 begincodespacerange <00> <80> <8140> <fefe> endcodespacerange "
         "2 beginbfchar <41> <0058> <a3a8> <0059> endbfchar endcmap",NULL,0);
  OK(open_font(&d)); ch=one(&d,"A",1); CHECK(ch.cid==846 && !strcmp(ch.text.utf8,"X"));
  CHECK(!strcmp(one(&d,"\xd6\xd0",2).text.utf8,"中"));
  ch=one(&d,"\xa3\xa8",2); CHECK(ch.cid==580 && ch.width==550 && !strcmp(ch.text.utf8,"Y")); release(&d);
  d=page("/Subtype /Type0 /Encoding /UniGB-UTF16-H /ToUnicode 7 0 R /DescendantFonts [<< /Subtype /CIDFontType2 >>]",
         "",NULL,0,"begincmap /CMapType 2 def 1 begincodespacerange <00> <ff> endcodespacerange endcmap",NULL,0);
  OK(open_font(&d)); invalid(&d,"\0A",2); release(&d);
}
static unsigned char *fixture(const char *dir,const char *name,size_t *size) {
  char path[4096]; FILE *file; long n; unsigned char *data;
  snprintf(path,sizeof(path),"%s/fonts/%s",dir,name); file=fopen(path,"rb");
  CHECK(file && !fseek(file,0,SEEK_END)); n=ftell(file); CHECK(n>0); rewind(file);
  *size=(size_t)n; data=malloc(*size);
  CHECK(data && fread(data,1,*size,file)==*size); fclose(file);
  return data;
}
static uint32_t glyph(exr_pdf_face *face,const exr_pdf_character *ch) {
  uint32_t gid;
  OK(exr_pdf_face_glyph(face,ch,&gid,&error)); return gid;
}
static double outline_width(exr_pdf_face *face,const exr_pdf_character *ch) {
  exr_vector_segment *s=NULL;
  exr_raster_work work={0};
  size_t count;
  double left=1e7,right=-1e7;
  OK(exr_pdf_face_outline(face,ch,&s,&count,&work,NULL,&error)); CHECK(count>2);
  for(size_t i=0;i<count;i++) if(s[i].verb!=EXR_VECTOR_CLOSE) {
    if(s[i].points[0].x<left) left=s[i].points[0].x;
    if(s[i].points[0].x>right) right=s[i].points[0].x;
  }
  free(s); return right-left;
}
static void mask_width(exr_pdf_face *face,const exr_pdf_character *ch,double ink) {
  exr_raster_work work={0}; exr_bitmap mask;
  int x,y;
  const double matrix[]={.05,0,0,-.05,0,50};
  OK(exr_pdf_face_mask(face,ch,matrix,&mask,&x,&y,&work,NULL,&error));
  CHECK(mask.channels==1 && fabs(mask.width-ink*.05)<=1);
}
static exr_fixed_document *public_pdf(const document *d,const exr_font_input *source) {
  exr_font *font=NULL;
  exr_fixed_open_options options={0};
  exr_fixed_document *pdf=NULL;
  OK(exr_font_create_glyphs(source,1,&font,&error));
  options.struct_size=sizeof(options); options.fallback_font=font;
  OK(exr_fixed_open_memory(EXR_PDF,d->data,d->size,&options,&pdf,&error));
  exr_font_free(font); return pdf;
}
static void rendered(exr_fixed_document *pdf) {
  exr_bitmap bitmap={0};
  unsigned ink=0;
  OK(exr_fixed_render(pdf,0,1,NULL,&bitmap,&error));
  CHECK(bitmap.width==120 && bitmap.height==120 && bitmap.channels==4);
  for(unsigned y=0;y<bitmap.height;y++) for(unsigned x=0;x<bitmap.width;x++)
    ink+=bitmap.pixels[y*bitmap.stride+4*x]<160;
  CHECK(ink>10);
  exr_bitmap_free(&bitmap);
}
static void public_cjk(FT_Library library,const char *dir) {
  size_t size,n;
  unsigned char *data=fixture(dir,"fallback.ttf",&size);
  exr_font_input source={data,size,0};
  document d=page("/Subtype /Type0 /Encoding /UniGB-UTF16-V /DescendantFonts [<< /Subtype /CIDFontType0 "
                  "/DW 950 /W [2122 [630]] /W2 [2122 [-920 270 840]] >>]",
                  "BT /F 20 Tf 60 90 Td <75327532> Tj ET",NULL,0,NULL,NULL,0);
  OK(open_font(&d));
  exr_pdf_character ch=one(&d,"\x75\x32",2);
  exr_pdf_face *face=NULL;
  CHECK(exr_pdf_face_open(library,d.font,NULL,&face,NULL,&error)==EXR_FORMAT && !face);
  OK(exr_pdf_face_open(library,d.font,&source,&face,NULL,&error));
  CHECK(glyph(face,&ch)==3); NEAR(outline_width(face,&ch),560);
  exr_fixed_document *pdf=public_pdf(&d,&source);
  exr_fixed_text *text=NULL;
  OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
  CHECK(!strcmp(exr_fixed_text_string(text,&n),"甲甲") && n==6);
  const exr_text_region *r=exr_fixed_text_regions(text,&n);
  CHECK(n==2 && (r[0].flags&EXR_REGION_VERTICAL) && r[1].start==3);
  NEAR(r[0].quad[0],53.7); NEAR(r[0].quad[1],90); NEAR(r[0].quad[3],71.6);
  NEAR(r[0].quad[4],66.3); NEAR(r[1].quad[1],71.6);
  rendered(pdf); exr_fixed_text_free(text); exr_fixed_free(pdf);
  document second=page("/Subtype /Type0 /Encoding /GBK-EUC-H /DescendantFonts [<< /Subtype /CIDFontType2 "
                       "/W [2122 [450]] >>]","BT /F 20 Tf 20 60 Td <bcd7bcd7> Tj ET",NULL,0,NULL,NULL,0);
  OK(open_font(&second)); ch=one(&second,"\xbc\xd7",2);
  CHECK(ch.glyph==2122 && exr_pdf_face_matches(face,second.font,&source));
  exr_pdf_face *shared=NULL;
  OK(exr_pdf_face_open_shared(library,second.font,&source,face,&shared,NULL,&error)); exr_pdf_face_close(face);
  CHECK(glyph(shared,&ch)==3); NEAR(outline_width(shared,&ch),400); exr_pdf_face_close(shared);
  pdf=public_pdf(&second,&source);
  OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
  r=exr_fixed_text_regions(text,&n); CHECK(n==2 && !r[1].flags);
  NEAR(r[0].quad[2],29); NEAR(r[1].quad[0],29); NEAR(r[1].quad[2],38);
  rendered(pdf); exr_fixed_text_free(text); exr_fixed_free(pdf);
  release(&second); release(&d); free(data);
}
#ifdef EXR_SMALL_GLYPH_GRID
static unsigned grid_random(uint32_t *seed) {
  *seed^=*seed<<13;*seed^=*seed>>17;*seed^=*seed<<5;return *seed;
}
static void small_glyph_grids(FT_Library library) {
  uint32_t state=0xc0719171u;
  FT_Vector points[64];
  unsigned char tags[64],actual[258],expected[256];
  unsigned short ends[8];
  FT_Outline o={0};o.points=points;o.tags=tags;o.contours=ends;
  /* Include grid corners, touching contours and implied conic points.
     The oracle is the linked FreeType renderer on the very same outline. */
  for(unsigned n=0;n<20000;n++) {
    unsigned w=1+grid_random(&state)%16,h=1+grid_random(&state)%16,kind=n%5;
    unsigned k=0;
    o.n_contours=(unsigned short)(kind==4 ? 1+grid_random(&state)%6 : 1);
    for(unsigned c=0;c<o.n_contours;c++) {
      unsigned count=kind==0 ? 3 : kind==3 ? 4 : 3+grid_random(&state)%6;
      for(unsigned j=0;j<count;j++,k++) {
        points[k].x=grid_random(&state)%(64*w+1);points[k].y=grid_random(&state)%(64*h+1);
        if(!(grid_random(&state)&3)) points[k].x=64*(grid_random(&state)%(1+w));
        if(!(grid_random(&state)&3)) points[k].y=64*(grid_random(&state)%(1+h));
        tags[k]=kind==3 && (j==1 || j==2) ? FT_CURVE_TAG_CUBIC :
          (kind==2 || kind==4) && (grid_random(&state)&1) ? FT_CURVE_TAG_CONIC : FT_CURVE_TAG_ON;
      }
      ends[c]=(unsigned short)(k-1);
    }
    o.n_points=(unsigned short)k;
    FT_Bitmap ref={0};ref.pitch=(int)w;ref.width=w;ref.rows=h;ref.buffer=expected;
    ref.pixel_mode=FT_PIXEL_MODE_GRAY;ref.num_grays=256;
    memset(expected,0,sizeof(expected));memset(actual,0x99,sizeof(actual));
    CHECK(!FT_Outline_Get_Bitmap(library,&o,&ref));
    CHECK(exr_pdf_glyph_grid(&o,w,h,actual+1));
    CHECK(actual[0]==0x99 && actual[1+w*h]==0x99 && !memcmp(actual+1,expected,w*h));
  }
  /* Focused single-edge crossing tests covering all sign quadrants, exact
     reciprocal ties (including zero numerator), borders and both windings. */
  {
    static const int cases[][3][2]={
      {{103,75},{128,100},{103,100}},
      {{103,76},{128,64},{103,100}},
      {{103,75},{153,125},{103,125}},
      {{103,125},{153,75},{103,75}},
      {{256,89},{231,100},{256,115}},
      {{256,100},{231,75},{256,70}},
      {{0,110},{90,70},{0,70}},
      {{89,103},{114,128},{114,103}},
      {{76,103},{64,128},{100,103}},
      {{75,103},{125,153},{125,103}},
      {{125,103},{75,153},{75,103}},
      {{89,256},{100,231},{115,256}},
      {{100,256},{75,231},{70,256}},
      {{110,0},{70,90},{70,0}},
      {{110,210},{80,256},{120,256}}
    };
    o.n_contours=1;o.n_points=3;o.flags=0;ends[0]=2;
    tags[0]=tags[1]=tags[2]=FT_CURVE_TAG_ON;
    for(size_t i=0;i<sizeof(cases)/sizeof(*cases);i++) {
      for(int rev=0;rev<2;rev++) {
        for(int j=0;j<3;j++) {
          int idx=rev ? 2-j : j;
          points[j].x=cases[i][idx][0];
          points[j].y=cases[i][idx][1];
        }
        FT_Bitmap ref={0};ref.pitch=4;ref.width=4;ref.rows=4;ref.buffer=expected;
        ref.pixel_mode=FT_PIXEL_MODE_GRAY;ref.num_grays=256;
        memset(expected,0,16);memset(actual,0x99,18);
        CHECK(!FT_Outline_Get_Bitmap(library,&o,&ref));
        CHECK(exr_pdf_glyph_grid(&o,4,4,actual+1));
        CHECK(actual[0]==0x99 && actual[17]==0x99 && !memcmp(actual+1,expected,16));
      }
    }
  }
  /* Focused quadratic decomposition cases: odd-sum 26.6 midpoints at
     first/last and interior pairs, consecutive off-curve starts, single-point
     and multi-contour closure, high tag bits, cubic fallback and malformed tags. */
  {
    static const struct {
      unsigned short n_points,n_contours;
      unsigned short ends[6];
      FT_Vector pts[13];
      unsigned char tags[13];
    } conic_cases[]={
      /* Both ends off-curve with odd sums on every midpoint pair. */
      {4,1,{3},{{13,19},{380,42},{491,431},{44,490}},
       {FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CONIC}},
      /* Same contour with upper tag bits set; low 2-bit tags remain On/Conic. */
      {4,1,{3},{{13,19},{380,42},{491,431},{44,490}},
       {FT_CURVE_TAG_CONIC|0x04,FT_CURVE_TAG_CONIC|0x08,FT_CURVE_TAG_CONIC|0x10,FT_CURVE_TAG_CONIC|0xf0}},
      /* Consecutive off-curve start ending on-curve. */
      {4,1,{3},{{17,21},{250,44},{463,415},{290,480}},
       {FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CONIC,FT_CURVE_TAG_ON}},
      /* On-curve start ending off-curve. */
      {4,1,{3},{{290,480},{17,21},{250,44},{463,415}},
       {FT_CURVE_TAG_ON,FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CONIC}},
      /* Single-point ON, single-point CONIC, 2-point CONIC/ON, 2-point CONIC/CONIC,
         outer odd-sum all-CONIC contour, and opposite-winding inner triangle. */
      {13,6,{0,1,3,5,9,12},
       {{128,128},{257,259},{101,103},{150,152},{201,203},{250,252},
        {13,19},{380,42},{491,431},{44,490},{191,193},{195,317},{317,195}},
       {FT_CURVE_TAG_ON,FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CONIC,FT_CURVE_TAG_ON,
        FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CONIC,
        FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CONIC,FT_CURVE_TAG_ON,FT_CURVE_TAG_ON,FT_CURVE_TAG_ON}},
      /* Valid cubic outline must fall back to FreeType and match. */
      {4,1,{3},{{32,32},{128,460},{384,460},{480,32}},
       {FT_CURVE_TAG_ON,FT_CURVE_TAG_CUBIC,FT_CURVE_TAG_CUBIC,FT_CURVE_TAG_ON}},
      /* Mixed conic + cubic contours must fall back to FreeType and match. */
      {7,2,{2,6},{{20,20},{120,200},{200,20},{260,32},{320,440},{440,440},{480,32}},
       {FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CONIC,FT_CURVE_TAG_ON,
        FT_CURVE_TAG_ON,FT_CURVE_TAG_CUBIC,FT_CURVE_TAG_CUBIC,FT_CURVE_TAG_ON}}
    };
    o.flags=0;
    for(size_t i=0;i<COUNT(conic_cases);i++) {
      o.n_points=conic_cases[i].n_points;
      o.n_contours=conic_cases[i].n_contours;
      memcpy(ends,conic_cases[i].ends,o.n_contours*sizeof(*ends));
      memcpy(points,conic_cases[i].pts,o.n_points*sizeof(*points));
      memcpy(tags,conic_cases[i].tags,o.n_points);
      FT_Bitmap ref={0};ref.pitch=8;ref.width=8;ref.rows=8;ref.buffer=expected;
      ref.pixel_mode=FT_PIXEL_MODE_GRAY;ref.num_grays=256;
      memset(expected,0,64);memset(actual,0x99,66);
      CHECK(!FT_Outline_Get_Bitmap(library,&o,&ref));
      CHECK(exr_pdf_glyph_grid(&o,8,8,actual+1));
      CHECK(actual[0]==0x99 && actual[65]==0x99 && !memcmp(actual+1,expected,64));
    }
    /* Malformed tags (including cubic and low 2-bit tag 3) must preserve
       FreeType's exact return/fallback behavior without corrupting dst. */
    static const unsigned char bad_tags[][3]={
      {FT_CURVE_TAG_CONIC,0x03,FT_CURVE_TAG_ON},
      {FT_CURVE_TAG_CONIC,0xff,FT_CURVE_TAG_ON},
      {FT_CURVE_TAG_CONIC,FT_CURVE_TAG_CUBIC,FT_CURVE_TAG_ON},
      {FT_CURVE_TAG_ON,FT_CURVE_TAG_CUBIC,FT_CURVE_TAG_ON},
      {0x03,FT_CURVE_TAG_ON,FT_CURVE_TAG_ON}
    };
    o.n_contours=1;o.n_points=3;ends[0]=2;
    points[0]=(FT_Vector){32,32};points[1]=(FT_Vector){240,440};points[2]=(FT_Vector){460,32};
    for(size_t i=0;i<COUNT(bad_tags);i++) {
      memcpy(tags,bad_tags[i],3);
      FT_Bitmap ref={0};ref.pitch=8;ref.width=8;ref.rows=8;ref.buffer=expected;
      ref.pixel_mode=FT_PIXEL_MODE_GRAY;ref.num_grays=256;
      memset(expected,0,64);memset(actual,0x55,sizeof(actual));
      int ft_err=FT_Outline_Get_Bitmap(library,&o,&ref);
      int ok=exr_pdf_glyph_grid(&o,8,8,actual+1);
      /* FreeType accepts some reserved tags. An incomplete cubic
         pair must still fail and leave the output untouched. */
      CHECK(ok==!ft_err);
      if(i==2 || i==3) CHECK(!ok);
      if(ok) CHECK(actual[0]==0x55 && actual[65]==0x55 && !memcmp(actual+1,expected,64));
      else for(size_t j=0;j<sizeof(actual);j++) CHECK(actual[j]==0x55);
    }
  }
  /* Reject out-of-bounds outlines and unsupported fill rules before writing. */
  memset(actual,0x55,sizeof(actual));
  CHECK(!exr_pdf_glyph_grid(&o,17,16,actual));
  CHECK(!exr_pdf_glyph_grid(&o,16,0,actual));
  o.flags=FT_OUTLINE_EVEN_ODD_FILL;CHECK(!exr_pdf_glyph_grid(&o,16,16,actual));
  o.flags=FT_OUTLINE_OVERLAP;CHECK(!exr_pdf_glyph_grid(&o,16,16,actual));
  o.flags=0;
  CHECK(!exr_pdf_glyph_grid(NULL,4,4,actual));
  CHECK(!exr_pdf_glyph_grid(&o,16,16,NULL));
  points[0].x=-1;CHECK(!exr_pdf_glyph_grid(&o,16,16,actual));
  points[0].x=1025;CHECK(!exr_pdf_glyph_grid(&o,16,16,actual));
  points[0].x=0;ends[0]=o.n_points;CHECK(!exr_pdf_glyph_grid(&o,16,16,actual));
  ends[0]=1;o.n_points=2;o.n_contours=1;
  tags[0]=FT_CURVE_TAG_CUBIC;tags[1]=FT_CURVE_TAG_ON;
  CHECK(!exr_pdf_glyph_grid(&o,16,16,actual));
  for(size_t i=0;i<sizeof(actual);i++) CHECK(actual[i]==0x55);
}
#endif
static void oversized_cid_cells(void) {
  /* Each glyph is 20 pt on a 24 pt baseline grid. Using the whole
     font's vertical extent would make the top line steal the next hit. */
  document d=page("/Subtype /Type0 /Encoding /UniGB-UTF16-H /DescendantFonts [<<"
    " /Subtype /CIDFontType0 /FontDescriptor << /FontBBox [-997 -1049 2929 1809]"
    " /Ascent 1809 /Descent -1049 /CapHeight 729 >> >>]",
    "BT /F 20 Tf 20 84 Td <7532> Tj 0 -24 Td <7532> Tj ET",NULL,0,NULL,NULL,0);
  exr_fixed_document *pdf=NULL;
  exr_fixed_text *text=NULL;
  size_t n=0,hit=SIZE_MAX;
  OK(exr_fixed_open_memory(EXR_PDF,d.data,d.size,NULL,&pdf,&error));
  OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
  const exr_text_region *r=exr_fixed_text_regions(text,&n);
  CHECK(r && n==2 && !r[0].flags && !r[1].flags);
  OK(exr_fixed_text_hit(text,30,67.6,0,0,NULL,&hit,&error));
  CHECK(hit==1);
  OK(exr_fixed_text_hit(text,30,91.6,0,0,NULL,&hit,&error));
  CHECK(hit==0);
  OK(exr_fixed_text_hit(text,30,79.6,0,0,NULL,&hit,&error));
  CHECK(hit==SIZE_MAX);
  NEAR(r[0].quad[1],81.6);NEAR(r[0].quad[5],101.6);
  NEAR(r[1].quad[1],57.6);NEAR(r[1].quad[5],77.6);
  exr_fixed_text_free(text);exr_fixed_free(pdf);release(&d);
  const struct { const char *encoding,*metrics;double ascent,descent; } cases[]={
    {"Identity-H","/FontBBox [-1000 -1050 2930 1810] /Ascent 1810 /Descent -1050",880,-120},
    {"Identity-H","/FontBBox [-984 -440 1822 1060] /Ascent 1060 /Descent -440",810,-190},
    {"Identity-H","/FontBBox [-984 -439 1822 1060] /Ascent 1060 /Descent -439",1060,-439},
    {"Identity-V","/FontBBox [-984 -440 1822 1060] /Ascent 1060 /Descent -440",1060,-440},
    {"Identity-V","/FontBBox [-1000 -1050 2930 1810] /Ascent 1810 /Descent -1050",1810,-1050},
    {"Identity-H","/FontBBox [-1000 -1050 2930 1810] /Ascent 1050 /Descent -220",1050,-220},
    {"Identity-H","/FontBBox [-1000 -1050 2930 1810] /Ascent 1810",1810,-1050},
    {"Identity-H","/FontBBox [-1000 -1050 2930 1810] /Descent -1050",1810,-1050},
    {"Identity-H","/FontBBox [-1000 -1050 2930 1810] /Ascent 1810 /Descent -1049",1810,-1049},
    {"Identity-H","/FontBBox [0 -1050 1000 1810] /Ascent 1810 /Descent -1050",1810,-1050},
    {"Identity-H","/FontBBox [-1000 -300 2910 2100] /Ascent 2100 /Descent -300",2100,-300},
    {"Identity-H","/FontBBox [-1000 -200 2910 900] /Ascent 900 /Descent -200",900,-200}
  };
  for(size_t i=0;i<sizeof(cases)/sizeof(*cases);i++) {
    char descriptor[256];
    snprintf(descriptor,sizeof(descriptor),"/FontDescriptor << %s >>",cases[i].metrics);
    d=composite(cases[i].encoding,descriptor);
    OK(open_font(&d));
    const exr_pdf_font_info *f=exr_pdf_font_description(d.font);
    NEAR(f->ascent,cases[i].ascent);NEAR(f->descent,cases[i].descent);
    release(&d);
  }
  /* A simple TrueType subset can supply the same kind of extrema, for
     example the mathematical numerals on the line above a CID string. */
  d=page("/Subtype /TrueType /BaseFont /Formula /Encoding /WinAnsiEncoding "
    "/FirstChar 48 /LastChar 48 /Widths [500] "
    "/FontDescriptor << /FontBBox [-1475 -2464 2868 3117] /Ascent 3117 /Descent -2464 >>",
    "",NULL,0,NULL,NULL,0);
  OK(open_font(&d));
  NEAR(exr_pdf_font_description(d.font)->ascent,826.5);
  NEAR(exr_pdf_font_description(d.font)->descent,-173.5);
  release(&d);
}
static void adjusted_cjk_cells(void) {
  const char *dict="/Subtype /Type0 /Encoding /UniGB-UTF16-H /DescendantFonts [<<"
                   " /Subtype /CIDFontType0 /DW 1000 >>]";
  document d=page(dict,"BT /F 20 Tf 10 85 Td [<3001> 500 <7532>] TJ "
    "0 -25 Td <30017532> Tj 0 -25 Td [<7532> 500 <7532>] TJ ET",NULL,0,NULL,NULL,0);
  exr_fixed_document *pdf=NULL;
  exr_fixed_text *text=NULL;
  size_t n=0,hit=SIZE_MAX;
  OK(exr_fixed_open_memory(EXR_PDF,d.data,d.size,NULL,&pdf,&error));
  OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
  const exr_text_region *r=exr_fixed_text_regions(text,&n);
  CHECK(r && n==6);
  NEAR(r[0].quad[2],20);NEAR(r[0].quad[4],20);NEAR(r[1].quad[0],20);
  NEAR(r[2].quad[2],30);NEAR(r[3].quad[0],30);
  NEAR(r[4].quad[2],30);NEAR(r[5].quad[0],20);
  OK(exr_fixed_text_hit(text,28,90,0,0,NULL,&hit,&error));CHECK(hit==1);
  exr_fixed_text_free(text);exr_fixed_free(pdf);release(&d);
  /* The first three spaces are blank paragraphs behind another text
     object. The last space belongs to a word and keeps its cell. */
  d=page(dict,"BT /F 10 Tf 15 90 Td <0020> Tj 0 -15 Td <0020> Tj 0 -15 Td <0020> Tj ET "
              "BT /F 10 Tf 15 75 Td <753200207532> Tj ET",NULL,0,NULL,NULL,0);
  OK(exr_fixed_open_memory(EXR_PDF,d.data,d.size,NULL,&pdf,&error));
  OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
  r=exr_fixed_text_regions(text,&n);
  CHECK(r && n==6);
  for(size_t i=0;i<3;i++) { NEAR(r[i].quad[0],15);NEAR(r[i].quad[2],i==1 ? 15 : 25); }
  NEAR(r[4].quad[0],25);NEAR(r[4].quad[2],35);
  OK(exr_fixed_text_hit(text,20,78,0,0,NULL,&hit,&error));CHECK(hit==3);
  OK(exr_fixed_text_hit(text,30,78,0,0,NULL,&hit,&error));CHECK(hit==4);
  exr_fixed_text_free(text);exr_fixed_free(pdf);release(&d);
  /* A smaller digit follows a compressed ideographic comma and an
     overprinted blank. Leave punctuation on a different row intact. */
  d=page(dict,"BT /F 20 Tf 10 90 Td <3001> Tj /F 10 Tf 10 0 Td <0032> Tj "
              "/F 20 Tf -10 -30 Td <0020> Tj /F 10 Tf 0 0 Td <0030> Tj "
              "/F 20 Tf 0 -25 Td <3001> Tj /F 10 Tf 10 -18 Td <0031> Tj ET",NULL,0,NULL,NULL,0);
  OK(exr_fixed_open_memory(EXR_PDF,d.data,d.size,NULL,&pdf,&error));
  OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
  r=exr_fixed_text_regions(text,&n);CHECK(r && n==6);
  NEAR(r[0].quad[2],20);NEAR(r[1].quad[0],20);
  NEAR(r[2].quad[2],10);NEAR(r[3].quad[0],10);
  NEAR(r[4].quad[2],30);NEAR(r[5].quad[0],20);
  OK(exr_fixed_text_hit(text,25,93,0,0,NULL,&hit,&error));CHECK(hit==1);
  OK(exr_fixed_text_hit(text,15,63,0,0,NULL,&hit,&error));CHECK(hit==3);
  exr_fixed_text_free(text);exr_fixed_free(pdf);release(&d);
  d=page(dict,"BT /F 10 Tf 10 90 Td <0020002000200020> Tj 10 0 Td <0032> Tj "
              "0 -25 Td [<FF3D> 500 <0039>] TJ ET",NULL,0,NULL,NULL,0);
  OK(exr_fixed_open_memory(EXR_PDF,d.data,d.size,NULL,&pdf,&error));
  OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
  r=exr_fixed_text_regions(text,&n);CHECK(r && n==7);
  NEAR(r[0].quad[2],20);NEAR(r[1].quad[2],20);
  NEAR(r[2].quad[2],40);NEAR(r[3].quad[2],50);NEAR(r[5].quad[2],25);
  OK(exr_fixed_text_hit(text,25,93,0,0,NULL,&hit,&error));CHECK(hit==4);
  OK(exr_fixed_text_hit(text,30,68,0,0,NULL,&hit,&error));CHECK(hit==6);
  exr_fixed_text_free(text);exr_fixed_free(pdf);release(&d);
  d=page(dict,"BT /F 10 Tf 15 75 Td [<0020> 1000 <7532>] TJ "
              "0 -20 Td [<0020> 600 <7532>] TJ ET",NULL,0,NULL,NULL,0);
  OK(exr_fixed_open_memory(EXR_PDF,d.data,d.size,NULL,&pdf,&error));
  OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
  r=exr_fixed_text_regions(text,&n);CHECK(r && n==4);
  NEAR(r[0].quad[2],15);NEAR(r[2].quad[2],19);
  OK(exr_fixed_text_hit(text,20,78,0,0,NULL,&hit,&error));CHECK(hit==1);
  OK(exr_fixed_text_hit(text,17,58,0,0,NULL,&hit,&error));CHECK(hit==2);
  OK(exr_fixed_text_hit(text,21,58,0,0,NULL,&hit,&error));CHECK(hit==3);
  exr_fixed_text_free(text);exr_fixed_free(pdf);release(&d);
  /* Do not infer a CJK advance for arbitrary three-byte destinations,
     an offset baseline, or a nearly coincident punctuation mark. */
  d=page(dict,"BT /F 10 Tf 15 90 Td [<0020> 600 <3001>] TJ "
              "0 -20 Td <0020> Tj 4 -1 Td <7532> Tj "
              "-4 -19 Td [<3001> 900 <7532>] TJ ET",NULL,0,NULL,NULL,0);
  OK(exr_fixed_open_memory(EXR_PDF,d.data,d.size,NULL,&pdf,&error));
  OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
  r=exr_fixed_text_regions(text,&n);CHECK(r && n==6);
  NEAR(r[0].quad[2],25);NEAR(r[1].quad[0],19);
  NEAR(r[2].quad[2],25);NEAR(r[3].quad[0],19);
  NEAR(r[4].quad[2],25);NEAR(r[5].quad[0],16);
  exr_fixed_text_free(text);exr_fixed_free(pdf);release(&d);
}
static void substitute_cids(FT_Library library,const char *dir) {
  /* Also accept a collection declared on the parent. The substitute
     contains a non-default variation for U+7532 but has no U+65E5. */
  size_t size;
  unsigned char *data=fixture(dir,"uvs.ttf",&size);
  exr_font_input source={data,size,0};
  document d=page("/Subtype /Type0 /Encoding /Identity-H /ToUnicode 7 0 R "
                  "/CIDSystemInfo << /Registry /Adobe /Ordering /Japan1 >> "
                  "/DescendantFonts [<< /Subtype /CIDFontType2 >>]","",NULL,0,
                  "begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
                  "3 beginbfchar <07d5> <7532db40dd00> <0cd4> <0041> <0022> <0056> endbfchar endcmap",NULL,0);
  exr_pdf_face *face=NULL;
  OK(open_font(&d)); OK(exr_pdf_face_open(library,d.font,&source,&face,NULL,&error));
  exr_pdf_character ch=one(&d,"\x07\xd5",2);
  CHECK(ch.cid==2005 && !strcmp(ch.text.utf8,"甲\xf3\xa0\x84\x80") && glyph(face,&ch)==6);
  ch=one(&d,"\x0c\xd4",2); CHECK(ch.cid==3284 && !strcmp(ch.text.utf8,"A") && glyph(face,&ch)==2);
  ch=one(&d,"\x00\x22",2); CHECK(ch.cid==34 && !strcmp(ch.text.utf8,"V") && glyph(face,&ch)==2);
  ch=one(&d,"\x04\xb0",2); CHECK(ch.cid==1200 && !strcmp(ch.text.utf8,"一"));
  exr_pdf_face_close(face); release(&d);
  /* An unembedded composite Identity-H font still needs ToUnicode when a
     host fallback supplies glyphs. The paint-only decoder must not drop it. */
  document painted=page("/Subtype /Type0 /Encoding /Identity-H /ToUnicode 7 0 R "
                        "/CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) >> "
                        "/DescendantFonts [<< /Subtype /CIDFontType2 >>]",
                        "BT /F 20 Tf 60 90 Td <07d5> Tj ET",NULL,0,
                        "begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
                        "1 beginbfchar <07d5> <7532> endbfchar endcmap",NULL,0);
  OK(open_font(&painted));
  { exr_pdf_character full,fast; size_t at=0;
    const unsigned char code[2]={0x07,0xd5};
    OK(exr_pdf_font_next(painted.font,code,2,&at,&full,&error));
    CHECK(full.cid==2005 && !strcmp(full.text.utf8,"甲"));
    at=0; memset(&fast,0,sizeof(fast));
    OK(exr_pdf_font_next_paint(painted.font,code,2,&at,&fast,&error));
    CHECK(at==2 && fast.cid==full.cid && fast.text.size==full.text.size &&
          !memcmp(fast.text.utf8,full.text.utf8,full.text.size));
    exr_fixed_document *pdf=public_pdf(&painted,&source);
    rendered(pdf); exr_fixed_free(pdf);
  }
  release(&painted); free(data);
}
static unsigned be16(const unsigned char *p) { return (unsigned)p[0]<<8|p[1]; }
static unsigned be32(const unsigned char *p) { return be16(p)<<16|be16(p+2); }
static void put16(unsigned char *p,unsigned n) { p[0]=(unsigned char)(n>>8); p[1]=(unsigned char)n; }
static unsigned char *table_record(unsigned char *data,size_t size,const char *name,size_t minimum) {
  CHECK(size>=12 && be16(data+4)<=(size-12)/16);
  for(unsigned i=0;i<be16(data+4);i++) {
    unsigned char *entry=data+12+i*16;
    if(!memcmp(entry,name,4)) {
      unsigned at=be32(entry+8),n=be32(entry+12);
      CHECK(at<=size && n<=size-at && n>=minimum); return entry;
    }
  }
  CHECK(0); return NULL;
}
static unsigned char *table(unsigned char *data,size_t size,const char *name,size_t minimum) {
  return data+be32(table_record(data,size,name,minimum)+8);
}
/* Replace the test face's cmap in memory with a single format-4 mapping
   to GID 1. No fixture files or host-installed fonts are required. */
static void single_cmap(unsigned char *data,size_t size,unsigned platform,unsigned encoding,unsigned code) {
  unsigned char *p=table(data,size,"cmap",44);
  memset(p,0,44); put16(p+2,1); put16(p+4,platform); put16(p+6,encoding); put16(p+10,12);
  p+=12; put16(p,4); put16(p+2,32); put16(p+6,4); put16(p+8,4); put16(p+10,1);
  put16(p+14,code); put16(p+16,0xffff); put16(p+20,code); put16(p+22,0xffff);
  put16(p+24,1-code); put16(p+26,1);
}
static void punctuation(FT_Library library,const char *dir) {
  size_t size;
  unsigned char *data=fixture(dir,"pdf-unicode.ttf",&size);
  exr_font_input source={data,size,0};
  document v=composite("UniCNS-UTF16-V",""),h=composite("UniCNS-UTF16-H","");
  OK(open_font(&v)); OK(open_font(&h));
  exr_pdf_character ch=one(&v,"\xff\x08",2);
  CHECK(ch.cid==130 && !strcmp(ch.text.utf8,"（"));
  for(unsigned alt=0;alt<=1;alt++) {
    exr_pdf_face *vf=NULL,*hf=NULL;
    single_cmap(data,size,3,1,alt ? 0xfe35 : 0xff08);
    OK(exr_pdf_face_open(library,v.font,&source,&vf,NULL,&error));
    OK(exr_pdf_face_open_shared(library,h.font,&source,vf,&hf,NULL,&error));
    CHECK(glyph(vf,&ch)==1);
    exr_pdf_character horizontal=one(&h,"\xff\x08",2);
    CHECK(horizontal.cid==128 && glyph(hf,&horizontal)==1-alt);
    exr_pdf_face_close(hf); exr_pdf_face_close(vf);
  }
  release(&h); release(&v); free(data);
}
static int check_book_cancel(void *opaque) {
  unsigned *ticks=opaque;(*ticks)++;
  return 0;
}
static void compare_book_face(FT_Library library,document *d,exr_pdf_character ch,unsigned cycle) {
  void **storage=exr_pdf_face_cache_slot(d->file,exr_pdf_book_faces_free);
  exr_pdf_face *ordinary=NULL,*warm=NULL,*shared=NULL;
  CHECK(storage);
  OK(exr_pdf_face_open(library,d->font,NULL,&ordinary,NULL,&error));
  OK(exr_pdf_face_open_page(library,d->font,NULL,NULL,&warm,NULL,&error,storage));
  CHECK(*storage && exr_pdf_face_memory(ordinary)==exr_pdf_face_memory(warm));
  /* Sharing a program must keep the client wrapper usable after the
     first caller closes its own wrapper. */
  OK(exr_pdf_face_open_page(library,d->font,NULL,warm,&shared,NULL,&error,storage));
  exr_pdf_face_close(warm);
  CHECK(glyph(ordinary,&ch)==glyph(shared,&ch));
  CHECK(outline_width(ordinary,&ch)==outline_width(shared,&ch));
  for(unsigned i=0;i<8;i++) {
    double m[]={.01+i*.001,0,0,-.012,i*.125+cycle,8.5-cycle*.0625};
    exr_raster_work wa={0},wb={0};exr_bitmap a,b;int ax,ay,bx,by;
    OK(exr_pdf_face_mask(ordinary,&ch,m,&a,&ax,&ay,&wa,NULL,&error));
    OK(exr_pdf_face_mask(shared,&ch,m,&b,&bx,&by,&wb,NULL,&error));
    CHECK(a.channels==1 && b.channels==1 && a.width && a.height);
    CHECK(wa.used==wb.used && a.width==b.width && a.height==b.height && ax==bx && ay==by);
    for(unsigned j=0;j<a.height;j++) CHECK(!memcmp(a.pixels+j*a.stride,b.pixels+j*b.stride,a.width));
  }
  if(cycle==1) {
    /* Exhaust the slots with live clients. No borrowed bytes may be freed
       while another resource can still access its glyph program. */
    exr_pdf_face *others[40];
    for(unsigned i=0;i<COUNT(others);i++)
      OK(exr_pdf_face_open_page(library,d->font,NULL,NULL,others+i,NULL,&error,storage));
    for(unsigned i=0;i<COUNT(others);i++) {
      CHECK(glyph(others[i],&ch)==glyph(ordinary,&ch));
      exr_pdf_face_close(others[i]);
    }
    CHECK(outline_width(ordinary,&ch)==outline_width(shared,&ch));
  }
  exr_pdf_face_close(shared);
  exr_pdf_face_close(ordinary);
  exr_pdf_end_book_faces(storage);
}
static void numeric_cells(const char *dir) {
  for(unsigned i=0;i<4;i++) {
    size_t bytes;
    int hyphen=i==3;
    unsigned char *data=fixture(dir,hyphen ? "latin-hyphen.ttf" : "combine.ttf",&bytes);
    const char *metrics=i==1 ? "/Ascent 900 /Descent -300 /CapHeight 700" :
                        i==2 ? "/Ascent 1200 /Descent -300 /CapHeight 1100" :
                               "/Ascent 1200 /Descent -300 /CapHeight 700";
    char dict[384];
    snprintf(dict,sizeof(dict),"/Subtype /TrueType /BaseFont /ABCDEF+EXRPDFTest /Encoding /WinAnsiEncoding "
      "/FirstChar 45 /LastChar 48 /Widths [500 500 500 500] /FontDescriptor << /Flags 32 /FontFile2 6 0 R "
      "/FontBBox [-165 -300 1246 1200] %s >>",metrics);
    document d=page(dict,hyphen ? "BT /F 10 Tf 20 80 Td (-) Tj ET" :
      "BT /F 10 Tf 20 80 Td (0.) Tj 0 -6 Td (0.) Tj ET",data,bytes,NULL,NULL,0);
    exr_fixed_document *pdf=NULL;
    exr_fixed_text *text=NULL;
    size_t n=0,hit=SIZE_MAX;
    OK(exr_fixed_open_memory(EXR_PDF,d.data,d.size,NULL,&pdf,&error));
    OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
    const exr_text_region *r=exr_fixed_text_regions(text,&n);
    CHECK(r && n==(hyphen ? 1u : 4u));
    if(i==0) {
      NEAR(r[0].quad[1],79.5);NEAR(r[0].quad[5],89.5);
      NEAR(r[1].quad[1],79.5);NEAR(r[1].quad[5],89.5);
      OK(exr_fixed_text_hit(text,22.5,78.5,0,0,NULL,&hit,&error));CHECK(hit==2);
      OK(exr_fixed_text_hit(text,27.5,78.5,0,0,NULL,&hit,&error));CHECK(hit==3);
    } else if(hyphen) {
      /* The outline reaches -100 design units. Keep its full depth. */
      NEAR(r[0].quad[1],79);NEAR(r[0].quad[5],90);
    } else {
      NEAR(r[0].quad[1],77);NEAR(r[0].quad[5],i==1 ? 89 : 92);
    }
    exr_fixed_text_free(text);exr_fixed_free(pdf);release(&d);free(data);
  }
}
static void type1_cells(const char *dir) {
  size_t bytes;
  unsigned char *data=fixture(dir,"pdf-cubic.otf",&bytes);
  for(unsigned i=0;i<2;i++) {
    const char *metrics=i ? "/Ascent 850 /Descent -250" : "/Ascent 0 /Descent 0";
    char dict[384];
    snprintf(dict,sizeof(dict),"/Subtype /Type1 /BaseFont /ABCDEF+EXRPDFTest /Encoding /WinAnsiEncoding "
      "/FirstChar 65 /LastChar 65 /Widths [500] /FontDescriptor << /Flags 32 /FontFile3 6 0 R "
      "/FontBBox [-400 -2960 1460 900] %s >>",metrics);
    document d=page(dict,"BT /F 20 Tf 20 80 Td (AA) Tj 0 -24 Td (AA) Tj ET",data,bytes,NULL,NULL,0);
    exr_fixed_document *pdf=NULL;
    exr_fixed_text *text=NULL;
    size_t n=0,hit=SIZE_MAX;
    OK(exr_fixed_open_memory(EXR_PDF,d.data,d.size,NULL,&pdf,&error));
    OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
    const exr_text_region *r=exr_fixed_text_regions(text,&n);
    CHECK(r && n==4);
    /* A spans [0,600] design units at 1000 UPM. A normal nonzero
       descriptor still controls selection even in this oversized box. */
    NEAR(r[0].quad[1],i ? 75 : 80);NEAR(r[0].quad[5],i ? 97 : 92);
    NEAR(r[2].quad[1],i ? 51 : 56);NEAR(r[2].quad[5],i ? 73 : 68);
    OK(exr_fixed_text_hit(text,25,62,0,0,NULL,&hit,&error));CHECK(hit==2);
    OK(exr_fixed_text_hit(text,35,62,0,0,NULL,&hit,&error));CHECK(hit==3);
    exr_fixed_text_free(text);exr_fixed_free(pdf);release(&d);
  }
  free(data);
}
static void type1_reuse(FT_Library library,const char *dir) {
  size_t size;
  unsigned char *data=fixture(dir,"pdf-cubic.otf",&size);
  const char *dict="/Subtype /Type1 /BaseFont /ABCDEF+EXRPDFTest /FirstChar 81 /LastChar 81 /Widths [500] "
                   "/Encoding /WinAnsiEncoding /FontDescriptor << /Flags 32 /FontFile3 6 0 R >>";
  /* The first glyph can replay its outline on a later render. Follow it
     with gray text that needs the same face at a different scale. */
  document d=page(dict,"BT 0 0 0 1 k /F 30 Tf 10 45 Td (QQ) Tj 0 g /F 12 Tf (QQ) Tj ET",data,size,NULL,NULL,0);
  for(unsigned i=0;i<3;i++) {
    OK(open_font(&d));
    CHECK(exr_pdf_font_description(d.font)->program_size==size);
    exr_pdf_character ch=one(&d,"Q",1);
    CHECK(ch.width==500 && !strcmp(ch.text.utf8,"Q"));
    compare_book_face(library,&d,ch,i);
    exr_pdf_font_close(d.font);d.font=NULL;exr_pdf_operation_end(d.file);
  }
  exr_fixed_document *pdf=NULL;
  OK(exr_fixed_open_memory(EXR_PDF,d.data,d.size,NULL,&pdf,&error));
  exr_bitmap first={0},again={0};
  OK(exr_fixed_render(pdf,0,1,NULL,&first,&error));
  unsigned ink=0;
  for(unsigned y=0;y<first.height;y++) for(unsigned x=0;x<first.width;x++) ink+=first.pixels[y*first.stride+4*x]<160;
  CHECK(ink>10);
  OK(exr_fixed_render(pdf,0,1,NULL,&again,&error));
  CHECK(first.width==again.width && first.height==again.height && first.stride==again.stride &&
        !memcmp(first.pixels,again.pixels,first.stride*first.height));
  exr_bitmap_free(&again);
  /* Active callbacks take the original cold path. Switching back after
     a scaled draw must not inherit a transform or stale glyph metrics. */
  unsigned ticks=0;
  exr_fixed_render_options polling={.channels=4,.background=0xffffffff,
                                    .control={.context=&ticks,.cancelled=check_book_cancel}};
  OK(exr_fixed_render_ex(pdf,0,1,&polling,&again,&error));
  CHECK(ticks>0 && again.width==first.width && again.height==first.height && first.stride==again.stride &&
        !memcmp(first.pixels,again.pixels,first.stride*first.height));
  exr_bitmap_free(&again);
  /* Supplying zeroed options requests a transparent background. */
  exr_fixed_render_options transparent={0};
  exr_bitmap clear={0};polling.background=0;
  OK(exr_fixed_render(pdf,0,1,&transparent,&clear,&error));
  OK(exr_fixed_render_ex(pdf,0,1,&polling,&again,&error));
  CHECK(clear.width==again.width && clear.height==again.height && clear.stride==again.stride &&
        !memcmp(clear.pixels,again.pixels,clear.stride*clear.height));
  exr_bitmap_free(&clear);exr_bitmap_free(&again);
  OK(exr_fixed_render(pdf,0,1.25,NULL,&again,&error));exr_bitmap_free(&again);
  OK(exr_fixed_render(pdf,0,1,NULL,&again,&error));
  CHECK(again.width==first.width && again.height==first.height && again.stride==first.stride &&
        !memcmp(first.pixels,again.pixels,first.stride*first.height));
  exr_bitmap_free(&again);
  exr_fixed_render_options limited={.work_budget=1};
  CHECK(exr_fixed_render_ex(pdf,0,1,&limited,&again,&error)==EXR_LIMIT && !again.pixels);
  exr_bitmap_free(&first);exr_fixed_free(pdf);release(&d);free(data);
}
/* Host outlines belong to this render only. Active callbacks read each
   outline from the host again, providing a cold reference. Mix repeated
   figures, spaces, changes of scale and paint, and text stroking. */
static void host_figures(const char *dir) {
  size_t size;
  unsigned char *data=fixture(dir,"../../../bindings/assets/NotoSans-Regular.ttf",&size);
  exr_font_input source={data,size,0};
  document d=page("/Subtype /Type1 /BaseFont /Times-BoldItalic /Encoding /WinAnsiEncoding",
    "BT /F 8 Tf 0 0 0 1 k 1 0 0 1 5 94 Tm [(001111) 27 ( 99) -12 (223344)] TJ "
    "0 1 0 0 k /F 13 Tf 1 0 0 1 6 70 Tm (004413003321) Tj "
    "1 Tr 0 G .25 w 0 1 -1 0 95 10 Tm (001122003) Tj ET",NULL,0,NULL,NULL,0);
  exr_fixed_document *pdf=public_pdf(&d,&source);
  for(unsigned i=0;i<2;i++) {
    unsigned ticks=0;
    exr_fixed_render_options options={.channels=4,.background=i ? 0 : 0xffffffffu};
    exr_bitmap fast={0},cold={0};
    double scale=i ? 1.25 : 1;
    OK(exr_fixed_render_ex(pdf,0,scale,&options,&fast,&error));
    options.control=(exr_control){.context=&ticks,.cancelled=check_book_cancel};
    OK(exr_fixed_render_ex(pdf,0,scale,&options,&cold,&error));
    CHECK(ticks && cold.width==fast.width && cold.height==fast.height && cold.stride==fast.stride &&
          !memcmp(cold.pixels,fast.pixels,fast.stride*fast.height));
    exr_bitmap_free(&cold);exr_bitmap_free(&fast);
  }
  /* Find the work boundary without reuse. Check it on both sides
     without a callback to catch a missing or duplicate charge. */
  size_t low=1,high=1u<<24;
  unsigned ticks=0;
  while(low<high) {
    exr_fixed_render_options options={.channels=4,.work_budget=low+(high-low)/2,
      .control={.context=&ticks,.cancelled=check_book_cancel}};
    exr_bitmap image={0};
    exr_status status=exr_fixed_render_ex(pdf,0,1,&options,&image,&error);
    if(status==EXR_LIMIT) low=options.work_budget+1;
    else { CHECK(status==EXR_OK);high=options.work_budget; }
    exr_bitmap_free(&image);
  }
  CHECK(low>1 && high<(1u<<24) && ticks);
  exr_fixed_render_options options={.channels=4,.work_budget=low-1};
  exr_bitmap image={0};
  CHECK(exr_fixed_render_ex(pdf,0,1,&options,&image,&error)==EXR_LIMIT && !image.pixels);
  options.work_budget=low;
  OK(exr_fixed_render_ex(pdf,0,1,&options,&image,&error));
  exr_bitmap_free(&image);
  exr_fixed_free(pdf);release(&d);free(data);
}
static void compare_masks(exr_pdf_face *face,exr_pdf_character ch) {
  exr_pdf_shape_cache *cache=NULL;
  for(int i=0;i<260;i++) {
    /* Repeat each offset at another origin, then replace the shape.
       Bitmaps, coordinates and work limits must follow the cold path. */
    int phase=i/4;
    double m[]={(phase%2 || i%4==3) ? .012 : .013,0,0,(phase%3 || i%4==2) ? -.012 : -.015,-3+phase/64.+(i%4)*9,8.5-phase/64.-(i%4)*11};
    exr_bitmap expected,actual;
    int x,y,cx,cy;
    exr_raster_work a={0},b={0};
    unsigned char pixels[1024];
    OK(exr_pdf_face_mask(face,&ch,m,&expected,&x,&y,&a,NULL,&error));
    CHECK(expected.channels==1 && expected.width && expected.height &&
          expected.width*expected.height<=sizeof(pixels));
    for(unsigned j=0;j<expected.height;j++)
      memcpy(pixels+j*expected.width,expected.pixels+j*expected.stride,expected.width);
    OK(exr_pdf_face_mask_cached(face,&ch,m,&actual,&cx,&cy,&b,NULL,&error,&cache));
    CHECK(cache && a.used==b.used && x==cx && y==cy && actual.channels==1 &&
          actual.width==expected.width && actual.height==expected.height);
    for(unsigned j=0;j<actual.height;j++)
      CHECK(!memcmp(pixels+j*actual.width,actual.pixels+j*actual.stride,actual.width));
    /* Exercise translated hits before an insufficient budget sends
       the next call through the cold loader. */
    for(int repeat=0;repeat<2;repeat++) {
      m[4]+=17;m[5]-=6;b.used=0;
      OK(exr_pdf_face_mask_cached(face,&ch,m,&actual,&cx,&cy,&b,NULL,&error,&cache));
      CHECK(b.used==a.used && cx==x+17*(repeat+1) && cy==y-6*(repeat+1));
      CHECK(actual.width==expected.width && actual.height==expected.height && actual.channels==1);
      for(unsigned j=0;j<actual.height;j++)
        CHECK(!memcmp(pixels+j*actual.width,actual.pixels+j*actual.stride,actual.width));
    }
    b.used=0;b.limit=a.used-1;
    CHECK(exr_pdf_face_mask_cached(face,&ch,m,&actual,&cx,&cy,&b,NULL,&error,&cache)==EXR_LIMIT);
  }
  free(cache);
}
static void substitute_masks(FT_Library library,const char *dir) {
  /* The same regular font supplies the missing styles. Compare copied
     outlines to the original FreeType renderer at each phase, including
     changes of scale and work that runs out before the last pixel. */
  const char *const names[]={"Times-Roman","Times-Bold","Times-Italic","Times-BoldItalic",
                             "Helvetica","Helvetica-BoldOblique"};
  const char *samples="aA08";
  size_t size;
  unsigned char *data=fixture(dir,"../../../bindings/assets/NotoSans-Regular.ttf",&size);
  exr_font_input source={data,size,0};
  for(unsigned i=0;i<COUNT(names);i++) {
    char dict[128];
    snprintf(dict,sizeof(dict),"/Subtype /Type1 /BaseFont /%s",names[i]);
    document d=page(dict,"",NULL,0,NULL,NULL,0);
    OK(open_font(&d));
    exr_pdf_face *face=NULL;
    OK(exr_pdf_face_open(library,d.font,&source,&face,NULL,&error));
    for(unsigned j=0;samples[j];j++) {
      exr_pdf_character ch=one(&d,samples+j,1);
      CHECK(ch.standard_width && glyph(face,&ch)!=0);
      compare_masks(face,ch);
    }
    exr_pdf_face_close(face);release(&d);
  }
  free(data);
}
static void complex_outlines(FT_Library library,const char *dir) {
  /* The bundled Noto Sans has outlines on both sides of the small-shape
     point limit. Resolve glyph indices from the fixture itself. */
  const unsigned samples[]={0x40,0x488,0x25cc};
  size_t size;
  unsigned char *data=fixture(dir,"../../../bindings/assets/NotoSans-Regular.ttf",&size);
  FT_Face ft=NULL;
  CHECK(!FT_New_Memory_Face(library,data,(FT_Long)size,0,&ft));
  document d=page("/Subtype /Type0 /BaseFont /NotoSans /Encoding /Identity-H "
                  "/CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) >> /DescendantFonts ["
                  "<< /Subtype /CIDFontType2 /BaseFont /NotoSans /CIDToGIDMap /Identity "
                  "/FontDescriptor << /FontFile2 6 0 R >> >>]","",data,size,NULL,NULL,0);
  OK(open_font(&d));
  exr_pdf_face *face=NULL;
  OK(exr_pdf_face_open(library,d.font,NULL,&face,NULL,&error));
  for(size_t i=0;i<COUNT(samples);i++) {
    unsigned gid=FT_Get_Char_Index(ft,samples[i]);
    CHECK(gid && gid<65536 && !FT_Load_Glyph(ft,gid,FT_LOAD_NO_SCALE|FT_LOAD_NO_BITMAP));
    CHECK(ft->glyph->outline.n_points>64);
    unsigned char code[2]={(unsigned char)(gid>>8),(unsigned char)gid};
    exr_pdf_character ch=one(&d,code,2);
    CHECK(glyph(face,&ch)==gid);
    { exr_pdf_character fast; size_t at=0; memset(&fast,0,sizeof(fast));
      OK(exr_pdf_font_next_paint(d.font,code,2,&at,&fast,&error));
      CHECK(at==2 && fast.cid==ch.cid && fast.glyph==ch.glyph && fast.glyph_known==ch.glyph_known &&
            fast.width==ch.width && fast.declared_width==ch.declared_width && fast.text.size==0);
    }
    compare_masks(face,ch);
  }
  exr_pdf_face_close(face);release(&d);FT_Done_Face(ft);free(data);
}
static void embedded(FT_Library library,const char *dir) {
  size_t size;
  unsigned char *data=fixture(dir,"glyph-only.ttf",&size);
  document d=page("/Subtype /TrueType /BaseFont /ABCDEF+Subset /FirstChar 2 /LastChar 2 /Widths [300] "
                  "/Encoding << /Differences [2 /A] >> /FontDescriptor << /Flags 32 /FontFile2 6 0 R >>",
                  "BT /F 20 Tf 10 50 Td <02> Tj ET",data,size,NULL,NULL,0);
  OK(open_font(&d));
  exr_pdf_character ch=one(&d,"\2",1); CHECK(!strcmp(ch.text.utf8,"A"));
  exr_pdf_face *face=NULL;
  OK(exr_pdf_face_open(library,d.font,NULL,&face,NULL,&error));
  CHECK(glyph(face,&ch)==2); NEAR(outline_width(face,&ch),240);
  compare_masks(face,ch);
  exr_pdf_face_close(face); release(&d);

  d=page("/Subtype /TrueType /FirstChar 65 /LastChar 70 /Widths [400 410 420 430 440 450] "
         "/FontDescriptor << /FontFile2 6 0 R >>","",data,size,NULL,NULL,0);
  OK(open_font(&d)); OK(exr_pdf_face_open(library,d.font,NULL,&face,NULL,&error));
  ch=one(&d,"B",1); CHECK(glyph(face,&ch)==2);
  ch=one(&d,"F",1); CHECK(glyph(face,&ch)==6);
  ch=one(&d,"G",1); CHECK(glyph(face,&ch)==0);
  exr_pdf_face_close(face); release(&d);

  d=page("/Subtype /TrueType /FirstChar 65 /LastChar 66 /Widths [350 500] "
         "/Encoding << /Differences [65 /gid2 /gid99999999999999999] >> /ToUnicode 7 0 R "
         "/FontDescriptor << /Flags 4 /FontFile2 6 0 R >>","",data,size,
         "begincmap /CMapType 2 def 1 begincodespacerange <00> <ff> endcodespacerange "
         "1 beginbfchar <41> <0041> endbfchar endcmap",NULL,0);
  free(data); OK(open_font(&d));
  OK(exr_pdf_face_open(library,d.font,NULL,&face,NULL,&error));
  ch=one(&d,"A",1); CHECK(glyph(face,&ch)==2 && !strcmp(ch.text.utf8,"A"));
  ch=one(&d,"B",1); CHECK(glyph(face,&ch)==0);
  exr_pdf_face_close(face); release(&d);

  data=fixture(dir,"pdf-symbol.ttf",&size);
  d=page("/Subtype /TrueType /FirstChar 65 /LastChar 65 /Widths [750] /Encoding /WinAnsiEncoding "
         "/FontDescriptor << /Flags 32 /FontFile2 6 0 R >>","",data,size,NULL,NULL,0);
  free(data); OK(open_font(&d));
  OK(exr_pdf_face_open(library,d.font,NULL,&face,NULL,&error));
  ch=one(&d,"A",1); CHECK(glyph(face,&ch)==2); NEAR(outline_width(face,&ch),600);
  exr_pdf_face_close(face); release(&d);

  data=fixture(dir,"pdf-unicode.ttf",&size);
  single_cmap(data,size,1,0,65);
  d=page("/Subtype /TrueType /FirstChar 66 /LastChar 66 /Widths [625] "
         "/Encoding << /BaseEncoding /WinAnsiEncoding /Differences [66 /A] >> "
         "/FontDescriptor << /Flags 32 /FontFile2 6 0 R >>","",data,size,NULL,NULL,0);
  OK(open_font(&d)); OK(exr_pdf_face_open(library,d.font,NULL,&face,NULL,&error));
  ch=one(&d,"B",1); CHECK(glyph(face,&ch)==1 && !strcmp(ch.text.utf8,"A"));
  NEAR(outline_width(face,&ch),500);
  exr_pdf_face_close(face); release(&d);

  single_cmap(data,size,1,0,128);
  d=page("/Subtype /TrueType /FirstChar 128 /LastChar 128 /Widths [500] "
         "/FontDescriptor << /FontFile2 6 0 R >>","",data,size,NULL,NULL,0);
  OK(open_font(&d)); OK(exr_pdf_face_open(library,d.font,NULL,&face,NULL,&error));
  ch=one(&d,"\x80",1); CHECK(glyph(face,&ch)==1 && !strcmp(ch.text.utf8,"Ä"));
  exr_pdf_face_close(face); release(&d);

  /* A zero hmtx advance is recoverable from the ink box and PDF width. */
  unsigned char *hmtx=table(data,size,"hmtx",4);
  put16(hmtx,0);
  d=page("/Subtype /Type0 /Encoding /UniGB-UCS2-H /DescendantFonts [<< /Subtype /CIDFontType2 "
         "/W [34 [325]] /CIDToGIDMap 8 0 R /FontDescriptor << /FontFile2 6 0 R >> >>]",
         "",data,size,NULL,(const unsigned char [70]){[69]=1},70);
  free(data); OK(open_font(&d));
  OK(exr_pdf_face_open(library,d.font,NULL,&face,NULL,&error));
  ch=one(&d,"\0A",2); CHECK(ch.cid==34 && glyph(face,&ch)==1);
  NEAR(outline_width(face,&ch),325);
  exr_pdf_face_close(face); release(&d);
}
static void degenerate_outline(FT_Library library,const char *dir) {
  /* A one-point CJK-style space contour has zero area. The mask path must
     report it as an empty mask, cache that absence across phases/scales and
     let repeated paint-only text skip it without errors or ink. */
  size_t size,fallback_size;
  unsigned char *data=fixture(dir,"pdf-unicode.ttf",&size);
  unsigned char *fallback=fixture(dir,"fallback.ttf",&fallback_size);
  exr_font_input source={fallback,fallback_size,0};
  unsigned char *head=table(data,size,"head",54);
  unsigned char *loca=table(data,size,"loca",6);
  unsigned char *glyf=table(data,size,"glyf",21);
  CHECK(be16(head+50)==0);
  unsigned start=be16(loca+2)*2u,end=be16(loca+4)*2u;
  CHECK(end>start && end-start>=15 && end<=be32(table_record(data,size,"glyf",76)+12));
  static const unsigned char one_point[15]={0,1, 0,0,0,0,0,0,0,0, 0,0, 0,0, 0x31};
  memset(glyf+start,0,end-start);
  memcpy(glyf+start,one_point,sizeof(one_point));
  single_cmap(data,size,3,1,65);
  const char dict[]="/Subtype /TrueType /BaseFont /ABCDEF+Degenerate /FirstChar 65 /LastChar 65 /Widths [500] "
    "/Encoding /WinAnsiEncoding /FontDescriptor << /Flags 32 /FontFile2 6 0 R >>";
  document d=page(dict,"BT /F 10 Tf 40 50 Td (AAAA) Tj ET",data,size,NULL,NULL,0);
  OK(open_font(&d));
  exr_pdf_character ch=one(&d,"A",1); CHECK(ch.width==500);
  exr_pdf_face *face=NULL;
  OK(exr_pdf_face_open(library,d.font,NULL,&face,NULL,&error));
  CHECK(glyph(face,&ch)==1);
  exr_pdf_shape_cache *cache=NULL;
  exr_bitmap mask={0}; exr_raster_work cold={0},hit={0}; int x=0,y=0;
  double m[6]={.05,0,0,-.05,10,50};
  OK(exr_pdf_face_mask_cached(face,&ch,m,&mask,&x,&y,&cold,NULL,&error,&cache));
  CHECK(cache && mask.channels==1 && mask.width==0 && mask.height==0 && cold.used>=1);
  unsigned cold_work=cold.used;
  OK(exr_pdf_face_mask_cached(face,&ch,m,&mask,&x,&y,&hit,NULL,&error,&cache));
  CHECK(mask.channels==1 && mask.width==0 && mask.height==0 && hit.used==1 && cold_work>hit.used);
  double m2[6]={.02,0,0,-.02,20,60}; hit.used=0;
  OK(exr_pdf_face_mask_cached(face,&ch,m2,&mask,&x,&y,&hit,NULL,&error,&cache));
  CHECK(mask.channels==1 && mask.width==0 && mask.height==0 && hit.used==1);
  free(cache);
  exr_pdf_face_close(face);
  exr_fixed_document *pdf=public_pdf(&d,&source);
  exr_fixed_render_options options={.channels=4,.background=0xffffffffu};
  exr_bitmap a={0},b={0};
  OK(exr_fixed_render_ex(pdf,0,1,&options,&a,&error));
  CHECK(a.width==120 && a.height==120 && a.stride==480);
  for(size_t i=0;i<(size_t)a.stride*a.height;i++) CHECK(a.pixels[i]==255);
  OK(exr_fixed_render_ex(pdf,0,1,&options,&b,&error));
  CHECK(b.stride==a.stride && !memcmp(a.pixels,b.pixels,(size_t)a.stride*a.height));
  exr_bitmap_free(&a); exr_bitmap_free(&b); exr_fixed_free(pdf); release(&d);
  free(fallback); free(data);
}
static void recovery(FT_Library library,const char *dir) {
  size_t size,n;
  unsigned char *data=fixture(dir,"primary.ttf",&size);
  exr_font_input source={data,size,0};
  const char corrupt[]="\0\1\0\0\0\x10truncated";
  document d=page("/Subtype /TrueType /BaseFont /ABCDEF+Broken /FirstChar 65 /LastChar 66 /Widths [300 750] "
                  "/Encoding << /BaseEncoding /WinAnsiEncoding /Differences [66 /A] >> "
                  "/FontDescriptor << /Flags 32 /FontFile2 6 0 R >>",
                  "BT /F 20 Tf 10 60 Td (AB) Tj ET",corrupt,sizeof(corrupt)-1,NULL,NULL,0);
  OK(open_font(&d));
  CHECK(!exr_pdf_font_description(d.font)->program && exr_pdf_font_description(d.font)->rejected_program);
  exr_pdf_face *face=NULL;
  CHECK(exr_pdf_face_open(library,d.font,NULL,&face,NULL,&error)==EXR_FORMAT && !face);
  OK(exr_pdf_face_open(library,d.font,&source,&face,NULL,&error));
  exr_pdf_character a=one(&d,"A",1),b=one(&d,"B",1);
  CHECK(glyph(face,&a)==2 && glyph(face,&b)==2);
  NEAR(outline_width(face,&a),240); NEAR(outline_width(face,&b),600);
  mask_width(face,&a,240); mask_width(face,&b,600);
  /* A failed rescale must never hand the caller a partial path. */
  exr_raster_work work={0};
  exr_vector_segment *path=NULL;
  size_t count;
  OK(exr_pdf_face_outline(face,&a,&path,&count,&work,NULL,&error));
  CHECK(path && count>1 && work.used>count); free(path);
  work.limit=work.used-1; work.used=0;
  CHECK(exr_pdf_face_outline(face,&a,&path,&count,&work,NULL,&error)==EXR_LIMIT && !path && !count);
  exr_pdf_face_close(face);
  exr_fixed_document *pdf=public_pdf(&d,&source);
  exr_fixed_text *text=NULL;
  OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
  CHECK(!strcmp(exr_fixed_text_string(text,&n),"AA") && n==2);
  const exr_text_region *r=exr_fixed_text_regions(text,&n);
  CHECK(n==2); NEAR(r[0].quad[2],16); NEAR(r[1].quad[0],16); NEAR(r[1].quad[2],31);
  exr_fixed_text_free(text);
  rendered(pdf); exr_fixed_free(pdf); release(&d);
  d=page("/Subtype /TrueType /BaseFont /Empty /FirstChar 65 /LastChar 65 /Widths [375] "
         "/FontDescriptor << /FontFile2 6 0 R >>","BT /F 20 Tf 10 30 Td (A) Tj ET",NULL,0,NULL,NULL,0);
  OK(open_font(&d)); CHECK(exr_pdf_font_description(d.font)->rejected_program);
  pdf=public_pdf(&d,&source); rendered(pdf); exr_fixed_free(pdf); release(&d);
  /* A missing hmtx table makes this otherwise complete SFNT unusable. */
  unsigned char *damaged=fixture(dir,"pdf-unicode.ttf",&n);
  memcpy(table_record(damaged,n,"hmtx",4),"xxxx",4);
  d=page("/Subtype /TrueType /FirstChar 65 /LastChar 65 /Widths [450] /FontDescriptor << /FontFile2 6 0 R >>",
         "BT /F 20 Tf 10 30 Td (A) Tj ET",damaged,n,NULL,NULL,0);
  free(damaged); OK(open_font(&d)); CHECK(exr_pdf_font_description(d.font)->rejected_program);
  OK(exr_pdf_face_open(library,d.font,&source,&face,NULL,&error));
  a=one(&d,"A",1); CHECK(a.width==450 && glyph(face,&a)==2);
  NEAR(outline_width(face,&a),360); exr_pdf_face_close(face);
  pdf=public_pdf(&d,&source); rendered(pdf); exr_fixed_free(pdf); release(&d);
  d=page("/Subtype /Type0 /Encoding /Identity-H /DescendantFonts [<< /Subtype /CIDFontType2 "
         "/CIDSystemInfo << /Registry (Adobe) /Ordering (GB1) >> /DW 400 /FontDescriptor << /FontFile2 6 0 R >> >>]",
         "BT /F 20 Tf 10 30 Td <0022> Tj ET","unsupported",11,NULL,NULL,0);
  OK(open_font(&d)); OK(exr_pdf_face_open(library,d.font,&source,&face,NULL,&error));
  a=one(&d,"\0\x22",2); CHECK(glyph(face,&a)==2 && a.glyph==34);
  NEAR(outline_width(face,&a),320);
  exr_pdf_face_close(face); pdf=public_pdf(&d,&source); rendered(pdf); exr_fixed_free(pdf);
  release(&d); free(data);
}
static void standard(FT_Library library,const char *dir) {
  static const struct { const char *name; int advance; } metrics[]={
    {"Helvetica",667},{"Helvetica-Bold",722},{"Helvetica-Oblique",667},{"Helvetica-BoldOblique",722},
    {"Times-Roman",722},{"Times-Bold",722},{"Times-Italic",611},{"Times-BoldItalic",667},
    {"Courier",600},{"Courier-Bold",600},{"Courier-Oblique",600},{"Courier-BoldOblique",600},
    {"Symbol",722},{"ZapfDingbats",692}
  };
  size_t size;
  unsigned char *data=fixture(dir,"pdf-unicode.ttf",&size);
  exr_font_input source={data,size,0};
  for(size_t i=0;i<COUNT(metrics);i++) {
    char dict[160];
    snprintf(dict,sizeof(dict),"/Subtype /Type1 /BaseFont /%s",metrics[i].name);
    document d=page(dict,"BT /F 20 Tf 10 60 Td (AA) Tj ET",NULL,0,NULL,NULL,0);
    OK(open_font(&d));
    exr_pdf_character ch=one(&d,"A",1);
    CHECK(ch.standard_width && ch.width==metrics[i].advance);
    size_t at=0;
    uint32_t cp;
    CHECK(exr_next(ch.text.utf8,ch.text.size,&at,&cp) && at==ch.text.size);
    single_cmap(data,size,3,1,cp);
    exr_pdf_face *face=NULL;
    OK(exr_pdf_face_open(library,d.font,&source,&face,NULL,&error));
    CHECK(glyph(face,&ch)==1);
    if(!exr_pdf_font_style(exr_pdf_font_description(d.font))) {
      NEAR(outline_width(face,&ch),ch.width*.8);
      mask_width(face,&ch,ch.width*.8);
    }
    exr_pdf_face_close(face); release(&d);
  }
  free(data);
  /* Some writers declare a core font as TrueType with no /Widths.
     This substitute is wider than the requested core font. */
  data=fixture(dir,"fallback.ttf",&size); source=(exr_font_input){data,size,0};
  document d=page("/Subtype /TrueType /BaseFont /Helvetica","BT /F 20 Tf 10 60 Td (AA) Tj ET",NULL,0,NULL,NULL,0);
  OK(open_font(&d));
  exr_pdf_face *face=NULL;
  OK(exr_pdf_face_open(library,d.font,&source,&face,NULL,&error));
  exr_pdf_character ch=one(&d,"A",1);
  CHECK(ch.standard_width && ch.width==667);
  NEAR(outline_width(face,&ch),800.*667/900);
  mask_width(face,&ch,800.*667/900);
  exr_pdf_face_close(face);
  exr_fixed_document *pdf=public_pdf(&d,&source);
  exr_fixed_text *text=NULL;
  OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
  size_t n;
  const exr_text_region *r=exr_fixed_text_regions(text,&n);
  CHECK(n==2); NEAR(r[0].quad[2],23.34); NEAR(r[1].quad[0],23.34); NEAR(r[1].quad[2],36.68);
  rendered(pdf); exr_fixed_text_free(text); exr_fixed_free(pdf);
  release(&d); free(data);
}
static void language_mappings(void) {
  static const struct { const char *encoding; uint32_t code; unsigned cid; const char *text; } rows[]={
    {"UniGB-UTF16-H",0x53d1,1599,"发"},{"UniGB-UTF16-H",0x767c,7913,"發"},
    {"UniGB-UTF16-H",0x56fd,1875,"国"},{"UniGB-UTF16-H",0x570b,7997,"國"},
    {"UniCNS-UTF16-H",0x53d1,17734,"发"},{"UniCNS-UTF16-H",0x767c,3311,"發"},
    {"UniCNS-UTF16-H",0x56fd,15716,"国"},{"UniCNS-UTF16-H",0x570b,2615,"國"},
    {"UniJIS-UTF16-H",0x65e5,3284,"日"},{"UniJIS-UTF16-H",0x4e2d,2980,"中"},
    {"UniJIS-UTF16-H",0x767c,5785,"發"},{"UniJIS-UTF16-H",0x53d1,0,"发"},
    {"UniKS-UTF16-H",0xd55c,3296,"한"},{"UniKS-UTF16-H",0xae00,1238,"글"},
    {"UniKS-UTF16-H",0x65e5,6464,"日"},
    {"UniGB-UTF16-V",0x53d1,1599,"发"},{"UniGB-UTF16-V",0xff08,580,"（"},
    {"UniCNS-UTF16-V",0x767c,3311,"發"},{"UniCNS-UTF16-V",0xff08,130,"（"},
    {"UniJIS-UTF16-V",0x3002,7888,"。"},{"UniKS-UTF16-V",0xd55c,3296,"한"},
    {"UniKS-UTF16-V",0xff08,8077,"（"},
    {"KSCms-UHC-H",0xc7d1,3296,"한"},{"90ms-RKSJ-H",0x82a0,843,"あ"},
    {"B5pc-H",0xa4a4,661,"中"}
  };
  for(size_t i=0;i<COUNT(rows);i++) {
    document d=composite(rows[i].encoding,"");
    unsigned char raw[4]; size_t n=0;
    int unicode=!strncmp(rows[i].encoding,"Uni",3);
    n=encode(raw,rows[i].code,unicode);
    OK(open_font(&d));
    exr_pdf_character ch=one(&d,raw,n);
    CHECK(ch.cid==rows[i].cid && !strcmp(ch.text.utf8,rows[i].text));
    exr_pdf_character fast;
    size_t at=0;
    memset(&fast,0,sizeof(fast));
    OK(exr_pdf_font_next_paint(d.font,raw,n,&at,&fast,&error));
    CHECK(at==n && fast.cid==ch.cid && fast.width==ch.width &&
          fast.text.size==ch.text.size && !memcmp(fast.text.utf8,ch.text.utf8,ch.text.size));
    release(&d);
  }
}
static unsigned test_color_byte(double component) {
  double value=component*255;
  unsigned lower=(unsigned)value;
  double delta=value-(lower+.5);
  if(fabs(delta)<=DBL_EPSILON*value) return lower+(lower&1);
  return lower+(delta>0);
}
static void test_multiply(const double a[6],const double b[6],double out[6]) {
  out[0]=a[0]*b[0]+a[2]*b[1];out[1]=a[1]*b[0]+a[3]*b[1];
  out[2]=a[0]*b[2]+a[2]*b[3];out[3]=a[1]*b[2]+a[3]*b[3];
  out[4]=a[0]*b[4]+a[2]*b[5]+a[4];out[5]=a[1]*b[4]+a[3]*b[5]+a[5];
}
static int never_cancel(void *ctx) { (void)ctx; return 0; }
static int cancel_fourth(void *ctx) { return ++*(int *)ctx>=4; }
static void glyph_mask_cache_paths(void) {
  unsigned char curve[256],slow[256],identity[256];
  for(unsigned i=0;i<256;i++) {
    slow[i]=curve[i]=(unsigned char)(i<=3 ? 0 : (i*3)/4);
    identity[i]=(unsigned char)i;
  }
  /* A nonzero coverage[0] selects the generic compositor. It ignores
     zero-alpha samples before indexing either coverage table. */
  slow[0]=identity[0]=1;
  for(int opaque=0;opaque<2;opaque++) {
    exr_canvas_config cfg={0},ref_cfg={0};
    exr_canvas *fast=NULL,*ref=NULL;
    cfg.width=32; cfg.height=16; cfg.background=opaque ? 0xffffffffu : 0u;
    ref_cfg=cfg; ref_cfg.control.cancelled=never_cancel;
    OK(exr_canvas_create(&cfg,&fast,&error));
    OK(exr_canvas_create(&ref_cfg,&ref,&error));
    /* Seed all pixel states: cleared, white, colored opaque, semi-transparent, non-zero transparent. */
    const unsigned char seed[][4]={{0,0,0,0},{255,255,255,255},{200,100,50,255},{10,20,30,128},{10,20,30,0}};
    for(int c=0;c<2;c++) {
      exr_canvas *t=c ? ref : fast;
      /* The page layer starts clear even over an opaque display. */
      memset(t->bitmap.pixels,0,t->bitmap.stride);
      for(unsigned col=0;col<5;col++) memcpy(t->bitmap.pixels+4*t->bitmap.stride+4*(2+col),seed[col],4);
      memcpy(t->bitmap.pixels+6*t->bitmap.stride+4*2,(const unsigned char[]){255,255,255,255},4);
      memcpy(t->bitmap.pixels+8*t->bitmap.stride+4*2,(const unsigned char[]){10,20,30,0},4);
      /* Explicit cleared row for raw-vs-curve assertion and SSE2 empty-chunk skip. */
      memset(t->bitmap.pixels+0*t->bitmap.stride,0,t->bitmap.stride);
    }
    unsigned char m_mix[8]={160,160,160,160,160,0,2,255};
    unsigned char m_zero_lead[8]={0,0,0,0,80,120,160,200};
    unsigned char m_narrow[3*2]={160,0,2,0,200,40};
    unsigned char m_edge[4]={2,2,2,2};
    exr_bitmap bm_mix={5,1,8,m_mix,1};
    exr_bitmap bm_zero_lead={8,1,8,m_zero_lead,1};
    exr_bitmap bm_narrow={3,2,3,m_narrow,1};
    exr_bitmap bm_edge={4,1,4,m_edge,1};
    /* Stale error must be cleared on both out-of-bounds and normal fast-path draws. */
    error.code=EXR_FORMAT; snprintf(error.message,sizeof(error.message),"stale");
    OK(exr_canvas_glyph_mask(fast,&bm_narrow,40,40,255,curve,&error));
    CHECK(error.code==EXR_OK && !error.message[0]);
    OK(exr_canvas_glyph_mask(ref,&bm_narrow,40,40,255,curve,&error));
    /* Cleared row with curve: raw alpha on transparent, curved alpha on opaque. */
    error.code=EXR_FORMAT; snprintf(error.message,sizeof(error.message),"stale");
    OK(exr_canvas_glyph_mask(fast,&bm_zero_lead,0,0,255,curve,&error));
    CHECK(error.code==EXR_OK && !error.message[0]);
    OK(exr_canvas_glyph_mask(ref,&bm_zero_lead,0,0,255,slow,&error));
    /* Mixed backdrop row starting with cleared then white/opaque/semi/transparent. */
    OK(exr_canvas_glyph_mask(fast,&bm_mix,2,4,255,curve,&error));
    OK(exr_canvas_glyph_mask(ref,&bm_mix,2,4,255,slow,&error));
    /* Narrow width<4 mask with NULL curve (geometric font) and with curve. */
    OK(exr_canvas_glyph_mask(fast,&bm_narrow,2,6,255,curve,&error));
    OK(exr_canvas_glyph_mask(ref,&bm_narrow,2,6,255,slow,&error));
    OK(exr_canvas_glyph_mask(fast,&bm_narrow,10,6,255,NULL,&error));
    OK(exr_canvas_glyph_mask(ref,&bm_narrow,10,6,255,identity,&error));
    OK(exr_canvas_glyph_mask(fast,&bm_zero_lead,-3,15,255,NULL,&error));
    OK(exr_canvas_glyph_mask(ref,&bm_zero_lead,-3,15,255,identity,&error));
    /* Non-zero transparent destination with mask value mapping to curve==0. */
    OK(exr_canvas_glyph_mask(fast,&bm_edge,2,8,255,curve,&error));
    OK(exr_canvas_glyph_mask(ref,&bm_edge,2,8,255,slow,&error));
    /* General non-black fallback. */
    OK(exr_canvas_glyph_mask(fast,&bm_narrow,16,10,0x336699ffu,curve,&error));
    OK(exr_canvas_glyph_mask(ref,&bm_narrow,16,10,0x336699ffu,curve,&error));
    CHECK(fast->work.used==ref->work.used);
    CHECK(!memcmp(fast->bitmap.pixels,ref->bitmap.pixels,(size_t)32*16*4));
    /* Spot-check transparent vs opaque display-curve semantics. */
    const unsigned char *p0=fast->bitmap.pixels+0*fast->bitmap.stride+4*6;
    CHECK(p0[0]==0 && p0[1]==0 && p0[2]==0 && p0[3]==(opaque ? 120 : 160));
    const unsigned char *pw=fast->bitmap.pixels+4*fast->bitmap.stride+4*3;
    CHECK(pw[0]==135 && pw[1]==135 && pw[2]==135 && pw[3]==255);
    const unsigned char *pt=fast->bitmap.pixels+8*fast->bitmap.stride+4*2;
    if(!opaque) CHECK(pt[0]==0 && pt[1]==0 && pt[2]==0 && pt[3]==2);
    else CHECK(pt[0]==10 && pt[1]==20 && pt[2]==30 && pt[3]==0);
    /* Work limit failure latches canvas failure. */
    fast->work.limit=fast->work.used+3;
    CHECK(exr_canvas_glyph_mask(fast,&bm_edge,0,12,255,curve,&error)==EXR_LIMIT);
    CHECK(!exr_canvas_bitmap(fast));
    /* Cancellation callback still fires per entry and per row. */
    int polls=2;
    ref->control.cancelled=cancel_fourth; ref->control.context=&polls;
    CHECK(exr_canvas_glyph_mask(ref,&bm_narrow,0,12,255,curve,&error)==EXR_CANCELLED);
    CHECK(polls==4);
    exr_canvas_free(fast); exr_canvas_free(ref);
  }
}
typedef struct { exr_canvas *canvas; FT_Library library; } reference_paint;
static exr_status reference_glyph(void *context,const exr_pdf_text_glyph *g,exr_error *e) {
  reference_paint *r=context;
  const exr_pdf_color *fill=&g->paint.fill;
  uint32_t color;
  if(fill->space==EXR_PDF_DEVICE_RGB)
    color=(test_color_byte(fill->values[0])<<24)|(test_color_byte(fill->values[1])<<16)|
          (test_color_byte(fill->values[2])<<8)|(unsigned)floor(fill->alpha*255+.5);
  else if(fill->space==EXR_PDF_DEVICE_GRAY) {
    unsigned v=test_color_byte(fill->values[0]);
    color=(v<<24)|(v<<16)|(v<<8)|(unsigned)floor(fill->alpha*255+.5);
  } else return exr_fail(e,EXR_UNSUPPORTED,"Unexpected test paint color");
  exr_pdf_face *face=NULL;
  exr_status status=exr_pdf_face_open(r->library,g->font,NULL,&face,NULL,e);
  if(status!=EXR_OK) return status;
  const double view[6]={1,0,0,-1,0,120},*m=NULL;
  double device[6];
  test_multiply(view,g->transform,device); m=device;
  if(g->rendering_mode==0) {
    exr_bitmap mask={0}; int x=0,y=0; exr_raster_work work={0};
    status=exr_pdf_face_mask(face,&g->character,m,&mask,&x,&y,&work,NULL,e);
    if(status==EXR_OK) status=exr_canvas_glyph_mask(r->canvas,&mask,x,y,color,NULL,e);
  }
  exr_pdf_face_close(face);
  return status;
}
static uint32_t test_page_resources(exr_pdf_file *file,uint32_t *contents) {
  uint32_t pages=exr_pdf_get(file,exr_pdf_root(file),"Pages"),kids,page,resources;
  OK(exr_pdf_resolve(file,pages,&pages,&error));
  kids=exr_pdf_get(file,pages,"Kids");
  const exr_pdf_value *array=exr_pdf_value_at(file,kids);
  CHECK(array && array->kind==EXR_PDF_ARRAY && array->first!=EXR_PDF_NONE);
  OK(exr_pdf_resolve(file,array->first,&page,&error));
  resources=exr_pdf_get(file,page,"Resources");
  OK(exr_pdf_resolve(file,resources,&resources,&error));
  uint32_t stream=exr_pdf_get(file,page,"Contents");
  OK(exr_pdf_resolve(file,stream,&stream,&error));
  if(contents) *contents=stream;
  return resources;
}
static void compare_colored_direct(FT_Library library,const char *dir) {
  size_t size,fallback_size;
  unsigned char *data=fixture(dir,"pdf-cid.otf",&size);
  unsigned char *fallback=fixture(dir,"fallback.ttf",&fallback_size);
  exr_font_input source={fallback,fallback_size,0};
  const char dict[]="/Subtype /Type0 /Encoding /Identity-H /DescendantFonts [<< /Subtype /CIDFontType0 "
    "/DW 1000 /FontDescriptor << /Type /FontDescriptor /FontName /ABCDEF+TestCID /Flags 4 /FontFile3 6 0 R >> >>]";
  static const struct { const char *content; uint32_t background; } cases[]={
    {"0.5 0.25 0.75 rg BT /F 14 Tf 10 60 Td <0001002a004d0063> Tj ET",0xffffffffu},
    {"0.5 0.25 0.75 rg BT /F 14 Tf 10 60 Td <0001002a004d0063> Tj ET",0x00000000u},
    {"0.5 0.25 0.75 rg BT /F 14 Tf 10 60 Td <0001002a004d0063> Tj ET",0x00000080u},
    {"0.5 0.25 0.75 rg BT /F 14 Tf 10 60 Td <0001002a004d0063> Tj ET",0x11223380u},
    {"1 0 0 rg BT /F 14 Tf 1 0 0 1 40 40 Tm <002a> Tj ET 0 0 1 rg BT /F 14 Tf 1 0 0 1 42 40 Tm <002a> Tj ET",0xffffffffu},
    {"1 0 0 rg BT /F 14 Tf 1 0 0 1 40 40 Tm <002a> Tj ET 0 0 1 rg BT /F 14 Tf 1 0 0 1 42 40 Tm <002a> Tj ET",0x80402040u},
    {"0 g BT /F 14 Tf 10 60 Td <002a0063004d0001> Tj ET",0xffffffffu},
    {"0 g BT /F 14 Tf 10 60 Td <002a0063004d0001> Tj ET",0x00000080u}
  };
  for(size_t i=0;i<COUNT(cases);i++) {
    document d=page(dict,cases[i].content,data,size,NULL,NULL,0);
    exr_fixed_document *pdf=public_pdf(&d,&source);
    exr_fixed_render_options options={0};
    options.channels=4;options.background=cases[i].background;
    exr_bitmap actual={0},expected={0};
    OK(exr_fixed_render_ex(pdf,0,1,&options,&actual,&error));
    exr_canvas_config config={0};
    config.width=120;config.height=120;config.channels=4;config.background=cases[i].background;
    exr_canvas *canvas=NULL;
    OK(exr_canvas_create(&config,&canvas,&error));
    OK(exr_canvas_begin_group(canvas,1,EXR_BLEND_NORMAL,EXR_GROUP_ISOLATED,&error));
    reference_paint reference={canvas,library};
    uint32_t contents=EXR_PDF_NONE,resources=test_page_resources(d.file,&contents);
    const unsigned char *content_data=NULL; size_t content_size=0;
    OK(exr_pdf_stream_data(d.file,contents,&content_data,&content_size,&error));
    exr_pdf_draw_callbacks callbacks={0};
    callbacks.glyph=reference_glyph;
    const double identity[6]={1,0,0,1,0,0};
    OK(exr_pdf_draw_ops(d.file,resources,content_data,content_size,identity,&callbacks,&reference,NULL,&error));
    OK(exr_canvas_end_layer(canvas,1,&error));
    OK(exr_canvas_take(canvas,&expected,&error));
    exr_canvas_free(canvas);
    CHECK(actual.width==expected.width && actual.height==expected.height && actual.stride==expected.stride);
    if(memcmp(actual.pixels,expected.pixels,(size_t)actual.stride*actual.height)) {
      unsigned shown=0;
      for(unsigned y=0;y<actual.height && shown<12;y++) for(unsigned x=0;x<actual.width && shown<12;x++) {
        unsigned char *a=actual.pixels+(size_t)y*actual.stride+4*x,*e=expected.pixels+(size_t)y*expected.stride+4*x;
        if(memcmp(a,e,4)) { fprintf(stderr,"case %zu diff at %u,%u actual=%02x%02x%02x%02x expected=%02x%02x%02x%02x\n",i,x,y,a[0],a[1],a[2],a[3],e[0],e[1],e[2],e[3]); shown++; }
      }
    }
    CHECK(!memcmp(actual.pixels,expected.pixels,(size_t)actual.stride*actual.height));
    unsigned changed=0;
    for(size_t j=0;j<(size_t)actual.width*actual.height;j++) {
      unsigned char *p=actual.pixels+j*4;
      unsigned char bg[4]={(unsigned char)(cases[i].background>>24),(unsigned char)(cases[i].background>>16),
        (unsigned char)(cases[i].background>>8),(unsigned char)cases[i].background};
      if(memcmp(p,bg,4)) changed++;
    }
    CHECK(changed>0);
    exr_bitmap_free(&expected);
    exr_bitmap_free(&actual);
    exr_fixed_free(pdf);
    release(&d);
  }
  free(data);free(fallback);
}
static void embedded_composite(FT_Library library,const char *dir) {
  size_t size,fallback_size;
  unsigned char *data=fixture(dir,"pdf-cid.otf",&size);
  unsigned char *fallback=fixture(dir,"fallback.ttf",&fallback_size);
  exr_font_input source={fallback,fallback_size,0};
  const char unicode[]="begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "4 beginbfchar <0001> <53d1> <002a> <767c> <004d> <d55c> <0063> <3002> endbfchar endcmap";
  const char dict[]="/Subtype /Type0 /Encoding /Identity-H /ToUnicode 7 0 R /DescendantFonts "
    "[<< /Subtype /CIDFontType0 /DW 1000 /FontDescriptor << /Type /FontDescriptor /FontName /ABCDEF+TestCID "
    "/Flags 4 /FontFile3 6 0 R >> >>]";
  const char plain[]="/Subtype /Type0 /Encoding /Identity-H /DescendantFonts "
    "[<< /Subtype /CIDFontType0 /DW 1000 /FontDescriptor << /Type /FontDescriptor /FontName /ABCDEF+TestCID "
    "/Flags 4 /FontFile3 6 0 R >> >>]";
  const char content[]="BT /F 30 Tf 8 50 Td <0001002a004d0063> Tj ET";
  document d=page(dict,content,data,size,unicode,NULL,0);
  OK(open_font(&d));
  const unsigned char bytes[]={0,1,0,0x2a,0,0x4d,0,0x63};
  {
    exr_pdf_font *shared=NULL;
    uint32_t font_id=exr_pdf_get(d.file,exr_pdf_root(d.file),"F");
    OK(exr_pdf_font_open(d.file,font_id,NULL,&shared,&error));
    exr_pdf_character cached_ch={0};
    size_t cached_at=0;
    OK(exr_pdf_font_next(shared,bytes,sizeof(bytes),&cached_at,&cached_ch,&error));
    CHECK(cached_at==2 && cached_ch.cid==1 && !strcmp(cached_ch.text.utf8,"发"));
    exr_pdf_font_close(shared);
  }
  exr_pdf_character ch;
  size_t at=0;
  for(size_t i=0;i<4;i++) {
    OK(exr_pdf_font_next(d.font,bytes,sizeof(bytes),&at,&ch,&error));
    CHECK(ch.cid==(i==0 ? 1u : i==1 ? 42u : i==2 ? 77u : 99u));
  }
  exr_pdf_face *face=NULL;
  OK(exr_pdf_face_open(library,d.font,NULL,&face,NULL,&error));
  ch=one(&d,"\0\x2a",2);
  compare_masks(face,ch);
  exr_vector_segment *segments=NULL; size_t count=0; exr_raster_work work={0};
  OK(exr_pdf_face_outline(face,&ch,&segments,&count,&work,NULL,&error));
  CHECK(count>0); free(segments); exr_pdf_face_close(face);
  exr_fixed_document *pdf=public_pdf(&d,&source);
  exr_fixed_text *text=NULL; size_t n=0;
  OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
  CHECK(!strcmp(exr_fixed_text_string(text,&n),"发發한。") && n==12);
  const exr_text_region *regions=exr_fixed_text_regions(text,&n);
  CHECK(n==4 && regions);
  exr_bitmap rendered_bitmap={0},plain_bitmap={0},bad_bitmap={0};
  OK(exr_fixed_render(pdf,0,1,NULL,&rendered_bitmap,&error));
  unsigned ink=0;
  for(unsigned y=0;y<rendered_bitmap.height;y++) for(unsigned x=0;x<rendered_bitmap.width;x++)
    ink+=rendered_bitmap.pixels[(size_t)y*rendered_bitmap.stride+4*x]<160;
  CHECK(ink>10);
  exr_fixed_text_free(text); exr_fixed_free(pdf); release(&d);
  document plain_doc=page(plain,content,data,size,NULL,NULL,0);
  exr_fixed_document *plain_pdf=public_pdf(&plain_doc,&source);
  OK(exr_fixed_render(plain_pdf,0,1,NULL,&plain_bitmap,&error));
  CHECK(plain_bitmap.width==rendered_bitmap.width && plain_bitmap.height==rendered_bitmap.height &&
        plain_bitmap.stride==rendered_bitmap.stride &&
        !memcmp(plain_bitmap.pixels,rendered_bitmap.pixels,(size_t)plain_bitmap.stride*plain_bitmap.height));
  exr_bitmap_free(&plain_bitmap);
  exr_fixed_free(plain_pdf); release(&plain_doc);
  const char bad_unicode[]="begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "1 beginbfchar <0001> <53d1";
  document bad_doc=page(dict,content,data,size,bad_unicode,NULL,0);
  CHECK(open_font(&bad_doc)==EXR_FORMAT && !bad_doc.font);
  exr_pdf_close(bad_doc.file); free(bad_doc.data);
  bad_doc=page(dict,content,data,size,bad_unicode,NULL,0);
  exr_fixed_document *bad_pdf=public_pdf(&bad_doc,&source);
  OK(exr_fixed_render(bad_pdf,0,1,NULL,&bad_bitmap,&error));
  CHECK(bad_bitmap.width==rendered_bitmap.width && bad_bitmap.height==rendered_bitmap.height &&
        bad_bitmap.stride==rendered_bitmap.stride &&
        !memcmp(bad_bitmap.pixels,rendered_bitmap.pixels,(size_t)bad_bitmap.stride*bad_bitmap.height));
  exr_bitmap_free(&bad_bitmap); exr_bitmap_free(&rendered_bitmap);
  exr_fixed_text *bad_text=NULL;
  CHECK(exr_fixed_load_text(bad_pdf,0,NULL,&bad_text,&error)==EXR_FORMAT && !bad_text);
  exr_fixed_free(bad_pdf); release(&bad_doc);
  free(data); free(fallback);
}
static void rejected_fallback(FT_Library library,const char *dir) {
  (void)library;
  size_t size;
  unsigned char *fallback=fixture(dir,"fallback.ttf",&size);
  exr_font_input source={fallback,size,0};
  const char unicode[]="begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "1 beginbfchar <0022> <7532> endbfchar endcmap";
  const char content[]="BT /F 30 Tf 10 50 Td <0022> Tj ET";
  const char unembedded[]="/Subtype /Type0 /Encoding /Identity-H /ToUnicode 7 0 R /DescendantFonts "
    "[<< /Subtype /CIDFontType0 /DW 1000 >>]";
  const char rejected[]="/Subtype /Type0 /Encoding /Identity-H /ToUnicode 7 0 R /DescendantFonts "
    "[<< /Subtype /CIDFontType0 /DW 1000 /FontDescriptor << /Type /FontDescriptor /FontName /ABCDEF+Broken "
    "/Flags 4 /FontFile3 6 0 R >> >>]";
  const char corrupt[]="OTTOnot a font";
  document plain=page(unembedded,content,NULL,0,unicode,NULL,0);
  exr_fixed_document *plain_pdf=public_pdf(&plain,&source);
  exr_bitmap plain_bitmap={0};
  OK(exr_fixed_render(plain_pdf,0,1,NULL,&plain_bitmap,&error));
  document broken=page(rejected,content,corrupt,sizeof(corrupt)-1,unicode,NULL,0);
  exr_fixed_document *broken_pdf=public_pdf(&broken,&source);
  exr_bitmap broken_bitmap={0};
  OK(exr_fixed_render(broken_pdf,0,1,NULL,&broken_bitmap,&error));
  CHECK(plain_bitmap.width==broken_bitmap.width && plain_bitmap.height==broken_bitmap.height &&
        plain_bitmap.stride==broken_bitmap.stride &&
        !memcmp(plain_bitmap.pixels,broken_bitmap.pixels,(size_t)plain_bitmap.stride*plain_bitmap.height));
  unsigned ink=0;
  for(unsigned y=0;y<plain_bitmap.height;y++) for(unsigned x=0;x<plain_bitmap.width;x++)
    ink+=plain_bitmap.pixels[(size_t)y*plain_bitmap.stride+4*x]<160;
  CHECK(ink>10);
  exr_bitmap_free(&plain_bitmap); exr_bitmap_free(&broken_bitmap);
  exr_fixed_free(plain_pdf); exr_fixed_free(broken_pdf);
  release(&plain); release(&broken); free(fallback);
}
static document conflict_page(const char *base,const char *encoding,const char *code,
                              const char *unicode,const unsigned char *program,size_t program_size) {
  char dict[1024],content[160];
  snprintf(dict,sizeof(dict),"/Subtype /Type0 /BaseFont /ABCDEF+%s /Encoding /%s /ToUnicode 7 0 R "
    "/DescendantFonts [<< /Subtype /CIDFontType2 /DW 1000 /FontDescriptor << /Type /FontDescriptor "
    "/FontName /ABCDEF+%s /Flags 4 /FontFile2 6 0 R >> >>]",base,encoding,base);
  snprintf(content,sizeof(content),"BT /F 20 Tf 10 60 Td <%s> Tj ET",code);
  return page(dict,content,program,program_size,unicode,NULL,0);
}
static unsigned char *reviewed_period_font(const char *dir,int advance,size_t *size) {
  /* Turn project-owned pdf-unicode.ttf GID 1 into the reviewed ArialMT period
     rectangle (advance 569, relative outline hash 0x5a4877c85c75b69e). */
  unsigned char *data=fixture(dir,"pdf-unicode.ttf",size);
  unsigned char *loca=table(data,*size,"loca",12);
  unsigned char *glyf=table(data,*size,"glyf",76);
  unsigned char *hmtx=table(data,*size,"hmtx",4);
  unsigned char *head=table(data,*size,"head",54);
  static const unsigned char glyph[21]={
    0x00,0x01,0x00,0x00,0x00,0x00,0x00,0xcd,0x00,0xcd,0x00,0x03,0x00,0x00,
    0x31,0x35,0x33,0x15,0xcd,0xcd,0xcd
  };
  CHECK(be16(head+50)==0);
  unsigned start=be16(loca+2)*2u,end=be16(loca+4)*2u;
  CHECK(end>start && end-start>=sizeof(glyph) &&
        end<=be32(table_record(data,*size,"glyf",76)+12));
  memset(glyf+start,0,end-start);
  memcpy(glyf+start,glyph,sizeof(glyph));
  put16(head+18,2048);
  put16(hmtx,(unsigned)advance);
  return data;
}
static void tex_enclosing_ring(void) {
  static const char unicode[]="begincmap /CMapType 2 def "
    "1 begincodespacerange <00> <ff> endcodespacerange "
    "3 beginbfchar <43> <0046> <44> <fffd> <45> <> endbfchar endcmap";
  static const char dict[]="/Subtype /Type1 /BaseFont /ABCDEF+CMSY10 /ToUnicode 7 0 R "
    "/FirstChar 65 /LastChar 69 /Widths [500 500 500 500 500] "
    "/Encoding << /Differences [65 /circlecopyrt /copyright /circlecopyrt /circlecopyrt /circlecopyrt] >>";
  document d=page(dict,"",NULL,0,unicode,NULL,0);
  OK(open_font(&d));
  exr_pdf_character c=one(&d,"A",1);
  CHECK(!c.unicode_mapped && !strcmp(c.text.utf8,"\xe2\x83\x9d"));
  c=one(&d,"B",1);
  CHECK(!strcmp(c.text.utf8,"\xc2\xa9"));
  c=one(&d,"C",1);
  CHECK(c.unicode_mapped && !strcmp(c.text.utf8,"F"));
  c=one(&d,"D",1);
  CHECK(c.unicode_mapped && !strcmp(c.text.utf8,"\xef\xbf\xbd"));
  c=one(&d,"E",1);
  CHECK(c.unicode_mapped && !c.text.size);
  release(&d);
  d=page("/Subtype /Type1 /BaseFont /Helvetica /Encoding << /Differences [65 /circlecopyrt] >>",
         "",NULL,0,NULL,NULL,0);
  OK(open_font(&d));
  c=one(&d,"A",1);
  CHECK(!strcmp(c.text.utf8,"\xef\xbf\xbd"));
  release(&d);
}
static uint64_t latin_key(unsigned ch) {
  for(unsigned i=0;i<PDF_LATIN_BOLD;i++)
    if(latin_buckets[i].text==ch) return latin_keys[i];
  CHECK(0);return 0;
}
static void latin_subsets(void) {
  /* Use source characters unrelated to any particular PDF byte encoding.
     x and y also occur in Cyrillic. A later unambiguous z forces Latin. */
  uint64_t keys[]={latin_key('A'),latin_key('B'),latin_key('x'),latin_key('y'),
                   latin_key('z'),latin_key('0'),latin_key('1'),latin_key('9')};
  unsigned char text[COUNT(keys)]={0};
  CHECK(pdf_latin_order(keys,COUNT(keys),0,text));
  CHECK(!memcmp(text,"ABxyz019",COUNT(keys)));
  const char *run=NULL;
  CHECK(pdf_latin_scalar(text[0],0,&run)=='A' && !run);
  CHECK(!pdf_latin_scalar(text[0],1,&run) && !run);
  CHECK(!pdf_latin_scalar(128,1,&run) && !run);
  CHECK(!pdf_latin_scalar(128,0,&run) && run && !strcmp(run,"ch"));
  CHECK(pdf_latin_order(keys+2,1,0,text) && !text[0]);
  keys[4]=latin_key('2');
  CHECK(!pdf_latin_order(keys,COUNT(keys),0,text));
  keys[4]=latin_key('z');
  CHECK(!pdf_latin_order(keys,COUNT(keys),1,text));
  CHECK(!pdf_latin_order(keys,PDF_LATIN_LIMIT+1,0,text));
  FT_Vector points[]={{0,0},{0,900},{400,900},{400,0}};
  unsigned char tags[]={1,1,1,1};
  unsigned short ends[]={3};
  FT_Outline outline={1,4,points,tags,ends,0};
  uint64_t h=pdf_latin_key(&outline,640);
  points[1].x++;
  CHECK(h!=pdf_latin_key(&outline,640));
  points[1].x--;
  CHECK(h!=pdf_latin_key(&outline,641));
  tags[1]=0;
  CHECK(h!=pdf_latin_key(&outline,640));
  keys[4]=h;
  CHECK(!pdf_latin_order(keys,COUNT(keys),0,text));
}
static void explicit_conflicts(const char *dir) {
  size_t size,slow_size,fallback_size;
  unsigned char *data=reviewed_period_font(dir,569,&size);
  unsigned char *slow=reviewed_period_font(dir,568,&slow_size);
  unsigned char *fallback=fixture(dir,"fallback.ttf",&fallback_size);
  exr_font_input source={fallback,fallback_size,0};
  static const char wrong[]="begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "1 beginbfchar <0001> <0031> endbfchar endcmap";
  static const char same[]="begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "1 beginbfchar <0001> <002e> endbfchar endcmap";
  static const char sequence[]="begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "1 beginbfchar <0001> <0042 0043> endbfchar endcmap";
  static const char replacement[]="begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "1 beginbfchar <0003> <fffd> endbfchar endcmap";
  static const char space[]="begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "1 beginbfchar <0001> <0020> endbfchar endcmap";
  static const char space_glyph[]="begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "1 beginbfchar <0004> <0020> endbfchar endcmap";
  static const char nonascii[]="begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "1 beginbfchar <0001> <2160> endbfchar endcmap";
  static const char fullwidth[]="begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "1 beginbfchar <0001> <ff0e> endbfchar endcmap";
  struct { const char *base,*encoding,*code,*unicode,*expected; } cases[]={
    {"ArialMT","Identity-H","0001",wrong,"."},
    {"ArialMT","Identity-H","0001",space,"."},
    {"ArialMT","Identity-H","0001",same,"."},
    {"ArialMT","Identity-H","0001",sequence,"BC"},
    {"ArialMT","Identity-H","0001",nonascii,"\xe2\x85\xa0"},
    {"ArialMT","Identity-H","0001",fullwidth,"\xef\xbc\x8e"},
    {"ArialMT","Identity-H","0004",space_glyph," "},
    {"ArialMT","Identity-V","0001",wrong,"1"},
    {"Calibri","Identity-H","0001",wrong,"1"},
    {"Unrelated","Identity-H","0001",wrong,"1"},
    {"ArialMT","Identity-H","0003",replacement,"\xef\xbf\xbd"}
  };
  for(size_t i=0;i<COUNT(cases);i++) {
    document d=conflict_page(cases[i].base,cases[i].encoding,cases[i].code,cases[i].unicode,data,size);
    exr_fixed_document *pdf=public_pdf(&d,&source);
    exr_fixed_text *text=NULL; size_t n=0;
    OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
    CHECK(!strcmp(exr_fixed_text_string(text,&n),cases[i].expected) && n==strlen(cases[i].expected));
    exr_fixed_text_free(text); exr_fixed_free(pdf); release(&d);
  }
  document d=conflict_page("ArialMT","Identity-H","0001",wrong,slow,slow_size);
  exr_fixed_document *pdf=public_pdf(&d,&source);
  exr_fixed_text *text=NULL; size_t n=0;
  OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
  CHECK(!strcmp(exr_fixed_text_string(text,&n),"1") && n==1);
  exr_fixed_text_free(text); exr_fixed_free(pdf); release(&d);
  free(fallback); free(data); free(slow);
}
static void vertical_languages(const char *dir) {
  size_t size;
  unsigned char *fallback=fixture(dir,"fallback.ttf",&size);
  exr_font_input source={fallback,size,0};
  static const struct { const char *encoding; const char *code; const char *text; } rows[]={
    {"GBK2K-V","bcd7","甲"},
    {"UniGB-UTF16-V","7532","甲"},
    {"UniCNS-UTF16-V","767c","發"},
    {"UniJIS-UTF16-V","3002","。"},
    {"UniJIS-UTF8-V","e38082","。"},
    {"UniKS-UTF16-V","d55c","한"},
    {"UniKS-UCS2-V","d55c","한"}
  };
  for(size_t i=0;i<COUNT(rows);i++) {
    char dict[300],content[160];
    snprintf(dict,sizeof(dict),"/Subtype /Type0 /Encoding /%s /DescendantFonts [<< /Subtype /CIDFontType2 "
      "/DW 1000 /W2 [3296 [-1000 500 850]] >>]",rows[i].encoding);
    snprintf(content,sizeof(content),"BT /F 20 Tf 60 90 Td <%s> Tj ET",rows[i].code);
    document d=page(dict,content,NULL,0,NULL,NULL,0);
    exr_fixed_document *pdf=public_pdf(&d,&source);
    exr_fixed_text *text=NULL; size_t n=0;
    OK(exr_fixed_load_text(pdf,0,NULL,&text,&error));
    CHECK(!strcmp(exr_fixed_text_string(text,&n),rows[i].text) && n==3);
    const exr_text_region *regions=exr_fixed_text_regions(text,&n);
    CHECK(n==1 && (regions[0].flags&EXR_REGION_VERTICAL));
    NEAR(regions[0].quad[0],50); NEAR(regions[0].quad[1],90);
    NEAR(regions[0].quad[3],70); NEAR(regions[0].quad[4],70);
    exr_fixed_text_free(text);
    exr_bitmap bitmap={0};
    OK(exr_fixed_render(pdf,0,1,NULL,&bitmap,&error));
    exr_bitmap_free(&bitmap);
    exr_fixed_free(pdf); release(&d);
  }
  free(fallback);
}
int main(int argc,char **argv) {
  FT_Library library=NULL;
  CHECK(argc==2); CHECK(!FT_Init_FreeType(&library));
  glyph_mask_cache_paths();
#ifdef EXR_SMALL_GLYPH_GRID
  small_glyph_grids(library);
#endif
  predefined(); gbk2k(); unijis_utf8(); collections(); overrides(); oversized_cid_cells(); adjusted_cjk_cells();
  type1_cells(argv[1]);
  numeric_cells(argv[1]);
  public_cjk(library,argv[1]); substitute_cids(library,argv[1]); punctuation(library,argv[1]); embedded(library,argv[1]);
  degenerate_outline(library,argv[1]);
  complex_outlines(library,argv[1]);substitute_masks(library,argv[1]);
  host_figures(argv[1]);
  recovery(library,argv[1]); standard(library,argv[1]); type1_reuse(library,argv[1]);
  language_mappings(); vertical_languages(argv[1]); embedded_composite(library,argv[1]);
  compare_colored_direct(library,argv[1]); rejected_fallback(library,argv[1]);
  tex_enclosing_ring(); latin_subsets(); explicit_conflicts(argv[1]);
  FT_Done_FreeType(library);
  printf("%u PDF CJK, subset and Standard-14 checks passed\n",checks);
  return 0;
}
