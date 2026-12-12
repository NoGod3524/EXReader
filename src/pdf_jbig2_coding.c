/* SPDX-License-Identifier: MIT */
/* T.88 Annexes A, B and E. Arithmetic and bit readers never borrow bytes
   from the following segment (or the next Huffman-coded refinement). */
#include "pdf_jbig2.h"

const unsigned char *exr_jb_take(jb_reader *r,size_t bytes) {
  const unsigned char *p=r->p;
  if(r->d->status!=EXR_OK) return NULL;
  if(r->bit || bytes>r->left) {
    exr_jb_fail(r->d,EXR_FORMAT,"Truncated JBIG2 data");
    return NULL;
  }
  r->p+=bytes; r->left-=bytes;
  return p;
}
uint32_t exr_jb_bits(jb_reader *r,unsigned n) {
  uint32_t v=0;
  if(r->d->status!=EXR_OK) return 0;
  if(n>32 || (n+r->bit+7)/8>r->left) {
    exr_jb_fail(r->d,EXR_FORMAT,"Truncated JBIG2 bit field");
    return 0;
  }
  while(n) {
    unsigned take=8-r->bit;
    if(take>n) take=n;
    r->bit+=take;
    v=(v<<take)|((*r->p>>(8-r->bit))&((1u<<take)-1));
    n-=take;
    if(r->bit==8) jb_align(r);
  }
  return v;
}

