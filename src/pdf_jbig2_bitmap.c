/* SPDX-License-Identifier: MIT */
/* T.88 6.2, 6.3, 6.6, 6.7 and Annex C. Packed rows, MSB first, one = ink. */
#include "pdf_jbig2_mq.h"

static unsigned pixel(const jb_image *im,int64_t x,int64_t y) {
  if((uint64_t)x>=im->w || (uint64_t)y>=im->h) return 0;
  return (im->data[(size_t)y*im->stride+((size_t)x>>3)]>>(7-(x&7)))&1;
}
static void ink(jb_image *im,unsigned x,unsigned y) {
  im->data[y*im->stride+(x>>3)]|=(unsigned char)(128u>>(x&7));
}
/* Clip the source rectangle before computing any offsets. The optional
   horizontal slice avoids unpacking an entire collective bitmap per glyph. */
int exr_jb_compose(jb_decoder *d,jb_image *dst,const jb_image *src,unsigned left,unsigned width,
                   int64_t x,int64_t y,unsigned op) {
  unsigned x0,y0,sx,sy,w,h;
  if(op>4 || left>src->w || width>src->w-left)
    return exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 bitmap combination");
  if(x>=dst->w || y>=dst->h || x<=-(int64_t)width || y<=-(int64_t)src->h) return 1;
  sx=x<0 ? (unsigned)-x : 0; sy=y<0 ? (unsigned)-y : 0;
  x0=x<0 ? 0 : (unsigned)x; y0=y<0 ? 0 : (unsigned)y;
  w=width-sx; h=src->h-sy;
  if(w>dst->w-x0) w=dst->w-x0;
  if(h>dst->h-y0) h=dst->h-y0;
  if(!exr_jb_charge(d,(uint64_t)w*h)) return 0;
  for(unsigned row=0;row<h;row++) {
    const unsigned char *from=src->data+(sy+row)*src->stride;
    unsigned char *to=dst->data+(y0+row)*dst->stride;
    unsigned i=0;
    /* Aligned, disjoint regions can combine complete bytes. Keep the
       original masked loop for the final partial byte and sliced regions. */
    if(!((x0|(left+sx))&7) && src->data!=dst->data) {
      const unsigned char *a=from+((left+sx)>>3);
      unsigned char *b=to+(x0>>3);
      unsigned bytes=w>>3;
      switch(op) {
        case 0: for(unsigned j=0;j<bytes;j++) b[j]|=a[j]; break;
        case 1: for(unsigned j=0;j<bytes;j++) b[j]&=a[j]; break;
        case 2: for(unsigned j=0;j<bytes;j++) b[j]^=a[j]; break;
        case 3: for(unsigned j=0;j<bytes;j++) b[j]=(unsigned char)~(b[j]^a[j]); break;
        case 4: memcpy(b,a,bytes); break;
      }
      i=bytes*8;
    }
    for(;i<w;) {
      unsigned at=x0+i,bit=left+sx+i,shift=at&7,take=8-shift;
      unsigned pair=(unsigned)from[bit>>3]<<8,old=to[at>>3],value,mask;
      if(take>w-i) take=w-i;
      if((bit&7)+take>8) pair|=from[(bit>>3)+1];
      value=(pair>>(16-(bit&7)-take))<<(8-shift-take);
      mask=((1u<<take)-1)<<(8-shift-take);
      switch(op) {
        case 0: value|=old; break;
        case 1: value&=old; break;
        case 2: value^=old; break;
        case 3: value=~(value^old); break;
        case 4: break;
      }
      to[at>>3]=(unsigned char)((old&~mask)|(value&mask));
      i+=take;
    }
  }
  return 1;
}
int exr_jb_at(jb_reader *r,jb_template *t,int refinement) {
  unsigned n=refinement ? (t->templ ? 0 : 2) : t->templ ? 1 : t->extended ? 12 : 4;
  const unsigned char *p=exr_jb_take(r,n*2);
  if(!p) return 0;
  for(unsigned i=0;i<n;i++) {
    t->x[i]=jb_s8(p[2*i]); t->y[i]=jb_s8(p[2*i+1]);
    if(refinement && i==1) continue; /* RA2 is in the reference image. */
    if(t->y[i]>0 || (!t->y[i] && t->x[i]>=0))
      return exr_jb_fail(r->d,EXR_FORMAT,"Non-causal JBIG2 adaptive template");
  }
  return 1;
}
size_t exr_jb_context_size(unsigned templ,int refinement) {
  static const unsigned sizes[]={65536,8192,1024,1024};
  return refinement ? (templ ? 1024 : 8192) : sizes[templ];
}

