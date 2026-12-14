/* SPDX-License-Identifier: MIT */
#include "pdf_internal.h"
#include "pdf_crypto.h"

/* Both snapshots borrow the input and retain only IDs across lazy resolution.
   In particular, neither value pointers nor string bytes survive a resolve. */
enum { MAX_DEPTH=64,MAX_ENTRIES=4096,MAX_TEXT=8*1024*1024,MAX_STEPS=262144 };
typedef struct {
  exr_pdf_file *file;
  exr_error *error;
  exr_status status;
  size_t steps,bytes;
  uint32_t path[MAX_DEPTH];
} reader;

static void fail(reader *r,exr_status code,const char *message) {
  if(r->status==EXR_OK) r->status=exr_fail(r->error,code,"%s",message);
}
static int kind(reader *r,uint32_t id,exr_pdf_kind type) {
  const exr_pdf_value *v=exr_pdf_value_at(r->file,id);
  return v && v->kind==type;
}
static uint32_t resolve(reader *r,uint32_t raw) {
  uint32_t id=EXR_PDF_NONE;
  if(r->status!=EXR_OK) return id;
  if(++r->steps>MAX_STEPS) { fail(r,EXR_LIMIT,"PDF snapshot traversal budget"); return id; }
  r->status=exr_pdf_resolve(r->file,raw,&id,r->error);
  /* Pure reference loops fail inside the object parser, before a tree
     walker can see the repeated array or dictionary. */
  if(r->status==EXR_FORMAT && !strncmp(r->error->message,"Cyclic PDF ",11))
    r->status=r->error->code=EXR_LIMIT;
  return kind(r,id,EXR_PDF_NULL) ? EXR_PDF_NONE : id;
}
static uint32_t get(reader *r,uint32_t dict,const char *key) {
  if(dict==EXR_PDF_NONE || r->status!=EXR_OK) return EXR_PDF_NONE;
  return resolve(r,exr_pdf_get(r->file,dict,key));
}
static uint32_t first(reader *r,uint32_t array) {
  const exr_pdf_value *v=exr_pdf_value_at(r->file,array);
  return v && v->kind==EXR_PDF_ARRAY ? v->first : EXR_PDF_NONE;
}
static uint32_t next(reader *r,uint32_t at) {
  const exr_pdf_value *v=exr_pdf_value_at(r->file,at);
  return v ? v->next : EXR_PDF_NONE;
}
static int enter(reader *r,uint32_t id,unsigned depth) {
  if(r->status!=EXR_OK || id==EXR_PDF_NONE) return 0;
  if(depth>=MAX_DEPTH) { fail(r,EXR_LIMIT,"PDF snapshot depth limit"); return 0; }
  for(unsigned i=0;i<depth;i++) if(r->path[i]==id) {
    fail(r,EXR_LIMIT,"Cyclic PDF snapshot tree"); return 0;
  }
  r->path[depth]=id;
  return 1;
}
static int charge(reader *r,size_t bytes) {
  if(bytes>MAX_TEXT-r->bytes) fail(r,EXR_LIMIT,"PDF snapshot text budget");
  if(r->status!=EXR_OK) return 0;
  r->bytes+=bytes;
  return 1;
}
static char *text(reader *r,uint32_t id) {
  char *s=NULL;
  if(r->status==EXR_OK && kind(r,id,EXR_PDF_STRING))
    r->status=exr_pdf_metadata_string(r->file,id,&s,r->error);
  if(s && !charge(r,strlen(s)+1)) { free(s); return NULL; }
  return s;
}
static char *name(reader *r,uint32_t id) {
  size_t n,at=0; uint32_t cp;
  if(r->status!=EXR_OK || !kind(r,id,EXR_PDF_NAME)) return NULL;
  const char *s=(const char *)exr_pdf_bytes(r->file,id,&n);
  if(n>65536) { fail(r,EXR_LIMIT,"PDF snapshot name exceeds 64 KiB"); return NULL; }
  if(!charge(r,n+1)) return NULL;
  while(at<n) if(!exr_next(s,n,&at,&cp) || !cp) {
    fail(r,EXR_ENCODING,"PDF snapshot name is not UTF-8"); return NULL;
  }
  char *copy=exr_copy(s,n);
  if(!copy) fail(r,EXR_MEMORY,"PDF snapshot name allocation failed");
  return copy;
}

/* Resolve membership by dictionary identity. /Order can omit groups,
   repeat references or use a different reference to the same dictionary. */
