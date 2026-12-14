/* SPDX-License-Identifier: MIT */
#include "pdf_stream_internal.h"

#define PREFIX_MAX 65536u
#define CHUNK_MAX (4u*1024*1024)
#define CACHE_MAX (64u*1024*1024)
#define BUCKETS 257u

typedef struct chunk {
  struct chunk *newer,*older,*next;
  size_t start;
  unsigned char *data;
} chunk;

struct exr_pdf_source {
  exr_pdf_ranges ranges; /* First member, borrowed by the object parser. */
  exr_byte_source input;
  chunk *newest,*oldest,*bucket[BUCKETS];
  size_t used,limit,first_xref,main_start,preamble,base;
  exr_pdf_linearized_info info;
  int first_only;
};

static int positive(const exr_pdf_file *file,uint32_t id,uint64_t max,uint64_t *out) {
  const exr_pdf_value *v=exr_pdf_value_at(file,id);
  if(!v || v->kind!=EXR_PDF_INT || v->u.integer<=0 || (uint64_t)v->u.integer>max) return 0;
  *out=(uint64_t)v->u.integer;
  return 1;
}
static int valid_header(const unsigned char *p,size_t size) {
  return size>=8 && !memcmp(p,"%PDF-",5) && p[6]=='.' &&
    ((p[5]=='1' && p[7]>='0' && p[7]<='7') || (p[5]=='2' && p[7]=='0'));
}
static exr_status inspect(const void *prefix,size_t size,exr_pdf_linearized_info *out,size_t *end,exr_error *e) {
  exr_pdf_file *f=NULL;
  exr_pdf_linearized_info info={0};
  uint32_t root,at;
  const exr_pdf_value *v;
  uint64_t n,hints[4];
  size_t count=0;
  exr_status status;
  if(out) memset(out,0,sizeof(*out));
  if(!prefix || !size || !out) return exr_fail(e,EXR_ARGUMENT,"Missing PDF prefix or output");
  if(!valid_header(prefix,size)) return exr_fail(e,EXR_FORMAT,"Invalid PDF header");
  status=exr_pdf_prefix_dict(prefix,size<PREFIX_MAX ? size : PREFIX_MAX,&f,end,e);
  if(status!=EXR_OK || !f) return status;
  root=exr_pdf_root(f);
  v=exr_pdf_value_at(f,exr_pdf_get(f,root,"Linearized"));
  if(!v) goto done;
  if(!((v->kind==EXR_PDF_INT && v->u.integer==1) || (v->kind==EXR_PDF_REAL && v->u.number==1))) goto bad;
  if(!positive(f,exr_pdf_get(f,root,"L"),INT64_MAX,&info.file_length) ||
     !positive(f,exr_pdf_get(f,root,"E"),info.file_length,&info.first_page_end) ||
     !positive(f,exr_pdf_get(f,root,"T"),info.file_length-1,&info.main_xref) ||
     !positive(f,exr_pdf_get(f,root,"O"),UINT32_MAX,&n)) goto bad;
  info.first_page_object=(uint32_t)n;
  if(!positive(f,exr_pdf_get(f,root,"N"),UINT32_MAX,&n)) goto bad;
  info.page_count=(uint32_t)n;
  v=exr_pdf_value_at(f,exr_pdf_get(f,root,"P"));
  if(v) {
    if(v->kind!=EXR_PDF_INT || v->u.integer<0 || v->u.integer>=info.page_count) goto bad;
    info.first_page_index=(uint32_t)v->u.integer;
  }
  v=exr_pdf_value_at(f,exr_pdf_get(f,root,"H"));
  if(!v || v->kind!=EXR_PDF_ARRAY) goto bad;
  for(at=v->first;at!=EXR_PDF_NONE;at=exr_pdf_value_at(f,at)->next) {
    if(count==4 || !positive(f,at,info.file_length,&hints[count])) goto bad;
    count++;
  }
  if(count!=2 && count!=4) goto bad;
  for(size_t i=0;i<count;i+=2) if(hints[i+1]>info.file_length-hints[i]) goto bad;
  info.hint_offset=hints[0]; info.hint_length=hints[1]; info.linearized=1;
  *out=info;
  goto done;
bad:
  status=exr_fail(e,EXR_FORMAT,"Invalid PDF linearization dictionary");
done:
  exr_pdf_close(f);
  return status;
}
exr_status exr_pdf_inspect_linearized(const void *prefix,size_t size,exr_pdf_linearized_info *out,exr_error *e) {
  size_t end;
  return inspect(prefix,size,out,&end,e);
}

