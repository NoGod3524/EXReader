/* SPDX-License-Identifier: MIT */
/* Synthetic PDF-embedded T.88 streams. No external files or codecs. */
#include "../src/pdf_internal.h"
#include "../src/pdf_jbig2.h"
#include "../src/pdf_jbig2_mq.h"
#include "exreader.h"

static exr_error error;
static unsigned decodes,rendered;
#define CHECK(x) do { if(!(x)) { \
  fprintf(stderr,"line %d, decode %u: %s (%d, %s)\n",__LINE__,decodes,#x,error.code,error.message); exit(1); \
} } while(0)
typedef struct { unsigned char bytes[8192]; size_t n,mark; } buffer;

/* Pre-change 47-state MQ decoder, retained here only as an independent
   differential oracle for the inline 94-entry decoder in pdf_jbig2_mq.h. */
static const struct { uint16_t qe; unsigned char nmps,nlps,flip; } ref_states[47]={
  {0x5601,1,1,1}, {0x3401,2,6,0}, {0x1801,3,9,0}, {0x0ac1,4,12,0}, {0x0521,5,29,0},
  {0x0221,38,33,0}, {0x5601,7,6,1}, {0x5401,8,14,0}, {0x4801,9,14,0}, {0x3801,10,14,0},
  {0x3001,11,17,0}, {0x2401,12,18,0}, {0x1c01,13,20,0}, {0x1601,29,21,0}, {0x5601,15,14,1},
  {0x5401,16,14,0}, {0x5101,17,15,0}, {0x4801,18,16,0}, {0x3801,19,17,0}, {0x3401,20,18,0},
  {0x3001,21,19,0}, {0x2801,22,19,0}, {0x2401,23,20,0}, {0x2201,24,21,0}, {0x1c01,25,22,0},
  {0x1801,26,23,0}, {0x1601,27,24,0}, {0x1401,28,25,0}, {0x1201,29,26,0}, {0x1101,30,27,0},
  {0x0ac1,31,28,0}, {0x09c1,32,29,0}, {0x08a1,33,30,0}, {0x0521,34,31,0}, {0x0441,35,32,0},
  {0x02a1,36,33,0}, {0x0221,37,34,0}, {0x0141,38,35,0}, {0x0111,39,36,0}, {0x0085,40,37,0},
  {0x0049,41,38,0}, {0x0025,42,39,0}, {0x0015,43,40,0}, {0x0009,44,41,0}, {0x0005,45,42,0},
  {0x0001,45,43,0}, {0x5601,46,46,0}
};
static void ref_byte_in(jb_mq *m) {
  if(m->p==m->end) { m->c+=0xff00; m->ct=8; }
  else if(*m->p==0xff) { m->c+=(uint32_t)*++m->p<<9; m->ct=7; }
  else { m->c+=(uint32_t)*++m->p<<8; m->ct=8; }
}
static unsigned ref_bit(jb_mq *m,unsigned char *cx) {
  unsigned state=*cx>>1,mps=*cx&1,qe=ref_states[state].qe,lps;
  m->a-=qe;
  if((m->c>>16)>=qe) {
    m->c-=(uint32_t)qe<<16;
    if(m->a>=0x8000) return mps;
    lps=m->a<qe;
  } else {
    lps=m->a>=qe;
    m->a=qe;
  }
  if(lps) *cx=(unsigned char)(2*ref_states[state].nlps+(mps^ref_states[state].flip));
  else *cx=(unsigned char)(2*ref_states[state].nmps+mps);
  do {
    if(!m->ct) ref_byte_in(m);
    m->ct--;m->c<<=1;m->a<<=1;
  } while(m->a<0x8000);
  return mps^lps;
}
static uint32_t mq_random(uint32_t *state) {
  *state=*state*1664525u+1013904223u;
  return *state;
}
static void mq_differential(void) {
  unsigned char payload[260],cx1[512],cx2[512];
  CHECK(sizeof(exr_jb_mq_states)/sizeof(exr_jb_mq_states[0])==94);
  for(unsigned trial=0;trial<512;trial++) {
    uint32_t random=0x9e3779b9u^(trial*2654435761u);
    for(unsigned i=0;i<sizeof(payload);i++) {
      unsigned r=mq_random(&random);
      payload[i]=(i%7==3) ? 0xff : (unsigned char)(r>>24);
    }
    unsigned length=8+mq_random(&random)%240;
    payload[length]=0xac; /* spare byte for the legacy FF increment path */
    memset(cx1,0,sizeof(cx1));
    for(unsigned i=0;i<sizeof(cx1);i++) cx1[i]=(unsigned char)(mq_random(&random)%94);
    memcpy(cx2,cx1,sizeof(cx1));
    jb_mq a={0},b;
    a.a=0x8000u+mq_random(&random)%0x8000u;
    a.c=mq_random(&random);
    a.ct=mq_random(&random)%9u;
    a.p=payload+mq_random(&random)%length;
    a.end=payload+length;
    b=a;
    for(unsigned step=0;step<320;step++) {
      unsigned index=step<94 ? step : mq_random(&random)%sizeof(cx1);
      unsigned x=exr_jb_bit(&a,cx1+index);
      unsigned y=ref_bit(&b,cx2+index);
      CHECK(x==y && cx1[index]==cx2[index]);
      CHECK(a.a==b.a && a.c==b.c && a.ct==b.ct && a.p==b.p);
    }
    CHECK(!memcmp(cx1,cx2,sizeof(cx1)));
  }
}

