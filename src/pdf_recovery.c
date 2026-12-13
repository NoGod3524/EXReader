/* SPDX-License-Identifier: MIT */
#include "pdf_internal.h"

/* A recovery pass is limited even for a much larger memory-mapped source.
   The object cap counts physical occurrences (including replaced revisions).
   Scans share the parser's work counter, including unsuccessful searches. */
static int space(unsigned c) {
  return !c || c==9 || c==10 || c==12 || c==13 || c==32;
}
static int delimiter(unsigned c) {
  return space(c) || strchr("()<>[]{}/%",(int)c)!=NULL;
}
static int token(const unsigned char *data,size_t size,size_t at,const char *name) {
  size_t n=strlen(name);
  return n<=size-at && !memcmp(data+at,name,n) && (n==size-at || delimiter(data[at+n]));
}
static int charge(size_t *work,size_t bytes,const exr_control *control,exr_error *e) {
  if(*work>EXR_PDF_PARSE_WORK || bytes>EXR_PDF_PARSE_WORK-*work) {
    exr_fail(e,EXR_LIMIT,"PDF recovery work budget exceeded"); return 0;
  }
  *work+=bytes;
  return exr_control_cancel(control,e)==EXR_OK;
}

/* Without a trustworthy length, require a line boundary and the enclosing
   endobj. In particular, endstream inside a string or a longer word does
   not terminate the search. Only the framing EOL is removed from the data. */
exr_status exr_pdf_recover_stream(const unsigned char *data,size_t size,size_t start,size_t *length,
  size_t *after,size_t *work,const exr_control *control,exr_error *e) {
  size_t at=start,charged=start;
  while(at<size) {
    size_t end,tail;
    if(at-start>=EXR_MAX_INPUT) return exr_fail(e,EXR_LIMIT,"PDF stream boundary scan exceeds 128 MiB");
    if(at-charged>=65536) {
      if(!charge(work,at-charged,control,e)) return e->code;
      charged=at;
    }
    if(data[at]!='e' || (at!=start && data[at-1]!=10 && data[at-1]!=13) ||
       !token(data,size,at,"endstream")) { at++; continue; }
    tail=at+9;
    while(tail<size && tail-at<4096) {
      if(space(data[tail])) tail++;
      else if(data[tail]=='%') {
        while(tail<size && tail-at<4096 && data[tail]!=10 && data[tail]!=13) tail++;
      } else break;
    }
    if(tail-at>=4096 || !token(data,size,tail,"endobj")) { at+=9; continue; }
    if(!charge(work,tail-charged,control,e)) return e->code;
    end=at;
    if(end>start && data[end-1]==10) end--;
    if(end>start && data[end-1]==13) end--;
    *length=end-start; *after=at+9;
    return EXR_OK;
  }
  if(!charge(work,at-charged,control,e)) return e->code;
  return exr_fail(e,EXR_FORMAT,"Missing PDF stream terminator");
}

static int same_encryption(exr_pdf_file *f,uint32_t a,uint32_t b) {
  const exr_pdf_value *x=exr_pdf_value_at(f,a),*y=exr_pdf_value_at(f,b);
  if(!x || !y || x->kind!=y->kind) return 0;
  return x->kind==EXR_PDF_NULL || (x->kind==EXR_PDF_REF && x->u.ref.object==y->u.ref.object &&
    x->u.ref.generation==y->u.ref.generation);
}

/* Inherit omitted keys across revisions without following untrusted /Prev
   pointers. Never turn an encrypted revision into a plaintext catalog. */
static exr_status trailers(exr_pdf_file *f,exr_pdf_recovery *index,exr_error *e) {
  int security=0;
  index->root=index->info=index->id=index->encrypt=EXR_PDF_NONE;
  for(size_t i=0;i<index->count;i++) {
    const exr_pdf_candidate *item=&index->items[i];
    uint32_t dict=item->dict,id;
    const exr_pdf_value *v;
    if(item->kind==EXR_PDF_REC_SECURITY) security=1;
    if(item->kind!=EXR_PDF_REC_TRAILER) continue;
    v=exr_pdf_value_at(f,exr_pdf_get(f,dict,"Size"));
    if(v && v->kind==EXR_PDF_INT && v->u.integer>EXR_PDF_MAX_OBJECTS)
      return exr_fail(e,EXR_LIMIT,"PDF trailer object limit exceeded");
    v=exr_pdf_value_at(f,exr_pdf_get(f,dict,"Prev"));
    if(v && v->kind==EXR_PDF_INT && v->u.integer==(int64_t)item->offset)
      return exr_fail(e,EXR_FORMAT,"Cyclic PDF Prev chain");
    id=exr_pdf_get(f,dict,"Root");
    if(id!=EXR_PDF_NONE && exr_pdf_value_at(f,id)->kind==EXR_PDF_REF) index->root=id;
    id=exr_pdf_get(f,dict,"Info"); if(id!=EXR_PDF_NONE) index->info=id;
    id=exr_pdf_get(f,dict,"ID"); if(id!=EXR_PDF_NONE) index->id=id;
    id=exr_pdf_get(f,dict,"Encrypt");
    if(e->code!=EXR_OK) return e->code;
    if(id!=EXR_PDF_NONE) {
      if(index->encrypt!=EXR_PDF_NONE && !same_encryption(f,index->encrypt,id))
        return exr_fail(e,EXR_FORMAT,"Conflicting recovered PDF encryption dictionaries");
      index->encrypt=id;
    }
  }
  if(security && (index->encrypt==EXR_PDF_NONE || exr_pdf_value_at(f,index->encrypt)->kind==EXR_PDF_NULL))
    return exr_fail(e,EXR_FORMAT,"Missing PDF encryption trailer");
  return EXR_OK;
}

