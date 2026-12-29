/* SPDX-License-Identifier: MIT */
#include "pdf_internal.h"
#include "pdf_stream_internal.h"
typedef struct {
  exr_pdf_file *file; exr_error error;
  exr_pdf_page_info *pages; size_t count,capacity,nodes;
  unsigned char *seen;
  int linearized,defer_streams;
} page_reader;
typedef struct { double media[4],crop[4]; uint32_t resources; unsigned rotation,have_media,have_crop; } inherited;
#define TREE_NODES 20000u
/* A nonempty Pages node. The Kids before kid cover the pages up to next.
   Until the node is open, kid is unset and state is that of its parent. */
typedef struct {
  uint32_t id,kid,next,end;
  unsigned depth; int open;
  inherited state;
} tree_node;
/* For every page, the deepest known node above it and, once its own
   dictionary has been examined, that dictionary. */
typedef struct { uint32_t node,leaf; } page_slot;
struct exr_pdf_tree_index {
  tree_node *nodes; size_t count,capacity;
  page_slot *slots; size_t pages;
  unsigned char seen[EXR_PDF_MAX_VALUES/8];
};
static int invalid(page_reader *r,const char *message) {
  if(r->error.code==EXR_OK) exr_fail(&r->error,EXR_FORMAT,"%s",message);
  return 0;
}
static uint32_t resolved(page_reader *r,uint32_t id) {
  uint32_t value=EXR_PDF_NONE;
  if(r->error.code==EXR_OK) exr_pdf_resolve(r->file,id,&value,&r->error);
  if(value!=EXR_PDF_NONE && exr_pdf_value_at(r->file,value)->kind==EXR_PDF_NULL) value=EXR_PDF_NONE;
  return value;
}
static uint32_t property(page_reader *r,uint32_t dict,const char *name) {
  return resolved(r,exr_pdf_get(r->file,dict,name));
}
static int name_is(page_reader *r,uint32_t id,const char *name) { return exr_pdf_name_is(r->file,id,name); }
static int number(page_reader *r,uint32_t id,double *out) {
  const exr_pdf_value *v;
  id=resolved(r,id); v=exr_pdf_value_at(r->file,id);
  if(!v || (v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL)) return 0;
  *out=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
  return isfinite(*out);
}
static int rectangle(page_reader *r,uint32_t id,double box[4]) {
  const exr_pdf_value *v=exr_pdf_value_at(r->file,id); uint32_t at; size_t count=0;
  if(!v || v->kind!=EXR_PDF_ARRAY) return invalid(r,"PDF page rectangle is not an array");
  at=v->first;
  while(at!=EXR_PDF_NONE) {
    uint32_t next=exr_pdf_value_at(r->file,at)->next;
    if(count==4 || !number(r,at,&box[count]) || fabs(box[count])>1e7) return invalid(r,"Invalid PDF page rectangle coordinates");
    count++; at=next;
  }
  if(count!=4) return invalid(r,"PDF page rectangle requires four coordinates");
  if(box[0]>box[2]) { double swap=box[0]; box[0]=box[2]; box[2]=swap; }
  if(box[1]>box[3]) { double swap=box[1]; box[1]=box[3]; box[3]=swap; }
  return (box[0]<box[2] && box[1]<box[3]) || invalid(r,"PDF page rectangle has zero area");
}
/* Resolve and check one node, without its attributes or children. */
static int enter(page_reader *r,uint32_t *node,uint32_t parent,unsigned depth,uint32_t *type) {
  uint32_t id; const exr_pdf_value *v;
  if(depth>=128 || ++r->nodes>TREE_NODES) { exr_fail(&r->error,EXR_LIMIT,"PDF page tree depth or node budget exceeded"); return 0; }
  id=resolved(r,*node); v=exr_pdf_value_at(r->file,id);
  if(!v || v->kind!=EXR_PDF_DICT) return invalid(r,"PDF page tree child is not a dictionary");
  if(id>=EXR_PDF_MAX_VALUES) { exr_fail(&r->error,EXR_LIMIT,"PDF page tree object index exceeds budget"); return 0; }
  if(r->seen) {
    if(r->seen[id/8]&(1u<<(id%8))) return invalid(r,"Repeated or cyclic PDF page tree node");
    r->seen[id/8]|=(unsigned char)(1u<<(id%8));
  }
  if(!r->linearized && property(r,id,"Parent")!=parent) return invalid(r,"Invalid PDF page tree parent");
  *node=id; *type=property(r,id,"Type");
  if(r->linearized && !name_is(r,*type,"Page")) return invalid(r,"Invalid PDF first page object");
  return r->error.code==EXR_OK;
}
static int inherit(page_reader *r,uint32_t id,inherited *state) {
  uint32_t value=property(r,id,"MediaBox");
  if(value!=EXR_PDF_NONE) { if(!rectangle(r,value,state->media)) return 0; state->have_media=1; }
  value=property(r,id,"CropBox");
  if(value!=EXR_PDF_NONE) { if(!rectangle(r,value,state->crop)) return 0; state->have_crop=1; }
  value=property(r,id,"Resources");
  if(value!=EXR_PDF_NONE) {
    if(exr_pdf_value_at(r->file,value)->kind!=EXR_PDF_DICT) return invalid(r,"PDF page resources are not a dictionary");
    state->resources=value;
  }
  value=property(r,id,"Rotate");
  if(value!=EXR_PDF_NONE) {
    int64_t angle; const exr_pdf_value *v=exr_pdf_value_at(r->file,value);
    if(v->kind!=EXR_PDF_INT || v->u.integer%90) return invalid(r,"PDF page rotation is not an integer multiple of 90");
    angle=v->u.integer%360; state->rotation=(unsigned)(angle<0 ? angle+360 : angle);
  }
  return r->error.code==EXR_OK;
}
static int leaf_info(page_reader *r,uint32_t id,const inherited *state,exr_pdf_page_info *out) {
  exr_pdf_page_info page={0}; uint32_t value;
  if(!state->have_media) return invalid(r,"PDF page is missing an inherited MediaBox");
  memcpy(page.media,state->media,sizeof(page.media)); memcpy(page.crop,state->have_crop ? state->crop : state->media,sizeof(page.crop));
  page.object=id; page.resources=state->resources; page.rotation=state->rotation; page.user_unit=1;
  page.contents=r->defer_streams ? exr_pdf_get(r->file,id,"Contents") : property(r,id,"Contents");
  page.annotations=r->defer_streams ? exr_pdf_get(r->file,id,"Annots") : property(r,id,"Annots");
  value=property(r,id,"UserUnit");
  if(value!=EXR_PDF_NONE && (!number(r,value,&page.user_unit) || page.user_unit<=0 || page.user_unit>75000)) return invalid(r,"Invalid PDF page UserUnit");
  if(r->error.code!=EXR_OK) return 0;
  *out=page; return 1;
}
static int subtree_count(page_reader *r,uint32_t id,uint32_t type,size_t *count) {
  const exr_pdf_value *v;
  if(!name_is(r,type,"Pages")) return invalid(r,"Invalid PDF page tree node Type");
  v=exr_pdf_value_at(r->file,property(r,id,"Count"));
  if(!v || v->kind!=EXR_PDF_INT || v->u.integer<0 || v->u.integer>10000) return invalid(r,"Invalid PDF page subtree Count");
  *count=(size_t)v->u.integer; return 1;
}
static int first_kid(page_reader *r,uint32_t id,uint32_t *kid) {
  const exr_pdf_value *v=exr_pdf_value_at(r->file,property(r,id,"Kids"));
  if(!v || v->kind!=EXR_PDF_ARRAY) return invalid(r,"PDF page tree Kids is not an array");
  *kid=v->first; return 1;
}
/* Advance before resolving the reference, which can move the value arena. */
static int take_kid(page_reader *r,uint32_t *kid,uint32_t *id) {
  const exr_pdf_value *v=exr_pdf_value_at(r->file,*kid);
  *id=EXR_PDF_NONE;
  if(!v || v->kind!=EXR_PDF_REF) return invalid(r,"PDF page tree Kids entry is not an indirect reference");
  *id=*kid; *kid=v->next; return 1;
}
static int visit(page_reader *r,uint32_t id,uint32_t parent,inherited state,unsigned depth) {
  uint32_t type,at,child; size_t declared,before=r->count;
  if(!enter(r,&id,parent,depth,&type) || !inherit(r,id,&state)) return 0;
  if(name_is(r,type,"Page")) {
    exr_pdf_page_info page;
    if(!leaf_info(r,id,&state,&page)) return 0;
    if(r->count==10000) { exr_fail(&r->error,EXR_LIMIT,"PDF page count exceeds 10000"); return 0; }
    if(!exr_grow((void **)&r->pages,&r->capacity,r->count+1,sizeof(*r->pages))) { exr_fail(&r->error,EXR_MEMORY,"PDF page array allocation failed"); return 0; }
    r->pages[r->count++]=page; return 1;
  }
  if(!subtree_count(r,id,type,&declared) || !first_kid(r,id,&at)) return 0;
  while(at!=EXR_PDF_NONE)
    if(!take_kid(r,&at,&child) || !visit(r,child,id,state,depth+1)) return 0;
  if(r->count-before!=declared) return invalid(r,"PDF page subtree Count does not match its leaves");
  return r->error.code==EXR_OK;
}
void exr_pdf_tree_free(exr_pdf_tree_index *tree) {
  if(!tree) return;
  free(tree->nodes); free(tree->slots); free(tree);
}
static int tree_open(page_reader *r,exr_pdf_tree_index **out) {
  exr_pdf_tree_index *t; uint32_t root,type; size_t count;
  if(exr_pdf_directory_count(r->file,&count,&r->error)!=EXR_OK) return 0;
  *out=t=calloc(1,sizeof(*t));
  if(!t || !(t->slots=malloc(count*sizeof(*t->slots))) ||
     !exr_grow((void **)&t->nodes,&t->capacity,1,sizeof(*t->nodes))) {
    exr_fail(&r->error,EXR_MEMORY,"PDF page tree index allocation failed"); return 0;
  }
  t->pages=count;
  for(size_t i=0;i<count;i++) t->slots[i]=(page_slot){0,EXR_PDF_NONE};
  root=property(r,exr_pdf_root(r->file),"Pages"); r->seen=t->seen;
  if(!enter(r,&root,EXR_PDF_NONE,0,&type)) return 0;
  t->nodes[t->count++]=(tree_node){.id=root,.end=(uint32_t)count,.state={.resources=EXR_PDF_NONE}};
  return 1;
}
/* Kids cannot be indexed by page, even when its length equals Count: an
   empty subtree can offset a larger one. Pass over each child once by its
   Type and Count, and record the pages it covers. That loads only page tree
   dictionaries, never the contents of a preceding page. */
