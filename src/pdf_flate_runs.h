/* SPDX-License-Identifier: MIT */
/* Internal to pdf_objects.c. For large raw gray/RGB previews, preserve
   repeated DEFLATE runs in the history and sum them directly into display
   boxes. No full-resolution sample plane or second pass over a band. */
typedef struct {
  const unsigned char *input;
  size_t size,at;
  uint64_t bits;
  unsigned left;
  int invalid;
} run_bits;

static inline void run_refill(run_bits *b) {
#if defined(_WIN32) || (defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__)
  if(b->left<=56 && b->at+8<=b->size) {
    uint64_t word;
    memcpy(&word,b->input+b->at,8);
    b->bits|=word<<b->left;
    unsigned take=(64u-b->left)>>3;
    b->at+=take;
    b->left+=take<<3;
    return;
  }
#endif
  while(b->left<=56 && b->at<b->size) {
    b->bits|=(uint64_t)b->input[b->at++]<<b->left;
    b->left+=8;
  }
}

static inline void run_align_byte(run_bits *b) {
  unsigned drop=b->left&7u;
  b->bits>>=drop;
  b->left-=drop;
  b->at-=b->left>>3;
  b->bits=0;
  b->left=0;
}

static inline unsigned run_get(run_bits *b,unsigned n) {
  if(!n) return 0;
  if(b->left<n) run_refill(b);
  if(b->left<n) { b->invalid=1; return 0; }
  unsigned v=(unsigned)(b->bits&((UINT64_C(1)<<n)-1u));
  b->bits>>=n; b->left-=n;
  return v;
}

/* Canonical codes in length order, decoded MSB first inside the
   little-endian bit stream. Reject overfull and incomplete trees except
   the single-code and unused distance alphabets allowed by DEFLATE. */
