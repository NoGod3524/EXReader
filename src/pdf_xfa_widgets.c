/* SPDX-License-Identifier: MIT */
/* A hybrid document already provides the final positions of its interactive
   controls. Pair them with template fields only by a unique, exact full
   SOM path. Ambiguous matches keep the template geometry. */
#include "pdf_form_internal.h"

typedef struct {
  char *name;
  size_t page;
  double box[4];
} widget;
typedef struct {
  exr_pdf_file *file;
  exr_error *error;
  exr_status status;
  widget *items;
  size_t count,capacity,steps,bytes;
} widgets;
typedef struct {
  const char *key;
  exr_pdf_xfa_field *field;
  widget *control;
} match;
static uint32_t resolve(widgets *w,uint32_t raw) {
  uint32_t id=EXR_PDF_NONE;
  if(w->status==EXR_OK) {
    if(++w->steps>1048576) w->status=exr_fail(w->error,EXR_LIMIT,"XFA widget traversal limit");
    else w->status=exr_pdf_resolve(w->file,raw,&id,w->error);
  }
  return id;
}
static uint32_t member(widgets *w,uint32_t id,const char *key) {
  return resolve(w,exr_pdf_get(w->file,id,key));
}
static uint32_t first(widgets *w,uint32_t id) {
  const exr_pdf_value *v=exr_pdf_value_at(w->file,id);
  return v && v->kind==EXR_PDF_ARRAY ? v->first : EXR_PDF_NONE;
}
static char *qualified(widgets *w,uint32_t id) {
  char key[4097];size_t at=sizeof(key)-1;
  key[at]=0;
  for(unsigned depth=0;id!=EXR_PDF_NONE && w->status==EXR_OK;depth++) {
    if(depth>=64) { w->status=exr_fail(w->error,EXR_LIMIT,"XFA widget hierarchy limit");return NULL; }
    char *name=NULL;
    w->status=exr_pdf_metadata_string(w->file,exr_pdf_get(w->file,id,"T"),&name,w->error);
    if(w->status!=EXR_OK) { free(name);return NULL; }
    if(name && *name) {
      size_t n=strlen(name);
      if(at<sizeof(key)-1 && at) key[--at]='.';
      if(n>at) { free(name);return NULL; }
      at-=n;memcpy(key+at,name,n);
    }
    free(name);
    id=member(w,id,"Parent");
  }
  if(w->status!=EXR_OK || !key[at]) return NULL;
  size_t len=sizeof(key)-at;
  if(len>8u*1024*1024-w->bytes) { w->status=exr_fail(w->error,EXR_LIMIT,"XFA widget name limit");return NULL; }
  w->bytes+=len;
  char *result=exr_copy(key+at,len-1);
  if(!result) w->status=exr_fail(w->error,EXR_MEMORY,"XFA widget name allocation failed");
  return result;
}
static void collect(widgets *w,uint32_t id,size_t index,const exr_pdf_page_info *p) {
  if(!exr_pdf_name_is(w->file,member(w,id,"Subtype"),"Widget")) return;
  uint32_t rect=member(w,id,"Rect");
  double v[4];
  unsigned n=0;
  for(uint32_t i=first(w,rect);i!=EXR_PDF_NONE;) {
    uint32_t next=exr_pdf_value_at(w->file,i)->next;
    const exr_pdf_value *number=exr_pdf_value_at(w->file,resolve(w,i));
    if(!number || n==4 || (number->kind!=EXR_PDF_REAL && number->kind!=EXR_PDF_INT)) return;
    v[n]=number->kind==EXR_PDF_REAL ? number->u.number : (double)number->u.integer;
    if(!isfinite(v[n]) || fabs(v[n])>1e7) return;
    n++;i=next;
  }
  if(n!=4 || v[0]>=v[2] || v[1]>=v[3]) return;
  if(w->count==16384) { w->status=exr_fail(w->error,EXR_LIMIT,"XFA widget count limit");return; }
  if(!exr_grow((void **)&w->items,&w->capacity,w->count+1,sizeof(*w->items))) {
    w->status=exr_fail(w->error,EXR_MEMORY,"XFA widget allocation failed");return;
  }
  char *name=qualified(w,id);
  if(!name) return;
  widget *item=w->items+w->count++;
  *item=(widget){.name=name,.page=index};
  double left=v[0]-p->crop[0],top=p->crop[3]-v[3],right=p->crop[2]-v[2],bottom=v[1]-p->crop[1];
  double width=v[2]-v[0],height=v[3]-v[1],unit=p->user_unit;
  unsigned rot=p->rotation;
  item->box[0]=unit*(rot==90 ? bottom : rot==180 ? right : rot==270 ? top : left);
  item->box[1]=unit*(rot==90 ? left : rot==180 ? bottom : rot==270 ? right : top);
  item->box[2]=unit*(rot%180 ? height : width);
  item->box[3]=unit*(rot%180 ? width : height);
}
static int compare(const void *av,const void *bv) {
  return strcmp(((const match *)av)->key,((const match *)bv)->key);
}
static void align_fields(widgets *w,exr_pdf_xfa_field *fields,size_t count,match *list) {
  size_t size=0;
  for(size_t i=0;i<count;i++)
    list[size++]=(match){.key=fields[i].template_path,.field=fields+i};
  for(size_t i=0;i<w->count;i++)
    list[size++]=(match){.key=w->items[i].name,.control=w->items+i};
  qsort(list,size,sizeof(*list),compare);
  for(size_t i=0;i<size;) {
    size_t j=i+1;
    while(j<size && !compare(list+i,list+j)) j++;
    if(j-i==2) {
      exr_pdf_xfa_field *f=list[i].field ? list[i].field : list[i+1].field;
      widget *item=list[i].control ? list[i].control : list[i+1].control;
      if(f && item) {
        f->page=item->page;
        memcpy(f->bounds,item->box,sizeof(item->box));
        f->flags=(f->flags&~EXR_PDF_XFA_APPROXIMATE)|EXR_PDF_XFA_WIDGET;
      }
    }
    i=j;
  }
}
exr_status exr_pdf_xfa_widgets(exr_pdf_file *file,exr_pdf_xfa_field *fields,size_t count,
  const exr_control *control,exr_error *e) {
  widgets w={.file=file,.error=e};
  uint32_t catalog=exr_pdf_root(file);
  uint32_t dynamic=member(&w,catalog,"NeedsRendering");
  const exr_pdf_value *value=exr_pdf_value_at(file,dynamic);
  if(value && value->kind==EXR_PDF_BOOL && value->u.integer) return EXR_OK;
  uint32_t form=member(&w,catalog,"AcroForm");
  if(first(&w,member(&w,form,"Fields"))==EXR_PDF_NONE) return w.status;
  exr_pdf_page_info *pages=NULL;
  size_t n=0;
  w.status=exr_pdf_pages(file,&pages,&n,e);
  for(size_t page=0;page<n && !w.status;page++) {
    w.status=exr_control_cancel(control,e);
    uint32_t array=resolve(&w,pages[page].annotations);
    for(uint32_t at=first(&w,array);at!=EXR_PDF_NONE && !w.status;) {
      uint32_t next=exr_pdf_value_at(file,at)->next,id=resolve(&w,at);
      if(!w.status && id!=EXR_PDF_NONE) collect(&w,id,page,pages+page);
      at=next;
    }
  }
  free(pages);
  if(!w.status && w.count) {
    match *list=calloc(w.count+count,sizeof(*list));
    if(!list) w.status=exr_fail(e,EXR_MEMORY,"XFA widget index allocation failed");
    else {
      align_fields(&w,fields,count,list);
      free(list);
    }
  }
  for(size_t i=0;i<w.count;i++) free(w.items[i].name);
  free(w.items);
  return w.status;
}
