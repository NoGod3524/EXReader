/* SPDX-License-Identifier: MIT */
/* Internal to pdf_objects.c. For large raw gray/RGB previews, preserve
   repeated DEFLATE runs in the history and sum them directly into display
   boxes. No full-resolution sample plane or second pass over a band. */
typedef struct {
  const unsigned char *input;
  size_t size,at;
  unsigned bits,left;
  int invalid;
} run_bits;

static unsigned run_get(run_bits *b,unsigned n) {
  while(b->left<n) {
    if(b->at==b->size) { b->invalid=1; return 0; }
    b->bits|=(unsigned)b->input[b->at++]<<b->left;
    b->left+=8;
  }
  unsigned v=b->bits&((1u<<n)-1);
  b->bits>>=n; b->left-=n;
  return v;
}

/* Canonical codes in length order, decoded MSB first inside the
   little-endian bit stream. Reject overfull and incomplete trees except
   the single-code and unused distance alphabets allowed by DEFLATE. */
typedef struct { unsigned count[16],symbol[288]; } run_tree;
static int run_tree_build(run_tree *t,const unsigned *length,unsigned n,int single) {
  unsigned offset[16],used=0,slots=1;
  memset(t->count,0,sizeof(t->count));
  for(unsigned i=0;i<n;i++) if(length[i]) t->count[length[i]]++;
  for(unsigned k=1;k<=15;k++) {
    slots*=2;
    if(t->count[k]>slots) return 0;
    slots-=t->count[k];
    offset[k]=used; used+=t->count[k];
  }
  if(slots && !(single && used==t->count[1] && used<=1)) return 0;
  for(unsigned i=0;i<n;i++) if(length[i]) t->symbol[offset[length[i]]++]=i;
  return 1;
}
static unsigned run_symbol(run_bits *b,const run_tree *t) {
  unsigned code=0,offset=0;
  for(unsigned k=1;k<=15;k++) {
    code=2*code+run_get(b,1);
    if(code<t->count[k]) return t->symbol[offset+code];
    code-=t->count[k]; offset+=t->count[k];
  }
  b->invalid=1;
  return 0;
}
static int run_tables(run_bits *b,unsigned type,run_tree *lit,run_tree *dist) {
  unsigned length[320],nl,nd;
  if(type==1) {
    nl=288; nd=32;
    for(unsigned i=0;i<nl;i++) length[i]=i<144 ? 8 : i<256 ? 9 : i<280 ? 7 : 8;
    for(unsigned i=0;i<nd;i++) length[nl+i]=5;
  } else {
    static const unsigned order[]={16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15};
    unsigned codes[19]={0},i=0;
    nl=257+run_get(b,5); nd=1+run_get(b,5);
    unsigned nc=4+run_get(b,4);
    if(nl>286 || nd>30) return 0;
    for(unsigned j=0;j<nc;j++) codes[order[j]]=run_get(b,3);
    if(b->invalid || !run_tree_build(lit,codes,19,0)) return 0;
    while(i<nl+nd) {
      unsigned c=run_symbol(b,lit),repeat=1;
      if(c==16) {
        if(!i) return 0;
        repeat=3+run_get(b,2); c=length[i-1];
      } else if(c>16) {
        repeat=c==17 ? 3+run_get(b,3) : 11+run_get(b,7); c=0;
      }
      if(b->invalid || repeat>nl+nd-i) return 0;
      while(repeat--) length[i++]=c;
    }
  }
  return length[256] && run_tree_build(lit,length,nl,1) && run_tree_build(dist,length+nl,nd,1);
}

typedef struct {
  /* Two windows so rewriting a partial block never invalidates a
     still-reachable back reference, including distance 32768. */
  unsigned char history[65536];
  uint16_t uniform[65536/16];
  unsigned sums[2048*3];
  unsigned row,column,stride,channels,step,span;
  size_t pos,limit,work;
  uint64_t a,b;
  unsigned char *out;
  run_tree lit,dist;
} run_image;
static unsigned run_previous(const run_image *r,unsigned distance) {
  unsigned at=(unsigned)(r->pos-distance)&65535;
  unsigned tag=r->uniform[at/16];
  return tag ? tag-1 : r->history[at];
}
static void run_row(run_image *r) {
  r->column=0;
  if(++r->row%r->step && r->pos!=r->limit) return;
  unsigned rows=(r->row-1)%r->step+1;
  unsigned *sum=r->sums;
  for(unsigned x=0;x<r->stride;x+=r->span) {
    unsigned area=rows*((r->stride-x<r->span ? r->stride-x : r->span)/r->channels);
    for(unsigned k=0;k<r->channels;k++,sum++) {
      *r->out++=(unsigned char)((*sum+area/2)/area); *sum=0;
    }
  }
}
static void run_byte(run_image *r,unsigned v) {
  unsigned at=(unsigned)r->pos&65535;
  if(!(at&15)) r->uniform[at/16]=0;
  r->history[at]=(unsigned char)v;
  r->a+=v; r->b+=r->a; r->work++;
  r->sums[r->column/r->span*r->channels+r->column%r->channels]+=v;
  r->pos++;
  if(++r->column==r->stride) run_row(r);
}
static void run_repeat(run_image *r,unsigned v,unsigned n) {
  while(n && (r->pos&15)) { run_byte(r,v); n--; }
  unsigned bulk=n&~15u;
  for(unsigned i=0;i<bulk;i+=16) {
    unsigned at=(unsigned)(r->pos+i)&65535;
    r->uniform[at/16]=(uint16_t)(v+1);
    r->work++;
  }
  /* Sum the arithmetic progression of Adler partial checksums. */
  r->b+=bulk*r->a+(uint64_t)v*bulk*(bulk+1)/2; r->a+=v*bulk;
  n-=bulk;
  while(bulk) {
    unsigned take=r->span-r->column%r->span;
    if(take>bulk) take=bulk;
    if(take>r->stride-r->column) take=r->stride-r->column;
    unsigned *sum=r->sums+r->column/r->span*r->channels;
    unsigned first=r->column%r->channels;
    for(unsigned k=0;k<r->channels;k++)
      sum[(first+k)%r->channels]+=v*((take+r->channels-1-k)/r->channels);
    r->work+=r->channels; r->pos+=take; bulk-=take;
    r->column+=take;
    if(r->column==r->stride) run_row(r);
  }
  while(n--) run_byte(r,v);
}

