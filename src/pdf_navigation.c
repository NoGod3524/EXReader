/* SPDX-License-Identifier: MIT */
#include "pdf_internal.h"
#include <stdio.h>

/* Inherited languages and replacement text borrow from the snapshot.
   Reallocating entries cannot move the strings they reference. */
typedef struct {
  exr_pdf_tag_info info;
  char *mapped,*local_language;
} tag_entry;

struct exr_pdf_navigation_snapshot {
  exr_pdf_navigation_item *items;
  size_t count;
  exr_pdf_mcid_ref *refs;
  size_t ref_count;
  exr_pdf_destination *destinations;
  size_t destination_capacity;
  tag_entry *tags;
  size_t tag_capacity;
  char *language;
};

/* Resolution can relocate the value arena. Retain only IDs across calls. */
typedef struct { uint32_t object; size_t page; } page_entry;
typedef struct {
  exr_pdf_file *file;
  exr_pdf_navigation_snapshot *snapshot;
  const exr_control *control;
  const exr_pdf_page_info *pages;
  size_t count,steps,used,bytes;
  exr_pdf_navigation_item *items;
  page_entry *index;
  exr_pdf_mcid_ref *refs;
  size_t ref_count,ref_capacity;
  uint32_t path[64],role_map;
  int extended;
  exr_status status;
  exr_error *error;
} navigation;

