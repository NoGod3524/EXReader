/* SPDX-License-Identifier: MIT */
#include "pdf_internal.h"
#include <stdio.h>

/* Resolution can relocate the value arena. Retain only IDs across calls. */
typedef struct { uint32_t object; size_t page; } page_entry;
typedef struct {
  exr_pdf_file *file;
  const exr_pdf_page_info *pages;
  size_t count,steps,used,bytes;
  exr_pdf_navigation_item *items;
  page_entry *index;
  exr_pdf_mcid_ref *refs;
  size_t ref_count,ref_capacity;
  uint32_t path[64];
  int extended;
  exr_status status;
  exr_error *error;
} navigation;

static uint32_t resolve_id(navigation *n,uint32_t id) {
  uint32_t result=EXR_PDF_NONE;
  if(n->status==EXR_OK && ++n->steps>262144) n->status=exr_fail(n->error,EXR_LIMIT,"PDF navigation step limit");
  if(n->status==EXR_OK) n->status=exr_pdf_resolve(n->file,id,&result,n->error);
  return result;
}
static uint32_t get(navigation *n,uint32_t dict,const char *key) {
  if(dict==EXR_PDF_NONE || n->status!=EXR_OK) return EXR_PDF_NONE;
  return resolve_id(n,exr_pdf_get(n->file,dict,key));
}
static uint32_t next_id(navigation *n,uint32_t id) {
  const exr_pdf_value *v=exr_pdf_value_at(n->file,id);
  return v ? v->next : EXR_PDF_NONE;
}
static uint32_t first(navigation *n,uint32_t id) {
  const exr_pdf_value *v=exr_pdf_value_at(n->file,id);
  return v && v->kind==EXR_PDF_ARRAY ? v->first : EXR_PDF_NONE;
}
static int compare_page(const void *a,const void *b) {
  uint32_t x=((const page_entry *)a)->object,y=((const page_entry *)b)->object;
  return (x>y)-(x<y);
}
static size_t page_number(navigation *n,uint32_t id) {
  if(n->index && id!=EXR_PDF_NONE) {
    page_entry key={id,0};
    const page_entry *match=bsearch(&key,n->index,n->count,sizeof(key),compare_page);
    return match ? match->page : SIZE_MAX;
  }
  if(id!=EXR_PDF_NONE) for(size_t i=0;i<n->count;i++) {
    if(++n->steps>262144) { n->status=exr_fail(n->error,EXR_LIMIT,"PDF destination lookup limit"); break; }
    if(n->pages[i].object==id) return i;
  }
  return SIZE_MAX;
}
static uint32_t named(navigation *n,uint32_t tree,const char *name,unsigned depth) {
  uint32_t at;
  if(tree==EXR_PDF_NONE || n->status!=EXR_OK) return EXR_PDF_NONE;
  if(depth>=32) { n->status=exr_fail(n->error,EXR_LIMIT,"PDF destination tree depth"); return EXR_PDF_NONE; }
  at=first(n,get(n,tree,"Names"));
  while(at!=EXR_PDF_NONE && n->status==EXR_OK) {
    uint32_t value=next_id(n,at),key=resolve_id(n,at);
    size_t length=0;
    const unsigned char *s=exr_pdf_bytes(n->file,key,&length);
    if(s && strlen(name)==length && !memcmp(s,name,length)) return resolve_id(n,value);
    at=next_id(n,value);
  }
  for(at=first(n,get(n,tree,"Kids"));at!=EXR_PDF_NONE && n->status==EXR_OK;at=next_id(n,at)) {
    uint32_t result=named(n,resolve_id(n,at),name,depth+1);
    if(result!=EXR_PDF_NONE) return result;
  }
  return EXR_PDF_NONE;
}
static size_t destination(navigation *n,uint32_t id) {
  uint32_t d=get(n,id,"Dest");
  if(d==EXR_PDF_NONE) {
    uint32_t a=get(n,id,"A");
    if(!exr_pdf_name_is(n->file,get(n,a,"S"),"GoTo")) return SIZE_MAX;
    d=get(n,a,"D");
  }
  const exr_pdf_value *v=exr_pdf_value_at(n->file,d);
  if(v && (v->kind==EXR_PDF_STRING || v->kind==EXR_PDF_NAME)) {
    char name[1025]; size_t len=0;
    const unsigned char *s=exr_pdf_bytes(n->file,d,&len);
    uint32_t root=exr_pdf_root(n->file);
    if(!s || !len || len>=sizeof(name) || memchr(s,0,len)) return SIZE_MAX;
    memcpy(name,s,len); name[len]=0;
    d=get(n,get(n,root,"Dests"),name);
    if(d==EXR_PDF_NONE) d=named(n,get(n,get(n,root,"Names"),"Dests"),name,0);
    v=exr_pdf_value_at(n->file,d);
  }
  if(v && v->kind==EXR_PDF_DICT) d=get(n,d,"D");
  return page_number(n,resolve_id(n,first(n,d)));
}
static int safe_uri(const char *uri) {
  static const char *const schemes[]={"https://","http://","mailto:"};
  for(const unsigned char *p=(const unsigned char *)uri;*p;p++)
    if(*p<=32 || *p==127 || *p=='\\') return 0;
  for(unsigned k=0;k<3;k++) {
    size_t i=0;
    while(schemes[k][i] && uri[i]) {
      char c=uri[i];
      if(c>='A' && c<='Z') c=(char)(c+32);
      if(c!=schemes[k][i]) break;
      i++;
    }
    if(!schemes[k][i] && uri[i]) return 1;
  }
  return 0;
}
exr_status exr_pdf_link_target(exr_pdf_file *file,uint32_t id,const exr_pdf_page_info *pages,size_t count,
  size_t *steps,char **target,int *external,exr_error *error) {
  navigation n={.file=file,.pages=pages,.count=count,.error=error,.steps=*steps};
  uint32_t a=get(&n,id,"A");
  *target=NULL; *external=0;
  if(exr_pdf_name_is(file,get(&n,a,"S"),"URI") && exr_pdf_get(file,id,"Dest")==EXR_PDF_NONE) {
    uint32_t uri=get(&n,a,"URI");
    const exr_pdf_value *v=exr_pdf_value_at(file,uri);
    if(n.status==EXR_OK && v && v->kind==EXR_PDF_STRING) n.status=exr_pdf_metadata_string(file,uri,target,error);
    if(*target && !safe_uri(*target)) { free(*target); *target=NULL; }
    *external=1;
  } else {
    size_t page=destination(&n,id);
    if(page!=SIZE_MAX) {
      char text[32]; int len=snprintf(text,sizeof(text),"%zu",page);
      *target=exr_copy(text,(size_t)len);
      if(!*target) n.status=exr_fail(error,EXR_MEMORY,"PDF link allocation failed");
    }
  }
  *steps=n.steps;
  return n.status;
}
static char *label(navigation *n,uint32_t id) {
  char *text=NULL;
  const exr_pdf_value *v=exr_pdf_value_at(n->file,id);
  if(v && v->kind==EXR_PDF_STRING && n->status==EXR_OK)
    n->status=exr_pdf_metadata_string(n->file,id,&text,n->error);
  if(text) {
    n->bytes+=strlen(text)+1;
    if(n->bytes>8*1024*1024) n->status=exr_fail(n->error,EXR_LIMIT,"PDF navigation text budget");
  }
  return text;
}
static void add_ref(navigation *n,size_t parent,size_t page,uint32_t id,uint32_t stream) {
  const exr_pdf_value *v=exr_pdf_value_at(n->file,id);
  if(n->status!=EXR_OK || parent==SIZE_MAX || !v || v->kind!=EXR_PDF_INT ||
     v->u.integer<0 || v->u.integer>UINT32_MAX) return;
  if(n->ref_count==65536) { n->status=exr_fail(n->error,EXR_LIMIT,"PDF structure MCID limit"); return; }
  if(n->ref_count==n->ref_capacity) {
    size_t capacity=n->ref_capacity ? 2*n->ref_capacity : 32;
    exr_pdf_mcid_ref *refs=realloc(n->refs,capacity*sizeof(*refs));
    if(!refs) { n->status=exr_fail(n->error,EXR_MEMORY,"PDF structure MCID allocation failed"); return; }
    n->refs=refs; n->ref_capacity=capacity;
  }
  n->refs[n->ref_count++]=(exr_pdf_mcid_ref){parent,page,(uint32_t)v->u.integer,stream};
}
static size_t tag_page(navigation *n,uint32_t id,size_t inherited) {
  uint32_t pg=get(n,id,"Pg");
  const exr_pdf_value *v=exr_pdf_value_at(n->file,pg);
  return v && v->kind!=EXR_PDF_NULL ? page_number(n,pg) : inherited;
}
/* A content item belongs to its parent; it does not introduce another
   structure element. /Pg on an MCR overrides the inherited page locally. */