/* E.1 probability states. The low bit of a context byte holds MPS. */
static const struct { uint16_t qe; unsigned char nmps,nlps,flip; } states[47]={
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
static void byte_in(jb_mq *m) {
  if(m->p==m->end) {
    m->c+=0xff00; m->ct=8;
  } else if(*m->p==0xff) {
    m->c+=(uint32_t)*++m->p<<9; m->ct=7;
  } else {
    m->c+=(uint32_t)*++m->p<<8; m->ct=8;
  }
}
int exr_jb_mq_start(jb_reader *r,size_t bytes,jb_mq *m) {
  const unsigned char *p=exr_jb_take(r,bytes);
  if(!p) return 0;
  if(bytes<2 || p[bytes-2]!=0xff || p[bytes-1]!=0xac)
    return exr_jb_fail(r->d,EXR_FORMAT,"Missing JBIG2 arithmetic terminator");
  m->p=p; m->end=p+bytes-2;
  /* A marker terminates a coded interval. Only the final FF AC may supply
     implicit one-bits, including for an interval that contains no decisions. */
  while(p<m->end) {
    if(*p==0xff && p[1]>0x8f)
      return exr_jb_fail(r->d,EXR_FORMAT,"Unexpected JBIG2 arithmetic marker");
    p++;
  }
  m->a=0x8000; m->c=(uint32_t)*m->p<<16;
  byte_in(m); m->c<<=7; m->ct-=7;
  return 1;
}
unsigned exr_jb_bit(jb_mq *m,unsigned char *cx) {
  unsigned state=*cx>>1,mps=*cx&1,qe=states[state].qe,lps;
  m->a-=qe;
  if((m->c>>16)>=qe) {
    m->c-=(uint32_t)qe<<16;
    if(m->a>=0x8000) return mps;
    lps=m->a<qe;
  } else {
    lps=m->a>=qe;
    m->a=qe;
  }
  if(lps) *cx=(unsigned char)(2*states[state].nlps+(mps^states[state].flip));
  else *cx=(unsigned char)(2*states[state].nmps+mps);
  do {
    if(!m->ct) byte_in(m);
    m->ct--; m->c<<=1; m->a<<=1;
  } while(m->a<0x8000);
  return mps^lps;
}
static unsigned integer_bit(jb_mq *m,unsigned char *cx,unsigned *prev) {
  unsigned bit=exr_jb_bit(m,cx+*prev);
  *prev=((*prev<<1 | bit)&511) | (*prev&256);
  return bit;
}
int64_t exr_jb_integer(jb_mq *m,unsigned char cx[512]) {
  static const unsigned lengths[]={2,4,6,8,12,32},offsets[]={0,4,20,84,340,4436};
  unsigned prev=1,sign=integer_bit(m,cx,&prev),i=0;
  int64_t value=0;
  while(i<5 && integer_bit(m,cx,&prev)) i++;
  for(unsigned k=0;k<lengths[i];k++) value=value*2+integer_bit(m,cx,&prev);
  value+=offsets[i];
  if(sign && !value) return JB_OOB;
  return sign ? -value : value;
}
unsigned exr_jb_id(jb_mq *m,unsigned char *cx,unsigned bits) {
  unsigned prev=1;
  for(unsigned i=0;i<bits;i++) prev=2*prev+exr_jb_bit(m,cx+prev);
  return prev-(1u<<bits);
}

/* Normative range lower bounds, prefix lengths and suffix lengths, B.1-B.15. */

static const jb_line table1[]={
  {0,1,4}, {16,2,8}, {272,3,16}, {65808,3,32}
};
static const jb_line table2[]={
  {0,1,0}, {1,2,0}, {2,3,0}, {3,4,3}, {11,5,6}, {75,6,32},
  {0,6,-1}
};
static const jb_line table3[]={
  {-256,8,8}, {0,1,0}, {1,2,0}, {2,3,0}, {3,4,3}, {11,5,6},
  {-257,8,-32}, {75,7,32}, {0,6,-1}
};
static const jb_line table4[]={
  {1,1,0}, {2,2,0}, {3,3,0}, {4,4,3}, {12,5,6}, {76,5,32}
};
static const jb_line table5[]={
  {-255,7,8}, {1,1,0}, {2,2,0}, {3,3,0}, {4,4,3}, {12,5,6},
  {-256,7,-32}, {76,6,32}
};
static const jb_line table6[]={
  {-2048,5,10}, {-1024,4,9}, {-512,4,8}, {-256,4,7}, {-128,5,6}, {-64,5,5},
  {-32,4,5}, {0,2,7}, {128,3,7}, {256,3,8}, {512,4,9}, {1024,4,10},
  {-2049,6,-32}, {2048,6,32}
};
static const jb_line table7[]={
  {-1024,4,9}, {-512,3,8}, {-256,4,7}, {-128,5,6}, {-64,5,5}, {-32,4,5},
  {0,4,5}, {32,5,5}, {64,5,6}, {128,4,7}, {256,3,8}, {512,3,9},
  {1024,3,10}, {-1025,5,-32}, {2048,5,32}
};
static const jb_line table8[]={
  {-15,8,3}, {-7,9,1}, {-5,8,1}, {-3,9,0}, {-2,7,0}, {-1,4,0},
  {0,2,1}, {2,5,0}, {3,6,0}, {4,3,4}, {20,6,1}, {22,4,4},
  {38,4,5}, {70,5,6}, {134,5,7}, {262,6,7}, {390,7,8}, {646,6,10},
  {-16,9,-32}, {1670,9,32}, {0,2,-1}
};
static const jb_line table9[]={
  {-31,8,4}, {-15,9,2}, {-11,8,2}, {-7,9,1}, {-5,7,1}, {-3,4,1},
  {-1,3,1}, {1,3,1}, {3,5,1}, {5,6,1}, {7,3,5}, {39,6,2},
  {43,4,5}, {75,4,6}, {139,5,7}, {267,5,8}, {523,6,8}, {779,7,9},
  {1291,6,11}, {-32,9,-32}, {3339,9,32}, {0,2,-1}
};
static const jb_line table10[]={
  {-21,7,4}, {-5,8,0}, {-4,7,0}, {-3,5,0}, {-2,2,2}, {2,5,0},
  {3,6,0}, {4,7,0}, {5,8,0}, {6,2,6}, {70,5,5}, {102,6,5},
  {134,6,6}, {198,6,7}, {326,6,8}, {582,6,9}, {1094,6,10}, {2118,7,11},
  {-22,8,-32}, {4166,8,32}, {0,2,-1}
};
static const jb_line table11[]={
  {1,1,0}, {2,2,1}, {4,4,0}, {5,4,1}, {7,5,1}, {9,5,2},
  {13,6,2}, {17,7,2}, {21,7,3}, {29,7,4}, {45,7,5}, {77,7,6},
  {141,7,32}
};
static const jb_line table12[]={
  {1,1,0}, {2,2,0}, {3,3,1}, {5,5,0}, {6,5,1}, {8,6,1},
  {10,7,0}, {11,7,1}, {13,7,2}, {17,7,3}, {25,7,4}, {41,8,5},
  {73,8,32}
};
static const jb_line table13[]={
  {1,1,0}, {2,3,0}, {3,4,0}, {4,5,0}, {5,4,1}, {7,3,3},
  {15,6,1}, {17,6,2}, {21,6,3}, {29,6,4}, {45,6,5}, {77,7,6},
  {141,7,32}
};
static const jb_line table14[]={
  {-2,3,0}, {-1,3,0}, {0,1,0}, {1,3,0}, {2,3,0}
};
static const jb_line table15[]={
  {-24,7,4}, {-8,6,2}, {-4,5,1}, {-2,4,0}, {-1,3,0}, {0,1,0},
  {1,3,0}, {2,4,0}, {3,5,1}, {5,6,2}, {9,7,4}, {-25,7,-32},
  {25,7,32}
};

struct jb_huff {
  unsigned max,counts[256];
  int oob;
  jb_line *sorted;
};
int exr_jb_has_oob(const jb_huff *t) { return t->oob; }
jb_huff *exr_jb_huffman(jb_decoder *d,const jb_line *lines,unsigned n) {
  unsigned next[256],used=0,room=1;
  jb_huff *t;
  if(!n || n>JB_MAX_SYMBOLS || !exr_jb_charge(d,n)) {
    exr_jb_fail(d,n>JB_MAX_SYMBOLS ? EXR_LIMIT : EXR_FORMAT,"Invalid JBIG2 Huffman table size");
    return NULL;
  }
  t=exr_jb_alloc(d,1,sizeof(*t)+n*sizeof(*lines));
  if(!t) return NULL;
  t->sorted=(jb_line *)(t+1);
  for(unsigned i=0;i<n;i++) {
    unsigned len=lines[i].prefix;
    if(len) {
      t->counts[len]++;
      if(lines[i].range==-1) t->oob=1;
    }
    if(len>t->max) t->max=len;
  }
  if(!t->max) goto bad;
  /* Stable bucket order is the canonical order. Saturating the number of
     slots at n also handles user tables with prefixes longer than 32 bits. */
  for(unsigned i=1;i<=t->max;i++) {
    if(room<n) room*=2;
    else room=n;
    if(t->counts[i]>room) goto bad;
    room-=t->counts[i];
    next[i]=used; used+=t->counts[i];
  }
  for(unsigned i=0;i<n;i++) {
    unsigned len=lines[i].prefix;
    if(len) t->sorted[next[len]++]=lines[i];
  }
  return t;
bad:
  exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 Huffman prefixes");
  return NULL;
}
jb_huff *exr_jb_standard(jb_decoder *d,unsigned i) {
#define STANDARD(n) {table##n,sizeof(table##n)/sizeof(jb_line)}
  static const struct { const jb_line *lines; unsigned n; } tables[]={
    {NULL,0},STANDARD(1),STANDARD(2),STANDARD(3),STANDARD(4),STANDARD(5),
    STANDARD(6),STANDARD(7),STANDARD(8),STANDARD(9),STANDARD(10),
    STANDARD(11),STANDARD(12),STANDARD(13),STANDARD(14),STANDARD(15)
  };
#undef STANDARD
  if(!i || i>=16) {
    exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 Huffman table selection");
    return NULL;
  }
  if(!d->standard[i]) d->standard[i]=exr_jb_huffman(d,tables[i].lines,tables[i].n);
  return d->standard[i];
}
int64_t exr_jb_code(jb_reader *r,const jb_huff *t) {
  unsigned index=0,offset=0;
  if(!t || r->d->status!=EXR_OK) goto bad;
  for(unsigned i=1;i<=t->max;i++) {
    index=index*2+exr_jb_bits(r,1);
    if(index<t->counts[i]) {
      const jb_line *line=t->sorted+offset+index;
      if(i>16 && !exr_jb_charge(r->d,i)) return JB_OOB;
      if(line->range==-1) return JB_OOB;
      if(line->range==-32) return line->low-exr_jb_bits(r,32);
      return line->low+exr_jb_bits(r,(unsigned)line->range);
    }
    index-=t->counts[i];
    if(index>=JB_MAX_SYMBOLS || r->d->status!=EXR_OK) break;
    offset+=t->counts[i];
  }
bad:
  exr_jb_fail(r->d,EXR_FORMAT,"Invalid JBIG2 Huffman code");
  return JB_OOB;
}
jb_huff *exr_jb_table(jb_reader *r) {
  const unsigned char *p=exr_jb_take(r,9);
  unsigned ps,rs,n=0,capacity;
  int64_t low,high,current;
  jb_line *lines;
  jb_huff *t;
  if(!p) return NULL;
  ps=1+((p[0]>>1)&7); rs=1+((p[0]>>4)&7);
  low=jb_signed(jb_u32(p+1)); high=jb_signed(jb_u32(p+5));
  if((p[0]&128) || low>=high) goto bad;
  capacity=(unsigned)(r->left*8/(ps+rs));
  if(capacity>JB_MAX_SYMBOLS-3) capacity=JB_MAX_SYMBOLS-3;
  lines=exr_jb_alloc(r->d,capacity+3,sizeof(*lines));
  if(!lines) return NULL;
  current=low;
  while(current<high) {
    unsigned prefix,range;
    if(n==capacity) {
      if(n==JB_MAX_SYMBOLS-3) exr_jb_fail(r->d,EXR_LIMIT,"JBIG2 table line limit exceeded");
      goto bad;
    }
    prefix=exr_jb_bits(r,ps); range=exr_jb_bits(r,rs);
    if(r->d->status!=EXR_OK || range>32) goto bad;
    lines[n++]=(jb_line){current,(unsigned char)prefix,(signed char)range};
    current+=(int64_t)1<<range;
  }
  lines[n++]=(jb_line){low-1,(unsigned char)exr_jb_bits(r,ps),-32};
  lines[n++]=(jb_line){high,(unsigned char)exr_jb_bits(r,ps),32};
  if(p[0]&1) lines[n++]=(jb_line){0,(unsigned char)exr_jb_bits(r,ps),-1};
  jb_align(r);
  if(r->left || r->d->status!=EXR_OK) goto bad;
  t=exr_jb_huffman(r->d,lines,n);
  exr_jb_release(r->d,lines);
  return t;
bad:
  exr_jb_fail(r->d,EXR_FORMAT,"Invalid JBIG2 table segment");
  return NULL;
}