static uint32_t resolve_id(navigation *n,uint32_t id) {
  uint32_t result=EXR_PDF_NONE;
  if(n->status==EXR_OK && ++n->steps>262144) n->status=exr_fail(n->error,EXR_LIMIT,"PDF navigation step limit");
  if(n->status==EXR_OK && n->control && !(n->steps&63)) n->status=exr_control_cancel(n->control,n->error);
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
/* The page index remains useful even if a viewer cannot apply the view.
   Consume only the view operands in the snapshot path. Keep the original
   array cell ID to find the next sibling after resolving an indirect value. */
static void destination_view(navigation *n,uint32_t at,size_t page,size_t index) {
  static const struct {
    const char *name;
    exr_pdf_destination_mode mode;
    unsigned fields[4];
  } views[]={
    {"XYZ",EXR_PDF_DEST_XYZ,{EXR_PDF_DEST_LEFT,EXR_PDF_DEST_TOP,EXR_PDF_DEST_ZOOM}},
    {"Fit",EXR_PDF_DEST_FIT,{0}},
    {"FitH",EXR_PDF_DEST_FIT_H,{EXR_PDF_DEST_TOP}},
    {"FitV",EXR_PDF_DEST_FIT_V,{EXR_PDF_DEST_LEFT}},
    {"FitR",EXR_PDF_DEST_FIT_R,{EXR_PDF_DEST_LEFT,EXR_PDF_DEST_BOTTOM,EXR_PDF_DEST_RIGHT,EXR_PDF_DEST_TOP}},
    {"FitB",EXR_PDF_DEST_FIT_B,{0}},
    {"FitBH",EXR_PDF_DEST_FIT_BH,{EXR_PDF_DEST_TOP}},
    {"FitBV",EXR_PDF_DEST_FIT_BV,{EXR_PDF_DEST_LEFT}}
  };
  uint32_t mode=resolve_id(n,at);
  size_t i=0;
  while(i<sizeof(views)/sizeof(*views) && !exr_pdf_name_is(n->file,mode,views[i].name)) i++;
  if(i==sizeof(views)/sizeof(*views)) return;
  exr_pdf_destination dest={.page=page,.mode=views[i].mode};
  unsigned k=0;
  for(at=next_id(n,at);at!=EXR_PDF_NONE;at=next_id(n,at)) {
    if(k>=4 || !views[i].fields[k]) return;
    unsigned field=views[i].fields[k++];
    const exr_pdf_value *v=exr_pdf_value_at(n->file,resolve_id(n,at));
    if(!v) return;
    if(v->kind==EXR_PDF_NULL) continue;
    if(v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL) return;
    double value=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
    if(!isfinite(value) || (field==EXR_PDF_DEST_ZOOM && value<0)) return;
    dest.present|=field;
    if(field==EXR_PDF_DEST_LEFT) dest.left=value;
    else if(field==EXR_PDF_DEST_TOP) dest.top=value;
    else if(field==EXR_PDF_DEST_RIGHT) dest.right=value;
    else if(field==EXR_PDF_DEST_BOTTOM) dest.bottom=value;
    else dest.zoom=value;
  }
  if(dest.mode==EXR_PDF_DEST_FIT_R &&
     dest.present!=(EXR_PDF_DEST_LEFT|EXR_PDF_DEST_BOTTOM|EXR_PDF_DEST_RIGHT|EXR_PDF_DEST_TOP)) return;
  exr_pdf_navigation_snapshot *s=n->snapshot;
  if(index>=s->destination_capacity) {
    /* The walk bounds index below 4096. A zero mode marks a gap. */
    size_t capacity=16;
    while(capacity<=index) capacity*=2;
    exr_pdf_destination *p=realloc(s->destinations,capacity*sizeof(*p));
    if(!p) { n->status=exr_fail(n->error,EXR_MEMORY,"PDF destination allocation failed"); return; }
    memset(p+s->destination_capacity,0,(capacity-s->destination_capacity)*sizeof(*p));
    s->destinations=p; s->destination_capacity=capacity;
  }
  s->destinations[index]=dest;
}
static size_t destination(navigation *n,uint32_t id,size_t index) {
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
  uint32_t at=first(n,d);
  size_t page=page_number(n,resolve_id(n,at));
  if(n->snapshot && page!=SIZE_MAX) destination_view(n,next_id(n,at),page,index);
  return page;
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
    size_t page=destination(&n,id,SIZE_MAX);
    if(page!=SIZE_MAX) {
      char text[32]; int len=snprintf(text,sizeof(text),"%zu",page);
      *target=exr_copy(text,(size_t)len);
      if(!*target) n.status=exr_fail(error,EXR_MEMORY,"PDF link allocation failed");
    }
  }
  *steps=n.steps;
  return n.status;
}
static char *count_text(navigation *n,char *text) {
  if(text) {
    n->bytes+=strlen(text)+1;
    if(n->bytes>8*1024*1024) n->status=exr_fail(n->error,EXR_LIMIT,"PDF navigation text budget");
  }
  return text;
}
static char *label(navigation *n,uint32_t id) {
  char *text=NULL;
  const exr_pdf_value *v=exr_pdf_value_at(n->file,id);
  if(v && v->kind==EXR_PDF_STRING && n->status==EXR_OK)
    n->status=exr_pdf_metadata_string(n->file,id,&text,n->error);
  return count_text(n,text);
}
/* Each key resolves to the same value ID on every visit. Keep IDs for cycle
   detection and copy the decoded name before resolving the next link. */