typedef struct { int x,y; unsigned weight; } sample;
/* Figure 3 through Figure 6 in reading order. A positive third field names
   an AT pixel. The low bit in every context is the preceding output pixel. */
static const sample positions[4][16]={
  {{0,0,4},{-1,-2,0},{0,-2,0},{1,-2,0},{0,0,3},
   {0,0,2},{-2,-1,0},{-1,-1,0},{0,-1,0},{1,-1,0},{2,-1,0},{0,0,1},
   {-4,0,0},{-3,0,0},{-2,0,0},{-1,0,0}},
  {{-1,-2,0},{0,-2,0},{1,-2,0},{2,-2,0},
   {-2,-1,0},{-1,-1,0},{0,-1,0},{1,-1,0},{2,-1,0},{0,0,1},
   {-3,0,0},{-2,0,0},{-1,0,0}},
  {{-1,-2,0},{0,-2,0},{1,-2,0},{-2,-1,0},{-1,-1,0},{0,-1,0},{1,-1,0},{0,0,1},
   {-2,0,0},{-1,0,0}},
  {{-3,-1,0},{-2,-1,0},{-1,-1,0},{0,-1,0},{1,-1,0},{0,0,1},
   {-4,0,0},{-3,0,0},{-2,0,0},{-1,0,0}}
};
/* Default template 0 samples five bits from y-2, seven from y-1 and
   four already decoded bits from this row. Zero-pad both row edges. */