static void put(buffer *b,unsigned x) {
  CHECK(b->n<sizeof(b->bytes));
  b->bytes[b->n++]=(unsigned char)x;
}
static void word(buffer *b,unsigned x) { put(b,x>>8); put(b,x); }
static void number(buffer *b,uint32_t x) { word(b,x>>16); word(b,x); }
static void append(buffer *b,const void *p,size_t n) {
  CHECK(n<=sizeof(b->bytes)-b->n);
  if(n) memcpy(b->bytes+b->n,p,n);
  b->n+=n;
}
/* Store only the compressed payloads as hex. Build the headers here so
   dimensions, flags, retention and segment dependencies are explicit. */
static void hex(buffer *b,const char *s) {
  static const char digits[]="0123456789abcdef";
  while(*s) {
    const char *hi=strchr(digits,s[0]),*lo=strchr(digits,s[1]);
    CHECK(hi && lo && s[1]);
    put(b,(unsigned)((hi-digits)*16+(lo-digits)));
    s+=2;
  }
}
static void header(buffer *b,uint32_t id,unsigned type,uint32_t page,unsigned retain,unsigned count,...) {
  va_list args;
  number(b,id); put(b,type|(page>255 ? 64 : 0));
  if(count<=4) put(b,(count<<5)|retain);
  else {
    number(b,0xe0000000u|count);
    for(unsigned i=0;i<=count;i+=8) put(b,i<32 ? retain>>i : 0);
  }
  va_start(args,count);
  for(unsigned i=0;i<count;i++) {
    uint32_t ref=va_arg(args,unsigned);
    if(id<=256) put(b,ref);
    else if(id<=65536) word(b,ref);
    else number(b,ref);
  }
  va_end(args);
  if(page>255) number(b,page); else put(b,page);
  b->mark=b->n; number(b,0);
}
static void end(buffer *b) {
  size_t n=b->n;
  b->n=b->mark;
  number(b,(unsigned)(n-b->mark-4));
  b->n=n;
}
static void page_info(buffer *b,unsigned id,unsigned page,unsigned w,unsigned h,unsigned flags,unsigned stripe) {
  header(b,id,48,page,0,0);
  number(b,w); number(b,h); number(b,0); number(b,0); put(b,flags); word(b,stripe);
  end(b);
}
static void region(buffer *b,unsigned w,unsigned h,unsigned x,unsigned y,unsigned op) {
  number(b,w); number(b,h); number(b,x); number(b,y); put(b,op);
}
static void payload(buffer *b,const char *s) { hex(b,s); end(b); }
static void bitmap(buffer *b,unsigned id,unsigned type,unsigned w,unsigned h,
                   unsigned x,unsigned y,unsigned op,const char *s) {
  header(b,id,type,1,type==36,0);
  region(b,w,h,x,y,op); payload(b,s);
}
static void decode(const buffer *b,const buffer *g,unsigned w,unsigned h,size_t available,size_t work,
                   const exr_control *control,exr_status status,const char *expected,unsigned line) {
  unsigned char sentinel=0,*out=&sentinel;
  size_t n=SIZE_MAX;
  exr_status actual;
  memset(&error,0,sizeof(error));
  decodes++;
  actual=exr_pdf_jbig2_decode(b->bytes,b->n,g ? g->bytes : NULL,g ? g->n : 0,w,h,
                             available,&work,control,&out,&n,&error);
  if(actual!=status) fprintf(stderr,"case at line %u: wanted %d, got %d\n",line,status,actual);
  CHECK(actual==status && work<=EXR_PDF_DECODE_WORK);
  if(status==EXR_OK) {
    buffer want={0};
    hex(&want,expected);
    CHECK(out && out!=&sentinel && n==((w+7)/8)*h && work && n==want.n);
    for(size_t i=0;i<n;i++) if(out[i]!=want.bytes[i]) {
      fprintf(stderr,"case at line %u: byte %zu, wanted %02x, got %02x\n",line,i,want.bytes[i],out[i]);
      exit(1);
    }
    free(out);
  } else CHECK(!out && !n && error.code==status && error.message[0]);
}
#define accept(b,g,w,h,s) decode(b,g,w,h,EXR_MAX_INPUT,0,NULL,EXR_OK,s,__LINE__)
#define reject(b,g,w,h,rc) decode(b,g,w,h,EXR_MAX_INPUT,0,NULL,rc,NULL,__LINE__)

