/* SPDX-License-Identifier: MIT */
#include "pdf_form_internal.h"

/* Closed numeric grammar for local form calculations. Read only bound
   scalar siblings, absolute $record/$data paths and one [*] in aggregates.
   No event handlers, object traversal, dynamic names or external calls. */
enum { MAX_DEPTH=40, MAX_WORK=2097152, MAX_PATH=4096 };
typedef struct {
  exr_pdf_xfa_field *fields;
  exr_pdf_xfa_formula *formulas;
  const exr_metadata_entry *data;
  size_t leaves;
  size_t count,steps,bytes;
  const exr_control *control;
  exr_error *error;
  exr_status status;
} model;
typedef struct {
  model *m;
  size_t index;
  const char *cursor;
  exr_pdf_xfa_calculation failure;
  unsigned javascript;
} parser;
typedef struct {
  unsigned count;
  double sum,correction,low,high;
} aggregate;

static void fail(parser *p,exr_pdf_xfa_calculation reason) {
  if(!p->failure) p->failure=reason;
}
static int step(model *m) {
  if(m->status!=EXR_OK) return 0;
  if(++m->steps>MAX_WORK) m->status=exr_fail(m->error,EXR_LIMIT,"XFA calculation work limit");
  else if(!(m->steps&255)) m->status=exr_control_cancel(m->control,m->error);
  return m->status==EXR_OK;
}
static int space(char ch) { return ch==' ' || ch=='\t' || ch=='\n' || ch=='\r'; }
static void skip(parser *p) {
  for(;;) {
    while(space(*p->cursor)) p->cursor++;
    if(!p->javascript || strncmp(p->cursor,"//",2)) return;
    p->cursor+=strcspn(p->cursor,"\r\n");
  }
}
static int take(parser *p,char ch) {
  skip(p);
  if(*p->cursor!=ch) return 0;
  p->cursor++;return 1;
}
static int first(char c) { return (c>='a' && c<='z') || (c>='A' && c<='Z') || c=='_'; }
static int digit(char c) { return c>='0' && c<='9'; }
static double bounded(parser *p,double v) {
  if(isfinite(v) && fabs(v)<=1e12) return v;
  fail(p,EXR_PDF_XFA_INVALID);return 0;
}
static int same(const char *s,size_t n,const char *name) {
  if(n!=strlen(name)) return 0;
  for(size_t i=0;i<n;i++) {
    char c=s[i];
    if(c>='A' && c<='Z') c+='a'-'A';
    if(c!=name[i]) return 0;
  }
  return 1;
}
static void add(aggregate *a,double v) {
  if(!a->count || v<a->low) a->low=v;
  if(!a->count || v>a->high) a->high=v;
  a->count++;
  double sum=a->sum+v;
  a->correction+=fabs(a->sum)>=fabs(v) ? (a->sum-sum)+v : (v-sum)+a->sum;
  a->sum=sum;
}
static int assign(model *m,exr_pdf_xfa_field *f,const char *s) {
  size_t n=strlen(s);
  if(n>8u*1024*1024-m->bytes) {
    m->status=exr_fail(m->error,EXR_LIMIT,"XFA calculation output limit");return 0;
  }
  char *text=exr_copy(s,n);
  if(!text) { m->status=exr_fail(m->error,EXR_MEMORY,"XFA calculation allocation failed");return 0; }
  m->bytes+=n;
  free((void *)f->value);f->value=text;return 1;
}
static int evaluate(model *m,size_t i,unsigned depth);
static double expression(parser *p,unsigned depth);

