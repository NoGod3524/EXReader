/* SPDX-License-Identifier: MIT */
/* The XFA datasets packet is an XML data tree, independent of the layout
   template. Restrict updates to existing scalar leaves. Offset-based splices
   preserve packet bytes, namespaces, repeated groups and unknown siblings. */
#include "pdf_form_internal.h"
#include <expat.h>

#define XFA_NS "http://www.xfa.org/schema/xfa-data/1.0/\x1f"
#define XDP_NS "http://ns.adobe.com/xdp/\x1f"
#define XSI_NS "http://www.w3.org/2001/XMLSchema-instance\x1f"
#define DSIG_NS "http://www.w3.org/2000/09/xmldsig#\x1f"
enum { MAX_PACKET=8*1024*1024,MAX_DEPTH=64,MAX_NODES=32768,MAX_VALUES=4096,BUCKETS=4096 };
typedef struct {
  size_t parent,begin;
  unsigned id,group,opaque,skip,empty;
  size_t body;
} level;
typedef struct {
  unsigned parent,count,next;
  size_t offset;
} sibling;
typedef struct {
  const char *path,*value,*old;
} update;
typedef struct {
  XML_Parser parser;
  exr_status status; exr_error *error;
  const char *xml; size_t size,at;
  unsigned depth,nodes,xdp,datasets,data,found,saw_data,optional;
  level path[MAX_DEPTH];
  exr_buffer key,text,names;
  unsigned heads[BUCKETS];
  sibling *siblings; size_t distinct,capacity,work;
  exr_metadata_entry *items; size_t fields,allocated,bytes;
  update *edits; size_t count,matched;
  exr_buffer *out;
} xfa;