typedef exr_pdf_layer group;
typedef struct {
  group *groups;
  exr_pdf_ocg_item *items;
  size_t count,used,ordered,branches;
} layers;
static int compare_group(const void *a,const void *b) {
  uint32_t x=((const group *)a)->id,y=((const group *)b)->id;
  return (x>y)-(x<y);
}
static group *lookup(layers *l,uint32_t id) {
  group key={.id=id};
  return l->count ? bsearch(&key,l->groups,l->count,sizeof(key),compare_group) : NULL;
}
static void collect(reader *r,layers *l,uint32_t array,int visible) {
  size_t entries=0;
  for(uint32_t at=first(r,array);at!=EXR_PDF_NONE && r->status==EXR_OK;at=next(r,at)) {
    if(++entries>MAX_ENTRIES) { fail(r,EXR_LIMIT,"PDF OCG entry limit"); return; }
    uint32_t id=resolve(r,at),object=0,generation;
    if(id==array) { fail(r,EXR_LIMIT,"Cyclic PDF OCG list"); return; }
    if(!kind(r,id,EXR_PDF_DICT)) continue;
    if(kind(r,at,EXR_PDF_REF))
      r->status=exr_pdf_resolved_identity(r->file,at,id,&object,&generation,r->error);
    l->groups[l->count++]=(group){id,object,SIZE_MAX,visible,0,visible};
  }
  qsort(l->groups,l->count,sizeof(*l->groups),compare_group);
  size_t n=0;
  for(size_t i=0;i<l->count;i++)
    if(!n || l->groups[i].id!=l->groups[n-1].id) l->groups[n++]=l->groups[i];
  l->count=n;
}
static void configure(reader *r,layers *l,uint32_t array,int locked,int visible) {
  size_t entries=0;
  for(uint32_t at=first(r,array);at!=EXR_PDF_NONE && r->status==EXR_OK;at=next(r,at)) {
    if(++entries>MAX_ENTRIES) { fail(r,EXR_LIMIT,"PDF OCG configuration limit"); return; }
    uint32_t id=resolve(r,at);
    if(id==array) { fail(r,EXR_LIMIT,"Cyclic PDF OCG configuration"); return; }
    group *g=lookup(l,id);
    if(!g) continue;
    if(locked) g->locked=1;
    else g->visible=visible;
  }
}
/* Rendering does not need display names or the /Order tree. A lazy
   reader can be recreated after an error, so rebind by object number. */
exr_status exr_pdf_prepare_layers(exr_pdf_file *file,exr_pdf_layer_table *table,exr_error *error) {
  if(*exr_pdf_layer_slot(file)) return EXR_OK;
  exr_error local={0};reader r={.file=file,.error=error ? error : &local};layers l={0};
  uint32_t props=get(&r,exr_pdf_root(file),"OCProperties");
  if(r.status==EXR_OK && kind(&r,props,EXR_PDF_DICT)) {
    uint32_t array=get(&r,props,"OCGs"),config=get(&r,props,"D"),base=get(&r,config,"BaseState");
    l.groups=malloc(MAX_ENTRIES*sizeof(*l.groups));
    if(!l.groups) fail(&r,EXR_MEMORY,"PDF OCG index allocation failed");
    if(r.status==EXR_OK) collect(&r,&l,array,!exr_pdf_name_is(file,base,"OFF"));
    configure(&r,&l,get(&r,config,"ON"),0,1);
    configure(&r,&l,get(&r,config,"OFF"),0,0);
    configure(&r,&l,get(&r,config,"Locked"),1,0);
  }
  if(r.status!=EXR_OK) { free(l.groups);return r.status; }
  for(size_t i=0;i<l.count;i++) l.groups[i].initial=l.groups[i].visible;
  for(size_t i=0;i<table->count;i++) {
    const group *old=table->groups+i;
    if(!old->object || old->visible==old->initial) continue;
    for(size_t j=0;j<l.count;j++) if(l.groups[j].object==old->object && !l.groups[j].locked) {
      l.groups[j].visible=old->visible;break;
    }
  }
  free(table->groups);table->groups=l.groups;table->count=l.count;
  *exr_pdf_layer_slot(file)=table;
  return EXR_OK;
}
/* ISO 32000-1 Table 101. Resolve all sets containing the selected OCG
   before changing anything. A later locked peer or failed range read must
   leave the previous view intact, including overlapping radio sets. */
