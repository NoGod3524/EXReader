/* SPDX-License-Identifier: MIT */
#include "pdf_form_internal.h"
#include <expat.h>

/* XFA 3.3, template, occurrence and data binding. The event parser records
   only layout containers, field metadata and inert calculation text. */
enum { NODE_LIMIT=32768, FIELD_LIMIT=4096, PACKET_LIMIT=8*1024*1024, PATH_LIMIT=4096,
       DEPTH_LIMIT=64, WORK_LIMIT=1048576 };
enum { POSITION, TOP_BOTTOM, LEFT_RIGHT, RIGHT_LEFT, ROW, TABLE, REVERSE_ROW };
enum { BIND_DEFAULT,BIND_NONE,BIND_GLOBAL,BIND_REF };
enum { SKIP, XDP, TEMPLATE, CONTAINER, FIELD, DRAW, UI, CAPTION, VALUE, ITEMS, CALC,
       TEXT, PAGESET, AREA, STYLE, READY };
typedef struct {
  char *name,*ref,*value,*caption,*script,*on,*off,*widths,*master,*ready;
  double x,y,w,h,min_h,left,right,top,bottom;
  unsigned role,layout,binding,flags,language,start,minimum,maximum,initial;
  unsigned previous,before,after,span,end,index,data_index,max_length,exclude,keep,children[2];
  exr_pdf_xfa_kind kind;
} element;
typedef struct { unsigned type,node; char **capture; } frame;
typedef struct { double x,y,w,h,start;unsigned content; } sheet;
typedef struct {
  element *nodes;size_t allocated;
  unsigned used,depth,found,inside,events,visits,fields;
  frame stack[DEPTH_LIMIT+1];
  sheet sheets[64];
  unsigned page_area,has_master,master_page,master_count,measuring;
  XML_Parser parser;
  exr_buffer characters;
  const exr_control *control;
  exr_error *error;
  exr_status status;
  exr_metadata_entry *values;
  size_t count,bytes;
  char som[PATH_LIMIT+1];
  exr_pdf_xfa_field *items;
  exr_pdf_xfa_formula *formulas;
} layout;