static void fail(xfa *x,exr_status status,const char *message) {
  if(x->status!=EXR_OK) return;
  x->status=exr_fail(x->error,status,"%s",message);
  if(x->parser) XML_StopParser(x->parser,XML_FALSE);
}
static void memory(xfa *x) { fail(x,EXR_MEMORY,"XFA allocation failed"); }
static void put(xfa *x,exr_buffer *buf,const char *data,size_t n) {
  if(x->status!=EXR_OK) return;
  if(n>MAX_PACKET-buf->size) fail(x,EXR_LIMIT,"XFA packet or output exceeds 8 MiB");
  else if(!exr_append(buf,data,n)) memory(x);
}
static int compare(const void *a,const void *b) {
  return strcmp(((const update *)a)->path,((const update *)b)->path);
}
/* Each occurrence number belongs to one parent element and local name. */
static unsigned occurrence(xfa *x,unsigned parent,const char *name) {
  unsigned hash=parent;
  for(const unsigned char *p=(const unsigned char *)name;*p;p++) hash=33*hash+*p;
  unsigned *bucket=x->heads+(hash%BUCKETS);
  for(unsigned n=*bucket;n;n=x->siblings[n-1].next) {
    sibling *s=x->siblings+n-1;
    if(++x->work>1048576) { fail(x,EXR_LIMIT,"XFA sibling work limit");return 0; }
    if(s->parent==parent && !strcmp(x->names.data+s->offset,name)) return s->count++;
  }
  if(!exr_grow((void **)&x->siblings,&x->capacity,x->distinct+1,sizeof(*x->siblings))) {
    memory(x);return 0;
  }
  x->siblings[x->distinct]=(sibling){parent,1,*bucket,x->names.size};
  *bucket=(unsigned)++x->distinct;
  put(x,&x->names,name,strlen(name)+1);
  return 0;
}
static void XMLCALL start(void *context,const char *name,const char **attributes) {
  xfa *x=context;
  if(x->status!=EXR_OK) return;
  if(x->depth==MAX_DEPTH || ++x->nodes>MAX_NODES) { fail(x,EXR_LIMIT,"XFA XML tree limit");return; }
  level *node=x->path+x->depth++;
  *node=(level){.id=x->nodes,.parent=x->key.size};
  if(x->count && !strcmp(name,DSIG_NS "Signature")) {
    fail(x,EXR_UNSUPPORTED,"Signed XFA XML cannot be updated");return;
  }
  if(x->depth==1 && !strcmp(name,XDP_NS "xdp")) { x->xdp=1;return; }
  if(x->depth==1+x->xdp && !strcmp(name,XFA_NS "datasets")) {
    if(x->found++) fail(x,EXR_FORMAT,"Duplicate XFA datasets packet");
    x->datasets=x->depth;
    return;
  }
  if(x->datasets && x->depth==x->datasets+1 && !strcmp(name,XFA_NS "data")) {
    if(x->saw_data++) fail(x,EXR_FORMAT,"Duplicate XFA data root");
    x->data=x->depth;
    return;
  }
  if(!x->data) return;
  level *parent=node-1;
  parent->group=1;
  node->skip=parent->skip;
  for(size_t i=0;attributes[i];i+=2) {
    const char *key=attributes[i],*value=attributes[i+1];
    if(!strcmp(key,XFA_NS "dataNode") && !strcmp(value,"dataGroup")) node->group=1;
    if(!strcmp(key,XFA_NS "contentType") && strcmp(value,"text/plain")) node->skip=1;
    if(!strcmp(key,XSI_NS "nil") && (!strcmp(value,"true") || !strcmp(value,"1"))) node->opaque=1;
  }
  const char *local=strchr(name,'\x1f');
  local=local ? local+1 : name;
  if(strlen(local)>1024) { fail(x,EXR_LIMIT,"XFA component name too long");return; }
  unsigned index=occurrence(x,parent->id,local);
  if(x->status!=EXR_OK || node->skip) return;
  if(x->key.size) put(x,&x->key,".",1);
  for(const char *s=local;*s;s++) {
    if(*s=='.') put(x,&x->key,"\\",1);
    put(x,&x->key,s,1);
  }
  char suffix[24]; int n=snprintf(suffix,sizeof(suffix),"[%u]",index);
  put(x,&x->key,suffix,(size_t)n);
  if(x->key.size>65536) { fail(x,EXR_LIMIT,"XFA path too long");return; }
  x->text.size=0;
  node->begin=(size_t)XML_GetCurrentByteIndex64(x->parser);
  size_t tag=(size_t)XML_GetCurrentByteCount64(x->parser);
  if(node->begin>=x->size || tag<3 || tag>x->size-node->begin) {
    fail(x,EXR_FORMAT,"Invalid XFA start tag");return;
  }
  node->body=node->begin+tag;
  node->empty=x->xml[node->body-2]=='/';
}
static void XMLCALL characters(void *context,const char *value,int length) {
  xfa *x=context;
  if(x->data && x->depth>x->data) {
    const level *node=x->path+x->depth-1;
    if(!node->group && !node->skip) {
      if((size_t)length>65536-x->text.size) fail(x,EXR_LIMIT,"XFA value exceeds 64 KiB");
      else put(x,&x->text,value,(size_t)length);
    }
  }
}
static void XMLCALL comment(void *context,const char *value) {
  xfa *x=context;(void)value;
  if(x->depth) x->path[x->depth-1].opaque=1;
}
static void XMLCALL instruction(void *context,const char *target,const char *value) {
  (void)target;comment(context,value);
}
static void XMLCALL doctype(void *context,const char *name,const char *sys,const char *pub,int subset) {
  (void)name;(void)sys;(void)pub;(void)subset;
  fail(context,EXR_FORMAT,"XFA document types are not allowed");
}
static void replace_value(xfa *x,const level *node,const update *edit) {
  const char *text=x->text.size ? x->text.data : "";
  if(edit->old && strcmp(edit->old,text)) {
    fail(x,EXR_UNSUPPORTED,"XFA and AcroForm values disagree");return;
  }
  if(node->opaque) { fail(x,EXR_UNSUPPORTED,"Cannot replace structured XFA data");return; }
  size_t end=(size_t)XML_GetCurrentByteIndex64(x->parser);
  size_t start=node->body-(node->empty ? 2 : 0);
  if(start<x->at || end<node->body || end>x->size) { fail(x,EXR_FORMAT,"Invalid XFA text span");return; }
  put(x,x->out,x->xml+x->at,start-x->at);
  if(node->empty) put(x,x->out,">",1);
  if(x->status!=EXR_OK) return;
  if(!exr_xml_escape(x->out,edit->value,strlen(edit->value))) { memory(x);return; }
  if(x->out->size>MAX_PACKET) { fail(x,EXR_LIMIT,"Written XFA exceeds 8 MiB");return; }
  if(node->empty) {
    /* Preserve the lexical prefix used on the opening element. */
    size_t at=node->begin+1;
    while(at<start && !strchr(" \t\r\n/",x->xml[at])) at++;
    put(x,x->out,"</",2);
    put(x,x->out,x->xml+node->begin+1,at-node->begin-1);
    put(x,x->out,">",1);
  }
  x->at=node->empty ? node->body : end;
  x->matched++;
}
static void leaf(xfa *x,const level *node) {
  if(x->fields==MAX_VALUES || x->key.size+x->text.size+2>MAX_PACKET-x->bytes) {
    fail(x,EXR_LIMIT,"XFA field count or text budget exceeded");return;
  }
  x->bytes+=x->key.size+x->text.size+2;
  if(x->count) {
    update key={.path=x->key.data};
    const update *edit=bsearch(&key,x->edits,x->count,sizeof(*edit),compare);
    if(edit) replace_value(x,node,edit);
    x->fields++;
  } else {
    if(!exr_grow((void **)&x->items,&x->allocated,x->fields+1,sizeof(*x->items))) {
      memory(x);return;
    }
    exr_metadata_entry *item=x->items+x->fields++;
    item->key=exr_copy(x->key.data,x->key.size);
    item->value=exr_copy(x->text.size ? x->text.data : "",x->text.size);
    if(!item->key || !item->value) memory(x);
  }
}
static void XMLCALL end(void *context,const char *name) {
  xfa *x=context;(void)name;
  if(x->status!=EXR_OK || !x->depth) return;
  level *node=x->path+x->depth-1;
  if(x->data && x->depth>x->data) {
    if(!node->skip && !node->group) leaf(x,node);
    x->key.size=node->parent;
    if(x->key.data) x->key.data[x->key.size]=0;
  }
  if(x->data==x->depth) x->data=0;
  if(x->datasets==x->depth) x->datasets=0;
  x->depth--;
}
static exr_status parse(xfa *x,const exr_control *control) {
  if(!x->size || memchr(x->xml,0,x->size))
    return exr_fail(x->error,EXR_UNSUPPORTED,"Expected UTF-8 XFA XML");
  x->parser=XML_ParserCreateNS("UTF-8",'\x1f');
  if(!x->parser) return exr_fail(x->error,EXR_MEMORY,"Cannot allocate XFA parser");
  XML_SetUserData(x->parser,x);
  XML_SetElementHandler(x->parser,start,end);
  XML_SetCharacterDataHandler(x->parser,characters);
  XML_SetCommentHandler(x->parser,comment);
  XML_SetProcessingInstructionHandler(x->parser,instruction);
  XML_SetStartDoctypeDeclHandler(x->parser,doctype);
  XML_SetParamEntityParsing(x->parser,XML_PARAM_ENTITY_PARSING_NEVER);
  for(size_t at=0;at<x->size && x->status==EXR_OK;) {
    size_t n=x->size-at;
    if(n>4096) n=4096;
    x->status=exr_control_poll(control,EXR_STAGE_READ,at,x->size,x->error);
    if(x->status!=EXR_OK) break;
    if(XML_Parse(x->parser,x->xml+at,(int)n,at+n==x->size)==XML_STATUS_ERROR && x->status==EXR_OK)
      x->status=exr_fail(x->error,EXR_FORMAT,"Malformed XFA XML");
    at+=n;
  }
  XML_ParserFree(x->parser);
  x->parser=NULL;
  if(x->status==EXR_OK && !x->found && !x->optional) fail(x,EXR_FORMAT,"Missing XFA datasets element");
  if(x->status==EXR_OK && x->count) {
    if(x->matched!=x->count) fail(x,EXR_ARGUMENT,"Unknown XFA data path");
    else put(x,x->out,x->xml+x->at,x->size-x->at);
  }
  return x->status==EXR_OK ? exr_control_poll(control,EXR_STAGE_READ,x->size,x->size,x->error) : x->status;
}