exr_status exr_pdf_show_group(exr_pdf_file *file,exr_pdf_layer_table *table,group *target,exr_error *e) {
  exr_error local={0};reader r={.file=file,.error=e ? e : &local};
  uint32_t props=get(&r,exr_pdf_root(file),"OCProperties");
  uint32_t sets=get(&r,get(&r,props,"D"),"RBGroups");
  if(r.status!=EXR_OK) return r.status;
  if(sets==EXR_PDF_NONE) { target->visible=1;return exr_fail(e,EXR_OK,""); }
  if(!kind(&r,sets,EXR_PDF_ARRAY)) return exr_fail(e,EXR_FORMAT,"Invalid PDF radio groups");
  layers l={.groups=table->groups,.count=table->count};
  unsigned char hide[MAX_ENTRIES]={0};
  uint16_t index[MAX_ENTRIES];
  for(uint32_t at=first(&r,sets);at!=EXR_PDF_NONE && r.status==EXR_OK;at=next(&r,at)) {
    uint32_t set=resolve(&r,at);
    unsigned n=0,found=0;
    if(r.status!=EXR_OK) break;
    if(set==sets || !kind(&r,set,EXR_PDF_ARRAY)) return exr_fail(e,EXR_FORMAT,"Invalid PDF radio group");
    for(uint32_t item=first(&r,set);item!=EXR_PDF_NONE && r.status==EXR_OK;item=next(&r,item)) {
      if(n==MAX_ENTRIES) return exr_fail(e,EXR_LIMIT,"PDF radio group size limit");
      group *peer=lookup(&l,resolve(&r,item));
      if(!peer) continue;
      if(peer==target) found=1;
      else index[n++]=(uint16_t)(peer-l.groups);
    }
    if(found) for(unsigned i=0;i<n;i++) hide[index[i]]=1;
  }
  if(r.status!=EXR_OK) return r.status;
  for(size_t i=0;i<l.count;i++)
    if(hide[i] && l.groups[i].visible && l.groups[i].locked)
      return exr_fail(e,EXR_ARGUMENT,"Cannot hide a locked PDF radio group member");
  for(size_t i=0;i<l.count;i++) if(hide[i]) l.groups[i].visible=0;
  target->visible=1;
  return exr_fail(e,EXR_OK,"");
}
static size_t emit_group(reader *r,layers *l,uint32_t id,size_t parent) {
  group *g=lookup(l,id);
  if(!g) return SIZE_MAX;
  /* Reusing a group in several shallow arrays can still form a deep
     parent chain in the flattened snapshot. Bound both representations. */
  unsigned depth=1;
  for(size_t i=parent;i!=SIZE_MAX;i=l->items[i].parent) {
    if(i==g->index || ++depth>MAX_DEPTH) {
      fail(r,EXR_LIMIT,"Cyclic or oversized PDF OCG hierarchy"); return SIZE_MAX;
    }
  }
  if(g->index!=SIZE_MAX) return g->index;
  g->index=l->used++;
  exr_pdf_ocg_item *item=&l->items[g->index];
  item->object_number=g->object; item->parent=parent;
  item->visible=g->visible; item->locked=g->locked;
  item->name=text(r,get(r,id,"Name"));
  uint32_t intent=get(r,id,"Intent");
  if(kind(r,intent,EXR_PDF_ARRAY)) {
    uint32_t array=intent;
    intent=EXR_PDF_NONE;
    for(uint32_t at=first(r,array);at!=EXR_PDF_NONE && r->status==EXR_OK;at=next(r,at)) {
      uint32_t value=resolve(r,at);
      if(value==array) { fail(r,EXR_LIMIT,"Cyclic PDF OCG intent"); break; }
      if(kind(r,value,EXR_PDF_NAME)) { intent=value; break; }
    }
  }
  item->intent=name(r,intent);
  return g->index;
}
static void order(reader *r,layers *l,uint32_t array,size_t parent,unsigned depth) {
  size_t previous=SIZE_MAX;
  if(!enter(r,array,depth)) return;
  for(uint32_t at=first(r,array);at!=EXR_PDF_NONE && r->status==EXR_OK;at=next(r,at)) {
    uint32_t id=resolve(r,at);
    if(kind(r,id,EXR_PDF_ARRAY)) {
      if(++l->branches>MAX_ENTRIES) { fail(r,EXR_LIMIT,"PDF OCG subgroup limit"); return; }
      /* A child array follows its parent. A leading label is display
         text only, so its children retain the closest real OCG parent. */
      order(r,l,id,previous==SIZE_MAX ? parent : previous,depth+1);
      previous=SIZE_MAX;
    } else if(kind(r,id,EXR_PDF_DICT)) {
      if(++l->ordered>MAX_ENTRIES) { fail(r,EXR_LIMIT,"PDF OCG order limit"); return; }
      previous=emit_group(r,l,id,parent);
    }
  }
}
void exr_pdf_ocg_free(exr_pdf_ocg_item *items,size_t count) {
  if(items) for(size_t i=0;i<count;i++) {
    free((void *)items[i].name); free((void *)items[i].intent);
  }
  free(items);
}
static exr_status read_layers(exr_fixed_document *document,const void *data,size_t size,const exr_control *control,
  exr_pdf_ocg_item **out,size_t *count,exr_error *error) {
  exr_error local; reader r={.error=error ? error : &local}; layers l={0};
  if(out) *out=NULL;
  if(count) *count=0;
  if(!out || !count) return exr_fail(error,EXR_ARGUMENT,"Missing PDF OCG output");
  r.status=document ? exr_pdf_snapshot_begin(document,control,&r.file,r.error) : exr_pdf_open(data,size,&r.file,r.error);
  if(r.status!=EXR_OK) return r.status;
  uint32_t props=get(&r,exr_pdf_root(r.file),"OCProperties");
  if(r.status==EXR_OK && kind(&r,props,EXR_PDF_DICT)) {
    uint32_t array=get(&r,props,"OCGs"),config=get(&r,props,"D"),base=get(&r,config,"BaseState");
    l.groups=malloc(MAX_ENTRIES*sizeof(*l.groups));
    if(!l.groups) fail(&r,EXR_MEMORY,"PDF OCG index allocation failed");
    /* A fresh snapshot has no previous state for /Unchanged. */
    if(r.status==EXR_OK) collect(&r,&l,array,!exr_pdf_name_is(r.file,base,"OFF"));
    if(r.status==EXR_OK && l.count) {
      l.items=calloc(l.count,sizeof(*l.items));
      if(!l.items) fail(&r,EXR_MEMORY,"PDF OCG allocation failed");
    }
    configure(&r,&l,get(&r,config,"ON"),0,1);
    configure(&r,&l,get(&r,config,"OFF"),0,0);
    configure(&r,&l,get(&r,config,"Locked"),1,0);
    order(&r,&l,get(&r,config,"Order"),SIZE_MAX,0);
    for(uint32_t at=first(&r,array);at!=EXR_PDF_NONE && r.status==EXR_OK;at=next(&r,at))
      emit_group(&r,&l,resolve(&r,at),SIZE_MAX);
  }
  if(r.status==EXR_OK && l.used) { *out=l.items; *count=l.used; }
  else exr_pdf_ocg_free(l.items,l.used);
  free(l.groups); exr_pdf_snapshot_end(document,r.file,r.status);
  return r.status;
}
exr_status exr_pdf_ocg_read(const void *data,size_t size,exr_pdf_ocg_item **out,size_t *count,exr_error *error) {
  return read_layers(NULL,data,size,NULL,out,count,error);
}
exr_status exr_pdf_document_ocgs(exr_fixed_document *document,const exr_control *control,
  exr_pdf_ocg_item **out,size_t *count,exr_error *error) {
  return read_layers(document,NULL,0,control,out,count,error);
}