static void fail(layout *l,exr_status status,const char *why) {
  if(l->status!=EXR_OK) return;
  l->status=exr_fail(l->error,status,"%s",why);
  if(l->parser) XML_StopParser(l->parser,XML_FALSE);
}
static char *copy(layout *l,const char *text) {
  if(!text || l->status!=EXR_OK) return NULL;
  size_t n=strlen(text);
  if(n>=PACKET_LIMIT-l->bytes) { fail(l,EXR_LIMIT,"XFA snapshot size limit");return NULL; }
  char *s=exr_copy(text,n);
  if(!s) fail(l,EXR_MEMORY,"XFA snapshot allocation failed");
  else l->bytes+=n+1;
  return s;
}
static const char *attr(const char **a,const char *name) {
  for(;*a;a+=2) if(!strcmp(*a,name)) return a[1];
  return "";
}
static unsigned number(const char *s,unsigned fallback) {
  if(!*s) return fallback;
  unsigned n=0;
  for(;*s;s++) {
    if(*s<'0' || *s>'9' || n>100000) return fallback;
    n=n*10+(*s-'0');
  }
  return n;
}
static double measure(const char *s,unsigned *flags) {
  if(!*s) return 0;
  char *end;
  double v=exr_strtod(s,&end);
  if(s==end || !isfinite(v)) { *flags|=EXR_PDF_XFA_APPROXIMATE;return 0; }
  if(!*end || !strcmp(end,"in")) v*=72;
  else if(!strcmp(end,"mm")) v*=72/25.4;
  else if(!strcmp(end,"cm")) v*=72/2.54;
  else if(!strcmp(end,"px")) v*=.75;
  else if(strcmp(end,"pt")) { *flags|=EXR_PDF_XFA_APPROXIMATE;return 0; }
  if(fabs(v)>1000000) { *flags|=EXR_PDF_XFA_APPROXIMATE;return 0; }
  return v;
}
static const char *local(const char *full) {
  const char *sep=strchr(full,'\x1f');
  return sep ? sep+1 : full;
}
static unsigned mode(const char *s,unsigned *flags) {
  const char *names[]={"position","tb","lr-tb","rl-tb","row","table","rl-row"};
  if(!*s) return POSITION;
  for(unsigned i=0;i<sizeof(names)/sizeof(names[0]);i++) if(!strcmp(s,names[i])) return i;
  *flags|=EXR_PDF_XFA_APPROXIMATE;return POSITION;
}
static void add_element(layout *l,frame *f,unsigned role,const char **a) {
  if(l->used==NODE_LIMIT) { fail(l,EXR_LIMIT,"XFA template node limit");return; }
  if(!exr_grow((void **)&l->nodes,&l->allocated,l->used+1,sizeof(*l->nodes))) {
    fail(l,EXR_MEMORY,"XFA template allocation failed");return;
  }
  element *n=l->nodes+l->used;
  *n=(element){.role=role,.minimum=1,.maximum=1,.initial=1,.span=1};
  n->start=l->stack[l->depth-1].type==TEMPLATE ? 0 : f->node+1;
  if(n->start && !*l->nodes[n->start-1].name && l->nodes[n->start-1].role==CONTAINER)
    n->start=l->nodes[n->start-1].start;
  f->type=role;f->node=l->used++;
  n->name=copy(l,attr(a,"name"));
  if(!n->name) return;
  if(strlen(n->name)>1024) { fail(l,EXR_LIMIT,"XFA name limit");return; }
  n->layout=mode(attr(a,"layout"),&n->flags);
  n->x=measure(attr(a,"x"),&n->flags);n->y=measure(attr(a,"y"),&n->flags);
  n->w=measure(attr(a,"w"),&n->flags);n->h=measure(attr(a,"h"),&n->flags);
  if(n->w<=0) n->w=measure(attr(a,"minW"),&n->flags);
  if(n->h<=0) {
    n->min_h=measure(attr(a,"minH"),&n->flags);
    if(role!=CONTAINER) n->h=n->min_h;
  }
  const char *access=attr(a,"access"),*presence=attr(a,"presence"),*columns=attr(a,"columnWidths");
  if(*columns) n->widths=copy(l,columns);
  n->span=!strcmp(attr(a,"colSpan"),"-1") ? 4096 : number(attr(a,"colSpan"),1);
  if(*access && strcmp(access,"open")) n->flags|=EXR_PDF_XFA_READ_ONLY;
  if(!strcmp(presence,"inactive") || !strcmp(presence,"hidden")) n->exclude=1;
  if(n->exclude || !strcmp(presence,"invisible")) n->flags|=EXR_PDF_XFA_HIDDEN;
  if(*attr(a,"use") || *attr(a,"usehref") || number(attr(a,"rotate"),0) ||
     (*attr(a,"anchorType") && strcmp(attr(a,"anchorType"),"topLeft"))) n->flags|=EXR_PDF_XFA_APPROXIMATE;
  if(role==FIELD) n->kind=EXR_PDF_XFA_TEXT;
}
static void field_ui(element *n,const char *name,const char **a) {
  if(!strcmp(name,"textEdit") || !strcmp(name,"defaultUi")) {
    if(number(attr(a,"multiLine"),0)) n->flags|=EXR_PDF_XFA_MULTILINE;
  } else if(!strcmp(name,"numericEdit")) n->kind=EXR_PDF_XFA_NUMERIC;
  else if(!strcmp(name,"dateTimeEdit")) n->kind=EXR_PDF_XFA_DATE;
  else if(!strcmp(name,"checkButton")) n->kind=EXR_PDF_XFA_CHECK;
  else if(!strcmp(name,"choiceList")) n->kind=EXR_PDF_XFA_CHOICE;
  else if(!strcmp(name,"button")) n->kind=EXR_PDF_XFA_BUTTON;
  else if(!strcmp(name,"signature")) n->kind=EXR_PDF_XFA_SIGNATURE;
  else if(strcmp(name,"picture") && strcmp(name,"extras")) n->kind=EXR_PDF_XFA_OTHER;
}
static int template_name(const char *name) {
  static const char prefix[]="http://www.xfa.org/schema/xfa-template/";
  const char *sep=strchr(name,'\x1f');
  if(!sep) return 1;
  return !strncmp(name,prefix,sizeof(prefix)-1) && sep>name+sizeof(prefix) && sep[-1]=='/';
}
static void capture(layout *l,frame *f,char **dest) {
  if(*dest) return;
  f->type=TEXT;f->capture=dest;
  l->characters.size=0;
}
static void XMLCALL start(void *context,const char *full,const char **a) {
  layout *l=context;
  if(l->depth==DEPTH_LIMIT || ++l->events>524288) {
    fail(l,EXR_LIMIT,"XFA template XML limit");return;
  }
  const char *tag=local(full);
  frame parent=l->stack[l->depth++];
  frame *f=l->stack+l->depth;
  *f=(frame){.node=parent.node};
  if(l->depth==1 && !strcmp(full,"http://ns.adobe.com/xdp/\x1fxdp")) { f->type=XDP;return; }
  if((l->depth==1 || parent.type==XDP) && !strcmp(tag,"template") && template_name(full)) {
    if(l->found++) { fail(l,EXR_FORMAT,"Duplicate XFA template");return; }
    f->type=TEMPLATE;l->inside=l->depth;return;
  }
  if(!l->inside || !parent.type || !template_name(full)) return;
  if(parent.type==TEMPLATE || parent.type==CONTAINER || parent.type==AREA) {
    if(!strcmp(tag,"subform") || !strcmp(tag,"subformSet") || !strcmp(tag,"exclGroup") ||
       !strcmp(tag,"field") || !strcmp(tag,"draw")) {
      unsigned role=!strcmp(tag,"field") ? FIELD : !strcmp(tag,"draw") ? DRAW : CONTAINER;
      add_element(l,f,role,a);return;
    }
    if(!strcmp(tag,"pageSet")) { add_element(l,f,PAGESET,a);return; }
  }
  if(parent.type==PAGESET) {
    if(!strcmp(tag,"pageArea")) {
      if(l->page_area==64) { fail(l,EXR_LIMIT,"XFA page area limit");return; }
      l->page_area++;add_element(l,f,AREA,a);
    }
    return;
  }
  if(parent.type==AREA) {
    unsigned flags=0;
    sheet *page=l->sheets+l->page_area-1;
    if(!strcmp(tag,"medium") && !page->content) {
      int landscape=!strcmp(attr(a,"orientation"),"landscape");
      page->w=measure(attr(a,landscape ? "long" : "short"),&flags);
      page->h=measure(attr(a,landscape ? "short" : "long"),&flags);
    } else if(!strcmp(tag,"contentArea") && !page->content++) {
      page->x=measure(attr(a,"x"),&flags);page->y=measure(attr(a,"y"),&flags);
      page->w=measure(attr(a,"w"),&flags);page->h=measure(attr(a,"h"),&flags);
    }
    return;
  }
  if(!l->used || parent.type==TEMPLATE) return;
  element *n=l->nodes+parent.node;
  if(parent.type==CONTAINER || parent.type==FIELD || parent.type==DRAW) {
    if(!strcmp(tag,"occur")) {
      n->minimum=number(attr(a,"min"),1);
      n->initial=number(attr(a,"initial"),n->minimum);
      n->maximum=!strcmp(attr(a,"max"),"-1") ? FIELD_LIMIT : number(attr(a,"max"),1);
      if(n->minimum>FIELD_LIMIT || n->initial>FIELD_LIMIT) fail(l,EXR_LIMIT,"XFA initial occurrence limit");
    } else if(!strcmp(tag,"bind")) {
      const char *match=attr(a,"match");
      if(!strcmp(match,"none")) n->binding=BIND_NONE;
      else if(!strcmp(match,"global")) n->binding=BIND_GLOBAL;
      else if(!strcmp(match,"dataRef")) {
        n->binding=BIND_REF;free(n->ref);n->ref=copy(l,attr(a,"ref"));
      }
    } else if(!strcmp(tag,"margin") && parent.type==CONTAINER) {
      n->top=measure(attr(a,"topInset"),&n->flags);n->left=measure(attr(a,"leftInset"),&n->flags);
      n->bottom=measure(attr(a,"bottomInset"),&n->flags);n->right=measure(attr(a,"rightInset"),&n->flags);
    } else if(!strcmp(tag,"keep")) {
      const char *intact=attr(a,"intact");
      n->keep=!strcmp(intact,"pageArea") || !strcmp(intact,"contentArea");
    } else if(!strcmp(tag,"breakBefore") && !strcmp(attr(a,"targetType"),"pageArea")) n->before=1;
    else if(!strcmp(tag,"breakAfter") && !strcmp(attr(a,"targetType"),"pageArea")) n->after=1;
    else if(!strcmp(tag,"break")) {
      n->before=!strcmp(attr(a,"before"),"pageArea");n->after=!strcmp(attr(a,"after"),"pageArea");
    } else if(parent.type==FIELD) {
      if(!strcmp(tag,"ui")) f->type=UI;
      else if(!strcmp(tag,"value")) f->type=VALUE;
      else if(!strcmp(tag,"caption")) f->type=CAPTION;
      else if(!strcmp(tag,"items")) f->type=ITEMS;
      else if(!strcmp(tag,"calculate")) f->type=CALC;
      else if(!strcmp(tag,"event") && !strcmp(attr(a,"ref"),"$layout") && !strcmp(attr(a,"activity"),"ready"))
        f->type=READY;
      else if(!strcmp(tag,"validate") && !strcmp(attr(a,"nullTest"),"error")) n->flags|=EXR_PDF_XFA_REQUIRED;
    }
  } else if(parent.type==UI) field_ui(n,tag,a);
  else if(parent.type==CAPTION && !strcmp(tag,"value")) f->type=STYLE;
  else if(parent.type==STYLE && !strcmp(tag,"text")) capture(l,f,&n->caption);
  else if(parent.type==VALUE && (!strcmp(tag,"text") || !strcmp(tag,"integer") || !strcmp(tag,"decimal") ||
          !strcmp(tag,"float") || !strcmp(tag,"date") || !strcmp(tag,"dateTime") || !strcmp(tag,"boolean"))) {
    n->max_length=number(attr(a,"maxChars"),0);
    capture(l,f,&n->value);
  } else if(parent.type==ITEMS && (!strcmp(tag,"text") || !strcmp(tag,"integer") || !strcmp(tag,"boolean"))) {
    if(!n->on) capture(l,f,&n->on);
    else if(!n->off) capture(l,f,&n->off);
  } else if(parent.type==READY && !strcmp(tag,"script") && !strcmp(attr(a,"contentType"),"application/x-javascript")) {
    capture(l,f,&n->ready);
  } else if(parent.type==CALC && !strcmp(tag,"script") && !n->script) {
    const char *mime=attr(a,"contentType");
    n->language=!*mime || !strcmp(mime,"application/x-formcalc") ? 1 :
                !strcmp(mime,"application/x-javascript") ? 2 : 3;
    capture(l,f,&n->script);
  }
}
static void XMLCALL characters(void *context,const char *s,int len) {
  layout *l=context;
  if(l->stack[l->depth].capture && l->status==EXR_OK) {
    if((size_t)len>65536-l->characters.size) fail(l,EXR_LIMIT,"XFA field text limit");
    else if(!exr_append(&l->characters,s,(size_t)len)) fail(l,EXR_MEMORY,"XFA field allocation failed");
  }
}
static void XMLCALL end(void *context,const char *name) {
  layout *l=context;
  (void)name;
  if(!l->depth) return;
  frame *f=l->stack+l->depth--;
  if(l->status!=EXR_OK) return;
  if(f->type==TEMPLATE) l->inside=0;
  if(f->type==CONTAINER || f->type==FIELD || f->type==DRAW || f->type==PAGESET || f->type==AREA)
    l->nodes[f->node].end=l->used;
  if(f->capture) {
    if(!exr_append(&l->characters,"",1)) fail(l,EXR_MEMORY,"XFA field allocation failed");
    else *f->capture=copy(l,l->characters.data);
  }
}
static void XMLCALL doctype(void *context,const char *name,const char *system,const char *public_id,int subset) {
  (void)name;(void)system;(void)public_id;(void)subset;
  fail(context,EXR_UNSUPPORTED,"XFA template DTD is unsupported");
}


