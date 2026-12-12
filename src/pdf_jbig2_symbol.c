/* SPDX-License-Identifier: MIT */
/* Symbol dictionaries and text placement (T.88 6.4, 6.5, 7.4.2, 7.4.3).
   An aggregate uses the same text procedure as a region, with fixed flags
   and the containing dictionary's integer and bitmap statistics. */
#include "pdf_jbig2.h"

enum field {
  DH,DW,BMSIZE,AI,EX,FS,DS,DT,RDW,RDH,RDX,RDY,RSIZE,IT,RI,FIELDS
};
typedef struct {
  jb_decoder *d;
  jb_reader *r;
  unsigned huff,imported,total,id_bits;
  jb_image **syms;
  jb_dict *last;
  jb_huff *custom[8],*table[FIELDS],*ids;
  unsigned tables,selected;
  jb_mq mq;
  unsigned char (*ia)[512],*iaid,*gb,*gr;
  jb_template direct,refine;
} symbols;

static int inputs(symbols *c,jb_reader *r,jb_refs refs,unsigned extra) {
  jb_decoder *d=r->d;
  unsigned at=0;
  c->r=r; c->d=d;
  for(unsigned i=0;i<refs.count;i++) {
    jb_segment *s=refs.items[i];
    if(s->type==0) {
      if(s->dict.count>JB_MAX_SYMBOLS-c->imported) goto limit;
      c->imported+=s->dict.count;
      c->last=&s->dict;
    } else if(s->type==53 && c->tables<8) c->custom[c->tables++]=s->table;
    else return exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 dictionary or table reference");
  }
  if(extra>JB_MAX_SYMBOLS-c->imported) goto limit;
  c->total=c->imported+extra;
  c->id_bits=jb_log2(c->total);
  c->syms=exr_jb_alloc(d,c->total,sizeof(*c->syms));
  if(!c->syms) return 0;
  for(unsigned i=0;i<refs.count;i++) {
    jb_dict *dict=&refs.items[i]->dict;
    if(dict->count) {
      memcpy(c->syms+at,dict->symbols,dict->count*sizeof(*c->syms));
      at+=dict->count;
    }
  }
  return 1;
limit:
  return exr_jb_fail(d,EXR_LIMIT,"Too many JBIG2 input symbols");
}
static int start(symbols *c,int need_ids) {
  if(c->selected!=c->tables)
    return exr_jb_fail(c->d,EXR_FORMAT,"Unused JBIG2 custom table");
  if(c->huff) return 1;
  c->ia=exr_jb_alloc(c->d,FIELDS,sizeof(*c->ia));
  if(!c->ia) return 0;
  if(need_ids) {
    c->iaid=exr_jb_alloc(c->d,(size_t)1<<c->id_bits,1);
    if(!c->iaid) return 0;
  }
  return exr_jb_mq_start(c->r,c->r->left,&c->mq);
}
static void finish(symbols *c) {
  exr_jb_release(c->d,c->ia);
  exr_jb_release(c->d,c->iaid);
  exr_jb_release(c->d,c->ids);
  exr_jb_release(c->d,c->syms);
  exr_jb_release(c->d,c->gb);
  exr_jb_release(c->d,c->gr);
}
static int select_table(symbols *c,enum field f,unsigned first,unsigned count,unsigned sel) {
  if(sel<count) c->table[f]=exr_jb_standard(c->d,first+sel);
  else if(sel==3 && c->selected<c->tables) {
    c->table[f]=c->custom[c->selected++];
    if(exr_jb_has_oob(c->table[f])!=(f==DW || f==DS)) goto bad;
  } else goto bad;
  return c->table[f]!=NULL;
bad:
  return exr_jb_fail(c->d,EXR_FORMAT,"Invalid JBIG2 custom table selection");
}
static int text_tables(symbols *c,unsigned flags) {
  if(!select_table(c,FS,6,2,flags&3) || !select_table(c,DS,8,3,(flags>>2)&3) ||
     !select_table(c,DT,11,3,(flags>>4)&3)) return 0;
  for(unsigned i=0;i<4;i++)
    if(!select_table(c,(enum field)(RDW+i),14,2,(flags>>(6+2*i))&3)) return 0;
  return select_table(c,RSIZE,1,1,flags&0x4000 ? 3 : 0);
}
static int64_t read_field(symbols *c,enum field f) {
  if(c->d->status!=EXR_OK) return JB_OOB;
  return c->huff ? exr_jb_code(c->r,c->table[f]) : exr_jb_integer(&c->mq,c->ia[f]);
}
static int64_t required(symbols *c,enum field f) {
  int64_t v=read_field(c,f);
  if(v!=JB_OOB) return v;
  exr_jb_fail(c->d,EXR_FORMAT,"Unexpected JBIG2 out-of-band integer");
  return 0;
}
/* The symbol ID table is itself coded by a 35-entry run-length alphabet. */
static jb_huff *id_table(symbols *c) {
  jb_line runs[35],*ids;
  jb_huff *run_table,*table;
  unsigned at=0;
  for(unsigned i=0;i<35;i++) runs[i]=(jb_line){i,(unsigned char)exr_jb_bits(c->r,4),0};
  run_table=exr_jb_huffman(c->d,runs,35);
  ids=exr_jb_alloc(c->d,c->total,sizeof(*ids));
  if(!run_table || !ids) return NULL;
  while(at<c->total) {
    int64_t code=exr_jb_code(c->r,run_table);
    unsigned count=1,len=0;
    if(code<0 || code>34) goto bad;
    if(code<=31) len=(unsigned)code;
    else if(code==32) {
      if(!at) goto bad;
      len=ids[at-1].prefix; count=3+exr_jb_bits(c->r,2);
    } else if(code==33) count=3+exr_jb_bits(c->r,3);
    else count=11+exr_jb_bits(c->r,7);
    if(c->d->status!=EXR_OK || count>c->total-at) goto bad;
    while(count--) { ids[at]=(jb_line){at,(unsigned char)len,0}; at++; }
  }
  jb_align(c->r);
  table=exr_jb_huffman(c->d,ids,c->total);
  exr_jb_release(c->d,run_table);
  exr_jb_release(c->d,ids);
  return table;
bad:
  exr_jb_fail(c->d,EXR_FORMAT,"Invalid JBIG2 symbol ID code lengths");
  return NULL;
}
static jb_image *symbol_id(symbols *c,unsigned available) {
  int64_t id;
  if(c->d->status!=EXR_OK) return NULL;
  if(!c->huff) id=exr_jb_id(&c->mq,c->iaid,c->id_bits);
  else if(c->ids) id=exr_jb_code(c->r,c->ids);
  else id=exr_jb_bits(c->r,c->id_bits ? c->id_bits : 1);
  if(id<0 || id>=available || !c->syms[id]) {
    exr_jb_fail(c->d,EXR_FORMAT,"Invalid JBIG2 symbol ID");
    return NULL;
  }
  return c->syms[id];
}
static int dimension(jb_decoder *d,int64_t size) {
  if(size<=0) return exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 symbol dimension");
  if(size>JB_MAX_DIM) return exr_jb_fail(d,EXR_LIMIT,"JBIG2 symbol exceeds dimension limit");
  return 1;
}
/* For a single-symbol aggregate, the dimensions are given by the height
   class. A text instance codes deltas relative to the reference instead. */