static void generic_mmr(void) {
  buffer b={0};
  page_info(&b,0,1,8,2,0,0);
  header(&b,1,39,1,0,0);
  region(&b,8,2,0,0,0); put(&b,1); put(&b,0xc0); /* two V(0) lines */
  end(&b);
  header(&b,2,49,1,0,0); end(&b);
  header(&b,3,51,0,0,0); end(&b);
  accept(&b,NULL,8,2,"ffff");
}
static void generic_templates(void) {
  /* One 13x8 raster encoded with T.6, then templates 0..3 with and
     without TPGDON (copy rows 2, 3 and 6). The final two move the AT
     pixels and exercise the twelve-AT extended form of template 0. */
  static const char *const codes[]={
    "0126a8cd05661ca1f5ffffc3e230424535d963820a002002",
    "0003fffdff02fefefed229ab4db60db0033de9e00e644fffac",
    "0803fffdff02fefefe5128b777d09813febc1fffac",
    "0203ffcd6a5d3db60dc61a15926022b25fffac",
    "0a03ff4c696967d077d39eb0cfffac",
    "0402ffc3ed7517cb066c1c3a7583d8f1ffac",
    "0c02ff42ebb115b467d39f8de7ffac",
    "0602ffd229ab4db5ac8317a4f0d62e9fffac",
    "0e02ff5128b777d09814302effac",
    "0801fffe0000fbf9fd5128b777d09813ff4597ffac",
    "18fe0000fefefffffe01fe02fffd00fc0002fe03fffefefdff5128b777d09813febc1fffac"
  };
  for(unsigned i=0;i<sizeof(codes)/sizeof(*codes);i++) {
    buffer b={0};
    page_info(&b,0,1,13,8,0,0);
    bitmap(&b,1,38+(i&1),13,8,0,0,0,codes[i]);
    accept(&b,NULL,13,8,"7fa08a288a288a28ebf8000000008420");
  }
}

static const char checker[]="0602ffbbddffac";        /* 1010101010101 / 0101010101010 */
static const char bars[]="0126b97d430825001001";    /* 110011001 / 001100110, with EOFB */
static void composition(void) {
  /* The overlay straddles a byte boundary. Bits on either side must
     survive AND, XNOR and REPLACE, including the partial last byte. */
  static const char *const want[]={"4440a888","5770bbb8","4cc0acc8","5330b338","4660b998"};
  for(unsigned op=0;op<5;op++) {
    buffer b={0};
    page_info(&b,0,1,13,2,64,0);
    bitmap(&b,1,38,13,2,0,0,0,checker);
    bitmap(&b,2,39,9,2,3,0,op,bars);
    accept(&b,NULL,13,2,want[op]);
  }
  buffer b={0};
  page_info(&b,0,1,13,2,2<<3,0); /* default XOR, no region overrides */
  bitmap(&b,1,38,13,2,0,0,2,checker);
  bitmap(&b,2,39,9,2,3,0,0,bars);
  accept(&b,NULL,13,2,want[2]);
}
static void stripe_end(buffer *b,unsigned id,unsigned last) {
  header(b,id,50,1,0,0); number(b,last); end(b);
}
static void stripes(void) {
  buffer b={0};
  page_info(&b,0,1,13,UINT32_MAX,0,0x8002);
  /* Unknown-length arithmetic and MMR segments use different markers.
     The actual row count can be less than the declared upper bound. */
  header(&b,1,38,1,0,0); memset(b.bytes+b.mark,255,4);
  region(&b,13,4,0,0,0); hex(&b,checker); number(&b,2);
  stripe_end(&b,2,1);
  reject(&b,NULL,13,4,EXR_FORMAT);
  header(&b,3,38,1,0,0); memset(b.bytes+b.mark,255,4);
  region(&b,9,2,3,2,0); hex(&b,bars); word(&b,0); number(&b,2);
  stripe_end(&b,4,3);
  header(&b,5,49,1,0,0); end(&b);
  accept(&b,NULL,13,4,"5550aaa8e668f998");
  bitmap(&b,6,38,13,2,0,0,0,checker);
  reject(&b,NULL,13,4,EXR_FORMAT);
}

static const char reference[]="0402ff412fd9aaf870f07fffac";
static const char *const refinements[]={
  "00fe0002015a791e2131a82fffac", "02fe000201fb46449dcae4cfffac",
  "013a27406e4267ffac", "03fe23d5ea20117fffac"
};
static void refinement_regions(void) {
  /* Refine a rectangle of ink with a hole. Both templates encode the
     same target with and without TPGRON, including uniform 3x3 areas.
     RA1 is (-2,0) and RA2 is (+2,+1) in the reference for template 0. */
  for(unsigned i=0;i<4;i++) {
    buffer b={0};
    page_info(&b,0,1,17,10,0,0);
    bitmap(&b,1,36,11,7,3,2,0,reference);
    header(&b,2,43,1,0,1,1u);
    region(&b,11,7,3,2,0); payload(&b,refinements[i]);
    accept(&b,NULL,17,10,"ffff80ffff80f81f80fc1f80f81f80fcdf80fc1f80fe1f80fe7f80ffff80");

    /* Repeat using a page crop on a black background. Pixels beyond
       the reference rectangle must still be treated as zero. */
    b.n=0;
    page_info(&b,0,1,17,10,64|4,0);
    bitmap(&b,1,39,11,7,3,2,4,reference);
    bitmap(&b,2,42,11,7,3,2,4,refinements[i]);
    accept(&b,NULL,17,10,"000000000000181c001c1c00181c001cdc001c1c001e1c001e7c00000000");
  }
  buffer b={0};
  page_info(&b,0,1,11,7,0,0);
  bitmap(&b,1,36,11,7,0,0,0,reference);
  header(&b,2,40,1,1,1,1u);
  region(&b,11,7,0,0,0); payload(&b,refinements[3]);
  header(&b,3,43,1,0,1,2u);
  region(&b,11,7,0,0,0); payload(&b,"018778f1ef1404ffac");
  accept(&b,NULL,11,7,"e0e0e0e0e0e0e0e0e6e0e0e0ffe0");
}