static int by_path(const void *a,const void *b) {
  return strcmp(((const exr_metadata_entry *)a)->key,((const exr_metadata_entry *)b)->key);
}
static const char *lookup(layout *l,const char *key,int group) {
  if(!*key || !l->count) return NULL;
  size_t len=strlen(key),lo=0,hi=l->count;
  while(lo<hi) {
    size_t m=lo+(hi-lo)/2;
    if(strcmp(l->values[m].key,key)<0) lo=m+1;else hi=m;
  }
  if(lo==l->count) return NULL;
  const exr_metadata_entry *item=l->values+lo;
  if(!group) return !strcmp(item->key,key) ? item->value : NULL;
  return !strncmp(key,item->key,len) && item->key[len]=='.' ? item->key : NULL;
}
static int component(char *key,const char *s,size_t length,unsigned index) {
  size_t at=strlen(key);
  if(!length || at+length*2+16>PATH_LIMIT) return 0;
  if(at) key[at++]='.';
  for(size_t i=0;i<length;i++) {
    if(s[i]=='.') key[at++]='\\';
    key[at++]=s[i];
  }
  snprintf(key+at,PATH_LIMIT-at,"[%u]",index);
  return 1;
}
/* A dataRef accepts explicit scalar/group paths. The repeat index replaces
   [*]. Leave unsupported SOM syntax unbound rather than guessing a target. */