static exr_status packet(exr_pdf_file *file,uint32_t form,exr_pdf_xfa_packet *p,
                         const char *wanted,int writing,exr_error *e) {
  uint32_t id;
  exr_status status=exr_pdf_resolve(file,exr_pdf_get(file,form,"XFA"),&id,e);
  if(status!=EXR_OK) return status;
  p->container=id;
  p->stream=p->slot=EXR_PDF_NONE;
  const exr_pdf_value *v=exr_pdf_value_at(file,id);
  if(!v || v->kind==EXR_PDF_NULL) return EXR_OK;
  if(v->kind==EXR_PDF_STREAM) p->stream=id;
  else if(v->kind==EXR_PDF_ARRAY) {
    unsigned pairs=0;
    for(uint32_t at=v->first;at!=EXR_PDF_NONE;) {
      if(++pairs>256) return exr_fail(e,EXR_LIMIT,"XFA packet count limit");
      uint32_t key,raw=exr_pdf_value_at(file,at)->next;
      if(raw==EXR_PDF_NONE) return exr_fail(e,EXR_FORMAT,"Incomplete XFA packet pair");
      uint32_t next=exr_pdf_value_at(file,raw)->next;
      status=exr_pdf_resolve(file,at,&key,e);
      if(status!=EXR_OK) return status;
      v=exr_pdf_value_at(file,key);
      if(!v || v->kind!=EXR_PDF_STRING) return exr_fail(e,EXR_FORMAT,"Invalid XFA packet name");
      size_t n; const unsigned char *name=exr_pdf_bytes(file,key,&n);
      if(n==strlen(wanted) && !memcmp(name,wanted,n)) {
        if(p->slot!=EXR_PDF_NONE) return exr_fail(e,EXR_FORMAT,"Duplicate XFA %s packet",wanted);
        p->slot=raw;
        status=exr_pdf_resolve(file,raw,&p->stream,e);
        if(status!=EXR_OK) return status;
        v=exr_pdf_value_at(file,p->stream);
        if(!v || v->kind!=EXR_PDF_STREAM) return exr_fail(e,EXR_FORMAT,"XFA %s requires a stream",wanted);
      } else if(writing && n==9 && !memcmp(name,"signature",9))
        return exr_fail(e,EXR_UNSUPPORTED,"Cannot edit signed XFA XML");
      at=next;
    }
  } else return exr_fail(e,EXR_FORMAT,"Expected an XFA stream or packet array");
  return EXR_OK;
}