static int matches(const char *path,const char *pattern,const char *wild) {
  if(!path) return 0;
  if(!wild) return !strcmp(path,pattern);
  size_t prefix=(size_t)(wild-pattern);
  if(strncmp(path,pattern,prefix)) return 0;
  path+=prefix;
  if(!digit(*path)) return 0;
  while(digit(*path)) path++;
  return !strcmp(path,wild+1);
}
static double operand(parser *p,unsigned depth,aggregate *items) {
  model *m=p->m;
  int data=!strncmp(p->cursor,"$data.",6) || !strncmp(p->cursor,"$record.",8);
  const char *source=data ? m->fields[p->index].path : m->fields[p->index].template_path;
  if(!source) { fail(p,EXR_PDF_XFA_UNRESOLVED);return 0; }
  const char *s=p->cursor,*dot=strrchr(source,'.');
  size_t at=dot ? (size_t)(dot-source)+1 : 0;
  if(!strncmp(s,"$record.",8)) {
    const char *end=strchr(source,']');
    if(!end || end[1]!='.') { fail(p,EXR_PDF_XFA_UNRESOLVED);return 0; }
    at=(size_t)(end-source)+2;s+=8;
  } else if(!strncmp(s,"$data.",6)) { at=0;s+=6; }
  else if(!strncmp(s,"this.parent.",12) && p->javascript) {
    s+=12;
    while(!strncmp(s,"parent.",7)) {
      if(!at) { fail(p,EXR_PDF_XFA_UNRESOLVED);return 0; }
      at--;
      while(at && source[at-1]!='.') at--;
      s+=7;
    }
    if(!strncmp(s,"index",5) && !first(s[5]) && !digit(s[5])) {
      if(at<4 || source[at-2]!=']') { fail(p,EXR_PDF_XFA_UNRESOLVED);return 0; }
      const char *number=source+at-2;
      while(number>source && digit(number[-1])) number--;
      p->cursor=s+5;
      return (double)strtoul(number,NULL,10);
    }
  }
  else if(!strncmp(s,"$.",2) && !p->javascript) s+=2;
  int relative=!data && p->cursor==s;
  size_t prefix=at;
  char key[MAX_PATH+1],*wild=NULL;
  memcpy(key,source,at);
  for(;;) {
    if(!first(*s)) goto unsupported;
    const char *start=s;
    do s++;while(first(*s) || digit(*s));
    if(at+(size_t)(s-start)+16>MAX_PATH) goto unsupported;
    memcpy(key+at,start,(size_t)(s-start));at+=(size_t)(s-start);
    key[at++]='[';
    if(*s=='[') {
      s++;
      if(*s=='*' && !wild && items && !p->javascript) { wild=key+at;key[at++]=*s++; }
      else {
        start=s;
        while(digit(*s)) s++;
        if(s==start || s-start>8 || p->javascript) goto unsupported;
        memcpy(key+at,start,(size_t)(s-start));at+=(size_t)(s-start);
      }
      if(*s++!=']') goto unsupported;
    } else key[at++]='0';
    key[at++]=']';
    if(!strncmp(s,".rawValue",9)) { s+=9;break; }
    if(*s!='.') { if(p->javascript) goto unsupported;break; }
    key[at++]='.';s++;
  }
  key[at]=0;
  p->cursor=s;
  if(wild) {
    const char *next=s;
    while(space(*next)) next++;
    if(*next!=',' && *next!=')') goto unsupported;
  }
  double value=0;
  unsigned count=0;
search:
  for(size_t i=0;i<m->count && step(m);i++) {
    exr_pdf_xfa_field *f=m->fields+i;
    if(!matches(data ? f->path : f->template_path,key,wild)) continue;
    if(++count>1 && !wild) { fail(p,EXR_PDF_XFA_UNRESOLVED);return 0; }
    if(p->javascript && f->kind!=EXR_PDF_XFA_NUMERIC) goto unsupported;
    if(!evaluate(m,i,depth+1)) { fail(p,EXR_PDF_XFA_UNRESOLVED);return 0; }
    if(!exr_pdf_form_number(f->value,&value)) { fail(p,EXR_PDF_XFA_INVALID);return 0; }
    if(wild) add(items,value);
  }
  /* Relative names can refer to adjacent subforms in a parent scope.
     An explicit data path or this.parent never changes scope. */
  if(!count && relative && prefix && !m->status) {
    size_t parent=prefix-1;
    while(parent && key[parent-1]!='.') parent--;
    if(wild) wild-=prefix-parent;
    memmove(key+parent,key+prefix,strlen(key+prefix)+1);
    prefix=parent;
    goto search;
  }
  if(!count) fail(p,EXR_PDF_XFA_UNRESOLVED);
  return value;
unsupported:
  fail(p,EXR_PDF_XFA_UNSUPPORTED);return 0;
}