static const char mmr_patterns[]="01030300000003308c1b287287b60a002002";
static const char mmr_grid[]="01000000040000000300000000000000000300000026a95af00100100b8414004004";
static void halftones(void) {
  /* Four 3x3 patterns: empty, diagonal, inverse diagonal, solid.
     Two Gray-coded planes encode the grid 3012 / 0321 / 1230.
     The last two cases skew the grid and skip fully clipped cells. */
  static const struct { const char *dict,*grid,*want; } cases[]={
    {mmr_patterns,mmr_grid,"1dc01ea01f10e230e150e0e07070a870c470"},
    {"000303000000034ac994953fffac","020000000400000003000000000000000003000000c7ef441fffac",
     "1dc01ea01f10e230e150e0e07070a870c470"},
    {"060303000000034acb14a0ffac","ac0000000400000003fffffcff00000101030000803593e7ffac",
     "250016000a00ed00f480f8007c00bc00dc00"},
    {"040303000000034971c6892fffac","ce0000000400000003fffffcff000001010300008035941fffac",
     "da00e900f18012800b000780838043802000"}
  };
  for(unsigned i=0;i<sizeof(cases)/sizeof(*cases);i++) {
    buffer b={0};
    page_info(&b,0,1,12,9,0,0);
    header(&b,1,16,1,1,0); payload(&b,cases[i].dict);
    header(&b,2,22+(i&1),1,0,1,1u);
    region(&b,12,9,0,0,0); payload(&b,cases[i].grid);
    accept(&b,NULL,12,9,cases[i].want);
  }
}

/* Three glyphs in two height classes (3x3, 4x3, 2x4). The first text
   strip places all three. The next repeats the first glyph four rows
   down. The transposed variant uses a signed S offset of -1. */
static const char arithmetic_dict[]="000003fffdff02fefefe000000030000000366e8398c1110fde15fffac";
static const char huffman_dict[]="00010000000300000003dc2fc05cb2fc6fc0c08040c000c0";
static const char *const text_pixels[]={
  "8b48f8f8eff8d7f8c7f8fff8fff8fff8fff8fff8fff8fff8fff8",
  "dfc8a8d88b68f8c8eff8d7f8c7f8fff8fff8fff8fff8fff8fff8",
  "fff8bff85bf815f881f8b7f88ff83ff87ff8bff83ff8fff8fff8",
  "fff8fff86ff857f847f8bff87ff87ff8fff87ff87ff8fff8fff8"
};
static void text_data(buffer *b,unsigned huff,unsigned corner,unsigned transposed,unsigned custom) {
  region(b,13,13,0,0,0);
  word(b,huff|8|(corner<<4)|(transposed ? 0x7c40 : 0));
  if(huff) word(b,custom ? 12 : 0);
  number(b,4);
  if(huff) {
    hex(b,"01100000000000000000000000000000000c"); /* ID codes 10, 11, 0 */
    payload(b,custom ? "0024aea20094" : "0025a7d0401240");
  } else payload(b,"939ba50d3597ffac");
}
static void symbol_text(void) {
  static const char *const dictionaries[]={
    arithmetic_dict,huffman_dict,
    "00010000000300000003dc2fd423a23d4904b10e0020026fcc0b575001001000c0" /* MMR collective */
  };
  for(unsigned i=0;i<3;i++) for(unsigned tr=0;tr<2;tr++) for(unsigned corner=0;corner<4;corner++) {
    buffer b={0};
    page_info(&b,0,1,13,13,0,0);
    header(&b,1,0,1,1,0); payload(&b,dictionaries[i]);
    header(&b,2,6+(i&1),1,0,1,1u);
    text_data(&b,i!=0,corner,tr,0);
    accept(&b,NULL,13,13,text_pixels[tr ? 2+(corner>>1) : corner&1]);
  }

  /* Two user tables for delta height and delta S. The latter has OOB.
     Use both two- and four-byte segment references and long page IDs. */
  buffer b={0},g={0};
  header(&g,0,53,0,1,0); payload(&g,"100000000100000009e0");
  header(&g,1,53,0,1,0); payload(&g,"11fffffffd00000005e4");
  size_t ds_codes=g.n-1;
  header(&g,257,0,0,1,1,0u); payload(&g,"000d00000003000000032e17e05cb2fc0df800c08040c000c0");
  page_info(&b,2,500,13,13,0,0);
  header(&b,65537,7,500,0,2,257u,1u); text_data(&b,1,1,0,1);
  accept(&b,&g,13,13,text_pixels[1]);
  /* Assign the second code to the upper range instead of OOB. This is
     a valid prefix tree but cannot signal the end of a text strip. */
  g.bytes[ds_codes]=0xe8;
  reject(&b,&g,13,13,EXR_FORMAT);
}