static int reference(layout *l,char *key,const char *s,unsigned index) {
  if(!s) return 0;
  if(!strncmp(s,"$record.",8)) {
    if(!l->count) return 0;
    const char *end=strchr(l->values[0].key,']');
    if(!end || (size_t)(end-l->values[0].key)>=PATH_LIMIT) return 0;
    size_t n=(size_t)(end-l->values[0].key)+1;
    memcpy(key,l->values[0].key,n);key[n]=0;s+=8;
  } else if(!strncmp(s,"$data.",6)) { key[0]=0;s+=6; }
  else if(!strncmp(s,"xfa.datasets.data.",18)) { key[0]=0;s+=18; }
  else if(!strncmp(s,"$.",2)) s+=2;
  if(!*s) return 0;
  while(*s) {
    const char *name=s;
    while(*s && *s!='.' && *s!='[') {
      if(strchr(" \\$()#@*]",*s)) return 0;
      s++;
    }
    size_t length=(size_t)(s-name);
    unsigned value=0;
    if(*s=='[') {
      s++;
      if(*s=='*') { s++;value=index; }
      else {
        if(*s<'0' || *s>'9') return 0;
        while(*s>='0' && *s<='9') {
          value=value*10+(*s++-'0');
          if(value>FIELD_LIMIT) return 0;
        }
      }
      if(*s++!=']') return 0;
    }
    if(!component(key,name,length,value)) return 0;
    if(*s && (*s++!='.' || !*s)) return 0;
  }
  return 1;
}
static int work(layout *l) {
  if(l->status!=EXR_OK) return 0;
  if(++l->visits>WORK_LIMIT) { fail(l,EXR_LIMIT,"XFA layout work limit");return 0; }
  if(!(l->visits&255)) l->status=exr_control_cancel(l->control,l->error);
  return l->status==EXR_OK;
}
static const char *binding(layout *l,const element *n,unsigned index,const char *base,char *path) {
  int group=n->role==CONTAINER;
  strcpy(path,base);
  if(n->binding==BIND_NONE || n->role==DRAW) return NULL;
  if(n->binding==BIND_REF) {
    if(!reference(l,path,n->ref,index)) { path[0]=0;return NULL; }
  } else if(!*n->name) return NULL;
  else if(n->binding==BIND_GLOBAL && !group) {
    path[0]=0;
    if(!component(path,n->name,strlen(n->name),0)) return NULL;
    size_t length=strlen(path);
    const exr_metadata_entry *match=NULL;
    for(size_t i=0;i<l->count && work(l);i++) {
      const char *key=l->values[i].key;
      size_t len=strlen(key);
      if(len>=length && (len==length || key[len-length-1]=='.') && !strcmp(key+len-length,path)) {
        if(match) return NULL;
        match=l->values+i;
      }
    }
    if(!match || strlen(match->key)>PATH_LIMIT) return NULL;
    strcpy(path,match->key);return match->value;
  } else if(!component(path,n->name,strlen(n->name),index)) {
    fail(l,EXR_LIMIT,"XFA data path limit");return NULL;
  }
  return lookup(l,path,group);
}
/* Consecutive content areas can have different margins and heights. Only
   the final area repeats. Avoid creating an extra page from unit roundoff. */