static unsigned row_window(const unsigned char *row,size_t col,size_t stride) {
  if(!row) return 0;
  return (col ? (unsigned)row[col-1]<<16 : 0) | ((unsigned)row[col]<<8) |
         (col+1<stride ? row[col+1] : 0);
}
static int blank64(const unsigned char *row,size_t col,size_t stride) {
  uint64_t bits;
  if(!row) return 1;
  memcpy(&bits,row+col,sizeof(bits));
  return !bits && (!col || !(row[col-1]&7)) &&
         (col+8==stride || !(row[col+8]&0xe0));
}
static void default_row(jb_image *im,unsigned y,jb_mq *mq,unsigned char *cx) {
  jb_mq q=*mq;
  unsigned char *out=im->data+y*im->stride;
  const unsigned char *upper=y>=2 ? out-2*im->stride : NULL,*prior=y ? out-im->stride : NULL;
  unsigned history=0;
  for(unsigned x=0;x<im->w;) {
    unsigned n=im->w-x<8 ? im->w-x : 8;
    /* T.88 E.1 state 45, MPS 0, Qe 1. If every decision stays in
       the normalized MPS interval, neither the state nor the byte reader
       changes. Include three neighboring pixels on each side of the run. */
    if(!history && n==8 && cx[0]==2*45) {
      unsigned run=0;
      if(im->w-x>=64 && q.a>=0x8040 && (q.c>>16)>=64 &&
         blank64(upper,x/8,im->stride) && blank64(prior,x/8,im->stride)) run=64;
      else if(q.a>=0x8008 && (q.c>>16)>=8 &&
              !row_window(upper,x/8,im->stride) && !row_window(prior,x/8,im->stride)) run=8;
      if(run) {
        q.a-=run;
        q.c-=(uint32_t)run<<16;
        memset(out+x/8,0,run/8);
        x+=run;
        continue;
      }
    }
    unsigned hi=row_window(upper,x/8,im->stride);
    unsigned lo=row_window(prior,x/8,im->stride);
    if(n==8) {
      unsigned index;
#define EXR_JB_DEFAULT_BIT(SHIFT) do { \
        index=(((hi>>(SHIFT))&31)<<11)|(((lo>>((SHIFT)-1))&127)<<4)|(history&15); \
        history=(history<<1)|exr_jb_bit(&q,cx+index); \
      } while(0)
      EXR_JB_DEFAULT_BIT(13); EXR_JB_DEFAULT_BIT(12);
      EXR_JB_DEFAULT_BIT(11); EXR_JB_DEFAULT_BIT(10);
      EXR_JB_DEFAULT_BIT(9);  EXR_JB_DEFAULT_BIT(8);
      EXR_JB_DEFAULT_BIT(7);  EXR_JB_DEFAULT_BIT(6);
#undef EXR_JB_DEFAULT_BIT
      out[x/8]=(unsigned char)history;
      history&=15;
      x+=8;
      continue;
    }
    for(unsigned i=0;i<n;i++) {
      unsigned index=(((hi>>(13-i))&31)<<11)|(((lo>>(12-i))&127)<<4)|(history&15);
      history=(history<<1)|exr_jb_bit(&q,cx+index);
    }
    out[x/8]=(unsigned char)(history<<(8-n));
    history&=15;
    x+=n;
  }
  *mq=q;
}
int exr_jb_generic(jb_decoder *d,jb_image *im,jb_mq *mq,unsigned char *cx,
                   const jb_template *t,int typical,const jb_image *skip) {
  static const unsigned lengths[]={16,13,10,10},sltp[]={0x9b25,0x795,0xe5,0x195};
  static const unsigned extended[]={11,4,2,5,9,12,3,0,0,0,6,10,8,7,1,0};
  unsigned len=lengths[t->templ],carry=0,n=0,ltp=0;
  sample all[16],fresh[16];
  int packed=!skip && !t->templ && !t->extended &&
    t->x[0]==3 && t->y[0]==-1 && t->x[1]==-3 && t->y[1]==-1 &&
    t->x[2]==2 && t->y[2]==-2 && t->x[3]==-2 && t->y[3]==-2;
  if(!exr_jb_charge(d,(uint64_t)im->w*im->h)) return 0;
  /* Reuse context bits from x-1 when adjacent samples are contiguous.
     This works for moved, overlapping and extended AT locations as well. */
  for(unsigned i=0;i<len;i++) {
    sample s=positions[t->templ][i];
    unsigned at=t->extended ? extended[i] : s.weight;
    if(at) { s.x=t->x[at-1]; s.y=t->y[at-1]; }
    s.weight=1u<<(len-i-1);
    all[i]=s;
  }
  for(unsigned i=0;i+1<len;i++) {
    if(all[i].x+1==all[i+1].x && all[i].y==all[i+1].y) carry|=all[i].weight;
    else fresh[n++]=all[i];
  }
  for(unsigned y=0;y<im->h;y++) {
    unsigned context=0,previous=0;
    if(!(y&31) && d->control && (d->status=exr_control_cancel(d->control,d->error))!=EXR_OK) return 0;
    if(typical) ltp^=exr_jb_bit(mq,cx+sltp[t->templ]);
    if(ltp) {
      if(y) memcpy(im->data+y*im->stride,im->data+(y-1)*im->stride,im->stride);
      continue;
    }
    if(packed) { default_row(im,y,mq,cx); continue; }
    for(unsigned i=0;i<len;i++)
      context|=all[i].weight*pixel(im,all[i].x-1,(int)y+all[i].y);
    for(unsigned x=0;x<im->w;x++) {
      context=((context<<1)&carry)|previous;
      for(unsigned i=0;i<n;i++)
        context|=fresh[i].weight*pixel(im,(int)x+fresh[i].x,(int)y+fresh[i].y);
      previous=(skip && pixel(skip,x,y)) ? 0 : exr_jb_bit(mq,cx+context);
      if(previous) ink(im,x,y);
    }
  }
  return 1;
}