static void refined_text(void) {
  /* Resize an 11x7 glyph by (-1,+2) with offset (0,+1). Table 12
     gives a reference displacement of (-1,2) after floor division.
     Huffman instances have a byte-counted arithmetic substream. */
  static const char *const codes[]={
    "0012ffffffff0000000193e967215975df4b78541bffac",
    "80120000000193e96721647be599cfb8f0ffac",
    "00130000ffffffff00000001010000000000000000000000000000000000000dec90a26377d2de1503ffac40",
    "8013000000000001010000000000000000000000000000000000000dec90a524f96673ee3fffac40"
  };
  for(unsigned i=0;i<4;i++) {
    buffer b={0};
    page_info(&b,0,1,10,9,0,0);
    header(&b,1,0,1,1,0); payload(&b,"00010000000100000001e7e03f001f001f001f001f0019001f0000000040");
    header(&b,2,7,1,0,1,1u); region(&b,10,9,0,0,0); payload(&b,codes[i]);
    accept(&b,NULL,10,9,"ffc0ffc0c1c0c0c0c1c0d9c0c1c0c1c0f3c0");
    if(i>=2) {
      b.bytes[b.n-2]=0; /* missing terminator inside the refinement */
      reject(&b,NULL,10,9,EXR_FORMAT);
    }
  }
}
static void dictionary_reuse(void) {
  /* Refine an imported glyph, then combine it with another glyph into
     an 8x3 aggregate. Export just the two new symbols after the input
     dictionary is discarded. The third case re-exports an original
     glyph and reuses its arithmetic bitmap statistics. */
  static const struct { const char *first,*second,*want; unsigned width; } cases[]={
    {arithmetic_dict,"100203fffdff02fefefe00000002000000026763b12cbf7ea546350f27ffac","11105560bb10",12},
    {arithmetic_dict,"10030000000200000002dc020180f8fface42000da27f188","11105560bb10",12},
    {"020003fffdff02fefefe000000010000000166e827afffac",
     "010003fffdff02fefefe000000020000000165f80a32dfffac","b15611",8}
  };
  for(unsigned i=0;i<sizeof(cases)/sizeof(*cases);i++) {
    buffer b={0};
    unsigned w=cases[i].width;
    page_info(&b,0,1,w,3,0,0);
    header(&b,1,0,1,1,0); payload(&b,cases[i].first);
    header(&b,2,0,1,1,1,1u); payload(&b,cases[i].second);
    header(&b,3,7,1,0,1,2u); region(&b,w,3,0,0,0); payload(&b,"00100000000293e9efffac");
    accept(&b,NULL,w,3,cases[i].want);
  }
}

static void invalid_streams(void) {
  buffer b={0};
  reject(&b,NULL,13,2,EXR_FORMAT);
  bitmap(&b,1,38,13,2,0,0,0,checker); /* no page */
  reject(&b,NULL,13,2,EXR_FORMAT);
  b.n=0;
  page_info(&b,0,1,13,2,0,0);
  size_t start=b.n;
  accept(&b,NULL,13,2,"fff8fff8");
  reject(&b,NULL,12,2,EXR_FORMAT);
  reject(&b,NULL,13,3,EXR_FORMAT);
  page_info(&b,1,1,13,2,0,0);
  reject(&b,NULL,13,2,EXR_FORMAT);
  b.n=start;
  stripe_end(&b,1,1); /* unstriped */
  reject(&b,NULL,13,2,EXR_FORMAT);
  b.n=start;
  bitmap(&b,1,38,13,2,1,0,0,checker);
  reject(&b,NULL,13,2,EXR_FORMAT);
  b.n=start;
  bitmap(&b,1,38,13,2,0,0,5,checker);
  reject(&b,NULL,13,2,EXR_FORMAT);
  static const char *const bad[]={
    "01", "0100",               /* missing / incomplete MMR rows */
    "0300", "1202ff00ffac",     /* incompatible flags */
    "060000bbddffac",           /* non-causal AT */
    "0602ffbbddff", "0602ffffac00ffac" /* missing / premature marker */
  };
  for(unsigned i=0;i<sizeof(bad)/sizeof(*bad);i++) {
    b.n=start;
    bitmap(&b,1,38,13,2,0,0,0,bad[i]);
    reject(&b,NULL,13,2,EXR_FORMAT);
  }
  b.n=start;
  bitmap(&b,1,38,13,2,0,0,0,checker);
  memset(b.bytes+b.mark,255,4);
  reject(&b,NULL,13,2,EXR_FORMAT); /* no actual height */
  number(&b,3);
  reject(&b,NULL,13,2,EXR_FORMAT); /* exceeds declared height */
  b.n=0;
  page_info(&b,0,1,13,UINT32_MAX,0,0);
  reject(&b,NULL,13,2,EXR_FORMAT);
  b.n=0;
  page_info(&b,0,1,13,UINT32_MAX,0,0x8001);
  stripe_end(&b,1,1);
  reject(&b,NULL,13,2,EXR_FORMAT);
  b.n=0;
  page_info(&b,0,1,13,2,4,0x8001);
  stripe_end(&b,1,0);
  stripe_end(&b,2,1);
  accept(&b,NULL,13,2,"00000000");
  stripe_end(&b,3,1);
  reject(&b,NULL,13,2,EXR_FORMAT);
}

