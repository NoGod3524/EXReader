/* SPDX-License-Identifier: MIT */
#include "pdf_internal.h"

/* ArabTeX's xnsh14 is a collection of stems and overlaid marks, not
   a one-byte Arabic encoding. Symbol assignments and connection forms
   follow CTAN language/arabic/arabtex/mfinput/{xarbsymb,xnshchar,xnshlig}.mf.
   Require both the named font and its explicit byte glyph. The upper
   bits exist only during collection and never reach a public region. */
unsigned exr_pdf_tex_fragment(const exr_pdf_font_info *font,const exr_pdf_character *ch) {
  const char *name=font->base_name,*glyph=ch->glyph_name;
  static const char hex[]="0123456789abcdef";
  unsigned code=ch->cid;
  if(font->kind!=EXR_PDF_TYPE1 || !name || !glyph || !code || code>255 ||
     ch->unicode_mapped || ch->text.code_bytes!=1) return 0;
  if(strlen(name)>7 && name[6]=='+') name+=7;
  if(strcmp(name,"xnsh14") && strcmp(name,"xnsh14bf")) return 0;
  return !strncmp(glyph,"char",4) && glyph[4]==hex[code>>4] && glyph[5]==hex[code&15] &&
         !glyph[6] ? code : 0;
}

enum { RUN_MAX=128 };
typedef struct {
  exr_text_region box;
  unsigned base,dots,accent,vowel;
} letter;

static int is_mark(unsigned c) { return (c>=9 && c<=0x15) || c==0x2e; }
static unsigned stem(unsigned c,unsigned dots) {
  if((c>=0x48 && c<=0x4b) || c==0x1e || c==0x1f || c==0xe6 || c==0xe7) {
    if(dots==0x2e) return 0x628;
    if(dots==0x10) return 0x62a;
    if(dots==0x11) return 0x62b;
    if(dots==9 && c!=0x48 && c!=0x49) return 0x646;
    if(dots==10 && c!=0x48 && c!=0x49) return 0x64a;
    return 0;
  }
  if(c==0xe0 || c==0xe1) return dots==9 ? 0x646 : 0;
  if(c>=0xf8 && c<=0xfa) return dots==10 ? 0x64a : !dots ? 0x649 : 0;
  if(c==0x50 || c==0x51) return !dots ? 0x631 : dots==9 ? 0x632 : 0;
  if(c==0x58 || c==0x59) return !dots ? 0x62f : dots==9 ? 0x630 : 0;
  if(c>=0x68 && c<=0x6b) return !dots ? 0x62d : dots==9 ? 0x62e : dots==0x2e ? 0x62c : 0;
  if(c>=0x80 && c<=0x83) return !dots ? 0x633 : dots==0x11 ? 0x634 : 0;
  if(c>=0x90 && c<=0x93) return !dots ? 0x635 : dots==9 ? 0x636 : 0;
  if(c>=0xa0 && c<=0xa3) return !dots ? 0x637 : dots==9 ? 0x638 : 0;
  if(c>=0xa8 && c<=0xab) return !dots ? 0x639 : dots==9 ? 0x63a : 0;
  if(dots) return 0;
  if(c==0x2c) return 0x60c;
  if(c==0x40 || c==0x41) return 0x627;
  if(c==0x5a) return 0x621;
  if(c>=0xbc && c<=0xbf) return 0x643;
  if(c>=0xc8 && c<=0xcb) return 0x644;
  if((c>=0xd0 && c<=0xd3) || c==0xd5) return 0x645;
  if(c>=0xe8 && c<=0xeb) return 0x647;
  if(c==0xf0 || c==0xf1) return 0x648;
  return 0;
}
static int attach(letter *s,unsigned c,double dy) {
  if(c==0x0d || c==0x0e) {
    if(s->accent || (s->base!=0x40 && s->base!=0x41)) return 0;
    s->accent=c==0x0e ? 0x622 : dy>0 ? 0x623 : 0x625;
  } else if(c==0x0b || c==0x0c || c==0x0f || c==0x15) {
    if(s->vowel || s->base==0x2c) return 0;
    s->vowel=c==0x0b ? (dy>0 ? 0x64e : 0x650) : c==0x0c ? 0x64f : c==0x0f ? 0x651 : 0x652;
  } else {
    if(s->dots || (dy<0)!=(c==0x2e || c==10)) return 0;
    s->dots=c;
  }
  return 1;
}
/* Decode only a complete horizontal run with one unambiguous base for
   every mark. Preserve the physical box of each base in logical order. */