/* A first classic xref can be cut mid-row after all the objects were
   written. Accept only a prefix of one zero-based table. These columns
   certify framing, never offsets. Reject later free rows since a scanned
   object could have been deleted. A complete earlier revision wins. */
static int table_prefix(const unsigned char *p,size_t length,size_t word,int cut,size_t *rows) {
  if(!word) return length==1 && *p=='0';
  if(word>=2 && (word-2)/3>=*rows) return 0;
  if(word>=2 && (word-2)%3==2) return length==1 && *p==(word==4 ? 'f' : 'n');
  size_t width=word==1 || (word-2)%3==0 ? 10 : 5;
  if(!length || length>width || (word>1 && !cut && length!=width)) return 0;
  uint64_t value=0;
  for(size_t i=0;i<length;i++) {
    if(p[i]<'0' || p[i]>'9') return 0;
    value=value*10+(p[i]-'0');
  }
  if(word==1) {
    if(value<2 || value>EXR_PDF_MAX_OBJECTS) return 0;
    *rows=(size_t)value;
  }
  return width!=5 || value<=65535;
}

/* Walk top-level syntax only. The real value parser consumes entire objects,
   including strings, nested collections and stream bodies. A damaged classic
   table supplies no offsets. Skip its rows up to a trailer or final marker. */
exr_status exr_pdf_recover_xref(exr_pdf_file *f,const unsigned char *data,size_t size,size_t prefix,
  exr_pdf_recovery *index,size_t *work,const exr_control *control,exr_error *e) {
  enum { OBJECTS,TABLE,TRAILER,START } phase=OBJECTS;
  size_t at=prefix+8,checkpoint=0,capacity=0,table=0,sections=0,poll=at,tokens=0;
  size_t words=0,rows=0;int first_table=0;
  if(size>EXR_MAX_INPUT) return exr_fail(e,EXR_LIMIT,"PDF recovery scan exceeds 128 MiB");
  if(!charge(work,size,control,e)) return e->code;
  while(at<size) {
    exr_pdf_candidate item={0};
    if(at-poll>=65536 || !(tokens&1023)) {
      if(exr_control_cancel(control,e)!=EXR_OK) return e->code;
      poll=at;
    }
    if(++tokens>EXR_MAX_ITEMS) return exr_fail(e,EXR_LIMIT,"PDF recovery token limit exceeded");
    if(space(data[at])) {
      do { at++; } while(at<size && space(data[at]) && at-poll<65536);
      continue;
    }
    if(data[at]=='%') {
      if(token(data,size,at,"%%EOF")) {
        checkpoint=index->count; phase=OBJECTS; table=0;
      }
      while(at<size && data[at]!=10 && data[at]!=13) at++;
      continue;
    }
    if(phase==START) goto bad;
    if(token(data,size,at,"xref")) {
      first_table=phase==OBJECTS && index->count && !sections && !checkpoint;
      phase=TABLE; table=at; at+=4; continue;
    }
    if(token(data,size,at,"startxref")) {
      size_t start,offset=0;
      at+=9;
      while(at<size && space(data[at])) at++;
      start=at;
      while(at<size && data[at]>='0' && data[at]<='9') {
        if(offset<8) offset=offset*10+data[at]-'0';
        at++;
      }
      /* An explicit pointer inside the PDF signature is invalid framing. */
      if(at>start && offset && offset<8) goto bad;
      if(at==start && at==size) goto incomplete;
      phase=START;
      continue;
    }
    if(token(data,size,at,"trailer")) {
      item.kind=EXR_PDF_REC_TRAILER; at+=7; item.offset=at;
      phase=TRAILER;
    } else if(phase==TABLE) {
      /* Delimiters that could introduce a string, name or composite value
         cannot be part of a row. Never resynchronize inside such a value. */
      if(delimiter(data[at])) goto incomplete;
      size_t start=at;
      while(at<size && !delimiter(data[at])) at++;
      if(first_table) first_table=table_prefix(data+start,at-start,words++,at==size,&rows);
      continue;
    } else if(data[at]>='0' && data[at]<='9' && phase==OBJECTS) {
      item.offset=at;
    } else goto incomplete;
    if(index->count>=EXR_MAX_NODES) return exr_fail(e,EXR_LIMIT,"PDF recovery object limit exceeded");
    if(exr_pdf_recovery_probe(f,&item,&at)!=EXR_OK) {
      if(e->code!=EXR_FORMAT) return e->code;
      goto incomplete;
    }
    if(item.kind==EXR_PDF_REC_TRAILER) {
      if(++sections>10000) return exr_fail(e,EXR_LIMIT,"PDF recovery revision limit exceeded");
      if(!item.object && table) item.offset=table;
      table=0;
    }
    if(!exr_grow((void **)&index->items,&capacity,index->count+1,sizeof(*index->items)))
      return exr_fail(e,EXR_MEMORY,"PDF recovery index allocation failed");
    index->items[index->count++]=item;
  }
  if(phase==TABLE && !(first_table && words>=5 && index->count<rows)) goto incomplete;
  if(index->count) return trailers(f,index,e);
  goto bad;
incomplete:
  /* A partially written update must not shadow objects in the last complete
     revision. Neither limits, cancellation nor authentication use this path. */
  if(checkpoint) {
    index->count=checkpoint;
    exr_fail(e,EXR_OK,"");
    return trailers(f,index,e);
  }
bad:
  return exr_fail(e,EXR_FORMAT,"Incomplete or invalid PDF recovery structure");
}