static const sheet *locate(layout *l,double y,size_t *index,double *start) {
  unsigned i=0;
  while(i+1<l->page_area && y+1e-6>=l->sheets[i+1].start) i++;
  const sheet *p=l->sheets+i;
  double extra=floor(fmax(0,y+1e-6-p->start)/p->h);
  if(!isfinite(extra) || extra>65535) {
    fail(l,EXR_LIMIT,"XFA page count limit");extra=0;
  }
  if(index) *index=i+(size_t)extra;
  *start=p->start+extra*p->h;
  return p;
}
static int page_expression(const char *s,const char *rhs) {
  const char *tokens[]={"this.rawValue","=",rhs};
  for(unsigned i=0;i<3;i++) {
    s+=strspn(s," \r\n\t");
    size_t n=strlen(tokens[i]);
    if(strncmp(s,tokens[i],n)) return 0;
    s+=n;
  }
  s+=strspn(s," \r\n\t");
  if(*s==';') s++;
  return !s[strspn(s," \r\n\t")];
}
static void emit(layout *l,const element *n,const char *path,const char *value,double x,double y,
                 double w,double h,unsigned flags) {
  if(l->fields==FIELD_LIMIT) { fail(l,EXR_LIMIT,"XFA layout field limit");return; }
  if(!isfinite(y) || y< -1000000) { fail(l,EXR_LIMIT,"XFA page limit");return; }
  unsigned i=l->fields++;
  exr_pdf_xfa_field *field=l->items+i;
  field->name=copy(l,n->name);
  field->template_path=copy(l,l->som);
  if(value) field->path=copy(l,path);
  char label[24];
  if(l->master_page && n->ready && !n->language) {
    unsigned number=page_expression(n->ready,"xfa.layout.pageCount()") ? l->master_count :
                    page_expression(n->ready,"xfa.layout.page(this)") ? l->master_page : 0;
    if(number) { snprintf(label,sizeof(label),"%u",number);value=label; }
  }
  field->value=copy(l,value ? value : n->value ? n->value : "");
  field->caption=copy(l,n->caption);
  field->kind=n->kind;
  field->max_length=n->max_length;
  if(n->kind==EXR_PDF_XFA_CHECK) {
    field->on_value=copy(l,n->on ? n->on : "1");
    field->off_value=copy(l,n->off ? n->off : "0");
  }
  if(n->language || n->kind>=EXR_PDF_XFA_CHOICE || l->master_page) flags|=EXR_PDF_XFA_READ_ONLY;
  if(w<=0 || h<=0) flags|=EXR_PDF_XFA_APPROXIMATE;
  field->flags=flags;
  double start;
  const sheet *page=locate(l,y,&field->page,&start);
  field->bounds[0]=x+page->x;
  field->bounds[1]=y+page->y-start;
  field->bounds[2]=w>0 ? w : 0;
  field->bounds[3]=h>0 ? h : 18;
  if(l->master_page) {
    field->page=l->master_page-1;
    field->bounds[0]=x;
    field->bounds[1]=y;
  }
  l->formulas[i]=(exr_pdf_xfa_formula){n->script,n->language,0};
}
static double columns(const char **s,unsigned span,unsigned *flags) {
  if(!*s) return 0;
  double width=0;
  while(span-- && **s) {
    while(**s==' ' || **s=='\t') (*s)++;
    const char *start=*s;
    while(**s && **s!=' ' && **s!='\t') (*s)++;
    size_t n=(size_t)(*s-start);
    if(!n) break;
    if(n>=64) { *flags|=EXR_PDF_XFA_APPROXIMATE;return 0; }
    char token[64];
    memcpy(token,start,n);token[n]=0;
    width+=measure(token,flags);
  }
  return width;
}
static double page_break(layout *l,double y) {
  double start;
  const sheet *page=locate(l,y,NULL,&start);
  return y>start+1e-6 ? start+page->h : start;
}
/* An unstated width can be inferred for positioned containers and tables.
   Measure these once, before repeating the template for each data record. */
