/* SPDX-License-Identifier: MIT */
#include "pdf_face_internal.h"
#include FT_TRUETYPE_TABLES_H

/* Read optional layout metadata from a caller-supplied reference face.
   The result is still subject to the outline and collision checks in
   pdf_document.c. Never infer a Unicode value from a subset GID. */
typedef struct {
  unsigned char *data;
  size_t size,work;
  const uint32_t *source;
  uint32_t *candidate;
  uint16_t *coverage;
  unsigned glyphs;
  int failed;
} variants;
static unsigned word(variants *v,size_t p) {
  if(p>=v->size || v->size-p<2 || !v->work) { v->failed=1;return 0; }
  v->work--;
  return (unsigned)v->data[p]*256+v->data[p+1];
}
static size_t child(variants *v,size_t base,size_t field) {
  unsigned offset=word(v,base+field);
  if(!offset || base>=v->size || offset>=v->size-base) { v->failed=1;return 0; }
  return base+offset;
}
static unsigned coverage(variants *v,size_t p) {
  unsigned format=word(v,p),count=word(v,p+2),n=0,prev=0;
  if(format!=1 && format!=2) { v->failed=1;return 0; }
  p+=4;
  for(unsigned j=0;j<count && !v->failed;j++) {
    unsigned first=word(v,p),last=format==1 ? first : word(v,p+2);
    if((j && first<=prev) || first>last || last>=v->glyphs ||
       (format==2 && word(v,p+4)!=n) || last-first+1>v->work) {
      v->failed=1;return 0;
    }
    v->work-=last-first+1;
    for(unsigned id=first;id<=last;id++) v->coverage[n++]=(uint16_t)id;
    prev=last;p+=format==1 ? 2 : 6;
  }
  return n;
}
static void propose(variants *v,unsigned id,uint32_t value) {
  if(id>=v->glyphs) { v->failed=1;return; }
  if(!id || v->source[id]) return;
  if(!value || (v->candidate[id] && v->candidate[id]!=value)) v->candidate[id]=UINT32_MAX;
  else v->candidate[id]=value;
}
static int letter(uint32_t c) {
  return (c>='a' && c<='z') || (c>='A' && c<='Z');
}
static void substitution(variants *v,size_t sub,unsigned type,int liga) {
  if(type==7) {
    if(word(v,sub)!=1) { v->failed=1;return; }
    type=word(v,sub+2);
    size_t offset=(size_t)word(v,sub+4)*65536+word(v,sub+6);
    if(!offset || sub>=v->size || offset>=v->size-sub) { v->failed=1;return; }
    sub+=offset;
  }
  if(type!=1 && (type!=4 || !liga)) return;
  unsigned format=word(v,sub),n=coverage(v,child(v,sub,2));
  if(type==1) {
    if((format!=1 && format!=2) || (format==2 && word(v,sub+4)!=n)) { v->failed=1;return; }
    for(unsigned j=0;j<n && !v->failed;j++) {
      unsigned src=v->coverage[j];
      unsigned dst=format==1 ? (src+word(v,sub+4))&65535 : word(v,sub+6+2*j);
      uint32_t cp=v->source[src];
      /* A combining mark can be a contextual variant before stretching. */
      if(cp>=0x300 && cp<=0x36f) propose(v,dst,cp);
    }
    return;
  }
  if(format!=1 || word(v,sub+4)!=n) { v->failed=1;return; }
  for(unsigned j=0;j<n && !v->failed;j++) {
    size_t set=child(v,sub,6+2*j);
    unsigned count=word(v,set);
    uint32_t first=v->source[v->coverage[j]];
    for(unsigned k=0;k<count && !v->failed;k++) {
      size_t pair=child(v,set,2+2*k);
      unsigned dst=word(v,pair),len=word(v,pair+2);
      uint32_t seq=0;
      if(len==2) {
        unsigned second=word(v,pair+4);
        if(second>=v->glyphs) { v->failed=1;return; }
        uint32_t last=v->source[second];
        if(letter(first) && letter(last)) seq=EXR_PDF_LETTER_PAIR|(first<<8)|last;
      }
      propose(v,dst,seq);
    }
  }
}
static void substitutions(variants *v) {
  unsigned char liga[2048]={0};
  size_t features=child(v,0,6),list=child(v,0,8);
  unsigned nf=word(v,features),nl=word(v,list);
  if(nl>sizeof(liga)) { v->failed=1;return; }
  for(unsigned i=0;i<nf && !v->failed;i++) {
    size_t field=2+6*i;
    uint32_t tag=((uint32_t)word(v,features+field)<<16)|word(v,features+field+2);
    if(tag!=FT_MAKE_TAG('l','i','g','a') && tag!=FT_MAKE_TAG('c','l','i','g')) continue;
    size_t feature=child(v,features,field+4);
    unsigned count=word(v,feature+2);
    for(unsigned j=0;j<count && !v->failed;j++) {
      unsigned index=word(v,feature+4+2*j);
      if(index>=nl) { v->failed=1;return; }
      liga[index]=1;
    }
  }
  for(unsigned i=0;i<nl && !v->failed;i++) {
    size_t lookup=child(v,list,2+2*i);
    unsigned type=word(v,lookup),count=word(v,lookup+4);
    for(unsigned j=0;j<count && !v->failed;j++)
      substitution(v,child(v,lookup,6+2*j),type,liga[i]);
  }
}
static void math_sizes(variants *v) {
  size_t list=child(v,0,8),field=10;
  for(unsigned axis=0;axis<2 && !v->failed;axis++) {
    unsigned count=word(v,list+6+2*axis);
    if(!count) continue;
    if(count!=coverage(v,child(v,list,2+2*axis))) { v->failed=1;return; }
    for(unsigned j=0;j<count && !v->failed;j++,field+=2) {
      size_t construction=child(v,list,field);
      unsigned n=word(v,construction+2);
      uint32_t cp=v->source[v->coverage[j]]&0x7fffffffu;
      if(cp>0x10ffff) cp=0;
      for(unsigned k=0;k<n && !v->failed;k++) {
        unsigned dst=word(v,construction+4+4*k);
        (void)word(v,construction+6+4*k);
        propose(v,dst,cp);
      }
    }
  }
}
void exr_pdf_reference_variants(FT_Face face,uint32_t *map) {
  variants v={0};
  if(face->num_glyphs<=0 || face->num_glyphs>65536) return;
  v.glyphs=(unsigned)face->num_glyphs;v.source=map;
  v.coverage=malloc(v.glyphs*sizeof(*v.coverage));
  v.candidate=malloc(v.glyphs*sizeof(*v.candidate));
  if(v.candidate && v.coverage) for(unsigned table=0;table<2;table++) {
    FT_ULong tag=table ? FT_MAKE_TAG('M','A','T','H') : FT_MAKE_TAG('G','S','U','B'),size=0;
    if(FT_Load_Sfnt_Table(face,tag,0,NULL,&size) || size<10 || size>1024*1024) continue;
    v.size=size;v.work=524288;v.failed=0;
    v.data=malloc(size);
    if(!v.data) break;
    if(!FT_Load_Sfnt_Table(face,tag,0,v.data,&size) && size==v.size && word(&v,0)==1) {
      memset(v.candidate,0,v.glyphs*sizeof(*v.candidate));
      if(table) math_sizes(&v);else substitutions(&v);
      if(!v.failed) for(unsigned id=1;id<v.glyphs;id++) {
        uint32_t cp=v.candidate[id];
        if(cp && cp!=UINT32_MAX) map[id]=0x80000000u|cp;
      }
    }
    free(v.data);
  }
  free(v.candidate);free(v.coverage);
}
