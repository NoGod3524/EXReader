/* SPDX-License-Identifier: MIT */
/* Sequential JBIG2 as embedded in PDF (T.88 clauses 7 and 8). A decoder
   lives for one PDF image. Globals are read first and share the same limits. */
#include "pdf_jbig2.h"

/* Everything except the returned page is linked into the decoder. This also
   owns half-built dictionaries on a short read. Export lists retain images,
   so a dictionary can be discarded even if its symbols were re-exported. */
struct jb_block {
  jb_block *next,**prev;
  size_t size,refs;
  jb_image *image;
  exr_allocation_alignment alignment;
};
int exr_jb_fail(jb_decoder *d,exr_status status,const char *reason) {
  if(d->status==EXR_OK) d->status=exr_fail(d->error,status,"%s",reason);
  return 0;
}
int exr_jb_charge(jb_decoder *d,uint64_t amount) {
  size_t used=*d->work;
  if(d->status!=EXR_OK) return 0;
  if(used>EXR_PDF_DECODE_WORK || amount>EXR_PDF_DECODE_WORK-used)
    return exr_jb_fail(d,EXR_LIMIT,"JBIG2 work budget exceeded");
  *d->work=used+(size_t)amount;
  if(d->control && (used>>16)!=(*d->work>>16))
    d->status=exr_control_cancel(d->control,d->error);
  return d->status==EXR_OK;
}
void *exr_jb_alloc(jb_decoder *d,size_t n,size_t unit) {
  jb_block *b;
  size_t bytes;
  if(d->status!=EXR_OK) return NULL;
  if(d->remaining<sizeof(*b) || n>(d->remaining-sizeof(*b))/unit) {
    exr_jb_fail(d,EXR_LIMIT,"JBIG2 memory budget exceeded");
    return NULL;
  }
  bytes=sizeof(*b)+n*unit;
  if(!exr_jb_charge(d,bytes)) return NULL;
  b=calloc(1,bytes);
  if(!b) { exr_jb_fail(d,EXR_MEMORY,"JBIG2 allocation failed"); return NULL; }
  d->remaining-=bytes;
  b->size=bytes; b->refs=1;
  b->next=d->blocks; b->prev=&d->blocks;
  if(b->next) b->next->prev=&b->next;
  d->blocks=b;
  return b+1;
}
void exr_jb_keep(void *ptr) {
  if(ptr) ((jb_block *)ptr-1)->refs++;
}
static void destroy(jb_decoder *d,jb_block *b) {
  if(b->image) free(b->image->data);
  *b->prev=b->next;
  if(b->next) b->next->prev=b->prev;
  d->remaining+=b->size;
  free(b);
}
void exr_jb_release(jb_decoder *d,void *ptr) {
  if(ptr) {
    jb_block *b=(jb_block *)ptr-1;
    if(!--b->refs) destroy(d,b);
  }
}
static jb_image *reserve_image(jb_decoder *d,unsigned w,unsigned h) {
  size_t stride,bytes;
  jb_image *im;
  jb_block *b;
  if(!w || !h) { exr_jb_fail(d,EXR_FORMAT,"Empty JBIG2 image"); return NULL; }
  /* A horizontal concatenation of patterns or glyphs may exceed page width. */
  if(w>JB_MAX_INSTANCES || h>JB_MAX_DIM) goto limit;
  stride=((size_t)w+7)/8;
  if(h>EXR_MAX_TEXT/stride) goto limit;
  bytes=stride*h;
  im=exr_jb_alloc(d,1,sizeof(*im));
  if(!im) return NULL;
  if(bytes>d->remaining) goto limit;
  b=(jb_block *)im-1;
  d->remaining-=bytes; b->size+=bytes; b->image=im;
  im->w=w; im->h=h; im->stride=stride;
  return im;
limit:
  exr_jb_fail(d,EXR_LIMIT,"JBIG2 bitmap exceeds memory or dimension limit");
  return NULL;
}
jb_image *exr_jb_image(jb_decoder *d,unsigned w,unsigned h,unsigned fill) {
  jb_image *im=reserve_image(d,w,h);
  if(!im || !exr_jb_charge(d,im->stride*h)) return NULL;
  im->data=malloc(im->stride*h);
  if(!im->data) { exr_jb_fail(d,EXR_MEMORY,"JBIG2 bitmap allocation failed"); return NULL; }
  memset(im->data,fill ? 255 : 0,im->stride*h);
  return im;
}
jb_image *exr_jb_mmr(jb_reader *r,unsigned w,unsigned h,int eofb) {
  jb_decoder *d=r->d;
  jb_image *im=reserve_image(d,w,h);
  size_t bytes=0,consumed=0;
  if(!im) return NULL;
  if(w>d->remaining/2) {
    exr_jb_fail(d,EXR_LIMIT,"JBIG2 MMR working rows exceed memory budget");
    return NULL;
  }
  d->status=exr_pdf_ccitt_decode(r->p,r->left,-1,w,h,1,0,0,eofb,eofb ? &consumed : NULL,
                                d->work,d->control,&im->data,&bytes,d->error);
  if(d->status!=EXR_OK) return NULL;
  if(!exr_jb_take(r,eofb ? consumed : r->left)) return NULL;
  return im;
}