static jb_image *refined(symbols *c,const jb_image *ref,unsigned w,unsigned h) {
  jb_mq local,*mq=&c->mq;
  int64_t dw=0,dh=0,dx,dy;
  jb_image *im;
  if(!w) {
    dw=required(c,RDW); dh=required(c,RDH);
    if(!dimension(c->d,ref->w+dw) || !dimension(c->d,ref->h+dh)) return NULL;
    w=(unsigned)(ref->w+dw); h=(unsigned)(ref->h+dh);
  }
  dx=jb_div_floor(dw,2)+required(c,RDX);
  dy=jb_div_floor(dh,2)+required(c,RDY);
  if(c->huff) {
    int64_t n=required(c,RSIZE);
    jb_align(c->r);
    if(n<=0 || (uint64_t)n>c->r->left) {
      exr_jb_fail(c->d,EXR_FORMAT,"Invalid JBIG2 refinement size");
      return NULL;
    }
    if(!exr_jb_mq_start(c->r,(size_t)n,&local)) return NULL;
    mq=&local;
  }
  im=exr_jb_image(c->d,w,h,0);
  if(!im || !exr_jb_refine(c->d,im,mq,c->gr,&c->refine,0,ref,dx,dy)) return NULL;
  return im;
}
static jb_image *place_text(symbols *c,unsigned w,unsigned h,unsigned flags,unsigned available,unsigned count) {
  jb_decoder *d=c->d;
  unsigned log_strips=(flags>>2)&3,strips=1u<<log_strips,corner=(flags>>4)&3;
  unsigned transposed=flags&64,op=(flags>>7)&3,drawn=0;
  int offset=(int)((flags>>10)&31);
  int64_t strip_t,first_s=0;
  jb_image *out;
  if(offset>=16) offset-=32;
  if(count>JB_MAX_INSTANCES-d->instances) {
    exr_jb_fail(d,EXR_LIMIT,"Too many JBIG2 symbol instances");
    return NULL;
  }
  d->instances+=count;
  if(count && !available) goto bad;
  if(!exr_jb_charge(d,(uint64_t)count*16)) return NULL;
  out=exr_jb_image(d,w,h,flags&512);
  if(!out) return NULL;
  /* Even 2^22 instances with maximal 32-bit suffixes and eight-pixel
     strips cannot overflow these 64-bit accumulators. */
  strip_t=-required(c,DT)*strips;
  while(drawn<count) {
    int64_t cursor;
    strip_t+=required(c,DT)*strips;
    first_s+=required(c,FS);
    cursor=first_s;
    for(;;) {
      int64_t delta,t=0,x,y,ri=0;
      jb_image *im;
      if(drawn==count || d->status!=EXR_OK) goto bad;
      if(!(drawn&1023) && d->control && (d->status=exr_control_cancel(d->control,d->error))!=EXR_OK) return NULL;
      if(log_strips) t=c->huff ? exr_jb_bits(c->r,log_strips) : required(c,IT);
      if(t<0 || t>=strips) goto bad;
      t+=strip_t;
      im=symbol_id(c,available);
      if(!im) goto bad;
      if(flags&2) ri=c->huff ? exr_jb_bits(c->r,1) : required(c,RI);
      if(ri<0 || ri>1) goto bad;
      if(ri) {
        im=refined(c,im,0,0);
        if(!im) return NULL;
      }
      /* The advance before placing a right/bottom corner cancels its
         displacement on the S axis. Only the T axis needs a correction. */
      if(transposed) {
        x=t-((corner&2) ? im->w-1 : 0); y=cursor;
        cursor+=im->h-1;
      } else {
        x=cursor; y=t-((corner&1) ? 0 : im->h-1);
        cursor+=im->w-1;
      }
      if(!exr_jb_compose(d,out,im,0,im->w,x,y,op)) return NULL;
      if(ri) exr_jb_release(d,im);
      drawn++;
      delta=read_field(c,DS);
      if(delta==JB_OOB) break;
      cursor+=delta+offset;
    }
  }
  return d->status==EXR_OK ? out : NULL;
bad:
  exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 text strip");
  return NULL;
}
jb_image *exr_jb_text(jb_reader *r,jb_refs refs,unsigned w,unsigned h) {
  symbols c={0};
  const unsigned char *p=exr_jb_take(r,2);
  unsigned flags,count;
  jb_image *out;
  if(!p) return NULL;
  flags=jb_u16(p);
  c.huff=flags&1; c.refine.templ=flags>>15;
  if(!(flags&2) && c.refine.templ) goto bad;
  if(!inputs(&c,r,refs,0)) return NULL;
  if(c.huff) {
    p=exr_jb_take(r,2);
    if(!p || (*p&128) || (!(flags&2) && (jb_u16(p)&~63u)) || !text_tables(&c,jb_u16(p))) goto bad;
  }
  if(flags&2) {
    if(!exr_jb_at(r,&c.refine,1)) return NULL;
    c.gr=exr_jb_alloc(c.d,exr_jb_context_size(c.refine.templ,1),1);
    if(!c.gr) return NULL;
  }
  p=exr_jb_take(r,4);
  if(!p) return NULL;
  count=jb_u32(p);
  if(!start(&c,1)) return NULL;
  if(c.huff && !(c.ids=id_table(&c))) return NULL;
  out=place_text(&c,w,h,flags,c.total,count);
  jb_align(r);
  finish(&c);
  return out;
bad:
  exr_jb_fail(r->d,EXR_FORMAT,"Invalid JBIG2 text header");
  return NULL;
}