static size_t decode(const exr_text_region *r,size_t n,exr_text_region *dst,char *bytes,size_t *pos) {
  letter letters[RUN_MAX];
  size_t m=0;
  double em=r->quad[5]-r->quad[1];
  if(!(em>0) || n>RUN_MAX) return 0;
  for(size_t i=0;i<n;i++) {
    unsigned c=r[i].flags>>8;
    const double *q=r[i].quad;
    if(q[1]!=q[3] || q[0]!=q[6] || q[2]<=q[0] || fabs(q[5]-q[1]-em)>.01*em) return 0;
    if(is_mark(c)) continue;
    if(m && (q[0]<letters[m-1].box.quad[2]-.06*em ||
             fabs(q[1]-letters[0].box.quad[1])>.25*em)) return 0;
    letters[m++]=(letter){r[i],c,0,0,0};
  }
  if(!m) return 0;
  for(size_t i=0;i<n;i++) {
    unsigned c=r[i].flags>>8;
    if(!is_mark(c)) continue;
    double x=(r[i].quad[0]+r[i].quad[2])*.5;
    letter *hit=NULL;
    for(size_t j=0;j<m;j++) {
      const double *q=letters[j].box.quad;
      if(x<q[0] || x>q[2]) continue;
      if(hit) return 0;
      hit=letters+j;
    }
    if(!hit) return 0;
    double dy=r[i].quad[1]-hit->box.quad[1];
    if(fabs(dy)<.03*em || fabs(dy)>.95*em || !attach(hit,c,dy)) return 0;
  }
  for(size_t i=0;i<m;i++) {
    letter *s=letters+i;
    unsigned scalar=stem(s->base,s->dots);
    if(!scalar) return 0;
    s->base=s->accent ? s->accent : scalar;
  }
  /* Each input replacement reserves three bytes. All decoded scalars
     take two, with at most one inferred space per base. */
  for(size_t i=0;i<m;i++) {
    const letter *s=&letters[m-1-i];
    if(i && s->base!=0x60c && (s[1].base==0x60c || s[1].box.quad[0]-s->box.quad[2]>.2*em))
      bytes[(*pos)++]=' ';
    dst[i]=s->box;dst[i].flags&=255;dst[i].start=*pos;
    char encoded[256];
    size_t k=exr_pdf_encode_scalar(s->base,encoded);
    memcpy(bytes+*pos,encoded,k);*pos+=k;
    if(s->vowel) {
      k=exr_pdf_encode_scalar(s->vowel,encoded);
      memcpy(bytes+*pos,encoded,k);*pos+=k;
    }
    dst[i].end=*pos;
  }
  return m;
}

typedef struct { size_t offset,*target; } boundary;
static int by_offset(const void *a,const void *b) {
  size_t x=((const boundary *)a)->offset,y=((const boundary *)b)->offset;
  return (x>y)-(x<y);
}
/* MCIDs may be nested. Never combine or reverse across an endpoint.
   Process each boundary once as the text and spans compact in place. */
exr_status exr_pdf_tex_compose(exr_buffer *text,exr_text_region *regions,size_t *n,
  exr_pdf_mcid_range *ranges,size_t count,const exr_control *control,exr_error *error) {
  size_t old=0,pos=0,used=0,edge=0;
  boundary *cuts=NULL;
  if(count) {
    cuts=malloc(2*count*sizeof(*cuts));
    if(!cuts) return exr_fail(error,EXR_MEMORY,"PDF text boundary allocation failed");
    for(size_t i=0;i<count;i++) {
      cuts[2*i]=(boundary){ranges[i].start,&ranges[i].start};
      cuts[2*i+1]=(boundary){ranges[i].end,&ranges[i].end};
    }
    qsort(cuts,2*count,sizeof(*cuts),by_offset);
  }
  for(size_t i=0,j;i<*n;i=j) {
    if(exr_control_cancel(control,error)!=EXR_OK) { free(cuts);return EXR_CANCELLED; }
    const exr_text_region *r=regions+i;
    size_t start=r->start;
    while(edge<2*count && cuts[edge].offset<=start) {
      *cuts[edge].target=cuts[edge].offset-(old-pos);
      edge++;
    }
    if(old!=pos) memmove(text->data+pos,text->data+old,start-old);
    pos+=start-old;
    j=i+1;
    size_t out=0;
    if(r->flags>>8) {
      double em=r->quad[5]-r->quad[1];
      while(j<*n && (regions[j].flags>>8) && (regions[j].flags&255)==(r->flags&255) &&
            (edge==2*count || regions[j].start<cuts[edge].offset) &&
            regions[j].quad[0]>=regions[j-1].quad[0]-.8*em &&
            regions[j].quad[0]<=regions[j-1].quad[2]+em &&
            fabs(regions[j].quad[1]-r->quad[1])<=em) j++;
      old=regions[j-1].end;
      out=decode(r,j-i,regions+used,text->data,&pos);
    } else old=r->end;
    if(out) { used+=out;continue; }
    for(size_t k=i;k<j;k++) {
      exr_text_region box=regions[k];
      box.flags&=255;box.start-=start-pos;box.end-=start-pos;
      regions[used++]=box;
    }
    if(start!=pos) memmove(text->data+pos,text->data+start,old-start);
    pos+=old-start;
  }
  while(edge<2*count) {
    *cuts[edge].target=cuts[edge].offset-(old-pos);
    edge++;
  }
  free(cuts);
  *n=used;text->size=pos;
  return EXR_OK;
}