static void discard(jb_decoder *d,jb_segment *s) {
  if(!s->live) return;
  s->live=0;
  exr_jb_release(d,s->image);
  exr_jb_release(d,s->table);
  for(unsigned i=0;i<s->dict.count;i++) exr_jb_release(d,s->dict.symbols[i]);
  exr_jb_release(d,s->dict.symbols);
  exr_jb_release(d,s->dict.gb);
  exr_jb_release(d,s->dict.gr);
}
/* The two streams may have interleaved segment numbers. Both are ordered
   separately. All references are backwards, so no recursion is needed. */
static jb_segment *lookup(jb_decoder *d,uint32_t number) {
  for(unsigned part=0;part<2;part++) {
    unsigned lo=part ? d->globals : 0,hi=part ? d->count : d->globals;
    while(lo<hi) {
      unsigned mid=lo+(hi-lo)/2;
      jb_segment *s=d->segments+mid;
      if(s->number==number) return s;
      if(s->number<number) lo=mid+1;
      else hi=mid;
    }
  }
  return NULL;
}
static jb_segment *new_segment(jb_decoder *d,uint32_t number) {
  if(d->count==JB_MAX_SEGMENTS) {
    exr_jb_fail(d,EXR_LIMIT,"Too many JBIG2 segments");
    return NULL;
  }
  if((d->count>d->globals && number<=d->segments[d->count-1].number) ||
     (d->globals && lookup(d,number))) {
    exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 segment order");
    return NULL;
  }
  if(d->count==d->capacity) {
    unsigned cap=d->capacity ? 2*d->capacity : 16;
    jb_segment *a=exr_jb_alloc(d,cap,sizeof(*a));
    if(!a) return NULL;
    if(d->count) memcpy(a,d->segments,d->count*sizeof(*a));
    exr_jb_release(d,d->segments);
    d->segments=a; d->capacity=cap;
  }
  jb_segment *s=d->segments+d->count;
  s->number=number; s->live=1;
  return s;
}
static int page_info(jb_decoder *d,const unsigned char *p,size_t n) {
  if(n!=19 || d->page || jb_u32(p)!=d->width || (p[16]&128)) goto bad;
  d->unknown_height=jb_u32(p+4)==UINT32_MAX;
  d->page_flags=p[16];
  d->stripe_size=jb_u16(p+17);
  if(!(d->stripe_size&0x8000)) {
    if(d->unknown_height) goto bad;
    d->stripe_size=0;
  } else {
    d->stripe_size&=0x7fff;
    if(!d->stripe_size) goto bad;
  }
  if(!d->unknown_height && jb_u32(p+4)!=d->height) goto bad;
  d->page=exr_jb_image(d,d->width,d->height,d->page_flags&4);
  return d->page!=NULL;
bad:
  return exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 page information or PDF dimensions");
}
static int stripe(jb_decoder *d,const unsigned char *p,size_t n) {
  if(!d->page || !d->stripe_size || n!=4) goto bad;
  uint32_t end=jb_u32(p);
  if(end>=d->height || end<d->next_row || end+1<d->painted || end+1-d->next_row>d->stripe_size) goto bad;
  d->next_row=end+1;
  return 1;
bad:
  return exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 stripe boundary");
}
static int region(jb_reader *r,jb_segment *s,jb_refs refs,int unknown) {
  jb_decoder *d=r->d;
  const unsigned char *p=exr_jb_take(r,17);
  int immediate=(s->type&2)!=0;
  unsigned w,h,op;
  if(!p || !s->page || !d->page) goto bad;
  w=jb_u32(p); h=jb_u32(p+4);
  s->x=jb_u32(p+8); s->y=jb_u32(p+12); s->op=p[16];
  if(unknown) {
    unsigned rows=jb_u32(r->p+r->left-4);
    if(rows>h) goto bad;
    h=rows; r->left-=4;
  }
  if(!w || !h || s->op>4) goto bad;
  if(w>JB_MAX_DIM || h>JB_MAX_DIM) return exr_jb_fail(d,EXR_LIMIT,"JBIG2 region dimensions exceed limit");
  if(immediate && (s->x>=d->width || s->y>=d->height || s->y<d->next_row ||
                   w>d->width-s->x || h>d->height-s->y)) goto bad;
  if(s->type<16) s->image=exr_jb_text(r,refs,w,h);
  else s->image=exr_jb_region(r,s,refs,w,h,unknown);
  if(!s->image || r->left || d->status!=EXR_OK) goto bad;
  if(!immediate) return 1;
  op=s->op;
  if(!(d->page_flags&64) && !(s->type>=40 && !refs.count)) op=(d->page_flags>>3)&3;
  if(!exr_jb_compose(d,d->page,s->image,0,w,s->x,s->y,op)) return 0;
  if(d->painted<s->y+h) d->painted=s->y+h;
  exr_jb_release(d,s->image); s->image=NULL;
  return 1;
bad:
  return exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 region");
}
static int segment_data(jb_reader *r,jb_segment *s,jb_refs refs,int unknown) {
  jb_decoder *d=r->d;
  if(s->page) {
    if(d->ended || (d->page_number && s->page!=d->page_number)) goto bad;
    d->page_number=s->page;
  }
  switch(s->type) {
    case 0: return exr_jb_dictionary(r,s,refs);
    case 4: case 6: case 7: case 20: case 22: case 23:
    case 36: case 38: case 39: case 40: case 42: case 43:
      return region(r,s,refs,unknown);
    case 62: /* Discard optional extensions, never ignore a necessary one. */
      if(r->left<4 || (*r->p&128)) goto bad;
      return 1;
  }
  if(refs.count) goto bad;
  switch(s->type) {
    case 16: return exr_jb_pattern(r,s);
    case 48: return s->page && page_info(d,r->p,r->left);
    case 49:
      if(!s->page || !d->page || r->left) goto bad;
      d->ended=1; return 1;
    case 50: return s->page && stripe(d,r->p,r->left);
    case 51:
      if(s->page || r->left) goto bad;
      return 1;
    case 52:
      if(r->left<4 || r->left%4 || jb_u32(r->p)!=r->left/4-1) goto bad;
      return 1;
    case 53: s->table=exr_jb_table(r); return s->table!=NULL;
  }
bad:
  return exr_jb_fail(d,EXR_FORMAT,"Invalid or unsupported JBIG2 segment");
}
/* 7.2.7 and 7.4.6.4. Exclude AT fields from the marker search: their
   signed coordinates can themselves spell FF AC. */