static int dictionary_tables(symbols *c,unsigned flags) {
  if(!select_table(c,DH,4,2,(flags>>2)&3) || !select_table(c,DW,2,2,(flags>>4)&3) ||
     !select_table(c,BMSIZE,1,1,flags&64 ? 3 : 0) || !select_table(c,AI,1,1,flags&128 ? 3 : 0) ||
     !select_table(c,EX,1,1,0)) return 0;
  /* Table 17: B.6, B.8, B.11, B.15 for all four deltas, and B.1. */
  return !(flags&2) || text_tables(c,0x1540);
}
static int bitmap_contexts(symbols *c,jb_dict *dict,unsigned flags,const unsigned char *at,size_t n) {
  int refinement=(flags&2)!=0;
  unsigned char *cx;
  size_t size;
  if(c->huff && !refinement) return 1;
  size=exr_jb_context_size(refinement ? c->refine.templ : c->direct.templ,refinement);
  cx=exr_jb_alloc(c->d,size,1);
  if(!cx) return 0;
  if(flags&256) {
    jb_dict *prev=c->last;
    if(!prev || prev->context_flags!=(flags&0x1c03) || memcmp(prev->at,at,n) ||
       !(refinement ? prev->gr : prev->gb))
      return exr_jb_fail(c->d,EXR_FORMAT,"Missing or incompatible JBIG2 bitmap statistics");
    memcpy(cx,refinement ? prev->gr : prev->gb,size);
  }
  if(refinement) c->gr=cx;
  else c->gb=cx;
  if(flags&512) {
    dict->context_flags=flags&0x1c03;
    memcpy(dict->at,at,n);
    dict->gr=c->gr; dict->gb=c->gb;
    exr_jb_keep(cx);
  }
  return 1;
}
static int collective(symbols *c,unsigned first,unsigned end,const unsigned *widths,unsigned w,unsigned h) {
  jb_reader *r=c->r;
  jb_decoder *d=c->d;
  int64_t bytes=required(c,BMSIZE);
  unsigned x=0;
  jb_image *strip;
  jb_align(r);
  if(bytes<0 || (uint64_t)bytes>r->left) return exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 collective bitmap size");
  if(bytes) {
    jb_reader mmr={d,exr_jb_take(r,(size_t)bytes),(size_t)bytes,0};
    if(!mmr.p) return 0;
    strip=exr_jb_mmr(&mmr,w,h,0);
    if(!strip) return 0;
  } else {
    const unsigned char *raw;
    strip=exr_jb_image(d,w,h,0);
    if(!strip || !(raw=exr_jb_take(r,strip->stride*h))) return 0;
    memcpy(strip->data,raw,strip->stride*h);
  }
  for(unsigned i=first;i<end;i++) {
    unsigned width=widths[i-c->imported];
    jb_image *im=exr_jb_image(d,width,h,0);
    if(!im || !exr_jb_compose(d,im,strip,x,width,0,0,4)) return 0;
    c->syms[i]=im;
    x+=width;
  }
  exr_jb_release(d,strip);
  return 1;
}
static jb_image *aggregate(symbols *c,unsigned available,unsigned w,unsigned h) {
  int64_t n=required(c,AI);
  if(n<=0 || !available) {
    exr_jb_fail(c->d,EXR_FORMAT,"Invalid JBIG2 symbol aggregation");
    return NULL;
  }
  if(n>JB_MAX_INSTANCES) {
    exr_jb_fail(c->d,EXR_LIMIT,"JBIG2 aggregate instance limit exceeded");
    return NULL;
  }
  if(n==1) {
    jb_image *ref=symbol_id(c,available);
    return ref ? refined(c,ref,w,h) : NULL;
  }
  return place_text(c,w,h,0x12,available,(unsigned)n); /* TOPLEFT, refinement, one-pixel strips */
}
static int height_classes(symbols *c,int refine) {
  jb_decoder *d=c->d;
  unsigned next=c->imported,*widths=NULL;
  int64_t height=0;
  if(c->huff && !refine) {
    widths=exr_jb_alloc(d,c->total-next,sizeof(*widths));
    if(!widths) return 0;
  }
  while(next<c->total) {
    unsigned first=next,total_width=0;
    int64_t width=0;
    height+=required(c,DH);
    if(!dimension(d,height)) return 0;
    for(;;) {
      int64_t delta=read_field(c,DW);
      if(d->status!=EXR_OK) return 0;
      if(delta==JB_OOB) break;
      if(next==c->total) goto bad;
      width+=delta;
      if(!dimension(d,width)) return 0;
      if(widths) {
        if(width>JB_MAX_INSTANCES-total_width)
          return exr_jb_fail(d,EXR_LIMIT,"JBIG2 collective bitmap too wide");
        widths[next-c->imported]=(unsigned)width;
        total_width+=(unsigned)width;
      } else if(refine) {
        c->syms[next]=aggregate(c,next,(unsigned)width,(unsigned)height);
        if(!c->syms[next]) return 0;
      } else {
        jb_image *im=exr_jb_image(d,(unsigned)width,(unsigned)height,0);
        if(!im || !exr_jb_generic(d,im,&c->mq,c->gb,&c->direct,0,NULL)) return 0;
        c->syms[next]=im;
      }
      next++;
    }
    if(next==first) goto bad;
    if(widths && !collective(c,first,next,widths,total_width,(unsigned)height)) return 0;
  }
  exr_jb_release(d,widths);
  return 1;
bad:
  return exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 symbol height class");
}
static int exports(symbols *c,jb_dict *dict,unsigned expected) {
  unsigned index=0,flag=0,runs=0;
  if(expected) {
    dict->symbols=exr_jb_alloc(c->d,expected,sizeof(*dict->symbols));
    if(!dict->symbols) return 0;
  }
  while(index<c->total) {
    int64_t n=required(c,EX);
    if(c->d->status!=EXR_OK || n<0 || n>c->total-index || ++runs>2*c->total+32) goto bad;
    if(flag) {
      if(n>expected-dict->count) goto bad;
      for(unsigned i=0;i<(unsigned)n;i++) {
        jb_image *im=c->syms[index+i];
        exr_jb_keep(im);
        dict->symbols[dict->count++]=im;
      }
    }
    index+=(unsigned)n; flag^=1;
  }
  if(expected!=dict->count) goto bad;
  return 1;
bad:
  return exr_jb_fail(c->d,EXR_FORMAT,"Invalid JBIG2 symbol export runs");
}
int exr_jb_dictionary(jb_reader *r,jb_segment *s,jb_refs refs) {
  symbols c={0};
  jb_decoder *d=r->d;
  const unsigned char *p=exr_jb_take(r,2),*at=r->p;
  unsigned flags,extra,exported;
  if(!p) return 0;
  flags=jb_u16(p); c.huff=flags&1;
  c.direct.templ=(flags>>10)&3; c.refine.templ=(flags>>12)&1;
  if((flags&0xe000) || (!c.huff && (flags&0xfc)) || (c.huff && c.direct.templ) ||
     (!(flags&2) && ((flags&0x1080) || (c.huff && (flags&0x300))))) goto bad;
  if(!c.huff && !exr_jb_at(r,&c.direct,0)) return 0;
  if((flags&2) && !exr_jb_at(r,&c.refine,1)) return 0;
  p=exr_jb_take(r,8);
  if(!p) return 0;
  exported=jb_u32(p); extra=jb_u32(p+4);
  if(extra>JB_MAX_SYMBOLS-d->symbols || exported>JB_MAX_SYMBOLS)
    return exr_jb_fail(d,EXR_LIMIT,"JBIG2 symbol count exceeds limit");
  d->symbols+=extra;
  if(!inputs(&c,r,refs,extra) || exported>c.total) goto bad;
  if(c.huff && !dictionary_tables(&c,flags)) return 0;
  if(!bitmap_contexts(&c,&s->dict,flags,at,(size_t)(p-at))) return 0;
  if(!start(&c,flags&2) || !height_classes(&c,flags&2) || !exports(&c,&s->dict,exported)) return 0;
  jb_align(r);
  if(r->left) goto bad;
  for(unsigned i=c.imported;i<c.total;i++) exr_jb_release(d,c.syms[i]);
  finish(&c);
  return 1;
bad:
  return exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 symbol dictionary");
}