static void widths(layout *l) {
  for(unsigned i=l->used;i>0;i--) {
    element *n=l->nodes+i-1;
    if(n->role!=CONTAINER || n->w>0) continue;
    if(n->layout==TABLE && n->widths) {
      const char *s=n->widths;
      n->w=columns(&s,FIELD_LIMIT,&n->flags)+n->left+n->right;
    } else if(n->layout==POSITION) {
      for(unsigned j=i;j<n->end;j=l->nodes[j].end) {
        const element *child=l->nodes+j;
        if(child->exclude || child->role==PAGESET) continue;
        if(child->w<=0) { n->w=0;break; }
        n->w=fmax(n->w,child->x+child->w+n->left+n->right);
      }
    }
  }
}
/* The XML order is preorder; end skips the node's entire subtree. Keep a
   single vertical flow coordinate across page breaks, then localize fields. */
static double arrange(layout *l,unsigned begin,unsigned end,const char *base,unsigned mode,
                      double x,double y,double width,const char *widths,unsigned inherited) {
  double cursor=0,line=0,height=0;
  char path[PATH_LIMIT+1];
  int along=mode==ROW || mode==REVERSE_ROW || mode==LEFT_RIGHT || mode==RIGHT_LEFT;
  for(unsigned i=begin;i<end && work(l);i=l->nodes[i].end) {
    element *n=l->nodes+i;
    if(n->role==PAGESET) {
      if(!n->master) n->master=copy(l,l->som);
      for(unsigned j=i+1;j<n->end;j++) if(l->nodes[j].role==FIELD) l->has_master=1;
      continue;
    }
    unsigned min=n->minimum>n->initial ? n->minimum : n->initial;
    unsigned max=n->maximum<min ? min : n->maximum;
    if(n->binding==BIND_REF && (!n->ref || !strstr(n->ref,"[*]"))) max=min;
    if(n->binding==BIND_GLOBAL || n->binding==BIND_NONE || !*n->name) max=min;
    for(unsigned k=0;k<max && work(l);k++) {
      const char *value=binding(l,n,n->data_index+k,base,path);
      if(!value && k>=min) break;
      size_t prefix=strlen(l->som);
      const char *part=*n->name ? n->name : n->role==FIELD ? "#field" : "#subform";
      if(n->role!=DRAW && !component(l->som,part,strlen(part),n->index+k)) {
        fail(l,EXR_LIMIT,"XFA template path limit");return 0;
      }
      unsigned flags=inherited|n->flags;
      if(l->master_page && n->binding!=BIND_GLOBAL && n->binding!=BIND_REF) value=NULL;
      double w=n->w,h=n->h,dx=mode==POSITION ? n->x : cursor,dy=mode==POSITION ? n->y : line;
      if(mode==ROW || mode==REVERSE_ROW) {
        double cell=columns(&widths,n->span,&flags);
        if(cell>0) w=cell;
      }
      if(w<=0) {
        w=mode==LEFT_RIGHT || mode==RIGHT_LEFT ? width : fmax(width-dx,0);
        if(n->role==FIELD) flags|=EXR_PDF_XFA_APPROXIMATE;
      }
      if(!n->exclude && (mode==LEFT_RIGHT || mode==RIGHT_LEFT) && cursor>0 && cursor+w>width+1e-6) {
        cursor=dx=0;line=dy=height;
      }
      if(mode==RIGHT_LEFT || mode==REVERSE_ROW) dx=width-dx-w;
      const char *cols=n->widths ? n->widths : mode==TABLE ? widths : NULL;
      if(!l->measuring && !n->exclude && mode!=POSITION) {
        double start;
        const sheet *page=locate(l,y+dy,NULL,&start);
        double required=h;
        if(n->role==CONTAINER && n->keep && h<=0) {
          /* Measure one intact instance without pagination or emission.
             Descendant keep rules share this pass, so nesting stays bounded. */
          l->measuring=1;
          required=n->top+n->bottom+arrange(l,i+1,n->end,path,n->layout,0,0,
            fmax(0,w-n->left-n->right),cols,flags);
          l->measuring=0;
        }
        if(n->before || (required>0 && y+dy+required>start+page->h+1e-6))
          line=dy=page_break(l,y+dy)-y;
      }
      if(n->role==CONTAINER) {
        double inside=arrange(l,i+1,n->end,path,n->layout,x+dx+n->left,y+dy+n->top,
          fmax(0,w-n->left-n->right),cols,flags);
        if(h<=0) {
          h=inside+n->top+n->bottom;
          if(mode==POSITION || n->layout==POSITION || !h) h=fmax(n->min_h,h);
        }
      } else if(n->role==FIELD) {
        if(!l->measuring) emit(l,n,path,value,x+dx,y+dy,w,h,flags);
        if(h<=0) h=18;
      }
      l->som[prefix]=0;
      if(n->exclude) continue;
      height=fmax(height,dy+fmax(0,h));
      if(n->after && !l->measuring) height=page_break(l,y+height)-y;
      if(along) cursor+=w;
      else if(mode!=POSITION) line=height;
    }
  }
  return height;
}

/* Page areas are independent of the body flow. Reuse the last area on
   subsequent pages, keeping each occurrence's full SOM path. */