int exr_jb_refine(jb_decoder *d,jb_image *im,jb_mq *mq,unsigned char *cx,
                  const jb_template *t,int typical,const jb_image *ref,int64_t dx,int64_t dy) {
  unsigned ltp=0;
  if(!exr_jb_charge(d,(uint64_t)im->w*im->h)) return 0;
  for(unsigned y=0;y<im->h;y++) {
    if(!(y&31) && d->control && (d->status=exr_control_cancel(d->control,d->error))!=EXR_OK) return 0;
    if(typical) ltp^=exr_jb_bit(mq,cx+(t->templ ? 8 : 16));
    for(unsigned x=0;x<im->w;x++) {
      int u=(int)x,v=(int)y;
      int64_t rx=x-dx,ry=y-dy;
      unsigned context;
      if(ltp) {
        unsigned value=pixel(ref,rx,ry),uniform=1;
        for(int j=-1;j<=1 && uniform;j++) for(int i=-1;i<=1;i++)
          if(pixel(ref,rx+i,ry+j)!=value) { uniform=0; break; }
        if(uniform) { if(value) ink(im,x,y); continue; }
      }
      /* Figures 12 and 13, target neighbourhood followed by the reference. */
      context=t->templ ? pixel(im,u-1,v-1) : pixel(im,u+t->x[0],v+t->y[0]);
      context=(context<<3)|(pixel(im,u,v-1)<<2)|(pixel(im,u+1,v-1)<<1)|pixel(im,u-1,v);
      if(t->templ) {
        context=(context<<1)|pixel(ref,rx,ry-1);
      } else {
        context=(context<<3)|(pixel(ref,rx+t->x[1],ry+t->y[1])<<2)|
                (pixel(ref,rx,ry-1)<<1)|pixel(ref,rx+1,ry-1);
      }
      context=(context<<3)|(pixel(ref,rx-1,ry)<<2)|(pixel(ref,rx,ry)<<1)|pixel(ref,rx+1,ry);
      if(!t->templ) context=(context<<1)|pixel(ref,rx-1,ry+1);
      context=(context<<2)|(pixel(ref,rx,ry+1)<<1)|pixel(ref,rx+1,ry+1);
      if(exr_jb_bit(mq,cx+context)) ink(im,x,y);
    }
  }
  return 1;
}

static jb_image *arithmetic_bitmap(jb_reader *r,unsigned w,unsigned h,const jb_template *t,int typical) {
  jb_decoder *d=r->d;
  jb_mq mq;
  jb_image *im;
  unsigned char *cx;
  if(!exr_jb_mq_start(r,r->left,&mq)) return NULL;
  im=exr_jb_image(d,w,h,0);
  cx=exr_jb_alloc(d,exr_jb_context_size(t->templ,0),1);
  if(!im || !cx || !exr_jb_generic(d,im,&mq,cx,t,typical,NULL)) return NULL;
  exr_jb_release(d,cx);
  return im;
}
int exr_jb_pattern(jb_reader *r,jb_segment *s) {
  const unsigned char *p=exr_jb_take(r,7);
  jb_template t={0,0,{0,-3,2,-2},{0,-1,-2,-2}};
  unsigned w;
  if(!p || (p[0]&0xf8) || ((p[0]&1) && p[0]!=1) || !p[1] || !p[2])
    return exr_jb_fail(r->d,EXR_FORMAT,"Invalid JBIG2 pattern dictionary");
  if(jb_u32(p+3)>=JB_MAX_SYMBOLS)
    return exr_jb_fail(r->d,EXR_LIMIT,"Too many JBIG2 patterns");
  s->patterns=jb_u32(p+3)+1;
  w=s->patterns*p[1];
  t.templ=p[0]>>1; t.x[0]=-(int)p[1];
  s->image=(p[0]&1) ? exr_jb_mmr(r,w,p[2],0) : arithmetic_bitmap(r,w,p[2],&t,0);
  return s->image!=NULL;
}