static double call(parser *p,const char *name,size_t len,unsigned depth) {
  if(p->javascript) { fail(p,EXR_PDF_XFA_UNSUPPORTED);return 0; }
  int sum=same(name,len,"sum"),avg=same(name,len,"avg"),low=same(name,len,"min");
  int high=same(name,len,"max"),count=same(name,len,"count");
  if(sum || avg || low || high || count) {
    aggregate a={0};
    do {
      skip(p);
      const char *candidate=p->cursor;
      if(first(*candidate) || *candidate=='$') {
        /* A wildcard is legal only as a whole list argument. */
        const char *end=candidate+strcspn(candidate,"(), \t\r\n");
        if(memchr(candidate,'[',(size_t)(end-candidate)) && memchr(candidate,'*',(size_t)(end-candidate))) {
          (void)operand(p,depth,&a);
          continue;
        }
      }
      add(&a,expression(p,depth+1));
    } while(!p->failure && step(p->m) && take(p,','));
    if(!a.count || !take(p,')')) fail(p,EXR_PDF_XFA_UNSUPPORTED);
    if(!a.count) return 0;
    return count ? a.count : low ? a.low : high ? a.high :
           bounded(p,(a.sum+a.correction)/(avg ? a.count : 1));
  }
  if(same(name,len,"abs") || same(name,len,"round")) {
    double v=expression(p,depth+1);
    int absolute=same(name,len,"abs");
    double places=!absolute && take(p,',') ? expression(p,depth+1) : 0;
    if(!take(p,')')) fail(p,EXR_PDF_XFA_UNSUPPORTED);
    if(absolute) return fabs(v);
    if(places<0 || places>6 || places!=floor(places)) { fail(p,EXR_PDF_XFA_INVALID);return 0; }
    double factor=1;
    while(places-->0) factor*=10;
    return round(v*factor)/factor;
  }
  fail(p,EXR_PDF_XFA_UNSUPPORTED);return 0;
}
static double atom(parser *p,unsigned depth) {
  if(depth>=MAX_DEPTH || p->failure || !step(p->m)) { fail(p,EXR_PDF_XFA_UNSUPPORTED);return 0; }
  skip(p);
  double sign=take(p,'-') ? -1 : 1;
  if(sign>0) (void)take(p,'+');
  if(take(p,'(')) {
    double v=expression(p,depth+1);
    if(!take(p,')')) fail(p,EXR_PDF_XFA_UNSUPPORTED);
    return sign*v;
  }
  if(first(*p->cursor) || *p->cursor=='$') {
    const char *start=p->cursor;
    while(first(*p->cursor)) p->cursor++;
    size_t len=(size_t)(p->cursor-start);
    if(take(p,'(')) return sign*call(p,start,len,depth);
    p->cursor=start;
    return sign*operand(p,depth,NULL);
  }
  double v=0;
  if(!digit(*p->cursor) && *p->cursor!='.') fail(p,EXR_PDF_XFA_UNSUPPORTED);
  else if(!exr_pdf_form_decimal(&p->cursor,&v)) fail(p,EXR_PDF_XFA_INVALID);
  return sign*v;
}
static double product(parser *p,unsigned depth) {
  double v=atom(p,depth);
  for(;;) {
    skip(p);
    char op=*p->cursor;
    if(p->failure || (op!='*' && op!='/')) return v;
    p->cursor++;
    double rhs=atom(p,depth);
    if(op=='/' && rhs==0) { fail(p,EXR_PDF_XFA_INVALID);return 0; }
    v=bounded(p,op=='*' ? v*rhs : v/rhs);
  }
}
static double expression(parser *p,unsigned depth) {
  double v=product(p,depth);
  for(;;) {
    skip(p);
    char op=*p->cursor;
    if(p->failure || (op!='+' && op!='-')) return v;
    p->cursor++;
    double rhs=product(p,depth);
    v=bounded(p,op=='+' ? v+rhs : v-rhs);
  }
}
/* Data selection in an exact, side-effect-free idiom. Recognize the whole
   declaration, null test and assignment pair before reading a sibling.
   The first present node wins even if its value is the empty string. */
