/* SPDX-License-Identifier: MIT */
/* A restricted data model for PDF 32000-1 12.7.2 /CO, 12.6.3 /AA.
   Only complete, single calls to the listed Acrobat form helpers are
   recognized. There is no interpreter, dynamic property access or I/O. */
#include "pdf_form_internal.h"

typedef struct calc_field {
  char *calculation,*range;
  const char *value;
  char text[48];
  unsigned pending,multiple;
} calc_field;
typedef struct {
  form_reader *reader;
  exr_pdf_form_plan *plan;
  size_t scripts,work;
} evaluator;

static exr_status unsupported(form_reader *r) {
  return exr_fail(r->error,EXR_UNSUPPORTED,"Unsupported PDF dynamic form action");
}
static exr_status get(form_reader *r,uint32_t dict,const char *name,uint32_t *id) {
  return exr_pdf_resolve(r->file,exr_pdf_get(r->file,dict,name),id,r->error);
}
static int kind(form_reader *r,uint32_t id,exr_pdf_kind type) {
  const exr_pdf_value *v=exr_pdf_value_at(r->file,id);
  return v && v->kind==type;
}
static int has(form_reader *r,uint32_t id,const char *key) {
  return exr_pdf_get(r->file,id,key)!=EXR_PDF_NONE;
}
static exr_status action(evaluator *ev,uint32_t raw,char **out) {
  form_reader *r=ev->reader;
  uint32_t id,s,body;
  exr_status status=exr_pdf_resolve(r->file,raw,&id,r->error);
  if(status!=EXR_OK) return status;
  if(*out || !kind(r,id,EXR_PDF_DICT) || has(r,id,"Next")) return unsupported(r);
  status=get(r,id,"S",&s);
  if(status==EXR_OK) status=get(r,id,"JS",&body);
  if(status!=EXR_OK) return status;
  if(!exr_pdf_name_is(r->file,s,"JavaScript")) return unsupported(r);
  if(kind(r,body,EXR_PDF_STREAM)) {
    const unsigned char *bytes; size_t n;
    status=exr_pdf_stream_data(r->file,body,&bytes,&n,r->error);
    if(status!=EXR_OK) return status;
    if(n>65536) return exr_fail(r->error,EXR_LIMIT,"PDF form action too long");
    if(memchr(bytes,0,n)) return unsupported(r);
    if(n>=3 && !memcmp(bytes,"\xef\xbb\xbf",3)) { bytes+=3;n-=3; }
    *out=exr_copy((const char *)bytes,n);
    if(!*out) return exr_fail(r->error,EXR_MEMORY,"PDF form action allocation failed");
  } else if(kind(r,body,EXR_PDF_STRING)) {
    status=exr_pdf_metadata_string(r->file,body,out,r->error);
    if(status!=EXR_OK) return status;
  } else return unsupported(r);
  if(!*out) return unsupported(r);
  ev->scripts+=strlen(*out)+1;
  if(ev->scripts>1024*1024) return exr_fail(r->error,EXR_LIMIT,"PDF form action budget exceeded");
  return EXR_OK;
}
static exr_status actions(evaluator *ev,size_t i) {
  form_reader *r=ev->reader;
  form_entry *entry=r->entries+i;
  calc_field *field=ev->plan->fields+i;
  uint32_t aa;
  if(entry->parent_actions || has(r,entry->id,"A")) return unsupported(r);
  for(size_t j=0;j<entry->widget_count;j++) {
    uint32_t w=entry->widgets[j].id;
    if(w!=entry->id && (has(r,w,"A") || has(r,w,"AA"))) return unsupported(r);
  }
  exr_status status=get(r,entry->id,"AA",&aa);
  if(status!=EXR_OK || aa==EXR_PDF_NONE) return status;
  if(!kind(r,aa,EXR_PDF_DICT)) return unsupported(r);
  for(uint32_t key=exr_pdf_value_at(r->file,aa)->first;key!=EXR_PDF_NONE;) {
    uint32_t value=exr_pdf_value_at(r->file,key)->next,next=exr_pdf_value_at(r->file,value)->next;
    if(exr_pdf_name_is(r->file,key,"C")) {
      if(r->fields[i].kind!=EXR_PDF_FIELD_TEXT) return unsupported(r);
      status=action(ev,value,&field->calculation);
      field->pending=1;
    } else if(exr_pdf_name_is(r->file,key,"V")) status=action(ev,value,&field->range);
    else return unsupported(r);
    if(status!=EXR_OK) return status;
    key=next;
  }
  return EXR_OK;
}