/* Chunks are never borrowed by a caller. The most recent hit moves to the
   front. Recycle the oldest allocation before a miss can exceed the budget. */
static void detach(exr_pdf_source *s,chunk *c) {
  if(c->newer) c->newer->older=c->older; else s->newest=c->older;
  if(c->older) c->older->newer=c->newer; else s->oldest=c->newer;
}
static void drop(chunk *c) { free(c->data); free(c); }
void exr_pdf_source_free(exr_pdf_source *s) {
  if(!s) return;
  while(s->oldest) { chunk *c=s->oldest; detach(s,c); drop(c); }
  free(s);
}
static exr_status lookup(exr_pdf_source *s,size_t at,chunk **out,const exr_control *control,exr_error *e) {
  const size_t unit=s->input.chunk_size,start=at-at%unit,bucket=(start/unit)%BUCKETS;
  chunk *c;
  for(c=s->bucket[bucket];c && c->start!=start;c=c->next) {}
  if(c) detach(s,c);
  else {
    size_t done=0,length=(size_t)s->input.size-start;
    if(length>unit) length=unit;
    if(s->used==s->limit) {
      chunk **link;
      c=s->oldest;
      link=&s->bucket[(c->start/unit)%BUCKETS];
      while(*link!=c) link=&(*link)->next;
      *link=c->next; detach(s,c); s->used--;
    } else {
      c=malloc(sizeof(*c));
      if(!c || !(c->data=malloc(unit))) {
        free(c);
        return exr_fail(e,EXR_MEMORY,"PDF range cache allocation failed");
      }
    }
    while(done<length) {
      size_t got=0;
      exr_status status=exr_control_cancel(control,e);
      if(status==EXR_OK) status=s->input.read(s->input.context,start+done,c->data+done,length-done,&got);
      if(status!=EXR_OK || !got || got>length-done) {
        drop(c);
        return exr_fail(e,status==EXR_OK ? EXR_IO : status,"PDF source read failed at byte %zu",start+done);
      }
      done+=got;
    }
    c->start=start; c->next=s->bucket[bucket]; s->bucket[bucket]=c; s->used++;
  }
  c->older=s->newest; c->newer=NULL;
  if(s->newest) s->newest->newer=c; else s->oldest=c;
  s->newest=c; *out=c;
  return EXR_OK;
}
static size_t extent(const exr_pdf_source *s) {
  return s->first_only ? (size_t)s->info.first_page_end : s->ranges.size;
}
static exr_status read_range(exr_pdf_ranges *ranges,size_t at,void *data,size_t length,const exr_control *control,exr_error *e) {
  exr_pdf_source *s=(exr_pdf_source *)ranges;
  unsigned char *p=data;
  if(at>extent(s) || length>extent(s)-at) return exr_fail(e,EXR_FORMAT,"PDF range outside input");
  at+=s->base;
  while(length) {
    chunk *c; size_t n;
    exr_status status=lookup(s,at,&c,control,e);
    if(status!=EXR_OK) return status;
    n=s->input.chunk_size-(at-c->start);
    if(n>length) n=length;
    memcpy(p,c->data+(at-c->start),n);
    at+=n; p+=n; length-=n;
  }
  return EXR_OK;
}

/* ByteRange is relative to the original input, including any preamble
   skipped by the PDF parser. Share the bounded range cache. */