enum { RUN_FAST_BITS=9, RUN_FAST_SIZE=1u<<RUN_FAST_BITS, RUN_FAST_MASK=RUN_FAST_SIZE-1u };
typedef struct {
  uint16_t fast[RUN_FAST_SIZE];
  unsigned count[16],symbol[288];
} run_tree;
static int run_tree_build(run_tree *t,const unsigned *length,unsigned n,int single) {
  unsigned offset[16],next_code[16],used=0,slots=1,code=0;
  memset(t->fast,0,sizeof(t->fast));
  memset(t->count,0,sizeof(t->count));
  for(unsigned i=0;i<n;i++) if(length[i]) t->count[length[i]]++;
  for(unsigned k=1;k<=15;k++) {
    slots*=2;
    if(t->count[k]>slots) return 0;
    slots-=t->count[k];
    offset[k]=used; used+=t->count[k];
    next_code[k]=code;
    code=(code+t->count[k])<<1;
  }
  if(slots && !(single && used==t->count[1] && used<=1)) return 0;
  for(unsigned i=0;i<n;i++) if(length[i]) {
    unsigned len=length[i];
    t->symbol[offset[len]++]=i;
    unsigned c=next_code[len]++;
    if(len<=RUN_FAST_BITS) {
      unsigned rev=0;
      for(unsigned bit=0;bit<len;bit++) rev=(rev<<1)|((c>>bit)&1u);
      uint16_t val=(uint16_t)((len<<9)|i);
      for(unsigned j=rev;j<RUN_FAST_SIZE;j+=1u<<len) t->fast[j]=val;
    }
  }
  return 1;
}
static inline unsigned run_symbol(run_bits *b,const run_tree *t) {
  if(b->left<15) run_refill(b);
  uint16_t entry=t->fast[b->bits&RUN_FAST_MASK];
  if(entry) {
    unsigned len=entry>>9;
    if(len<=b->left) {
      b->bits>>=len; b->left-=len;
      return entry&511u;
    }
    b->invalid=1; return 0;
  }
  unsigned code=0,offset=0;
  for(unsigned k=1;k<=15;k++) {
    if(!b->left) { b->invalid=1; return 0; }
    code=(code<<1)|(unsigned)(b->bits&1u);
    b->bits>>=1; b->left--;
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
  unsigned row,column,bucket,sub,ch,stride,channels,step,span;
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
  /* A full 16384-square RGB plane can overflow a 64-bit Adler sum.
     Reduce at each source row. A repeat may already include the rest
     of its match, so at most 16384*3+257 bytes separate reductions. */
  r->a%=65521;r->b%=65521;
  r->column=0;r->bucket=0;r->sub=0;r->ch=0;
  if(++r->row%r->step && r->pos!=r->limit) return;
  unsigned rows=(r->row-1)%r->step+1;
  unsigned blocks=r->stride/r->span,tail=r->stride%r->span;
  unsigned count=blocks*r->channels,area=rows*r->step;
  if(!(area&(area-1))) {
    unsigned shift=0;
    for(unsigned v=area;v>1;v>>=1) shift++;
    for(unsigned k=0;k<count;k++)
      r->out[k]=(unsigned char)((r->sums[k]+area/2)>>shift);
  } else for(unsigned k=0;k<count;k++)
    r->out[k]=(unsigned char)((r->sums[k]+area/2)/area);
  if(tail) {
    area=rows*(tail/r->channels);
    for(unsigned k=0;k<r->channels;k++,count++)
      r->out[count]=(unsigned char)((r->sums[count]+area/2)/area);
  }
  r->out+=count;
  memset(r->sums,0,count*sizeof(*r->sums));
}
static inline void run_sync_column(run_image *r) {
  if(!r->column) { r->bucket=0;r->sub=0;r->ch=0;return; }
  r->bucket=r->column/r->span;
  r->sub=r->column-r->bucket*r->span;
  r->ch=r->channels==1 ? 0 : r->column%3u;
}
static inline void run_byte(run_image *r,unsigned v) {
  unsigned at=(unsigned)r->pos&65535;
  if(!(at&15)) r->uniform[at/16]=0;
  r->history[at]=(unsigned char)v;
  r->a+=v; r->b+=r->a; r->work++;
  r->sums[r->bucket*r->channels+r->ch]+=v;
  r->pos++;
  if(++r->column==r->stride) run_row(r);
  else {
    if(++r->ch==r->channels) r->ch=0;
    if(++r->sub==r->span) { r->sub=0; r->bucket++; }
  }
}
static void run_repeat(run_image *r,unsigned v,unsigned n) {
  if(n<32) { while(n--) run_byte(r,v);return; }
  /* An aligned full block has a tag in history. The leading fragment
     can only extend a materialized block and the tail starts a new one. */
  unsigned head=(-(unsigned)r->pos)&15;
  unsigned bulk=(n-head)&~15u,tail=n-head-bulk;
  if(head) memset(r->history+((unsigned)r->pos&65535),v,head);
  for(unsigned i=0;i<bulk;i+=16)
    r->uniform[(((unsigned)r->pos+head+i)&65535u)>>4]=(uint16_t)(v+1);
  if(tail) {
    unsigned slot=((unsigned)r->pos+head+bulk)&65535;
    r->uniform[slot>>4]=0;
    memset(r->history+slot,v,tail);
  }
  /* Sum Adler over the entire run. Charge leading and trailing bytes
     individually, and each box crossed by the tagged portion once. */
  r->b+=n*r->a+(uint64_t)v*n*(n+1)/2;r->a+=(uint64_t)n*v;
  r->work+=head+tail+bulk/16;
  unsigned bucket=r->column/r->span;
  for(unsigned i=0;i<n;) {
    unsigned take=(bucket+1)*r->span-r->column;
    if(take>n-i) take=n-i;
    if(take>r->stride-r->column) take=r->stride-r->column;
    unsigned *sum=r->sums+bucket*r->channels;
    if(r->channels==1) *sum+=v*take;
    else {
      unsigned add=v*(take/3);
      sum[0]+=add;sum[1]+=add;sum[2]+=add;
      if(take%3) sum[r->column%3]+=v;
      if(take%3==2) sum[(r->column+1)%3]+=v;
    }
    if(i<head+bulk && i+take>head) r->work+=r->channels;
    i+=take;r->pos+=take;r->column+=take;bucket++;
    /* All following complete boxes before the row ends start at
       channel zero. At span >=16 neither untagged fragment can cover
       an entire box, so each of these boxes overlaps tagged history. */
    if(r->column!=r->stride && i<n && r->span>=16) {
      unsigned len=n-i;
      if(len>r->stride-r->column) len=r->stride-r->column;
      unsigned full=len/r->span;
      unsigned count=full*r->channels,add=v*r->step;
      sum+=r->channels;
      for(unsigned k=0;k<count;k++) sum[k]+=add;
      r->work+=count;
      len=full*r->span;
      i+=len;r->pos+=len;r->column+=len;bucket+=full;
    }
    if(r->column==r->stride) { run_row(r);bucket=0; }
  }
  run_sync_column(r);
}

/* Expand one validated match (at most 258 bytes) before replacing any
   history. Copy from tagged regions a block at a time. Overlaps repeat
   the beginning of the same match, including at the window boundary. */
static void run_copy(run_image *r,unsigned distance,unsigned n) {
  unsigned char bytes[258];
  unsigned count=n<distance ? n : distance;
  for(unsigned i=0;i<count;) {
    unsigned at=(unsigned)(r->pos-distance+i)&65535;
    unsigned take=16-(at&15);
    if(take>count-i) take=count-i;
    unsigned tag=r->uniform[at>>4];
    if(tag) memset(bytes+i,(int)(tag-1),take);
    else memcpy(bytes+i,r->history+at,take);
    i+=take;
  }
  while(count<n) {
    unsigned take=n-count<count ? n-count : count;
    memcpy(bytes+count,bytes,take);count+=take;
  }
  unsigned offset=(unsigned)r->pos&65535;
  unsigned first=n<65536-offset ? n : 65536-offset;
  memcpy(r->history+offset,bytes,first);
  if(n>first) memcpy(r->history,bytes+first,n-first);
  for(unsigned i=(-offset)&15;i<n;i+=16)
    r->uniform[((offset+i)&65535)>>4]=0;
  r->work+=n;
  unsigned bucket=r->column/r->span;
  for(unsigned i=0;i<n;) {
    unsigned take=(bucket+1)*r->span-r->column;
    if(take>n-i) take=n-i;
    if(take>r->stride-r->column) take=r->stride-r->column;
    unsigned *sum=r->sums+bucket*r->channels;
    unsigned j=i;
    if(r->channels==3) {
      unsigned phase=r->column%3;
      unsigned red=0,green=0,blue=0;
      for(;j+3<=i+take;j+=3) {
        unsigned a=bytes[j],b=bytes[j+1],c=bytes[j+2];
        r->b+=3*r->a+3*a+2*b+c;r->a+=a+b+c;
        red+=a;green+=b;blue+=c;
      }
      sum[phase]+=red;sum[(phase+1)%3]+=green;sum[(phase+2)%3]+=blue;
      for(;j<i+take;j++) {
        r->a+=bytes[j];r->b+=r->a;
        sum[(phase+j-i)%3]+=bytes[j];
      }
    } else for(;j<i+take;j++) {
      *sum+=bytes[j];r->a+=bytes[j];r->b+=r->a;
    }
    i+=take;r->pos+=take;r->column+=take;bucket++;
    if(r->column==r->stride) { run_row(r);bucket=0; }
  }
  run_sync_column(r);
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
      run_align_byte(b);
      if(b->size-b->at<4) return 0;
      unsigned n=(unsigned)b->input[b->at]|((unsigned)b->input[b->at+1]<<8);
      unsigned inv=(unsigned)b->input[b->at+2]|((unsigned)b->input[b->at+3]<<8);
      b->at+=4;
      if(inv!=(65535u^n) || n>r->limit-r->pos ||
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
        else if(n>=32) run_copy(r,distance,n);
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
  run_align_byte(b);
  if(r->pos!=r->limit || b->size-b->at<4) return 0;
  uint32_t check=0;
  for(unsigned i=0;i<4;i++) check=check*256+b->input[b->at++];
  return check==((r->b%65521)<<16 | (r->a%65521)) && tail_whitespace(b->input,b->size,b->at);
}
EXR_WEB_MINSIZE static int reduce_runs(exr_pdf_file *f,const unsigned char *input,size_t size,size_t available,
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