static void space(const char **p) {
  while(**p==' ' || **p=='\t' || **p=='\r' || **p=='\n') (*p)++;
}
static int literal(const char **p,const char *word) {
  size_t n=strlen(word);
  space(p);
  if(strncmp(*p,word,n)) return 0;
  *p+=n;
  return 1;
}
static int end_call(const char **p) {
  if(!literal(p,")")) return 0;
  (void)literal(p,";");
  space(p);
  return !**p;
}
static int quoted(const char **p,const char **name,size_t *length) {
  space(p);
  if(**p!='\'' && **p!='"') return 0;
  char quote=*(*p)++;
  *name=*p;
  while(**p && **p!=quote) {
    if((unsigned char)**p<32 || **p=='\\') return 0;
    (*p)++;
  }
  *length=(size_t)(*p-*name);
  if(!**p || !*length) return 0;
  (*p)++;
  return 1;
}
int exr_pdf_form_decimal(const char **p,double *out) {
  space(p);
  const char *start=*p;
  if(**p=='-' || **p=='+') (*p)++;
  int digits=0;
  while(**p>='0' && **p<='9') { digits++;(*p)++; }
  if(**p=='.') {
    (*p)++;
    while(**p>='0' && **p<='9') { digits++;(*p)++; }
  }
  if(!digits || digits>32 || **p=='e' || **p=='E') return 0;
  char *end;
  *out=exr_strtod(start,&end);
  return end==*p && isfinite(*out) && fabs(*out)<=1e12;
}
int exr_pdf_form_number(const char *s,double *value) {
  space(&s);
  if(!*s) { *value=0;return 1; }
  if(!exr_pdf_form_decimal(&s,value)) return 0;
  space(&s);
  return !*s;
}
static int boolean(const char **p,int *out) {
  if(literal(p,"true")) { *out=1;return 1; }
  if(literal(p,"false")) { *out=0;return 1; }
  return 0;
}
static exr_status range(form_reader *r,const char *p,const calc_field *field) {
  int lower,upper; double low,high,v;
  if(!literal(&p,"AFRange_Validate") || !literal(&p,"(") || !boolean(&p,&lower) ||
     !literal(&p,",") || !exr_pdf_form_decimal(&p,&low) || !literal(&p,",") || !boolean(&p,&upper) ||
     !literal(&p,",") || !exr_pdf_form_decimal(&p,&high) || !end_call(&p) || (lower && upper && low>high))
    return unsupported(r);
  if(field->multiple) return unsupported(r);
  if(*field->value && (!exr_pdf_form_number(field->value,&v) || (lower && v<low) || (upper && v>high)))
    return exr_fail(r->error,EXR_ARGUMENT,"PDF field violates numeric validation");
  return EXR_OK;
}

static exr_status operand(evaluator *ev,const char *name,size_t n,double *value) {
  form_reader *r=ev->reader;
  for(size_t i=0;i<r->count;i++) {
    const exr_pdf_form_field *f=r->fields+i;
    size_t length=strlen(f->name);
    if((ev->work+=length+1)>64u*1024*1024)
      return exr_fail(r->error,EXR_LIMIT,"PDF form calculation lookup budget exceeded");
    if(n!=length || memcmp(f->name,name,n)) continue;
    const calc_field *item=ev->plan->fields+i;
    if(item->pending) return exr_fail(r->error,EXR_FORMAT,"Forward or cyclic PDF calculation dependency");
    if(item->multiple || (f->kind!=EXR_PDF_FIELD_TEXT && f->kind!=EXR_PDF_FIELD_CHOICE) ||
       (f->kind==EXR_PDF_FIELD_TEXT && (f->flags&((1u<<13)|(1u<<20))))) return unsupported(r);
    if(!exr_pdf_form_number(item->value,value)) return exr_fail(r->error,EXR_ARGUMENT,"Expected a numeric PDF field");
    return EXR_OK;
  }
  return exr_fail(r->error,EXR_FORMAT,"Missing PDF form calculation dependency");
}
static exr_status calculate(evaluator *ev,calc_field *dest) {
  static const char *const functions[]={"SUM","AVG","PRD","MIN","MAX"};
  form_reader *r=ev->reader;
  const char *p=dest->calculation,*name,*end;
  size_t n,count=0,op;
  if(!literal(&p,"AFSimple_Calculate") || !literal(&p,"(") || !quoted(&p,&name,&n) ||
     n!=3 || !literal(&p,",")) return unsupported(r);
  for(op=0;op<5 && memcmp(functions[op],name,3);op++) {}
  if(op==5) return unsupported(r);
  if(literal(&p,"[")) end="]";
  else {
    if(!literal(&p,"new") || !*p || !strchr(" \t\r\n",*p) ||
       !literal(&p,"Array") || !literal(&p,"(")) return unsupported(r);
    end=")";
  }
  double value=0,correction=0;
  do {
    if(!quoted(&p,&name,&n)) return unsupported(r);
    if(count>=4096) return exr_fail(r->error,EXR_LIMIT,"PDF calculation operand limit");
    double v=0;
    exr_status status=operand(ev,name,n,&v);
    if(status!=EXR_OK) return status;
    if(!count) value=v;
    else if(op<2) {
      double sum=value+v;
      correction+=fabs(value)>=fabs(v) ? (value-sum)+v : (v-sum)+value;
      value=sum;
    } else if(op==2) value*=v;
    else if((op==3 && v<value) || (op==4 && v>value)) value=v;
    if(!isfinite(value)) return exr_fail(r->error,EXR_LIMIT,"PDF calculation overflow");
    count++;
  } while(literal(&p,","));
  if(!literal(&p,end) || !end_call(&p)) return unsupported(r);
  value+=correction;
  if(op==1) value/=(double)count;
  if(!isfinite(value) || fabs(value)>1e12) return exr_fail(r->error,EXR_LIMIT,"PDF calculation result out of range");
  if(!exr_pdf_form_format(dest->text,sizeof(dest->text),value))
    return exr_fail(r->error,EXR_LIMIT,"PDF calculation precision");
  dest->value=dest->text;
  dest->pending=dest->multiple=0;
  return EXR_OK;
}