exr_status exr_pdf_source_bytes(exr_pdf_source *s,const exr_control *control,
  unsigned char **data,size_t *size,exr_error *e) {
  if(s->input.size>EXR_MAX_INPUT)
    return exr_fail(e,EXR_LIMIT,"PDF signature input exceeds the whole-document limit");
  size_t length=(size_t)s->input.size;
  unsigned char *bytes=malloc(length);
  if(!bytes) return exr_fail(e,EXR_MEMORY,"PDF signed input allocation failed");
  for(size_t at=0;at<length;) {
    chunk *c=NULL;
    exr_status status=lookup(s,at,&c,control,e);
    if(status!=EXR_OK) { free(bytes);return status; }
    size_t n=s->input.chunk_size-(at-c->start);
    if(n>length-at) n=length-at;
    memcpy(bytes+at,c->data+(at-c->start),n);at+=n;
  }
  *data=bytes;*size=length;
  return EXR_OK;
}
static int space(unsigned c) { return !c || c==9 || c==10 || c==12 || c==13 || c==32; }
static int boundary(unsigned c) { return space(c) || strchr("()<>[]{}/%",(int)c)!=NULL; }
typedef struct {
  size_t at,depth,paren;
  int comment,escape,hex,trailer,eol;
} syntax_cursor;

/* Frame one syntax window, without interpreting any PDF values. In
   particular "stream" in a name, comment or literal is not a boundary.
   Binary stream bytes are addressed separately by their checked Length. */
static int complete(syntax_cursor *cursor,const exr_buffer *b,int last) {
  const unsigned char *p=(const unsigned char *)b->data;
  while(cursor->at<b->size) {
    size_t i=cursor->at,left=b->size-i;
    unsigned c=p[i];
    if(cursor->eol) {
      if(c!=' ' && c!=9) return c!=13 || left>1 || last;
    } else if(cursor->comment) {
      if(c==10 || c==13) cursor->comment=0;
    } else if(cursor->paren) {
      if(cursor->escape) cursor->escape=0;
      else if(c=='\\') cursor->escape=1;
      else if(c=='(') cursor->paren++;
      else if(c==')') cursor->paren--;
    } else if(cursor->hex) {
      if(c=='>') cursor->hex=0;
    } else if(c=='%') cursor->comment=1;
    else if(c=='(') cursor->paren=1;
    else if(c=='<' || c=='>') {
      if(left<2 && !last) return 0;
      if(left>=2 && p[i+1]==c) {
        if(c=='<') cursor->depth++;
        else if(cursor->depth && !--cursor->depth && cursor->trailer) return 1;
        cursor->at++;
      } else if(c=='<') cursor->hex=1;
    } else if(!cursor->depth && (c=='s' || c=='e' || c=='t') &&
              (!i || (p[i-1]!='/' && boundary(p[i-1])))) {
      size_t len=c=='t' ? 7 : 6;
      if(left<=len && !last) return 0;
      if(left>=len && (left==len || boundary(p[i+len]))) {
        if(c=='e' && !memcmp(p+i,"endobj",6)) return 1;
        if(c=='t' && !memcmp(p+i,"trailer",7)) cursor->trailer=1;
        if(c=='s' && !memcmp(p+i,"stream",6)) { cursor->eol=1; cursor->at+=5; }
      }
    }
    cursor->at++;
  }
  return last;
}
static exr_status syntax_window(exr_pdf_ranges *ranges,size_t at,exr_buffer *b,const exr_control *control,exr_error *e) {
  exr_pdf_source *s=(exr_pdf_source *)ranges;
  syntax_cursor cursor={0};
  size_t end=extent(s)+s->base;
  if(at>=extent(s)) return exr_fail(e,EXR_FORMAT,"PDF object offset outside input");
  at+=s->base;
  while(at<end) {
    chunk *c;
    size_t n;
    exr_status status=lookup(s,at,&c,control,e);
    if(status!=EXR_OK) return status;
    n=s->input.chunk_size-(at-c->start);
    if(n>end-at) n=end-at;
    if(n>4096) n=4096;
    if(n>32u*1024*1024-b->size) return exr_fail(e,EXR_LIMIT,"PDF syntax window exceeds 32 MiB");
    if(!exr_append(b,c->data+(at-c->start),n)) return exr_fail(e,EXR_MEMORY,"PDF syntax window allocation failed");
    at+=n;
    if(complete(&cursor,b,at==end)) return EXR_OK;
  }
  return exr_fail(e,EXR_FORMAT,"PDF object offset outside input");
}