typedef struct {
  const unsigned char *data;
  unsigned char *owned;
  exr_fixed_document *document;
  const exr_control *control;
  size_t size,nodes,used,capacity,probe_bytes;
  size_t position[MAX_DEPTH];
  uint32_t checked_value,contents;
  size_t selected;
  int covered;
  uint16_t *pages;
  exr_pdf_signature_info *items;
} signatures;

/* The memory reader retains decoded strings, not token offsets. Check the
   two delimiters and the entire intervening token before testing its identity.
   In particular, two adjacent strings cannot constitute a single gap. */
static int single_string(const unsigned char *p,size_t size) {
  if(size<2) return 0;
  if(*p=='<') {
    if(p[size-1]!='>') return 0;
    for(size_t i=1;i<size-1;i++) {
      unsigned c=p[i];
      if(c && c!=9 && c!=10 && c!=12 && c!=13 && c!=32 &&
         !(c>='0' && c<='9') && !(c>='a' && c<='f') && !(c>='A' && c<='F')) return 0;
    }
  } else if(*p=='(') {
    unsigned depth=1;
    for(size_t i=1;i<size;i++) {
      if(p[i]=='\\') i++;
      else if(p[i]=='(') { if(++depth>128) return 0; }
      else if(p[i]==')' && !--depth) return i==size-1;
    }
    return 0;
  } else return 0;
  return 1;
}
/* Reparse a private, length-preserving probe with just the proposed token
   replaced by an empty array. Follow the same /Fields and /Kids indices to
   the owner of /V. Only the active /Contents can change type there. A byte
   match alone could select a stale revision, another field or a comment.
   Probe work is shared across the snapshot. No caller bytes are written. */