static int run_stream(exr_pdf_file *f,run_bits *b,run_image *r) {
  static const unsigned base[]={3,4,5,6,7,8,9,10,11,13,15,17,19,23,27,31,35,43,
    51,59,67,83,99,115,131,163,195,227,258};
  unsigned cmf=run_get(b,8),flg=run_get(b,8),last;
  if(b->invalid || (cmf&15)!=8 || cmf>120 || (flg&32) || (cmf*256+flg)%31) return 0;
  unsigned window=1u<<(8+(cmf>>4));
  do {
    last=run_get(b,1);
    unsigned type=run_get(b,2);
    if(b->invalid || type==3 || !decode_work(f,1)) return 0;
    if(!type) {
      b->left=b->bits=0;
      unsigned n=run_get(b,16);
      if(run_get(b,16)!=(65535u^n) || b->invalid || n>r->limit-r->pos ||
         n>b->size-b->at || !decode_work(f,n)) return 0;
      while(n--) run_byte(r,b->input[b->at++]);
      r->work=0;
      continue;
    }
    if(!decode_work(f,320) || !run_tables(b,type,&r->lit,&r->dist)) return 0;
    for(;;) {
      unsigned symbol=run_symbol(b,&r->lit);
      if(b->invalid || symbol>285) return 0;
      if(symbol==256) break;
      if(r->pos==r->limit) return 0;
      if(symbol<256) run_byte(r,symbol);
      else {
        unsigned i=symbol-257;
        unsigned n=base[i]+run_get(b,i<8 || i==28 ? 0 : i/4-1);
        unsigned code=run_symbol(b,&r->dist);
        if(code>29 || n>r->limit-r->pos) return 0;
        unsigned shift=code<4 ? 0 : code/2-1;
        unsigned distance=code<4 ? code+1 : 1+((2+(code&1))<<shift)+run_get(b,shift);
        if(b->invalid || distance>window || distance>r->pos) return 0;
        if(distance==1 && n>=32) run_repeat(r,run_previous(r,1),n);
        else while(n--) run_byte(r,run_previous(r,distance));
      }
      if(r->work>=32768) {
        if(!decode_work(f,r->work)) return 0;
        r->work=0;
      }
    }
    if(!decode_work(f,r->work)) return 0;
    r->work=0;
  } while(!last);
  if(r->pos!=r->limit || b->size-b->at<4) return 0;
  uint32_t check=0;
  for(unsigned i=0;i<4;i++) check=check*256+b->input[b->at++];
  return check==((r->b%65521)<<16 | (r->a%65521)) && tail_whitespace(b->input,b->size,b->at);
}
static int reduce_runs(exr_pdf_file *f,const unsigned char *input,size_t size,size_t available,
                       reduced_image *image,size_t bytes) {
  if(bytes>available || sizeof(run_image)>available-bytes)
    return failed(f,EXR_LIMIT,"PDF reduced image workspace exceeds stream budget");
  if(!decode_work(f,size) || !decode_work(f,bytes)) return 0;
  run_bits bits={input,size,0,0,0,0};
  run_image *r=calloc(1,sizeof(*r));
  image->samples=malloc(bytes);
  if(!r || !image->samples) { free(r); return failed(f,EXR_MEMORY,"PDF reduced image allocation failed"); }
  r->channels=image->channels; r->stride=image->width*r->channels;
  r->step=image->step; r->span=r->step*r->channels;
  r->limit=(size_t)r->stride*image->height; r->out=image->samples; r->a=1;
  int ok=run_stream(f,&bits,r) && r->out==image->samples+bytes;
  free(r);
  if(!ok && f->error.code==EXR_OK) return failed(f,EXR_FORMAT,"Invalid PDF reduced Flate image data");
  return ok;
}