static char *mapped_role(navigation *n,uint32_t role,const char *original) {
  uint32_t seen[64];
  size_t depth=0;
  while(n->status==EXR_OK) {
    const exr_pdf_value *v=exr_pdf_value_at(n->file,role);
    if(!v || v->kind!=EXR_PDF_NAME) return NULL;
    char key[128];
    size_t len=0;
    const unsigned char *name=exr_pdf_bytes(n->file,role,&len);
    if(!name || !len || len>=sizeof(key) || memchr(name,0,len)) return NULL;
    memcpy(key,name,len); key[len]=0;
    uint32_t next=get(n,n->role_map,key);
    if(next==EXR_PDF_NONE) {
      if(n->status!=EXR_OK || !strcmp(key,original)) return NULL;
      uint32_t cp;
      for(size_t at=0;at<len;) if(!exr_next(key,len,&at,&cp) || cp<32 || cp==127) return NULL;
      char *text=exr_copy(key,len);
      if(!text) n->status=exr_fail(n->error,EXR_MEMORY,"PDF structure role allocation failed");
      return count_text(n,text);
    }
    for(size_t i=0;i<depth;i++) if(seen[i]==next) return NULL;
    if(depth==64) { n->status=exr_fail(n->error,EXR_LIMIT,"PDF role mapping depth"); return NULL; }
    seen[depth++]=next;
    role=next;
  }
  return NULL;
}
static void read_tag(navigation *n,uint32_t id,uint32_t role,size_t index) {
  exr_pdf_navigation_snapshot *s=n->snapshot;
  if(!s->tag_capacity) {
    s->language=label(n,get(n,exr_pdf_root(n->file),"Lang"));
    if(n->status!=EXR_OK) return;
  }
  if(index>=s->tag_capacity) {
    size_t capacity=16;
    while(capacity<=index) capacity*=2;
    tag_entry *p=realloc(s->tags,capacity*sizeof(*p));
    if(!p) { n->status=exr_fail(n->error,EXR_MEMORY,"PDF structure allocation failed"); return; }
    memset(p+s->tag_capacity,0,(capacity-s->tag_capacity)*sizeof(*p));
    s->tags=p; s->tag_capacity=capacity;
  }
  const exr_pdf_navigation_item *item=&n->items[index];
  tag_entry *entry=&s->tags[index];
  exr_pdf_tag_info *info=&entry->info;
  entry->mapped=mapped_role(n,role,item->role);
  info->mapped_role=entry->mapped ? entry->mapped : (*item->role ? item->role : NULL);
  entry->local_language=label(n,get(n,id,"Lang"));
  info->language=entry->local_language;
  if(!info->language) info->language=item->parent==SIZE_MAX ? s->language : s->tags[item->parent].info.language;
  info->actual_text=label(n,get(n,id,"ActualText"));
  info->replacement_text=info->actual_text ? info->actual_text : item->alt;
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
      if(n->snapshot && n->status==EXR_OK) read_tag(n,id,role,index);
    } else item->page=destination(n,id,index);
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
  exr_pdf_mcid_ref **refs,size_t *ref_count,exr_pdf_navigation_snapshot *snapshot,exr_error *error) {
  navigation n={.error=error,.extended=refs!=NULL,.snapshot=snapshot,.control=control};
  exr_pdf_page_info *pages=NULL;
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
      for(size_t i=0;i<n.count;i++) {
        if(control && !(i&1023) && (n.status=exr_control_cancel(control,error))!=EXR_OK) break;
        n.index[i]=(page_entry){pages[i].object,i};
      }
      if(n.status==EXR_OK) qsort(n.index,n.count,sizeof(*n.index),compare_page);
    }
  }
  if(n.status==EXR_OK) {
    uint32_t root=exr_pdf_root(n.file);
    walk(&n,get(&n,get(&n,root,"Outlines"),"First"),SIZE_MAX,SIZE_MAX,0,0);
    uint32_t tree=get(&n,root,"StructTreeRoot");
    if(snapshot) {
      n.role_map=get(&n,tree,"RoleMap");
      const exr_pdf_value *map=exr_pdf_value_at(n.file,n.role_map);
      if(!map || map->kind!=EXR_PDF_DICT) n.role_map=EXR_PDF_NONE;
    }
    walk(&n,get(&n,tree,"K"),SIZE_MAX,SIZE_MAX,0,1);
  }
  if(n.status==EXR_OK && control) n.status=exr_control_cancel(control,error);
  /* A snapshot owns even partially collected items during error cleanup.
     Legacy output pairs stay empty on failure. */
  if((n.status==EXR_OK || snapshot) && n.used) { *out=n.items; *count=n.used; }
  else exr_pdf_navigation_free(n.items,n.used);
  if((n.status==EXR_OK || snapshot) && refs) { *refs=n.refs; *ref_count=n.ref_count; }
  else free(n.refs);
  free(n.index); free(pages); exr_pdf_snapshot_end(document,n.file,n.status);
  return n.status;
}
exr_status exr_pdf_navigation_read(const void *data,size_t size,exr_pdf_navigation_item **out,size_t *count,exr_error *error) {
  return navigation_read(NULL,NULL,data,size,out,count,NULL,NULL,NULL,error);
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
  return navigation_read(document,control,data,size,out,count,refs,ref_count,NULL,error);
}
exr_status exr_pdf_navigation_read_ex(const void *data,size_t size,exr_pdf_navigation_item **out,size_t *count,
  exr_pdf_mcid_ref **refs,size_t *ref_count,exr_error *error) {
  return navigation_ex(NULL,NULL,data,size,out,count,refs,ref_count,error);
}
exr_status exr_pdf_document_navigation(exr_fixed_document *document,const exr_control *control,
  exr_pdf_navigation_item **out,size_t *count,exr_pdf_mcid_ref **refs,size_t *ref_count,exr_error *error) {
  return navigation_ex(document,control,NULL,0,out,count,refs,ref_count,error);
}
void exr_pdf_navigation_snapshot_free(exr_pdf_navigation_snapshot *snapshot) {
  if(!snapshot) return;
  for(size_t i=0;i<snapshot->tag_capacity;i++) {
    free(snapshot->tags[i].mapped);
    free(snapshot->tags[i].local_language);
    free((void *)snapshot->tags[i].info.actual_text);
  }
  free(snapshot->tags);
  free(snapshot->language);
  exr_pdf_navigation_free(snapshot->items,snapshot->count);
  free(snapshot->refs);
  free(snapshot->destinations);
  free(snapshot);
}
static exr_status snapshot_read(exr_fixed_document *document,const exr_control *control,
  const void *data,size_t size,exr_pdf_navigation_snapshot **out,exr_error *error) {
  if(!out) return exr_fail(error,EXR_ARGUMENT,"Missing PDF navigation snapshot output");
  *out=NULL;
  if(!document && !data) return exr_fail(error,EXR_ARGUMENT,"Missing PDF navigation input");
  exr_pdf_navigation_snapshot *snapshot=calloc(1,sizeof(*snapshot));
  if(!snapshot) return exr_fail(error,EXR_MEMORY,"PDF navigation snapshot allocation failed");
  exr_status status=navigation_read(document,control,data,size,&snapshot->items,&snapshot->count,
    &snapshot->refs,&snapshot->ref_count,snapshot,error);
  if(status==EXR_OK) *out=snapshot;
  else exr_pdf_navigation_snapshot_free(snapshot);
  return status;
}
exr_status exr_pdf_navigation_snapshot_read(const void *data,size_t size,exr_pdf_navigation_snapshot **out,exr_error *error) {
  return snapshot_read(NULL,NULL,data,size,out,error);
}
exr_status exr_pdf_document_navigation_snapshot(exr_fixed_document *document,const exr_control *control,
  exr_pdf_navigation_snapshot **out,exr_error *error) {
  return snapshot_read(document,control,NULL,0,out,error);
}
const exr_pdf_navigation_item *exr_pdf_navigation_items(const exr_pdf_navigation_snapshot *snapshot,size_t *count) {
  if(count) *count=snapshot ? snapshot->count : 0;
  return snapshot ? snapshot->items : NULL;
}
const exr_pdf_mcid_ref *exr_pdf_navigation_mcids(const exr_pdf_navigation_snapshot *snapshot,size_t *count) {
  if(count) *count=snapshot ? snapshot->ref_count : 0;
  return snapshot ? snapshot->refs : NULL;
}
const exr_pdf_destination *exr_pdf_navigation_destination(const exr_pdf_navigation_snapshot *snapshot,size_t index) {
  if(!snapshot || index>=snapshot->count || index>=snapshot->destination_capacity ||
     !snapshot->destinations[index].mode) return NULL;
  return snapshot->destinations+index;
}
const exr_pdf_tag_info *exr_pdf_navigation_tag(const exr_pdf_navigation_snapshot *snapshot,size_t index) {
  if(!snapshot || index>=snapshot->count || !snapshot->items[index].tagged) return NULL;
  return &snapshot->tags[index].info;
}