static void invalid_references(void) {
  buffer b={0},g={0};
  page_info(&b,1,1,13,13,0,0);
  size_t start=b.n;
  /* Missing, self and forward references. The last two dictionaries
     form a cycle and must fail without recursively resolving it. */
  for(unsigned i=2;i<=4;i++) {
    b.n=start;
    header(&b,3,0,1,1,1,i); payload(&b,huffman_dict);
    header(&b,4,0,1,1,1,3u); payload(&b,huffman_dict);
    reject(&b,NULL,13,13,EXR_FORMAT);
  }
  b.n=start;
  header(&b,2,0,1,0,0); payload(&b,huffman_dict); /* not retained */
  header(&b,3,6,1,0,1,2u); text_data(&b,1,1,0,0);
  reject(&b,NULL,13,13,EXR_FORMAT);
  b.n=start;
  header(&b,2,6,1,0,1,0u); text_data(&b,1,1,0,0);
  header(&g,0,0,1,1,0); payload(&g,huffman_dict);
  reject(&b,&g,13,13,EXR_FORMAT); /* page-specific globals */
  g.n=0;
  header(&g,0,0,0,1,0); payload(&g,huffman_dict);
  accept(&b,&g,13,13,text_pixels[1]);
  header(&g,1,0,0,1,0); payload(&g,huffman_dict);
  reject(&b,&g,13,13,EXR_FORMAT); /* duplicate page/global ID */

  b.n=start;
  bitmap(&b,2,36,11,7,0,0,0,reference);
  header(&b,3,42,1,2,1,2u);
  region(&b,11,7,1,0,0); payload(&b,refinements[0]);
  reject(&b,NULL,13,13,EXR_FORMAT); /* mismatched reference extent */
  b.n=start;
  bitmap(&b,2,36,11,7,0,0,0,reference);
  header(&b,3,22,1,0,1,2u);
  region(&b,12,9,0,0,0); payload(&b,mmr_grid);
  reject(&b,NULL,13,13,EXR_FORMAT); /* region in place of patterns */
}

static void invalid_symbols(void) {
  static const char *const bad[]={
    "00010000000400000003",           /* export more than defined */
    "00010000000100000001dc2fc0",     /* truncated collective bitmap */
    "000003fffdff02fefefe000000010000000166e83e87ffac", /* extra width instead of OOB */
    "000003fffdff02fefefe000000010000000166e827a7ffac", /* export run beyond the dictionary */
    "000d00000003000000032e17e05cb2fc0df800c08040c000c0", /* absent custom table */
    "010003fffdff02fefefe000000020000000165f80a32dfffac" /* absent contexts */
  };
  buffer b={0};
  page_info(&b,0,1,13,13,0,0);
  size_t start=b.n;
  for(unsigned i=0;i<sizeof(bad)/sizeof(*bad);i++) {
    b.n=start;
    header(&b,1,0,1,1,0); payload(&b,bad[i]);
    reject(&b,NULL,13,13,EXR_FORMAT);
  }
  b.n=start;
  header(&b,1,53,1,1,0); payload(&b,"100000000100000009f8"); /* three 1-bit codes */
  reject(&b,NULL,13,13,EXR_FORMAT);
  b.n=start;
  header(&b,1,0,1,1,0); payload(&b,huffman_dict);
  header(&b,2,7,1,0,1,1u); text_data(&b,1,1,0,1); /* no DS table */
  reject(&b,NULL,13,13,EXR_FORMAT);
  b.n=start;
  header(&b,1,0,1,1,0); payload(&b,huffman_dict);
  header(&b,2,7,1,0,1,1u); text_data(&b,1,1,0,0);
  memset(b.bytes+b.mark+4+17+8,0,18); /* empty ID code alphabet */
  reject(&b,NULL,13,13,EXR_FORMAT);

  static const char *const bad_text[]={
    "00180000000193ed1fffac", /* ID 3 with only three symbols */
    "00180000000193dc3fffac", /* T=4 outside a four-row strip */
    "00180000000193f19fffac"  /* second instance after the declared count */
  };
  b.n=start;
  header(&b,1,0,1,1,0); payload(&b,arithmetic_dict);
  start=b.n;
  for(unsigned i=0;i<sizeof(bad_text)/sizeof(*bad_text);i++) {
    b.n=start;
    header(&b,2,7,1,0,1,1u); region(&b,13,13,0,0,0); payload(&b,bad_text[i]);
    reject(&b,NULL,13,13,EXR_FORMAT);
  }
}

static int cancel(void *p) { return --*(unsigned *)p==0; }
static void limits(void) {
  buffer b={0};
  unsigned polls=2;
  exr_control control={cancel,NULL,&polls};
  page_info(&b,0,1,13,2,0,0);
  size_t start=b.n;
  bitmap(&b,1,38,13,2,0,0,0,checker);
  reject(&b,NULL,65536,2,EXR_LIMIT);
  decode(&b,NULL,13,2,1,0,NULL,EXR_LIMIT,NULL,__LINE__);
  decode(&b,NULL,13,2,EXR_MAX_INPUT,EXR_PDF_DECODE_WORK,NULL,EXR_LIMIT,NULL,__LINE__);
  decode(&b,NULL,13,2,EXR_MAX_INPUT,0,&control,EXR_CANCELLED,NULL,__LINE__);
  CHECK(!polls);
  b.n=start;
  bitmap(&b,1,38,65536,2,0,0,0,checker);
  reject(&b,NULL,13,2,EXR_LIMIT);
  b.n=start;
  header(&b,1,0,1,1,0); payload(&b,"000100000000ffffffff");
  reject(&b,NULL,13,2,EXR_LIMIT);
  b.n=start;
  header(&b,1,16,1,1,0); payload(&b,"010303ffffffff");
  reject(&b,NULL,13,2,EXR_LIMIT);
  b.n=start;
  header(&b,1,16,1,1,0); payload(&b,mmr_patterns);
  header(&b,2,22,1,0,1,1u); region(&b,13,2,0,0,0);
  payload(&b,"01ffffffff00000003000000000000000003000000");
  reject(&b,NULL,13,2,EXR_LIMIT);
  b.n=start;
  header(&b,1,0,1,1,0); payload(&b,arithmetic_dict);
  header(&b,2,6,1,0,1,1u); region(&b,13,2,0,0,0);
  payload(&b,"0010ffffffffffac");
  reject(&b,NULL,13,2,EXR_LIMIT);
  b.n=start;
  number(&b,1); put(&b,0); number(&b,UINT32_MAX);
  reject(&b,NULL,13,2,EXR_LIMIT);
  b.n=0;
  page_info(&b,0,1,65535,65535,0,0);
  reject(&b,NULL,65535,65535,EXR_LIMIT);
}

