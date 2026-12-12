/* SPDX-License-Identifier: MIT */
#include "pdf_internal.h"
#include <inttypes.h>
#include <stdio.h>

/* ISO 32000-1 7.9.7, 12.4.2. Consume the sorted keys once. Only the current
   range owns a prefix, even when a very long prefix is shared by many pages. */
typedef struct {
  exr_pdf_file *file;
  exr_fixed_page *pages;
  const exr_control *control;
  exr_error *error;
  exr_status status;
  size_t count,key,remaining,nodes;
  uint32_t path[32];
  uint64_t start;
  char *prefix;
  char style;
} label_tree;

static void fail(label_tree *t,exr_status status) {
  if(t->status==EXR_OK) t->status=exr_fail(t->error,status,"Invalid or oversized PDF PageLabels tree");
}
static uint32_t resolve(label_tree *t,uint32_t id) {
  uint32_t result=EXR_PDF_NONE;
  if(t->status==EXR_OK) t->status=exr_pdf_resolve(t->file,id,&result,t->error);
  const exr_pdf_value *v=exr_pdf_value_at(t->file,result);
  return v && v->kind!=EXR_PDF_NULL ? result : EXR_PDF_NONE;
}
static uint32_t get(label_tree *t,uint32_t dict,const char *name) {
  return resolve(t,exr_pdf_get(t->file,dict,name));
}
static uint32_t next(label_tree *t,uint32_t id) {
  const exr_pdf_value *v=exr_pdf_value_at(t->file,id);
  return v ? v->next : EXR_PDF_NONE;
}
static uint32_t first(label_tree *t,uint32_t id) {
  const exr_pdf_value *v=exr_pdf_value_at(t->file,id);
  if(v && v->kind==EXR_PDF_ARRAY && v->first!=EXR_PDF_NONE) return v->first;
  fail(t,EXR_FORMAT);
  return EXR_PDF_NONE;
}
static size_t key(label_tree *t,uint32_t raw) {
  const exr_pdf_value *v=exr_pdf_value_at(t->file,resolve(t,raw));
  if(v && v->kind==EXR_PDF_INT && v->u.integer>=0 && (uint64_t)v->u.integer<t->count)
    return (size_t)v->u.integer;
  fail(t,EXR_FORMAT);
  return SIZE_MAX;
}

/* Roman thousands and alphabetic repetitions can be enormous for hostile
   /St values. Compute their lengths before allocating or looping. */