static int covers(reader *r,signatures *s,const exr_pdf_signature_info *item,unsigned owner) {
  const uint64_t *b=item->byte_range;
  if(r->status!=EXR_OK || !item->contents_size || b[0] || b[1]>=b[2]) return 0;
  if(!s->data && s->document) {
    r->status=exr_pdf_snapshot_bytes(s->document,s->control,&s->data,&s->size,&s->owned,r->error);
    if(r->status!=EXR_OK) return 0;
  }
  if(b[2]>s->size || b[3]!=s->size-b[2]) return 0;
  size_t start=(size_t)b[1],end=(size_t)b[2];
  if(s->size>EXR_PDF_PARSE_WORK-s->probe_bytes) {
    fail(r,EXR_LIMIT,"PDF signature coverage work limit"); return 0;
  }
  s->probe_bytes+=s->size;
  if(!single_string(s->data+start,end-start)) return 0;
  unsigned char *copy=malloc(s->size);
  if(!copy) { fail(r,EXR_MEMORY,"PDF signature coverage allocation failed"); return 0; }
  memcpy(copy,s->data,start);
  copy[start]='['; memset(copy+start+1,' ',end-start-2); copy[end-1]=']';
  memcpy(copy+end,s->data+end,s->size-end);
  exr_error error; reader probe={.error=&error};
  if(s->document) {
    /* Reopen only this exact revision with its proposed Contents token
       replaced. The caller never needs to resubmit a password. */
    exr_pdf_crypt saved;
    exr_pdf_crypt_snapshot(r->file,&saved);
    probe.status=saved.revision ?
      exr_pdf_open_password(copy,s->size,EXR_MAX_INPUT,NULL,0,&saved,s->control,&probe.file,&error) :
      exr_pdf_open_snapshot(copy,s->size,s->control,&probe.file,&error);
    exr_pdf_secret_clear(&saved,sizeof(saved));
    if(probe.status==EXR_OK) exr_pdf_control(probe.file,s->control);
  } else probe.status=exr_pdf_open(copy,s->size,&probe.file,&error);
  uint32_t field=get(&probe,exr_pdf_root(probe.file),"AcroForm");
  for(unsigned i=0;i<=owner && field!=EXR_PDF_NONE;i++) {
    uint32_t at=first(&probe,get(&probe,field,i ? "Kids" : "Fields"));
    for(size_t k=0;k<s->position[i] && at!=EXR_PDF_NONE;k++) at=next(&probe,at);
    field=resolve(&probe,at);
  }
  uint32_t contents=get(&probe,get(&probe,field,"V"),"Contents");
  int matched=probe.status==EXR_OK && kind(&probe,contents,EXR_PDF_ARRAY) && first(&probe,contents)==EXR_PDF_NONE;
  if(probe.status==EXR_MEMORY || probe.status==EXR_LIMIT || probe.status==EXR_CANCELLED) fail(r,probe.status,error.message);
  exr_pdf_close(probe.file); free(copy);
  return matched;
}
static void signature_value(reader *r,signatures *s,exr_pdf_signature_info *item,uint32_t id,unsigned owner) {
  if(!kind(r,id,EXR_PDF_DICT)) return;
  item->has_value=1;
  item->filter=name(r,get(r,id,"Filter"));
  item->sub_filter=name(r,get(r,id,"SubFilter"));
  item->signer_name=text(r,get(r,id,"Name"));
  item->reason=text(r,get(r,id,"Reason"));
  item->location=text(r,get(r,id,"Location"));
  item->signing_time=text(r,get(r,id,"M"));
  uint32_t contents=get(r,id,"Contents");
  if(kind(r,contents,EXR_PDF_STRING)) {
    exr_pdf_bytes(r->file,contents,&item->contents_size);
    if(s->selected==s->used-1) s->contents=contents;
  }
  uint32_t at=first(r,get(r,id,"ByteRange"));
  uint64_t range[4];
  for(unsigned i=0;i<4;i++) {
    if(at==EXR_PDF_NONE) return;
    const exr_pdf_value *v=exr_pdf_value_at(r->file,resolve(r,at));
    if(!v || v->kind!=EXR_PDF_INT || v->u.integer<0) return;
    range[i]=(uint64_t)v->u.integer;
    at=next(r,at);
  }
  if(at!=EXR_PDF_NONE) return;
  memcpy(item->byte_range,range,sizeof(range));
  /* Sibling fields may inherit the very same signature dictionary. Its
     coverage is independent of the widget and the qualified field name. */
  if(s->checked_value!=id) {
    s->covered=covers(r,s,item,owner);
    s->checked_value=id;
  }
  item->covers_document=s->covered;
}
/* Page indices fit in 14 bits (the page reader caps documents at 10000).
   Index both page dictionaries and their annotations, skipping page streams. */