static void long_headers(void) {
  buffer b={0};
  page_info(&b,0,300,13,13,0,0);
  for(unsigned i=1;i<=8;i++) {
    header(&b,i,0,300,1,0); payload(&b,huffman_dict);
  }
  /* Import 24 symbols, export none (B.1 run of 24). Keep only the last
     input via the second retention byte. Exercise both reference-width
     boundaries, then grow the segment array while that input is live. */
  header(&b,256,0,300,1u<<8,8,1u,2u,3u,4u,5u,6u,7u,8u);
  size_t retention=b.mark-4-8-1;
  payload(&b,"000100000000000000008200");
  for(unsigned i=257;i<265;i++) {
    header(&b,i,52,0,0,0); number(&b,0); end(&b);
  }
  header(&b,65536,0,300,1,1,8u); payload(&b,"0001000000030000000000c0");
  header(&b,65537,7,300,0,1,65536u); text_data(&b,1,1,0,0);
  accept(&b,NULL,13,13,text_pixels[1]);
  b.bytes[retention]=0;
  reject(&b,NULL,13,13,EXR_FORMAT);
}

/* Cut off the last segment, first leaving the length unchanged, then
   shortening it too so the individual entropy readers see short input. */
static void cuts(buffer *b,size_t start,unsigned w,unsigned h) {
  size_t total=b->n;
  for(b->n=start+1;b->n<total;b->n++) reject(b,NULL,w,h,EXR_FORMAT);
  for(b->n=b->mark+4;b->n<total;b->n++) {
    end(b);
    reject(b,NULL,w,h,EXR_FORMAT);
  }
  end(b);
}
static void truncation(void) {
  buffer b={0};
  page_info(&b,0,1,13,13,0,0);
  cuts(&b,0,13,13);
  size_t start=b.n;
  bitmap(&b,1,38,13,2,0,0,0,checker);
  cuts(&b,start,13,13);
  b.n=start;
  header(&b,1,0,1,1,0); payload(&b,huffman_dict);
  cuts(&b,start,13,13);
  start=b.n;
  header(&b,2,7,1,0,1,1u); text_data(&b,1,1,0,0);
  cuts(&b,start,13,13);
  accept(&b,NULL,13,13,text_pixels[1]);
  b.n=0;
  page_info(&b,0,1,12,9,0,0);
  header(&b,1,16,1,1,0); payload(&b,mmr_patterns);
  start=b.n;
  header(&b,2,22,1,0,1,1u);
  region(&b,12,9,0,0,0); payload(&b,mmr_grid);
  cuts(&b,start,12,9);
}

/* PDF integration: compare the rendered page to the same packed samples
   as the decoder tests, including bit polarity and row padding. */