static int tree_find(page_reader *r,exr_pdf_tree_index *t,size_t page) {
  while(t->slots[page].leaf==EXR_PDF_NONE) {
    uint32_t at=t->slots[page].node,id,type; size_t covered=1; int leaf;
    tree_node *n=&t->nodes[at];
    if(!n->open) {
      if(!inherit(r,n->id,&n->state) || !first_kid(r,n->id,&n->kid)) return 0;
      n->open=1;
    }
    if(n->kid==EXR_PDF_NONE) return invalid(r,"PDF page subtree Count does not match its leaves");
    if(!take_kid(r,&n->kid,&id) || !enter(r,&id,n->id,n->depth+1,&type)) return 0;
    leaf=name_is(r,type,"Page");
    if(!leaf && !subtree_count(r,id,type,&covered)) return 0;
    if(covered>n->end-n->next) return invalid(r,"PDF page subtree Count does not match its leaves");
    if(!covered) continue;
    page_slot slot={at,leaf ? id : EXR_PDF_NONE};
    if(!leaf) {
      if(!exr_grow((void **)&t->nodes,&t->capacity,t->count+1,sizeof(*t->nodes))) {
        exr_fail(&r->error,EXR_MEMORY,"PDF page tree index allocation failed"); return 0;
      }
      n=&t->nodes[at]; slot.node=(uint32_t)t->count;
      t->nodes[t->count++]=(tree_node){.id=id,.next=n->next,.end=n->next+(uint32_t)covered,.depth=n->depth+1,.state=n->state};
    }
    for(;covered;covered--) t->slots[n->next++]=slot;
  }
  return 1;
}
exr_status exr_pdf_directory_count(exr_pdf_file *file,size_t *count,exr_error *e) {
  page_reader r={.file=file};
  uint32_t root=property(&r,exr_pdf_root(file),"Pages");
  const exr_pdf_value *v;
  int pages=name_is(&r,property(&r,root,"Type"),"Pages");
  v=exr_pdf_value_at(file,property(&r,root,"Count"));
  if(r.error.code!=EXR_OK) { if(e) *e=r.error; return r.error.code; }
  if(!pages || !v || v->kind!=EXR_PDF_INT || v->u.integer<=0 || v->u.integer>10000)
    return exr_fail(e,EXR_FORMAT,"Invalid PDF page count");
  *count=(size_t)v->u.integer;
  return exr_fail(e,EXR_OK,"");
}
exr_status exr_pdf_page_select(exr_pdf_file *file,exr_pdf_tree_index **tree,size_t index,uint32_t first_object,
  exr_pdf_page_info *out,exr_error *e) {
  page_reader r={.file=file,.defer_streams=1,.linearized=!!first_object};
  inherited state={.resources=EXR_PDF_NONE};
  uint32_t id=EXR_PDF_NONE,type;
  int ok;
  if(first_object) {
    exr_pdf_object_by_number(file,first_object,&id,&r.error);
    ok=enter(&r,&id,EXR_PDF_NONE,0,&type);
  } else {
    /* The node budget applies to each selection. Start over rather than
       let the index of an extreme tree grow past twice that budget. */
    if(*tree && (*tree)->count>=TREE_NODES) { exr_pdf_tree_free(*tree); *tree=NULL; }
    ok=*tree || tree_open(&r,tree);
    if(ok && index>=(*tree)->pages) ok=invalid(&r,"Missing PDF page");
    if(ok) { r.seen=(*tree)->seen; ok=tree_find(&r,*tree,index); }
    if(ok) {
      page_slot slot=(*tree)->slots[index];
      id=slot.leaf; state=(*tree)->nodes[slot.node].state;
    }
  }
  if(!ok || !inherit(&r,id,&state) || !leaf_info(&r,id,&state,out)) {
    invalid(&r,"Missing PDF page");
    /* A failed step may have consumed a child without recording it. */
    exr_pdf_tree_free(*tree); *tree=NULL;
  }
  if(e) *e=r.error;
  return r.error.code;
}
static exr_status read_pages(exr_pdf_file *file,exr_pdf_page_info **pages,size_t *count,int defer,exr_error *error) {
  page_reader r={0}; inherited state={0}; uint32_t root; int ok;
  if(pages) *pages=NULL;
  if(count) *count=0;
  if(!file || !pages || !count) return exr_fail(error,EXR_ARGUMENT,"Missing PDF page tree input/output");
  r.file=file; r.defer_streams=defer; state.resources=EXR_PDF_NONE; r.seen=calloc(EXR_PDF_MAX_VALUES/8,1);
  if(!r.seen) return exr_fail(error,EXR_MEMORY,"PDF page tree validation allocation failed");
  root=property(&r,exr_pdf_root(file),"Pages");
  if(root!=EXR_PDF_NONE && name_is(&r,property(&r,root,"Type"),"Pages")) ok=visit(&r,root,EXR_PDF_NONE,state,0);
  else ok=invalid(&r,"PDF catalog Pages is missing or has invalid Type");
  free(r.seen);
  if(ok) { *pages=r.pages; *count=r.count; } else free(r.pages);
  if(error) *error=r.error;
  return r.error.code;
}
exr_status exr_pdf_pages(exr_pdf_file *file,exr_pdf_page_info **pages,size_t *count,exr_error *error) {
  return read_pages(file,pages,count,0,error);
}
exr_status exr_pdf_page_index(exr_pdf_file *file,exr_pdf_page_info **pages,size_t *count,exr_error *error) {
  return read_pages(file,pages,count,1,error);
}
exr_status exr_pdf_content(exr_pdf_file *file,uint32_t contents,exr_pdf_page_content *out,exr_error *error) {
  page_reader r={0};
  exr_pdf_page_content content={0};
  uint32_t first;
  size_t total=0;
  if(out) memset(out,0,sizeof(*out));
  if(!file || !out) return exr_fail(error,EXR_ARGUMENT,"Missing PDF content input/output");
  r.file=file; contents=resolved(&r,contents);
  const exr_pdf_value *v=exr_pdf_value_at(file,contents);
  int array=v && v->kind==EXR_PDF_ARRAY;
  first=array ? v->first : contents;
  for(unsigned pass=0;pass<2 && r.error.code==EXR_OK;pass++) {
    for(uint32_t at=first,next;at!=EXR_PDF_NONE;at=next) {
      const unsigned char *data; size_t size;
      /* Resolving an indirect reference can move the value arena. */
      next=array ? exr_pdf_value_at(file,at)->next : EXR_PDF_NONE;
      uint32_t id=resolved(&r,at);
      if(r.error.code!=EXR_OK || exr_pdf_stream_data(file,id,&data,&size,&r.error)!=EXR_OK) break;
      if(!pass) {
        if(size>EXR_MAX_TEXT-total) { exr_fail(&r.error,EXR_LIMIT,"PDF page content exceeds 64 MiB"); break; }
        if(at==first && next==EXR_PDF_NONE) {
          exr_pdf_mark_page_stream(file,id);
          out->data=data; out->size=size;
          return exr_fail(error,EXR_OK,"");
        }
        total+=size;
      } else {
        if(size) memcpy(content.owned+content.size,data,size);
        content.size+=size;
      }
    }
    if(!pass && r.error.code==EXR_OK) {
      if(!total) { content.data=(const unsigned char *)""; break; }
      content.owned=malloc(total+1);
      if(!content.owned) { exr_fail(&r.error,EXR_MEMORY,"PDF page content allocation failed"); break; }
      content.data=content.owned;
    }
  }
  if(r.error.code!=EXR_OK) free(content.owned);
  else {
    if(content.owned) content.owned[content.size]=0;
    *out=content;
  }
  if(error) *error=r.error;
  return r.error.code;
}