static int content_item(navigation *n,uint32_t id,size_t parent,size_t page) {
  uint32_t type=get(n,id,"Type"),stream=0;
  if(exr_pdf_name_is(n->file,type,"OBJR")) return 1;
  if(!exr_pdf_name_is(n->file,type,"MCR") && exr_pdf_get(n->file,id,"MCID")==EXR_PDF_NONE) return 0;
  page=tag_page(n,id,page);
  uint32_t raw=exr_pdf_get(n->file,id,"Stm");
  const exr_pdf_value *v=exr_pdf_value_at(n->file,raw);
  if(v && v->kind!=EXR_PDF_NULL) {
    if(v->kind!=EXR_PDF_REF) return 1;
    uint32_t object=v->u.ref.object;
    v=exr_pdf_value_at(n->file,resolve_id(n,raw));
    if(!v || (v->kind!=EXR_PDF_STREAM && v->kind!=EXR_PDF_NULL)) return 1;
    if(v->kind==EXR_PDF_STREAM) stream=object;
  }
  add_ref(n,parent,page,get(n,id,"MCID"),stream);
  return 1;
}
static void walk(navigation *n,uint32_t id,size_t parent,size_t page,unsigned depth,int tags) {
  if(depth>=64 && id!=EXR_PDF_NONE) { n->status=exr_fail(n->error,EXR_LIMIT,"PDF navigation depth"); return; }
  while(id!=EXR_PDF_NONE && n->status==EXR_OK) {
    const exr_pdf_value *v=exr_pdf_value_at(n->file,id);
    if(!v) return;
    if(tags && v->kind==EXR_PDF_INT) {
      if(n->extended) add_ref(n,parent,page,id,0);
      return;
    }
    for(unsigned i=0;i<depth;i++) if(n->path[i]==id) {
      n->status=exr_fail(n->error,EXR_LIMIT,"Cyclic PDF navigation tree"); return;
    }
    n->path[depth]=id;
    if(tags && v->kind==EXR_PDF_ARRAY) {
      for(uint32_t at=v->first;at!=EXR_PDF_NONE && n->status==EXR_OK;at=next_id(n,at))
        walk(n,resolve_id(n,at),parent,page,depth+1,1);
      return;
    }
    if(v->kind!=EXR_PDF_DICT) return;
    if(tags && n->extended && content_item(n,id,parent,page)) return;
    if(n->used>=4096) { n->status=exr_fail(n->error,EXR_LIMIT,"PDF navigation entry limit"); return; }
    size_t index=n->used++;
    exr_pdf_navigation_item *item=&n->items[index];
    item->parent=parent; item->page=page; item->tagged=tags;
    item->title=label(n,get(n,id,tags ? "T" : "Title"));
    if(tags) {
      item->page=tag_page(n,id,page);
      uint32_t role=get(n,id,"S");
      if(exr_pdf_value_at(n->file,role) && exr_pdf_value_at(n->file,role)->kind==EXR_PDF_NAME) {
        size_t len=0; const unsigned char *s=exr_pdf_bytes(n->file,role,&len);
        if(s && len<sizeof(item->role)) for(size_t k=0;k<len && s[k]>=33 && s[k]<=126;k++) item->role[k]=(char)s[k];
      }
      item->alt=label(n,get(n,id,"Alt"));
    } else item->page=destination(n,id);
    walk(n,get(n,id,tags ? "K" : "First"),index,item->page,depth+1,tags);
    if(tags) return;
    id=get(n,id,"Next");
  }
}
void exr_pdf_navigation_free(exr_pdf_navigation_item *items,size_t count) {
  if(items) for(size_t i=0;i<count;i++) { free((void *)items[i].title); free((void *)items[i].alt); }
  free(items);
}
static exr_status navigation_read(exr_fixed_document *document,const exr_control *control,
  const void *data,size_t size,exr_pdf_navigation_item **out,size_t *count,
  exr_pdf_mcid_ref **refs,size_t *ref_count,exr_error *error) {
  navigation n={.error=error,.extended=refs!=NULL}; exr_pdf_page_info *pages=NULL;
  if(out) *out=NULL;
  if(count) *count=0;
  if(!out || !count) return exr_fail(error,EXR_ARGUMENT,"Missing navigation output");
  n.status=document ? exr_pdf_snapshot_begin(document,control,&n.file,error) : exr_pdf_open(data,size,&n.file,error);
  if(n.status==EXR_OK) n.status=exr_pdf_pages(n.file,&pages,&n.count,error);
  n.pages=pages;
  if(n.status==EXR_OK) {
    n.items=calloc(4096,sizeof(*n.items));
    if(!n.items) n.status=exr_fail(error,EXR_MEMORY,"PDF navigation allocation failed");
  }
  if(n.status==EXR_OK && n.extended && n.count) {
    /* A structure can reference the same late page thousands of times. */
    n.index=malloc(n.count*sizeof(*n.index));
    if(!n.index) n.status=exr_fail(error,EXR_MEMORY,"PDF navigation page index allocation failed");
    else {
      for(size_t i=0;i<n.count;i++) n.index[i]=(page_entry){pages[i].object,i};
      qsort(n.index,n.count,sizeof(*n.index),compare_page);
    }
  }
  if(n.status==EXR_OK) {
    uint32_t root=exr_pdf_root(n.file);
    walk(&n,get(&n,get(&n,root,"Outlines"),"First"),SIZE_MAX,SIZE_MAX,0,0);
    walk(&n,get(&n,get(&n,root,"StructTreeRoot"),"K"),SIZE_MAX,SIZE_MAX,0,1);
  }
  if(n.status==EXR_OK && n.used) { *out=n.items; *count=n.used; }
  else exr_pdf_navigation_free(n.items,n.used);
  if(n.status==EXR_OK && refs) { *refs=n.refs; *ref_count=n.ref_count; }
  else free(n.refs);
  free(n.index); free(pages); exr_pdf_snapshot_end(document,n.file,n.status);
  return n.status;
}
exr_status exr_pdf_navigation_read(const void *data,size_t size,exr_pdf_navigation_item **out,size_t *count,exr_error *error) {
  return navigation_read(NULL,NULL,data,size,out,count,NULL,NULL,error);
}
static exr_status navigation_ex(exr_fixed_document *document,const exr_control *control,
  const void *data,size_t size,exr_pdf_navigation_item **out,size_t *count,
  exr_pdf_mcid_ref **refs,size_t *ref_count,exr_error *error) {
  if(refs) *refs=NULL;
  if(ref_count) *ref_count=0;
  if(!refs || !ref_count) {
    if(out) *out=NULL;
    if(count) *count=0;
    return exr_fail(error,EXR_ARGUMENT,"Missing navigation MCID output");
  }
  return navigation_read(document,control,data,size,out,count,refs,ref_count,error);
}
exr_status exr_pdf_navigation_read_ex(const void *data,size_t size,exr_pdf_navigation_item **out,size_t *count,
  exr_pdf_mcid_ref **refs,size_t *ref_count,exr_error *error) {
  return navigation_ex(NULL,NULL,data,size,out,count,refs,ref_count,error);
}
exr_status exr_pdf_document_navigation(exr_fixed_document *document,const exr_control *control,
  exr_pdf_navigation_item **out,size_t *count,exr_pdf_mcid_ref **refs,size_t *ref_count,exr_error *error) {
  return navigation_ex(document,control,NULL,0,out,count,refs,ref_count,error);
}