static void pdf_write(buffer *b,const char *format,...) {
  va_list args;
  va_start(args,format);
  int n=vsnprintf((char *)b->bytes+b->n,sizeof(b->bytes)-b->n,format,args);
  va_end(args);
  CHECK(n>=0 && (size_t)n<sizeof(b->bytes)-b->n);
  b->n+=(size_t)n;
}
static void pdf_stream(buffer *pdf,const buffer *data,int wrapped) {
  pdf_write(pdf," /Length %zu >>\nstream\n",wrapped ? data->n*2+1 : data->n);
  if(wrapped) {
    for(size_t i=0;i<data->n;i++) pdf_write(pdf,"%02x",(unsigned)data->bytes[i]);
    put(pdf,'>');
  } else append(pdf,data->bytes,data->n);
  pdf_write(pdf,"\nendstream\nendobj\n");
}
static void pdf_globals(void) {
  static const struct {
    const char *globals,*extra;
    unsigned wrapped;
    exr_status expected;
  } cases[]={
    {"6 0 R","",0,EXR_OK},
    {"6 0 R","",1,EXR_OK},
    {"null","",0,EXR_FORMAT},             /* missing dictionary */
    {"1 0 R","",1,EXR_FORMAT},            /* catalog is not a stream */
    {"5 0 R","",0,EXR_FORMAT},            /* self-reference */
    {"6 0 R","/Filter /JBIG2Decode /DecodeParms << /JBIG2Globals 5 0 R >>",0,EXR_FORMAT}
  };
  static const char content[]="q 13 0 0 13 0 0 cm /Im Do Q";
  buffer want={0};
  hex(&want,text_pixels[1]);
  for(unsigned i=0;i<sizeof(cases)/sizeof(*cases);i++) {
    buffer pdf={0},g={0},b={0};
    size_t off[8],xref;
    exr_fixed_document *doc=NULL;
    exr_bitmap image={0};
    int wrapped=cases[i].wrapped!=0;
    header(&g,0,0,0,1,0); payload(&g,wrapped ? huffman_dict : arithmetic_dict);
    page_info(&b,1,1,13,13,0,0);
    header(&b,2,7,1,0,1,0u); text_data(&b,wrapped,1,0,0);

    pdf_write(&pdf,"%%PDF-1.7\n");
    off[1]=pdf.n; pdf_write(&pdf,"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    off[2]=pdf.n; pdf_write(&pdf,"2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] >>\nendobj\n");
    off[3]=pdf.n; pdf_write(&pdf,"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 13 13]"
      " /Contents 4 0 R /Resources << /XObject << /Im 5 0 R >> >> >>\nendobj\n");
    off[4]=pdf.n; pdf_write(&pdf,"4 0 obj\n<< /Length %zu >>\nstream\n%s\nendstream\nendobj\n",
                            sizeof(content)-1,content);
    off[5]=pdf.n; pdf_write(&pdf,"5 0 obj\n<< /Type /XObject /Subtype /Image /Width 13 /Height 13"
      " /BitsPerComponent 1 /ColorSpace /DeviceGray /Filter %s",wrapped ?
      "[/ASCIIHexDecode /JBIG2Decode] /DecodeParms [null 7 0 R]" : "/JBIG2Decode /DecodeParms 7 0 R");
    pdf_stream(&pdf,&b,wrapped);
    off[6]=pdf.n; pdf_write(&pdf,"6 0 obj\n<< %s",wrapped ? "/Filter /ASCIIHexDecode" : cases[i].extra);
    pdf_stream(&pdf,&g,wrapped);
    off[7]=pdf.n; pdf_write(&pdf,"7 0 obj\n<< /JBIG2Globals %s >>\nendobj\n",cases[i].globals);
    xref=pdf.n; pdf_write(&pdf,"xref\n0 8\n0000000000 65535 f \n");
    for(unsigned j=1;j<8;j++) pdf_write(&pdf,"%010zu 00000 n \n",off[j]);
    pdf_write(&pdf,"trailer\n<< /Root 1 0 R /Size 8 >>\nstartxref\n%zu\n%%%%EOF\n",xref);
    CHECK(exr_fixed_open_memory(EXR_PDF,pdf.bytes,pdf.n,NULL,&doc,&error)==EXR_OK);
    exr_status status=exr_fixed_render(doc,0,1,NULL,&image,&error);
    rendered++;
    CHECK(status==cases[i].expected);
    if(status==EXR_OK) {
      CHECK(image.width==13 && image.height==13 && image.pixels);
      for(unsigned y=0;y<13;y++) for(unsigned x=0;x<13;x++) {
        unsigned gray=want.bytes[2*y+x/8]&(128u>>(x%8)) ? 255 : 0;
        const unsigned char *p=image.pixels+y*image.stride+4*x;
        CHECK(p[0]==gray && p[1]==gray && p[2]==gray && p[3]==255);
      }
    } else CHECK(!image.pixels && error.code==status);
    exr_bitmap_free(&image);
    exr_fixed_free(doc);
  }
}

/* An all-zero skip mask forces the general context walker without skipping
   a single decision. Compare the arithmetic state as well as the pixels. */
static void packed_rows(void) {
  static unsigned char cx[65536],reference[65536];
  static const unsigned widths[]={1,7,8,9,15,16,17,63,64,65,259,10030};
  unsigned char payload[2048],a[1254*5],b[1254*5],blank[1254*5]={0};
  jb_template t={0,0,{3,-3,2,-2},{-1,-1,-2,-2}};
  for(unsigned i=0;i<sizeof(widths)/sizeof(*widths);i++) for(unsigned trial=0;trial<12;trial++) {
    size_t wa=0,wb=0;
    jb_decoder da={0},db={0};
    da.work=&wa;db.work=&wb;
    jb_image dst={widths[i],5,(widths[i]+7)/8,a},ref=dst,skip=dst;
    ref.data=b;skip.data=blank;
    memset(a,0,sizeof(a));memset(b,0,sizeof(b));memset(cx,0,sizeof(cx));
    for(unsigned j=0;j<sizeof(payload);j++) payload[j]=(unsigned char)((j*37+trial*29)%255);
    payload[sizeof(payload)-2]=255;payload[sizeof(payload)-1]=172;
    jb_reader r={&da,payload,sizeof(payload),0};
    jb_mq m,other;
    CHECK(exr_jb_mq_start(&r,sizeof(payload),&m));
    if(trial<6 || trial>=8) {
      cx[0]=90;
      m.a=trial<3 ? 0x8007+trial : 0xffff;
      m.c=(trial<3 ? 100u : trial+4u)<<16;
      if(trial>=8) m.c=(trial==11 ? 16384u : 55u+trial)<<16;
    }
    other=m;memcpy(reference,cx,sizeof(cx));
    CHECK(exr_jb_generic(&da,&dst,&m,cx,&t,trial==7,NULL));
    CHECK(exr_jb_generic(&db,&ref,&other,reference,&t,trial==7,&skip));
    CHECK(wa==wb && wa==dst.w*dst.h && !memcmp(a,b,sizeof(a)));
    CHECK(m.a==other.a && m.c==other.c && m.ct==other.ct && m.p==other.p);
    CHECK(!memcmp(cx,reference,sizeof(cx)));
  }
}
int main(void) {
  mq_differential();
  packed_rows();
  generic_mmr();
  generic_templates();
  composition();
  stripes();
  refinement_regions();
  halftones();
  symbol_text();
  refined_text();
  dictionary_reuse();
  invalid_streams();
  invalid_references();
  invalid_symbols();
  limits();
  long_headers();
  truncation();
  pdf_globals();
  printf("JBIG2: %u direct decodes, %u PDF renders.\n",decodes,rendered);
  return 0;
}