static void emit_range(label_tree *t,size_t end) {
  static const unsigned values[]={900,500,400,100,90,50,40,10,9,5,4,1};
  static const char *const digits[]={"cm","d","cd","c","xc","l","xl","x","ix","v","iv","i"};
  size_t prefix=t->prefix ? strlen(t->prefix) : 0;
  for(size_t i=t->key;i<end && t->status==EXR_OK;i++) {
    uint64_t number=t->start+(i-t->key),repeat=0;
    char suffix[32],letter=0;
    size_t length=0;
    t->status=exr_control_cancel(t->control,t->error);
    if(t->status!=EXR_OK) return;
    if(t->style=='D') length=(size_t)snprintf(suffix,sizeof(suffix),"%" PRIu64,number);
    else if(t->style=='R' || t->style=='r') {
      letter=t->style=='R' ? 'M' : 'm';
      repeat=number/1000;
      number%=1000;
      for(size_t k=0;k<sizeof(values)/sizeof(*values);k++) while(number>=values[k]) {
        number-=values[k];
        for(const char *p=digits[k];*p;p++) suffix[length++]=(char)(*p-(t->style=='R' ? 'a'-'A' : 0));
      }
    } else if(t->style) {
      /* A ... Z, AA ... ZZ, AAA ... ; these are not base-26 digits. */
      letter=(char)(t->style+(number-1)%26);
      repeat=1+(number-1)/26;
    }
    if(repeat>65536 || prefix+length+repeat>65536 || prefix+length+repeat+1>t->remaining) {
      fail(t,EXR_LIMIT); return;
    }
    size_t bytes=prefix+length+(size_t)repeat;
    char *s=malloc(bytes+1);
    if(!s) { fail(t,EXR_MEMORY); return; }
    if(prefix) memcpy(s,t->prefix,prefix);
    memset(s+prefix,letter,(size_t)repeat);
    memcpy(s+prefix+(size_t)repeat,suffix,length);
    s[bytes]=0;
    t->pages[i].label=s;
    t->remaining-=bytes+1;
  }
}
static void range(label_tree *t,size_t index,uint32_t dict) {
  const exr_pdf_value *v=exr_pdf_value_at(t->file,dict);
  if(!v || v->kind!=EXR_PDF_DICT || (t->key==SIZE_MAX ? index!=0 : index<=t->key)) {
    fail(t,EXR_FORMAT); return;
  }
  emit_range(t,index);
  if(t->status!=EXR_OK) return;
  t->key=index; t->start=1; t->style=0;
  free(t->prefix); t->prefix=NULL;
  uint32_t type=get(t,dict,"Type"),style=get(t,dict,"S"),start=get(t,dict,"St");
  if(type!=EXR_PDF_NONE && !exr_pdf_name_is(t->file,type,"PageLabel")) { fail(t,EXR_FORMAT); return; }
  if(style!=EXR_PDF_NONE) {
    size_t n=0;
    const unsigned char *s=exr_pdf_bytes(t->file,style,&n);
    if(!s || n!=1 || !s[0] || !strchr("DRrAa",s[0]) || exr_pdf_value_at(t->file,style)->kind!=EXR_PDF_NAME) {
      fail(t,EXR_FORMAT); return;
    }
    t->style=(char)s[0];
  }
  if(start!=EXR_PDF_NONE) {
    v=exr_pdf_value_at(t->file,start);
    if(v->kind!=EXR_PDF_INT || v->u.integer<1) { fail(t,EXR_FORMAT); return; }
    t->start=(uint64_t)v->u.integer;
  }
  if(t->status==EXR_OK)
    t->status=exr_pdf_metadata_string(t->file,exr_pdf_get(t->file,dict,"P"),&t->prefix,t->error);
}
static size_t visit(label_tree *t,uint32_t id,unsigned depth) {
  size_t low=SIZE_MAX;
  if(t->status!=EXR_OK) return low;
  if(depth>=32 || ++t->nodes>32768) { fail(t,EXR_LIMIT); return low; }
  for(unsigned i=0;i<depth;i++) if(t->path[i]==id) { fail(t,EXR_FORMAT); return low; }
  t->path[depth]=id;
  const exr_pdf_value *v=exr_pdf_value_at(t->file,id);
  if(!v || v->kind!=EXR_PDF_DICT) { fail(t,EXR_FORMAT); return low; }
  uint32_t nums=get(t,id,"Nums"),kids=get(t,id,"Kids"),limits=get(t,id,"Limits");
  if((nums==EXR_PDF_NONE)==(kids==EXR_PDF_NONE)) { fail(t,EXR_FORMAT); return low; }
  uint32_t at=first(t,nums!=EXR_PDF_NONE ? nums : kids);
  while(at!=EXR_PDF_NONE && t->status==EXR_OK) {
    size_t index;
    if(nums!=EXR_PDF_NONE) {
      index=key(t,at);
      at=next(t,at);
      range(t,index,resolve(t,at));
    } else index=visit(t,resolve(t,at),depth+1);
    if(low==SIZE_MAX) low=index;
    at=next(t,at);
  }
  if(t->status==EXR_OK && limits!=EXR_PDF_NONE) {
    uint32_t a=first(t,limits),b=next(t,a);
    if(key(t,a)!=low || key(t,b)!=t->key || next(t,b)!=EXR_PDF_NONE) fail(t,EXR_FORMAT);
  }
  return low;
}
exr_status exr_pdf_page_labels(exr_pdf_file *file,exr_fixed_page *pages,size_t count,size_t title_size,
  const exr_control *control,exr_error *error) {
  label_tree t={.file=file,.pages=pages,.count=count,.key=SIZE_MAX,.control=control,.error=error};
  uint32_t root=get(&t,exr_pdf_root(file),"PageLabels");
  if(root==EXR_PDF_NONE) return t.status;
  /* Reserve the directory's generated IDs ("page-10000" at most) and title. */
  if(title_size>65536 || count>10000) return exr_fail(error,EXR_LIMIT,"PDF directory exceeds limit");
  t.remaining=8u*1024*1024-title_size-1-count*11;
  visit(&t,root,0);
  if(t.status==EXR_OK) emit_range(&t,count);
  free(t.prefix);
  return t.status;
}