/* Keep the cache in physical coordinates, even for a PDF framed with a
   preamble and offsets relative to the header. The normal case touches
   only the first byte of the chunk about to be parsed. */
static exr_status locate_xref(exr_pdf_source *s,size_t offset,size_t stop,const exr_control *control,exr_error *e) {
  unsigned char probe[17+1024+64];
  exr_status status;
  if(offset>=stop) return exr_fail(e,EXR_FORMAT,"Invalid PDF xref offset");
  status=read_range(&s->ranges,offset,probe,1,control,e);
  if(status!=EXR_OK) return status;
  if(s->preamble || (probe[0]!='x' && (probe[0]<'0' || probe[0]>'9'))) {
    size_t start=offset>17 ? offset-17 : 0,length=stop-start;
    if(length>sizeof(probe)) length=sizeof(probe);
    status=read_range(&s->ranges,start,probe,length,control,e);
    if(status!=EXR_OK) return status;
    offset=start+exr_pdf_range_xref(probe,length,offset-start,s->preamble,&s->base);
    s->ranges.size-=s->base;
  }
  s->main_start=offset;
  return EXR_OK;
}

/* Read backwards by chunk, stopping as soon as the last startxref is
   complete. Do not search for object bodies or silently use an older update. */
static exr_status trailer(exr_pdf_source *s,const exr_control *control,exr_error *e) {
  size_t end=s->ranges.size,length=end<PREFIX_MAX ? end : PREFIX_MAX;
  size_t first=end-length,at=end;
  unsigned char *tail=malloc(length);
  exr_status status=EXR_OK;
  if(!tail) return exr_fail(e,EXR_MEMORY,"PDF trailer allocation failed");
  while(at>first) {
    size_t start=at-1-(at-1)%s->input.chunk_size,i;
    if(start<first) start=first;
    status=read_range(&s->ranges,start,tail+(start-first),at-start,control,e);
    if(status!=EXR_OK) goto done;
    i=at-first;
    at=start;
    while(i>start-first) {
      size_t pos,offset=0,digits;
      i--;
      if(length-i<9 || memcmp(tail+i,"startxref",9)) continue;
      pos=i+9;
      while(pos<length && space(tail[pos])) pos++;
      digits=pos;
      while(pos<length && tail[pos]>='0' && tail[pos]<='9') {
        unsigned digit=tail[pos++]-'0';
        if(offset>(SIZE_MAX-digit)/10) goto bad;
        offset=offset*10+digit;
      }
      if(pos==digits || !offset || offset>=end) goto bad;
      while(pos<length && space(tail[pos])) pos++;
      /* Like the memory reader, tolerate a truncated final marker only. */
      for(size_t k=0;k<5 && pos<length && tail[pos]=="%%EOF"[k];k++) pos++;
      while(pos<length && space(tail[pos])) pos++;
      if(pos!=length) goto bad;
      status=locate_xref(s,offset,first+i,control,e);
      goto done;
    }
  }
bad:
  status=exr_fail(e,EXR_FORMAT,"Invalid PDF startxref or trailer");
done:
  free(tail);
  return status;
}

uint32_t exr_pdf_first_object(const exr_pdf_source *s) { return s->first_only ? s->info.first_page_object : 0; }
size_t exr_pdf_first_index(const exr_pdf_source *s) { return s->first_only ? s->info.first_page_index : 0; }
exr_status exr_pdf_source_reader(exr_pdf_source *s,int first_only,const void *password,size_t password_size,
  const exr_pdf_crypt *saved,const exr_control *control,exr_pdf_file **out,size_t *count,exr_error *e) {
  exr_status status;
  *out=NULL; *count=0;
  s->first_only=first_only && s->first_xref && !s->main_start;
  if(s->first_only) {
    status=exr_pdf_open_ranges(&s->ranges,s->first_xref,1,password,password_size,saved,control,out,e);
    if(status==EXR_OK) { *count=s->info.page_count; return EXR_OK; }
    if(status!=EXR_FORMAT) return status;
    s->first_only=0;
  }
  if(!s->main_start && (status=trailer(s,control,e))!=EXR_OK) return status;
  status=exr_pdf_open_ranges(&s->ranges,s->main_start,0,password,password_size,saved,control,out,e);
  if(status!=EXR_OK) return status;
  exr_pdf_control(*out,control);
  status=exr_pdf_directory_count(*out,count,e);
  exr_pdf_control(*out,NULL);
  if(status!=EXR_OK) { exr_pdf_close(*out); *out=NULL; }
  return status;
}