int exr_pdf_form_format(char *text,size_t size,double value) {
  /* Round to six fractional digits, ties toward positive infinity. */
  double scaled=value*1e6,base=floor(scaled);
  value=(base+(scaled-base>=.5))/1e6;
  int len=exr_format_number(text,size,"%.6f",value==0 ? 0 : value);
  if(len<1 || (size_t)len>=size) return 0;
  while(len && text[len-1]=='0') len--;
  if(len && text[len-1]=='.') len--;
  text[len]=0;
  return 1;
}

exr_status exr_pdf_form_evaluate(form_reader *r,const exr_pdf_form_change *changes,
                                  size_t *indices,size_t count,exr_pdf_form_plan *plan) {
  evaluator ev={r,plan,0,0};
  uint32_t order;
  exr_status status=get(r,r->acroform,"CO",&order);
  if(status!=EXR_OK) return status;
  if(order!=EXR_PDF_NONE && !kind(r,order,EXR_PDF_ARRAY))
    return exr_fail(r->error,EXR_FORMAT,"Invalid PDF calculation order");
  plan->fields=calloc(r->count,sizeof(*plan->fields));
  plan->changes=calloc(r->count,sizeof(*plan->changes));
  if(!plan->fields || !plan->changes) return exr_fail(r->error,EXR_MEMORY,"PDF calculation allocation failed");
  for(size_t i=0;i<r->count;i++) {
    status=exr_control_cancel(&r->options.control,r->error);
    if(status!=EXR_OK) return status;
    const exr_pdf_form_field *f=r->fields+i;
    calc_field *current=plan->fields+i;
    current->value=f->value_count ? f->values[0] : "";
    current->multiple=f->value_count>1;
    if(f->issues&EXR_PDF_FORM_ACTIONS) {
      status=actions(&ev,i);
      if(status!=EXR_OK) return status;
    }
  }
  /* All requested inputs were checked for type, length, uniqueness and
     write permissions before this point. Never accept a supplied result. */
  for(size_t i=0;i<count;i++) {
    calc_field *field=plan->fields+indices[i];
    if(field->pending) return exr_fail(r->error,EXR_ARGUMENT,"Cannot assign a calculated PDF field");
    field->value=changes[i].value_count ? changes[i].values[0] : "";
    field->multiple=changes[i].value_count>1;
    plan->changes[plan->count++]=changes[i];
  }
  uint32_t at=order==EXR_PDF_NONE ? EXR_PDF_NONE : exr_pdf_value_at(r->file,order)->first;
  while(at!=EXR_PDF_NONE) {
    uint32_t id,next=exr_pdf_value_at(r->file,at)->next;
    status=exr_control_cancel(&r->options.control,r->error);
    if(status==EXR_OK) status=exr_pdf_resolve(r->file,at,&id,r->error);
    if(status!=EXR_OK) return status;
    size_t i=0;
    while(i<r->count && r->entries[i].id!=id) i++;
    if(i==r->count || !plan->fields[i].pending || plan->count>=r->count)
      return exr_fail(r->error,EXR_FORMAT,"Unknown or repeated field in PDF calculation order");
    calc_field *field=plan->fields+i;
    status=calculate(&ev,field);
    if(status!=EXR_OK) return status;
    indices[plan->count]=i;
    plan->changes[plan->count++]=(exr_pdf_form_change){r->fields[i].name,&field->value,1};
    at=next;
  }
  for(size_t i=0;i<r->count;i++) {
    calc_field *field=plan->fields+i;
    if(field->pending) return exr_fail(r->error,EXR_FORMAT,"Calculated PDF field absent from CO");
    if(field->range) {
      status=range(r,field->range,field);
      if(status!=EXR_OK) return status;
    }
  }
  return EXR_OK;
}
void exr_pdf_form_plan_free(exr_pdf_form_plan *plan,size_t fields) {
  if(plan->fields) for(size_t i=0;i<fields;i++) {
    free(plan->fields[i].calculation);
    free(plan->fields[i].range);
  }
  free(plan->fields);
  free(plan->changes);
}