static void index_pages(reader *r,signatures *s) {
  exr_pdf_page_info *pages=NULL;
  size_t count=0,annotations=0;
  if(s->pages || r->status!=EXR_OK) return;
  s->pages=calloc(EXR_PDF_MAX_VALUES,sizeof(*s->pages));
  if(!s->pages) { fail(r,EXR_MEMORY,"PDF signature page index allocation failed"); return; }
  if(exr_pdf_get(r->file,exr_pdf_root(r->file),"Pages")==EXR_PDF_NONE) return;
  r->status=exr_pdf_page_index(r->file,&pages,&count,r->error);
  for(size_t i=0;i<count && r->status==EXR_OK;i++) {
    s->pages[pages[i].object]=(uint16_t)(i+1);
    uint32_t array=resolve(r,pages[i].annotations);
    for(uint32_t at=first(r,array);at!=EXR_PDF_NONE && r->status==EXR_OK;at=next(r,at)) {
      if(++annotations>65536) { fail(r,EXR_LIMIT,"PDF signature annotation limit"); break; }
      uint32_t id=resolve(r,at);
      if(id!=EXR_PDF_NONE && !s->pages[id]) s->pages[id]=(uint16_t)(i+1);
    }
  }
  free(pages);
}
static int rectangle(reader *r,uint32_t rect,double bounds[4]) {
  uint32_t at=first(r,rect);
  double box[4];
  for(unsigned i=0;i<4;i++) {
    if(at==EXR_PDF_NONE) return 0;
    const exr_pdf_value *v=exr_pdf_value_at(r->file,resolve(r,at));
    if(!v || (v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL)) return 0;
    box[i]=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
    at=next(r,at);
  }
  if(at!=EXR_PDF_NONE) return 0;
  memcpy(bounds,box,sizeof(box));
  return 1;
}
static int widget(reader *r,signatures *s,exr_pdf_signature_info *item,uint32_t id,int first_widget) {
  double bounds[4]={0};
  int rect=rectangle(r,get(r,id,"Rect"),bounds);
  const exr_pdf_value *flags=exr_pdf_value_at(r->file,get(r,id,"F"));
  int hidden=(flags && flags->kind==EXR_PDF_INT && (flags->u.integer & (1|2|32))) ||
             (rect && (bounds[0]==bounds[2] || bounds[1]==bounds[3]));
  if(first_widget) memcpy(item->bounds,bounds,sizeof(bounds));
  if(hidden || r->status!=EXR_OK) return 0;
  index_pages(r,s);
  if(r->status!=EXR_OK) return 0;
  uint16_t page=s->pages[id];
  if(!page) {
    uint32_t p=get(r,id,"P");
    if(exr_pdf_name_is(r->file,get(r,p,"Type"),"Page")) page=s->pages[p];
  }
  if(!page) return 0;
  item->page=page-1;
  memcpy(item->bounds,bounds,sizeof(bounds));
  return 1;
}
static char *field_name(reader *r,unsigned depth) {
  exr_buffer path={0};
  for(unsigned i=0;i<=depth && r->status==EXR_OK;i++) {
    char *part=text(r,get(r,r->path[i],"T"));
    if(!part) continue;
    /* Each charged terminator accounts for one dot or the final NUL. */
    if(*part && ((path.size && !exr_append(&path,".",1)) || !exr_append(&path,part,strlen(part))))
      fail(r,EXR_MEMORY,"PDF signature field name allocation failed");
    free(part);
  }
  return path.data;
}
static int widget_only(reader *r,uint32_t id) {
  return exr_pdf_name_is(r->file,get(r,id,"Subtype"),"Widget") &&
    exr_pdf_get(r->file,id,"T")==EXR_PDF_NONE && exr_pdf_get(r->file,id,"FT")==EXR_PDF_NONE &&
    exr_pdf_get(r->file,id,"Kids")==EXR_PDF_NONE;
}
static void fields(reader *r,signatures *s,uint32_t array,unsigned depth,uint32_t type,uint32_t value,unsigned owner) {
  size_t position=0;
  for(uint32_t at=first(r,array);at!=EXR_PDF_NONE && r->status==EXR_OK;at=next(r,at),position++) {
    if(++s->nodes>MAX_ENTRIES) { fail(r,EXR_LIMIT,"PDF signature field limit"); return; }
    uint32_t id=resolve(r,at);
    if(id==array) { fail(r,EXR_LIMIT,"Cyclic PDF field list"); return; }
    if(!kind(r,id,EXR_PDF_DICT)) continue;
    if(!enter(r,id,depth)) return;
    s->position[depth]=position;
    uint32_t ft=get(r,id,"FT"),v=exr_pdf_get(r->file,id,"V"),kids=get(r,id,"Kids");
    unsigned source=v==EXR_PDF_NONE ? owner : depth;
    if(ft==EXR_PDF_NONE) ft=type;
    if(v==EXR_PDF_NONE) v=value;
    if(kids==id || kids==array) { fail(r,EXR_LIMIT,"Cyclic PDF field children"); return; }
    size_t children=0,widgets=0;
    for(uint32_t child=first(r,kids);child!=EXR_PDF_NONE && r->status==EXR_OK;child=next(r,child)) {
      if(children+widgets>=MAX_ENTRIES-s->nodes) { fail(r,EXR_LIMIT,"PDF signature child limit"); return; }
      uint32_t child_id=resolve(r,child);
      if(child_id==kids) { fail(r,EXR_LIMIT,"Cyclic PDF field children"); return; }
      if(widget_only(r,child_id)) widgets++;
      else children++;
    }
    if(children) {
      fields(r,s,kids,depth+1,ft,v,source);
      continue;
    }
    if(widgets && depth+1>=MAX_DEPTH) { fail(r,EXR_LIMIT,"PDF signature widget depth"); return; }
    s->nodes+=widgets;
    if(r->status!=EXR_OK || !exr_pdf_name_is(r->file,ft,"Sig")) continue;
    if(!exr_grow((void **)&s->items,&s->capacity,s->used+1,sizeof(*s->items))) {
      fail(r,EXR_MEMORY,"PDF signature allocation failed"); return;
    }
    exr_pdf_signature_info *item=&s->items[s->used++];
    *item=(exr_pdf_signature_info){.page=SIZE_MAX};
    item->field_name=field_name(r,depth);
    signature_value(r,s,item,resolve(r,v),source);
    if(widgets) {
      uint32_t start=first(r,kids);
      for(uint32_t child=start;child!=EXR_PDF_NONE && r->status==EXR_OK;child=next(r,child))
        if(widget(r,s,item,resolve(r,child),child==start)) break;
    } else if(exr_pdf_name_is(r->file,get(r,id,"Subtype"),"Widget") ||
              exr_pdf_get(r->file,id,"Rect")!=EXR_PDF_NONE || exr_pdf_get(r->file,id,"P")!=EXR_PDF_NONE)
      widget(r,s,item,id,1);
  }
}
void exr_pdf_signatures_free(exr_pdf_signature_info *items,size_t count) {
  if(items) for(size_t i=0;i<count;i++) {
    free((void *)items[i].field_name); free((void *)items[i].filter); free((void *)items[i].sub_filter);
    free((void *)items[i].signer_name); free((void *)items[i].reason); free((void *)items[i].location);
    free((void *)items[i].signing_time);
  }
  free(items);
}
static void signature_scan(reader *r,signatures *s) {
  r->status=s->document ? exr_pdf_snapshot_begin(s->document,s->control,&r->file,r->error) :
    exr_pdf_open(s->data,s->size,&r->file,r->error);
  if(r->status==EXR_OK) {
    uint32_t form=get(r,exr_pdf_root(r->file),"AcroForm");
    fields(r,s,get(r,form,"Fields"),0,EXR_PDF_NONE,EXR_PDF_NONE,0);
  }
  free(s->pages);
}
static exr_status verify_signature(exr_fixed_document *document,const void *data,size_t size,size_t index,const exr_control *control,
  const exr_pdf_trust_options *policy,exr_pdf_signature_report *out,exr_error *error) {
  exr_error local;reader r={.error=error ? error : &local};
  signatures s={.data=data,.size=size,.document=document,.control=control,
    .checked_value=EXR_PDF_NONE,.selected=index,.contents=EXR_PDF_NONE};
  if(!out) return exr_fail(error,EXR_ARGUMENT,"Missing PDF signature result");
  memset(out,0,sizeof(*out));
  r.status=exr_pdf_check_trust_options(policy,r.error);
  if(r.status!=EXR_OK) return r.status;
  signature_scan(&r,&s);
  if(r.status==EXR_OK && index>=s.used) fail(&r,EXR_ARGUMENT,"Unknown PDF signature index");
  if(r.status==EXR_OK) {
    const unsigned char *bytes=s.contents==EXR_PDF_NONE ? NULL : exr_pdf_bytes(r.file,s.contents,NULL);
    r.status=exr_pdf_check_cms(s.data,s.size,s.items+index,bytes,policy,out,r.error);
  }
  exr_pdf_signatures_free(s.items,s.used);
  free(s.owned);
  exr_pdf_snapshot_end(document,r.file,r.status);
  if(r.status!=EXR_OK) memset(out,0,sizeof(*out));
  return r.status;
}
exr_status exr_pdf_signature_verify(const void *data,size_t size,size_t index,
  exr_pdf_signature_check *out,exr_error *error) {
  exr_pdf_signature_report report;
  if(!out) return exr_fail(error,EXR_ARGUMENT,"Missing PDF signature result");
  exr_status status=verify_signature(NULL,data,size,index,NULL,NULL,&report,error);
  *out=report.integrity;return status;
}
exr_status exr_pdf_document_verify_signature(exr_fixed_document *document,size_t index,
  const exr_control *control,exr_pdf_signature_check *out,exr_error *error) {
  exr_pdf_signature_report report;
  if(!out) return exr_fail(error,EXR_ARGUMENT,"Missing PDF signature result");
  exr_status status=verify_signature(document,NULL,0,index,control,NULL,&report,error);
  *out=report.integrity;return status;
}
exr_status exr_pdf_signature_verify_ex(const void *data,size_t size,size_t index,
  const exr_pdf_trust_options *policy,exr_pdf_signature_report *out,exr_error *error) {
  return verify_signature(NULL,data,size,index,NULL,policy,out,error);
}
exr_status exr_pdf_document_verify_signature_ex(exr_fixed_document *document,size_t index,
  const exr_pdf_trust_options *policy,const exr_control *control,exr_pdf_signature_report *out,exr_error *error) {
  return verify_signature(document,NULL,0,index,control,policy,out,error);
}
static exr_status read_signatures(exr_fixed_document *document,const void *data,size_t size,const exr_control *control,
  exr_pdf_signature_info **out,size_t *count,exr_error *error) {
  exr_error local; reader r={.error=error ? error : &local};
  signatures s={.data=data,.size=size,.document=document,.control=control,.checked_value=EXR_PDF_NONE};
  if(out) *out=NULL;
  if(count) *count=0;
  if(!out || !count) return exr_fail(error,EXR_ARGUMENT,"Missing PDF signature output");
  signature_scan(&r,&s);
  if(r.status==EXR_OK && s.used) { *out=s.items; *count=s.used; }
  else exr_pdf_signatures_free(s.items,s.used);
  free(s.owned);
  exr_pdf_snapshot_end(document,r.file,r.status);
  return r.status;
}
exr_status exr_pdf_signatures_read(const void *data,size_t size,exr_pdf_signature_info **out,size_t *count,
  exr_error *error) {
  return read_signatures(NULL,data,size,NULL,out,count,error);
}
exr_status exr_pdf_document_signatures(exr_fixed_document *document,const exr_control *control,
  exr_pdf_signature_info **out,size_t *count,exr_error *error) {
  return read_signatures(document,NULL,0,control,out,count,error);
}