static int literal(parser *p,const char *word) {
  skip(p);
  size_t n=strlen(word);
  if(strncmp(p->cursor,word,n)) return 0;
  p->cursor+=n;return 1;
}
static int identifier(parser *p,char name[128]) {
  skip(p);
  const char *start=p->cursor;
  if(!first(*start)) return 0;
  while(first(*p->cursor) || digit(*p->cursor)) p->cursor++;
  size_t n=(size_t)(p->cursor-start);
  if(n>=128) return 0;
  memcpy(name,start,n);name[n]=0;
  return 1;
}
static int declaration(parser *p,char alias[128]) {
  return literal(p,"var") && space(*p->cursor) && identifier(p,alias);
}
static int named_node(parser *p,char alias[128],char node[128]) {
  if(!declaration(p,alias) || !take(p,'=') || !literal(p,"this.parent.dataNode.nodes.namedItem") ||
     !take(p,'(')) return 0;
  skip(p);
  char quote=*p->cursor;
  if(quote!='"' && quote!='\'') return 0;
  p->cursor++;
  if(!first(*p->cursor) || !identifier(p,node) || *p->cursor!=quote) return 0;
  p->cursor++;
  return take(p,')') && take(p,';');
}
static int branch(parser *p,const char *out,const char *source) {
  return take(p,'{') && literal(p,out) && take(p,'=') && literal(p,source) &&
    literal(p,".value") && take(p,';') && take(p,'}');
}
static void select_data(parser *p,unsigned depth) {
  char a[128],b[128],dest[128],keys[2][128];
  unsigned blocks=0;
  do {
    char first_key[128],second_key[128];
    if(++blocks>16 || !named_node(p,a,first_key) || !named_node(p,b,second_key) || !declaration(p,dest) ||
       !strcmp(a,b) || !strcmp(a,dest) || !strcmp(b,dest) || !take(p,';') || !literal(p,"if") ||
       !take(p,'(') || !literal(p,a) || !literal(p,"!=") || !literal(p,"null") || !take(p,')') ||
       !branch(p,dest,a) || !literal(p,"else") || !branch(p,dest,b) ||
       (blocks>1 && (strcmp(first_key,keys[0]) || strcmp(second_key,keys[1])))) {
      fail(p,EXR_PDF_XFA_UNSUPPORTED);return;
    }
    strcpy(keys[0],first_key);strcpy(keys[1],second_key);
    skip(p);
  } while(*p->cursor);
  model *m=p->m;
  exr_pdf_xfa_field *f=m->fields+p->index;
  const char *dot=f->path ? strrchr(f->path,'.') : NULL;
  if(!dot) { fail(p,EXR_PDF_XFA_UNRESOLVED);return; }
  size_t prefix=(size_t)(dot-f->path)+1;
  for(unsigned k=0;k<2;k++) {
    char key[MAX_PATH+132];
    memcpy(key,f->path,prefix);
    snprintf(key+prefix,sizeof(key)-prefix,"%s[0]",keys[k]);
    size_t lo=0,hi=m->leaves;
    while(lo<hi) {
      size_t mid=lo+(hi-lo)/2;
      if(strcmp(m->data[mid].key,key)<0) lo=mid+1;else hi=mid;
    }
    if(lo==m->leaves || strcmp(m->data[lo].key,key)) continue;
    const char *value=m->data[lo].value;
    for(size_t i=0;i<m->count && step(m);i++) if(m->fields[i].path && !strcmp(m->fields[i].path,key)) {
      if(!evaluate(m,i,depth+1)) { fail(p,EXR_PDF_XFA_UNRESOLVED);return; }
      value=m->fields[i].value;break;
    }
    if(!m->status) assign(m,f,value);
    return;
  }
  fail(p,EXR_PDF_XFA_UNRESOLVED);
}
static int evaluate(model *m,size_t i,unsigned depth) {
  exr_pdf_xfa_field *f=m->fields+i;
  exr_pdf_xfa_formula *formula=m->formulas+i;
  if(!formula->language) return 1;
  if(formula->state==2) return f->calculation==EXR_PDF_XFA_COMPUTED;
  if(formula->state || depth>=MAX_DEPTH) return 0;
  formula->state=1;
  parser p={.m=m,.index=i,.cursor=formula->script,.javascript=formula->language==2};
  if(!formula->script || formula->language>2) fail(&p,EXR_PDF_XFA_UNSUPPORTED);
  else {
    skip(&p);
    if(p.javascript && !strncmp(p.cursor,"var",3)) {
      select_data(&p,depth);
      goto complete;
    }
    /* A leading read of the instance count is a discarded expression.
       Accept no other statement before the numeric result. */
    if(p.javascript && literal(&p,"this.parent.instanceManager.count")) {
      if(!take(&p,';')) fail(&p,EXR_PDF_XFA_UNSUPPORTED);
      skip(&p);
    }
    if(p.javascript && !strncmp(p.cursor,"this.rawValue",13)) {
      p.cursor+=13;
      if(!take(&p,'=')) fail(&p,EXR_PDF_XFA_UNSUPPORTED);
    }
    double v=expression(&p,depth);
    (void)take(&p,';');skip(&p);
    if(*p.cursor) fail(&p,EXR_PDF_XFA_UNSUPPORTED);
    if(!p.failure && !m->status) {
      char text[48];
      if(!exr_pdf_form_format(text,sizeof(text),v) || (f->max_length && strlen(text)>f->max_length))
        fail(&p,EXR_PDF_XFA_INVALID);
      else assign(m,f,text);
    }
  }
complete:
  f->calculation=p.failure ? p.failure : EXR_PDF_XFA_COMPUTED;
  formula->state=2;
  return f->calculation==EXR_PDF_XFA_COMPUTED;
}