typedef struct {
  unsigned w,h,pw,ph;
  int64_t ox,oy,rx,ry;
} grid;
static void location(const grid *g,unsigned m,unsigned n,int64_t *x,int64_t *y) {
  *x=jb_div_floor(g->ox+m*g->ry+n*g->rx,256);
  *y=jb_div_floor(g->oy+m*g->rx-n*g->ry,256);
}
static jb_image *halftone(jb_reader *r,const jb_segment *pattern,unsigned w,unsigned h) {
  jb_decoder *d=r->d;
  const unsigned char *p=exr_jb_take(r,21);
  jb_template t={0,0,{3,-3,2,-2},{-1,-1,-2,-2}};
  jb_image *out,*skip=NULL,*planes[32];
  jb_mq mq;
  unsigned char *cx=NULL;
  unsigned bits,mmr,op;
  grid g;
  if(!p || pattern->type!=16) goto bad;
  mmr=p[0]&1; op=(p[0]>>4)&7;
  if(op>4 || (mmr && (p[0]&14))) goto bad;
  t.templ=(p[0]>>1)&3;
  if(t.templ>=2) t.x[0]=2;
  g.w=jb_u32(p+1); g.h=jb_u32(p+5);
  g.ox=jb_signed(jb_u32(p+9)); g.oy=jb_signed(jb_u32(p+13));
  g.rx=jb_u16(p+17); g.ry=jb_u16(p+19);
  g.pw=pattern->image->w/pattern->patterns; g.ph=pattern->image->h;
  if(!g.w || !g.h) goto bad;
  if(g.w>JB_MAX_DIM || g.h>JB_MAX_DIM) {
    exr_jb_fail(d,EXR_LIMIT,"JBIG2 halftone grid exceeds dimension limit");
    return NULL;
  }
  bits=jb_log2(pattern->patterns);
  if(!bits && r->left) bits=1;
  if(!exr_jb_charge(d,(uint64_t)g.w*g.h*(bits+1))) return NULL;
  out=exr_jb_image(d,w,h,p[0]&128);
  if(!out) return NULL;
  if(p[0]&8) {
    skip=exr_jb_image(d,g.w,g.h,0);
    if(!skip) return NULL;
    for(unsigned m=0;m<g.h;m++) for(unsigned n=0;n<g.w;n++) {
      int64_t x,y;
      location(&g,m,n,&x,&y);
      if(x+g.pw<=0 || y+g.ph<=0 || x>=w || y>=h) ink(skip,n,m);
    }
  }
  if(!mmr && bits) {
    cx=exr_jb_alloc(d,exr_jb_context_size(t.templ,0),1);
    if(!cx || !exr_jb_mq_start(r,r->left,&mq)) return NULL;
  }
  /* All arithmetic planes share statistics. Each MMR plane instead ends
     with its own EOFB and starts on the next byte boundary. */
  for(unsigned i=0;i<bits;i++) {
    if(mmr) planes[i]=exr_jb_mmr(r,g.w,g.h,1);
    else {
      planes[i]=exr_jb_image(d,g.w,g.h,0);
      if(!planes[i] || !exr_jb_generic(d,planes[i],&mq,cx,&t,0,skip)) return NULL;
    }
    if(!planes[i]) return NULL;
  }
  for(unsigned m=0;m<g.h;m++) {
    if(!(m&31) && d->control && (d->status=exr_control_cancel(d->control,d->error))!=EXR_OK) return NULL;
    for(unsigned n=0;n<g.w;n++) {
      int64_t x,y;
      unsigned index=0;
      if(skip && pixel(skip,n,m)) continue;
      /* Annex C: invert Gray coding, most significant plane first. */
      for(unsigned i=0;i<bits;i++) index=(index<<1)|((index^pixel(planes[i],n,m))&1);
      if(index>=pattern->patterns) goto bad;
      location(&g,m,n,&x,&y);
      if(!exr_jb_compose(d,out,pattern->image,index*g.pw,g.pw,x,y,op)) return NULL;
    }
  }
  for(unsigned i=0;i<bits;i++) exr_jb_release(d,planes[i]);
  exr_jb_release(d,skip); exr_jb_release(d,cx);
  return out;
bad:
  exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 halftone region");
  return NULL;
}
static jb_image *refinement(jb_reader *r,jb_segment *s,jb_refs refs,unsigned w,unsigned h,unsigned flags) {
  jb_decoder *d=r->d;
  jb_template t={0};
  jb_mq mq;
  jb_image *ref,*im;
  unsigned char *cx;
  if(refs.count>1 || (flags&~3u)) goto bad;
  t.templ=flags&1;
  if(!exr_jb_at(r,&t,1) || !exr_jb_mq_start(r,r->left,&mq)) return NULL;
  if(refs.count) {
    jb_segment *from=refs.items[0];
    if((from->type!=4 && from->type!=20 && from->type!=36 && from->type!=40) ||
       !from->image || from->x!=s->x || from->y!=s->y || from->op!=s->op ||
       from->image->w!=w || from->image->h!=h) goto bad;
    ref=from->image; from->image=NULL; /* Only one refinement may consume this buffer. */
  } else {
    if(s->type==40 || s->op!=4) goto bad;
    /* Neighbours just outside this rectangle are zero, even when the
       corresponding pixels in the surrounding page are black. */
    ref=exr_jb_image(d,w,h,0);
    if(!ref || !exr_jb_compose(d,ref,d->page,s->x,w,0,-(int64_t)s->y,4)) return NULL;
  }
  cx=exr_jb_alloc(d,exr_jb_context_size(t.templ,1),1);
  im=exr_jb_image(d,w,h,0);
  if(!cx || !im || !exr_jb_refine(d,im,&mq,cx,&t,flags&2,ref,0,0)) return NULL;
  exr_jb_release(d,ref); exr_jb_release(d,cx);
  return im;
bad:
  exr_jb_fail(d,EXR_FORMAT,"Invalid JBIG2 refinement reference");
  return NULL;
}
jb_image *exr_jb_region(jb_reader *r,jb_segment *s,jb_refs refs,unsigned w,unsigned h,int unknown) {
  jb_template t={0};
  const unsigned char *p;
  if(s->type<36) {
    if(refs.count!=1) goto bad;
    return halftone(r,refs.items[0],w,h);
  }
  p=exr_jb_take(r,1);
  if(!p) return NULL;
  if(s->type>=40) return refinement(r,s,refs,w,h,*p);
  if(refs.count || (*p&0xe0)) goto bad;
  if(*p&1) {
    if(*p!=1) goto bad;
    if(unknown) {
      if(r->left<2 || jb_u16(r->p+r->left-2)) goto bad;
      r->left-=2;
    }
    return exr_jb_mmr(r,w,h,unknown);
  }
  t.templ=(*p>>1)&3; t.extended=(*p>>4)&1;
  if(t.extended && t.templ) goto bad;
  if(!exr_jb_at(r,&t,0)) return NULL;
  return arithmetic_bitmap(r,w,h,&t,*p&8);
bad:
  exr_jb_fail(r->d,EXR_FORMAT,"Invalid JBIG2 bitmap region");
  return NULL;
}