static exr_status read_packet(xfa *x,exr_pdf_file *file,uint32_t stream,const exr_control *control) {
  const unsigned char *data;
  exr_status status=exr_pdf_stream_data(file,stream,&data,&x->size,x->error);
  if(status!=EXR_OK) return status;
  if(x->size>MAX_PACKET) return exr_fail(x->error,EXR_LIMIT,"XFA packet exceeds 8 MiB");
  x->xml=(const char *)data;
  status=parse(x,control);
  free(x->key.data);free(x->text.data);free(x->names.data);free(x->siblings);
  return status;
}
/* Resolve all packet IDs before borrowing XML. Loading an indirect packet
   can relocate values, and a single XDP stream may omit datasets entirely. */
exr_status exr_pdf_xfa_packets(exr_pdf_file *file,const exr_control *control,const unsigned char **xml,
  size_t *length,exr_metadata_entry **values,size_t *count,exr_error *e) {
  exr_pdf_xfa_packet layout={0},data={0};
  uint32_t form;
  exr_status status=exr_pdf_resolve(file,exr_pdf_get(file,exr_pdf_root(file),"AcroForm"),&form,e);
  if(status==EXR_OK) status=packet(file,form,&layout,"template",0,e);
  if(status!=EXR_OK || layout.stream==EXR_PDF_NONE) return status;
  status=packet(file,form,&data,"datasets",0,e);
  if(status!=EXR_OK) return status;
  if(data.stream!=EXR_PDF_NONE) {
    xfa x={.error=e,.optional=data.stream==layout.stream};
    status=read_packet(&x,file,data.stream,control);
    if(status!=EXR_OK) { exr_metadata_free(x.items,x.fields);return status; }
    *values=x.items;*count=x.fields;
  }
  status=exr_pdf_stream_data(file,layout.stream,xml,length,e);
  if(status==EXR_OK && *length>MAX_PACKET) return exr_fail(e,EXR_LIMIT,"XFA template exceeds 8 MiB");
  return status;
}
static exr_status xfa_snapshot(exr_fixed_document *document,const void *data,size_t size,const exr_control *control,
                             exr_metadata_entry **out,size_t *count,exr_error *e) {
  exr_pdf_file *file=NULL;
  exr_pdf_xfa_packet p={0};
  uint32_t form=EXR_PDF_NONE;
  if(out) *out=NULL;
  if(count) *count=0;
  if(!out || !count) return exr_fail(e,EXR_ARGUMENT,"Missing XFA snapshot output");
  exr_status status=exr_control_cancel(control,e);
  /* No revision is emitted. Unrelated images must not spend the packet's
     stream budget or cause extraction to fail on a document without XFA. */
  if(status==EXR_OK) status=document ? exr_pdf_snapshot_begin(document,control,&file,e) :
    exr_pdf_open_snapshot(data,size,control,&file,e);
  if(status!=EXR_OK) return status;
  exr_pdf_control(file,control);
  status=exr_pdf_resolve(file,exr_pdf_get(file,exr_pdf_root(file),"AcroForm"),&form,e);
  if(status==EXR_OK) status=packet(file,form,&p,"datasets",0,e);
  if(status==EXR_OK && p.stream!=EXR_PDF_NONE) {
    xfa x={.error=e};
    status=read_packet(&x,file,p.stream,control);
    if(status==EXR_OK) { *out=x.items;*count=x.fields; }
    else exr_metadata_free(x.items,x.fields);
  }
  exr_pdf_snapshot_end(document,file,status);
  return status;
}
exr_status exr_pdf_xfa_read(const void *data,size_t size,const exr_control *control,
  exr_metadata_entry **out,size_t *count,exr_error *e) {
  return xfa_snapshot(NULL,data,size,control,out,count,e);
}
exr_status exr_pdf_document_xfa(exr_fixed_document *document,const exr_control *control,
  exr_metadata_entry **out,size_t *count,exr_error *e) {
  return xfa_snapshot(document,NULL,0,control,out,count,e);
}
exr_status exr_pdf_prepare_xfa(form_reader *r,const exr_pdf_form_change *changes,size_t n,
                               const size_t *indices,exr_pdf_xfa_packet *p) {
  exr_status status=packet(r->file,r->acroform,p,"datasets",1,r->error);
  if(status!=EXR_OK) return status;
  if(p->stream==EXR_PDF_NONE) return exr_fail(r->error,EXR_ARGUMENT,"No XFA data packet");
  if(r->count && exr_pdf_get(r->file,r->acroform,"CO")!=EXR_PDF_NONE)
    return exr_fail(r->error,EXR_UNSUPPORTED,"XFA form also requires AcroForm calculation");
  xfa x={.error=r->error,.count=n,.out=&p->xml};
  x.edits=calloc(n,sizeof(*x.edits));
  if(!x.edits) return exr_fail(r->error,EXR_MEMORY,"XFA update allocation failed");
  for(size_t i=0;i<n;i++) {
    const char *value=changes[i].values[0],*old=NULL;
    status=exr_xml_text(value,strlen(value),"XFA field",r->error);
    if(status!=EXR_OK) break;
    if(r->count) {
      const exr_pdf_form_field *f=r->fields+indices[i];
      if(f->kind!=EXR_PDF_FIELD_TEXT || f->value_count>1) {
        status=exr_fail(r->error,EXR_UNSUPPORTED,"Expected a matching XFA text field");break;
      }
      old=f->value_count ? f->values[0] : "";
    }
    x.edits[i]=(update){changes[i].name,value,old};
  }
  if(status==EXR_OK) {
    qsort(x.edits,n,sizeof(*x.edits),compare);
    status=read_packet(&x,r->file,p->stream,&r->options.control);
  }
  free(x.edits);
  return status;
}