static void masters(layout *l,exr_pdf_file *file,double height) {
  size_t pages=0;
  uint32_t dynamic;
  l->status=exr_pdf_resolve(file,exr_pdf_get(file,exr_pdf_root(file),"NeedsRendering"),&dynamic,l->error);
  if(l->status!=EXR_OK) return;
  const exr_pdf_value *v=exr_pdf_value_at(file,dynamic);
  if(v && v->kind==EXR_PDF_BOOL && v->u.integer) {
    double start;
    locate(l,height-2e-6,&pages,&start);
    pages++;
  } else l->status=exr_pdf_directory_count(file,&pages,l->error);
  if(pages>FIELD_LIMIT) { fail(l,EXR_LIMIT,"XFA master page limit");return; }
  l->master_count=(unsigned)pages;
  for(unsigned i=0;i<l->used && work(l);i++) {
    element *set=l->nodes+i;
    if(set->role!=PAGESET || !set->master || i+1>=set->end) continue;
    unsigned area=i+1,instance=0;
    for(unsigned page=0;page<pages && work(l);page++) {
      element *a=l->nodes+area;
      const char *parent=*set->name ? set->name : "#pageSet";
      const char *title=*a->name ? a->name : "#pageArea";
      strcpy(l->som,set->master);
      if(!component(l->som,parent,strlen(parent),set->index) ||
         !component(l->som,title,strlen(title),a->index+instance++)) {
        fail(l,EXR_LIMIT,"XFA page-area path limit");return;
      }
      l->master_page=page+1;
      arrange(l,area+1,a->end,"",POSITION,0,0,l->sheets[0].w,NULL,EXR_PDF_XFA_APPROXIMATE);
      if(a->end<set->end) { area=a->end;instance=0; }
    }
    l->master_page=0;
  }
}
static void parse(layout *l,const unsigned char *xml,size_t length) {
  if(!length || memchr(xml,0,length)) { fail(l,EXR_UNSUPPORTED,"Expected UTF-8 XFA template");return; }
  l->parser=XML_ParserCreateNS("UTF-8",'\x1f');
  if(!l->parser) { fail(l,EXR_MEMORY,"Cannot create XFA layout parser");return; }
  XML_SetUserData(l->parser,l);
  XML_SetElementHandler(l->parser,start,end);
  XML_SetCharacterDataHandler(l->parser,characters);
  XML_SetStartDoctypeDeclHandler(l->parser,doctype);
  XML_SetParamEntityParsing(l->parser,XML_PARAM_ENTITY_PARSING_NEVER);
  for(size_t at=0;at<length && l->status==EXR_OK;) {
    size_t n=length-at;
    if(n>4096) n=4096;
    l->status=exr_control_poll(l->control,EXR_STAGE_READ,at,length,l->error);
    if(l->status!=EXR_OK) break;
    if(XML_Parse(l->parser,(const char *)xml+at,(int)n,at+n==length)==XML_STATUS_ERROR)
      fail(l,EXR_FORMAT,"Malformed XFA template");
    at+=n;
  }
  XML_ParserFree(l->parser);l->parser=NULL;
  if(l->status==EXR_OK) l->status=exr_control_poll(l->control,EXR_STAGE_READ,length,length,l->error);
}
static void indices(layout *l) {
  unsigned heads[4096]={0},root[2]={0};
  for(unsigned i=0;i<l->used && work(l);i++) {
    element *n=l->nodes+i;
    if(n->role==DRAW && !*n->name) continue;
    /* Anonymous SOM components use the class ordinal across all siblings.
       Their named children share the nearest named ancestor's scope. */
    if(n->role==CONTAINER || n->role==FIELD) {
      unsigned *counters=n->start ? l->nodes[n->start-1].children : root;
      unsigned position=counters[n->role==FIELD]++;
      if(!*n->name) { n->index=position;continue; }
    }
    unsigned hash=n->start;
    for(const unsigned char *s=(const unsigned char *)n->name;*s;s++) hash=hash*33+*s;
    unsigned *head=heads+(hash%4096);
    n->previous=*head;*head=i+1;
    for(unsigned k=n->previous;k && work(l);k=l->nodes[k-1].previous) {
      const element *prev=l->nodes+k-1;
      if(prev->start==n->start && !strcmp(prev->name,n->name)) {
        /* A named draw consumes a SOM index but has no dataset node. */
        n->index=prev->index+1;
        n->data_index=prev->data_index+(prev->role!=DRAW && prev->binding!=BIND_NONE);
        break;
      }
    }
  }
}
void exr_pdf_xfa_layout_free(exr_pdf_xfa_field *fields,size_t count) {
  if(!fields) return;
  for(size_t i=0;i<count;i++) {
    exr_pdf_xfa_field *f=fields+i;
    free((void *)f->name);free((void *)f->path);free((void *)f->value);
    free((void *)f->caption);free((void *)f->on_value);free((void *)f->off_value);
    free((void *)f->template_path);
  }
  free(fields);
}
static exr_status snapshot(exr_fixed_document *doc,const void *data,size_t size,const exr_control *control,
    const exr_pdf_form_change *changes,size_t edits,int preview,exr_pdf_xfa_field **out,size_t *count,exr_error *e) {
  if(out) *out=NULL;
  if(count) *count=0;
  if(!out || !count || edits>FIELD_LIMIT || (edits && !changes) || (preview && !doc))
    return exr_fail(e,EXR_ARGUMENT,"Invalid XFA layout input or outputs");
  exr_pdf_file *file=NULL;
  exr_status status=exr_control_cancel(control,e);
  if(status!=EXR_OK) return status;
  status=doc ? exr_pdf_snapshot_begin(doc,control,&file,e) : exr_pdf_open_snapshot(data,size,control,&file,e);
  if(status!=EXR_OK) return status;
  exr_pdf_control(file,control);
  const unsigned char *xml=NULL;
  size_t length=0;
  layout l={.error=e,.control=control};
  l.status=exr_pdf_xfa_packets(file,control,&xml,&length,&l.values,&l.count,e);
  if(!l.status && xml) parse(&l,xml,length);
  if(!l.status && l.used) {
    indices(&l);
    widths(&l);
    if(l.count) qsort(l.values,l.count,sizeof(*l.values),by_path);
    if(!l.page_area) l.page_area=1;
    for(unsigned i=0;i<l.page_area;i++) {
      sheet *p=l.sheets+i;
      if(p->w<=0) p->w=612;
      if(p->h<=0) p->h=792;
      if(i) p->start=l.sheets[i-1].start+l.sheets[i-1].h;
    }
    l.items=calloc(FIELD_LIMIT,sizeof(*l.items));
    l.formulas=calloc(FIELD_LIMIT,sizeof(*l.formulas));
    if(!l.items || !l.formulas) fail(&l,EXR_MEMORY,"XFA field allocation failed");
    if(!l.status) {
      double height=arrange(&l,0,l.used,"",TOP_BOTTOM,0,0,l.sheets[0].w,NULL,0);
      if(!l.status && l.has_master) masters(&l,file,height);
    }
    if(!l.status && l.fields) l.status=exr_pdf_xfa_widgets(file,l.items,l.fields,control,e);
  }
  exr_pdf_snapshot_end(doc,file,l.status);
  if(!l.status) l.status=exr_pdf_xfa_calculate(l.items,l.formulas,l.fields,l.values,l.count,
                                             changes,edits,preview,control,e);
  for(unsigned i=0;i<l.used;i++) {
    element *n=l.nodes+i;
    free(n->name);free(n->ref);free(n->value);free(n->caption);free(n->script);
    free(n->on);free(n->off);free(n->widths);free(n->master);free(n->ready);
  }
  free(l.formulas);free(l.nodes);free(l.characters.data);
  exr_metadata_free(l.values,l.count);
  if(!l.status && l.fields) { *out=l.items;*count=l.fields; }
  else exr_pdf_xfa_layout_free(l.items,l.fields);
  return l.status;
}
exr_status exr_pdf_xfa_layout_read(const void *data,size_t size,const exr_control *control,
  exr_pdf_xfa_field **out,size_t *count,exr_error *e) {
  return snapshot(NULL,data,size,control,NULL,0,0,out,count,e);
}
exr_status exr_pdf_document_xfa_layout(exr_fixed_document *doc,const exr_control *control,
  exr_pdf_xfa_field **out,size_t *count,exr_error *e) {
  return snapshot(doc,NULL,0,control,NULL,0,0,out,count,e);
}
exr_status exr_pdf_document_xfa_preview(exr_fixed_document *doc,const exr_pdf_form_change *changes,
  size_t edits,const exr_control *control,exr_pdf_xfa_field **out,size_t *count,exr_error *e) {
  return snapshot(doc,NULL,0,control,changes,edits,1,out,count,e);
}
exr_status exr_pdf_xfa_write_calculated(const void *data,size_t size,const exr_pdf_form_change *changes,
  size_t count,const exr_pdf_form_write_options *options,void **out,size_t *out_size,exr_error *e) {
  exr_pdf_xfa_field *fields=NULL;
  size_t total=0;
  if(out) *out=NULL;
  if(out_size) *out_size=0;
  if(!out || !out_size || !count || count>FIELD_LIMIT || !changes ||
     (options && (options->struct_size<sizeof(*options) || options->struct_size>4096)))
    return exr_fail(e,EXR_ARGUMENT,"Invalid XFA calculated update");
  const exr_control *control=options ? &options->control : NULL;
  exr_status status=snapshot(NULL,data,size,control,changes,count,0,&fields,&total,e);
  if(status!=EXR_OK) return status;
  exr_pdf_form_change *plan=calloc(count+total,sizeof(*plan));
  if(!plan) status=exr_fail(e,EXR_MEMORY,"XFA calculation plan allocation failed");
  else {
    memcpy(plan,changes,count*sizeof(*changes));
    for(size_t i=0;i<total;i++) {
      exr_pdf_xfa_field *f=fields+i;
      if(f->calculation!=EXR_PDF_XFA_COMPUTED) continue;
      plan[count++]=(exr_pdf_form_change){f->path,&f->value,1};
    }
    status=exr_pdf_xfa_write(data,size,plan,count,options,out,out_size,e);
  }
  free(plan);exr_pdf_xfa_layout_free(fields,total);
  return status;
}