static size_t unknown_length(jb_reader *r) {
  if(r->left<24) return 0;
  unsigned flags=r->p[17],mmr=flags&1;
  size_t i=18+(mmr ? 0 : (flags&6) ? 2 : (flags&16) ? 24 : 8);
  for(;i<=r->left-6;i++) {
    if(!(i&65535) && exr_control_cancel(r->d->control,r->d->error)!=EXR_OK) {
      r->d->status=EXR_CANCELLED;
      return 0;
    }
    if(jb_u16(r->p+i)==(mmr ? 0u : 0xffacu)) return i+6;
  }
  return 0;
}
static int stream(jb_decoder *d,const unsigned char *p,size_t n,int global) {
  jb_reader input={d,p,n,0};
  while(input.left) {
    const unsigned char *header=exr_jb_take(&input,6),*retention,*numbers,*tail;
    unsigned num,width,assoc;
    jb_refs refs={0};
    size_t length;
    int unknown;
    jb_segment *s;
    if(!header) return 0;
    s=new_segment(d,jb_u32(header));
    if(!s) return 0;
    s->type=header[4]&63;
    assoc=(header[4]&64) ? 4 : 1;
    num=header[5]>>5; retention=header+5;
    if(num==7) {
      if(!exr_jb_take(&input,3)) return 0;
      num=jb_u32(header+5)&0x1fffffff;
      if(num<5) goto bad;
      if(num>JB_MAX_SEGMENTS) return exr_jb_fail(d,EXR_LIMIT,"Too many JBIG2 references");
      retention=exr_jb_take(&input,(num+8)/8);
      if(!retention) return 0;
    } else if(num>=5) goto bad;
    if(!exr_jb_charge(d,32+num*16)) return 0;
    width=s->number<=256 ? 1 : s->number<=65536 ? 2 : 4;
    numbers=exr_jb_take(&input,num*width);
    tail=exr_jb_take(&input,assoc+4);
    if(!numbers || !tail) return 0;
    s->page=assoc==1 ? tail[0] : jb_u32(tail);
    if(global && s->page) goto bad;
    if(num) {
      refs.items=exr_jb_alloc(d,num,sizeof(*refs.items));
      if(!refs.items) return 0;
      refs.count=num;
      for(unsigned i=0;i<num;i++,numbers+=width) {
        uint32_t id=width==1 ? numbers[0] : width==2 ? jb_u16(numbers) : jb_u32(numbers);
        jb_segment *ref=lookup(d,id);
        if(id>=s->number || !ref || !ref->live || (ref->page && ref->page!=s->page)) goto bad;
        refs.items[i]=ref;
      }
    }
    length=jb_u32(tail+assoc);
    unknown=length==UINT32_MAX;
    if(unknown && (s->type!=38 || !(length=unknown_length(&input)))) goto bad;
    const unsigned char *data=exr_jb_take(&input,length);
    if(!data) return 0;
    jb_reader body={d,data,length,0};
    if(!segment_data(&body,s,refs,unknown) || d->status!=EXR_OK) goto bad;
    if(s->type==51 && input.left) goto bad;
    /* Non-retain is applied after processing all inputs. Bit 7 in the
       header is a hint about attached extensions, not a new lifetime. */
    if(!(retention[0]&1)) discard(d,s);
    for(unsigned i=1;i<=num;i++)
      if(!(retention[i/8]&(1u<<(i%8)))) discard(d,refs.items[i-1]);
    exr_jb_release(d,refs.items);
    d->count++;
  }
  return 1;
bad:
  return exr_jb_fail(d,EXR_FORMAT,"Malformed JBIG2 segment or reference");
}
exr_status exr_pdf_jbig2_decode(const unsigned char *data,size_t size,const unsigned char *globals,size_t globals_size,
  unsigned width,unsigned height,size_t available,size_t *work,const exr_control *control,
  unsigned char **out,size_t *out_size,exr_error *error) {
  jb_decoder d={0};
  size_t local_work=0;
  if(!out || !out_size) return exr_fail(error,EXR_ARGUMENT,"Missing JBIG2 output");
  *out=NULL; *out_size=0;
  if(!data || !size || (!globals && globals_size) || !width || !height)
    return exr_fail(error,EXR_FORMAT,"Missing JBIG2 stream or dimensions");
  if(width>JB_MAX_DIM || height>JB_MAX_DIM || size>EXR_MAX_INPUT || globals_size>EXR_MAX_INPUT-size)
    return exr_fail(error,EXR_LIMIT,"JBIG2 input exceeds limit");
  d.width=width; d.height=height; d.error=error; d.control=control;
  d.remaining=available>EXR_MAX_INPUT ? EXR_MAX_INPUT : available;
  d.work=work ? work : &local_work;
  d.status=exr_control_cancel(control,error);
  if(!exr_jb_charge(&d,size+globals_size) || !stream(&d,globals,globals_size,1)) goto done;
  d.globals=d.count;
  if(!stream(&d,data,size,0)) goto done;
  if(!d.page || (d.unknown_height && d.next_row!=height)) {
    exr_jb_fail(&d,EXR_FORMAT,"Missing JBIG2 page or incomplete stripes");
    goto done;
  }
  /* JBIG2 uses one for ink. PDF samples use zero for black, and each row
     starts at a byte boundary. Clear unused bits regardless of page fill. */
  size_t bytes=d.page->stride*height;
  if(!exr_jb_charge(&d,bytes)) goto done;
  for(size_t i=0;i<bytes;i++) d.page->data[i]^=255;
  if(width&7) {
    unsigned char mask=(unsigned char)(255u<<(8-(width&7)));
    for(size_t i=d.page->stride-1;i<bytes;i+=d.page->stride) d.page->data[i]&=mask;
  }
  *out=d.page->data; *out_size=bytes; d.page->data=NULL;
done:
  while(d.blocks) destroy(&d,d.blocks);
  return d.status;
}