exr_status exr_fixed_open_source(exr_format format,const exr_byte_source *source,const exr_fixed_open_options *input,
                                 exr_fixed_document **out,exr_error *e) {
  exr_fixed_open_options options;
  exr_pdf_source *s;
  exr_status status;
  size_t unit,budget,n;
  unsigned char prefix[1024+7];
  if(!out) return exr_fail(e,EXR_ARGUMENT,"Missing fixed document output");
  *out=NULL;
  if(format!=EXR_PDF) return exr_fail(e,EXR_UNSUPPORTED,"Range input supports PDF only");
  if(!source || !source->read || !source->size) return exr_fail(e,EXR_ARGUMENT,"Missing PDF byte source");
  if(source->size>EXR_STREAM_MAX) return exr_fail(e,EXR_LIMIT,"PDF source exceeds 2 GiB - 1");
  unit=source->chunk_size ? source->chunk_size : PREFIX_MAX;
  budget=source->cache_budget ? source->cache_budget : CHUNK_MAX;
  if(unit>CHUNK_MAX || budget>CACHE_MAX) return exr_fail(e,EXR_LIMIT,"PDF chunk or cache exceeds limit");
  if(unit>source->size) unit=(size_t)source->size;
  if(unit>budget) return exr_fail(e,EXR_ARGUMENT,"PDF cache cannot hold one chunk");
  status=exr_fixed_open_options_copy(input,&options,e);
  if(status!=EXR_OK) return status;
  if(exr_control_cancel(&options.control,e)!=EXR_OK) return EXR_CANCELLED;
  s=calloc(1,sizeof(*s));
  if(!s) return exr_fail(e,EXR_MEMORY,"PDF byte source allocation failed");
  s->input=*source; s->input.chunk_size=unit;
  s->ranges=(exr_pdf_ranges){(size_t)source->size,syntax_window,read_range};
  s->limit=budget/unit;
  if(s->limit>4096) s->limit=4096; /* Bound metadata for tiny chunks. */
  /* Grow a short probe only while the first dictionary is incomplete.
     A tiny host chunk need not pull in bytes from the next page. */
  size_t max=s->ranges.size<1024 ? s->ranges.size : 1024;
  n=0;
  while(n<max) {
    size_t next=n ? 2*n : unit<64 ? 64 : unit;
    if(next>max) next=max;
    status=read_range(&s->ranges,n,prefix+n,next-n,&options.control,e);
    if(status!=EXR_OK) break;
    n=next;
    if(!valid_header(prefix,n)) {
      size_t length=s->ranges.size<sizeof(prefix) ? s->ranges.size : sizeof(prefix);
      status=read_range(&s->ranges,n,prefix+n,length-n,&options.control,e);
      if(status!=EXR_OK) break;
      for(size_t i=1;i+8<=length;i++)
        if(valid_header(prefix+i,length-i)) { s->preamble=i; break; }
      if(!s->preamble) status=exr_fail(e,EXR_FORMAT,"Invalid PDF header");
      break;
    }
    status=inspect(prefix,n,&s->info,&s->first_xref,e);
    /* A stale or incomplete linearization dictionary is only a hint. */
    if(status==EXR_FORMAT || status==EXR_LIMIT) status=EXR_OK;
    if(status!=EXR_OK || s->first_xref) break;
  }
  if(!s->info.linearized || s->info.file_length!=source->size || s->info.page_count>10000 ||
     s->first_xref>=s->info.first_page_end) s->first_xref=0;
  if(status!=EXR_OK) { exr_pdf_source_free(s); return status; }
  return exr_pdf_open_paged(s,&options,out,e);
}