static int valid_input(const exr_pdf_xfa_field *f,const char *text,size_t length) {
  if((f->flags&EXR_PDF_XFA_READ_ONLY) || (!length && (f->flags&EXR_PDF_XFA_REQUIRED))) return 0;
  if(f->kind==EXR_PDF_XFA_CHECK && strcmp(text,f->on_value) && strcmp(text,f->off_value)) return 0;
  double value;
  if(f->kind==EXR_PDF_XFA_NUMERIC && !exr_pdf_form_number(text,&value)) return 0;
  if(f->max_length) {
    size_t at=0,count=0;
    uint32_t cp;
    while(at<length) if(!exr_next(text,length,&at,&cp) || ++count>f->max_length) return 0;
  }
  return 1;
}
exr_status exr_pdf_xfa_calculate(exr_pdf_xfa_field *fields,exr_pdf_xfa_formula *formulas,size_t count,
  const exr_metadata_entry *data,size_t leaves,const exr_pdf_form_change *changes,size_t edits,
  int preview,const exr_control *control,exr_error *e) {
  model m={.fields=fields,.formulas=formulas,.data=data,.leaves=leaves,.count=count,.control=control,.error=e};
  for(size_t j=0;j<edits;j++) {
    const exr_pdf_form_change *c=changes+j;
    if(!c->name || !*c->name || strlen(c->name)>MAX_PATH || !c->values || c->value_count!=1 || !c->values[0])
      return exr_fail(e,EXR_ARGUMENT,"Expected one value per XFA path");
    size_t n=strlen(c->values[0]);
    if(n>8u*1024*1024) return exr_fail(e,EXR_LIMIT,"XFA input limit");
    exr_status checked=exr_xml_text(c->values[0],n,"XFA value",e);
    if(checked!=EXR_OK) return checked;
    for(size_t k=0;k<j;k++) if(!strcmp(changes[k].name,c->name))
      return exr_fail(e,EXR_ARGUMENT,"Duplicate XFA layout edit");
    int found=0;
    for(size_t i=0;i<count && step(&m);i++) {
      exr_pdf_xfa_field *f=fields+i;
      const char *key=preview ? f->template_path : f->path;
      if(!key || strcmp(key,c->name)) continue;
      if(preview && found) return exr_fail(e,EXR_ARGUMENT,"Ambiguous XFA template path");
      if(!valid_input(f,c->values[0],n)) return exr_fail(e,EXR_ARGUMENT,"Invalid or read-only XFA field");
      if(!assign(&m,f,c->values[0])) return m.status;
      found=1;
    }
    if(m.status!=EXR_OK) return m.status;
    if(!found) return exr_fail(e,EXR_ARGUMENT,"Unknown XFA layout path");
  }
  for(size_t i=0;i<count && step(&m);i++) {
    int ok=evaluate(&m,i,0);
    if(m.status!=EXR_OK) return m.status;
    if(edits && !preview && (!ok || (formulas[i].language && !fields[i].path)))
      return exr_fail(e,EXR_UNSUPPORTED,"Unresolved or unsupported XFA calculation");
  }
  return m.status==EXR_OK ? exr_control_cancel(control,e) : m.status;
}
