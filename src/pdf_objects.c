/* SPDX-License-Identifier: MIT */
#include "pdf_internal.h"
#include "pdf_stream_internal.h"
#include <miniz.h>
#include <inttypes.h>
#include <float.h>
#if defined(__SSE2__) || defined(_M_X64)
#define EXR_PDF_SSE2 1
#include <emmintrin.h>
#endif
#ifdef EXR_ENABLE_DIAG_BENCH
static int diag_mode_snapshot(void) {
#ifdef _MSC_VER
  static __declspec(thread) int cached=-1;
#else
  static _Thread_local int cached=-1;
#endif
  if(cached<0) {
    static const char *const names[]={"","image","image-paint","image-decode","path","glyph","group","shading","softmask"};
    const char *name=getenv("EXR_ATTRIBUTION_SKIP");
    cached=EXR_DIAG_NONE;
    if(name) for(unsigned i=1;i<sizeof(names)/sizeof(*names);i++) if(!strcmp(name,names[i])) { cached=(int)i;break; }
  }
  return cached;
}
int exr_pdf_diag_skip(exr_pdf_diag_mode mode) { return diag_mode_snapshot()==(int)mode; }
#endif
#define PDF_MAX_OBJECTS EXR_PDF_MAX_OBJECTS
#define PDF_MAX_VALUES EXR_PDF_MAX_VALUES
#define PDF_MAX_STRINGS ((size_t)32*1024*1024)
#define PDF_RETAINED_STREAMS ((size_t)16*1024*1024)
typedef struct { size_t offset; uint32_t value,revision; unsigned generation,type,state,seen; uint32_t compressed_index; } pdf_xref;
typedef struct { size_t offset,size; unsigned char *decoded; size_t decoded_size; uint32_t dict; int ready; uint32_t *objects,*offsets; size_t object_count,first; exr_pdf_stream_codec codec; uint32_t parameters; unsigned inline_image; uint32_t object; unsigned generation,unencrypted,retain,truncated; size_t cached; } pdf_stream;
struct exr_pdf_file {
  const unsigned char *data; size_t size,work,decoded_bytes,decode_work,declared_size,index_bytes;
  exr_pdf_ranges *ranges;
  size_t content_position,borrowed_real_bytes;
  exr_pdf_value *values; size_t value_count,value_capacity;
  exr_buffer strings;
  pdf_xref *xref; size_t xref_count,xref_capacity;
  pdf_stream *streams; size_t stream_count,stream_capacity;
  uint32_t root,info,revision,raw_root,trailer_id; size_t startxref;
  unsigned resolving,loading_xref,borrow_real_text,read_only,probing,content_numbers;
  const void *partial_page;
  exr_pdf_layer_table *layers; /* Borrowed from the fixed document. */
  uint32_t encrypt; unsigned encrypt_seen;
  exr_pdf_xref_diagnostics xref_diagnostics;
  exr_pdf_crypt crypt;
  const exr_control *control;
  size_t *decode_budget;
  exr_error error;
  void *image_cache;void (*image_cache_free)(void *);
  void *profiles;void (*profiles_free)(void *);
  void *cmyk_profile;void (*cmyk_profile_free)(void *);
  void *palette_profile;void (*palette_profile_free)(void *);uint32_t palette_stream;
  void *glyph_cache,*type1_cache;
  void *outline_cache;void (*outline_cache_free)(void *);
  void *shape_cache;void (*shape_cache_free)(void *);
  void *unicode_cache;void (*unicode_cache_free)(void *);
  void *face_cache;void (*face_cache_free)(void *);
  exr_buffer_pool buffer_pool;
};
typedef struct { exr_pdf_file *file; const unsigned char *data; size_t size,at; } parser;
static int failed(exr_pdf_file *f,exr_status status,const char *message) {
  if(f->error.code==EXR_OK) exr_fail(&f->error,status,"%s",message);
  return 0;
}
/* Only share the short decimal path when both the main parser and
   the lookahead evaluate each product and sum in binary64. */
#if (defined(__SSE2__) || defined(_M_X64) || defined(__wasm__)) && \
    defined(FLT_EVAL_METHOD) && FLT_EVAL_METHOD == 0 && FLT_RADIX == 2 && DBL_MANT_DIG == 53 && \
    !defined(__FMA__) && !defined(__FMA4__) && !defined(__AVX2__) && \
    !defined(__FAST_MATH__) && !defined(_M_FP_FAST)
enum { PDF_SHORT_DECIMALS=1 };
#else
enum { PDF_SHORT_DECIMALS=0 };
#endif
/* PDF lexical classes, independent of the current locale. */
enum { PDF_SPACE=1,PDF_DELIM=2 };
static const unsigned char byte_class[256]={
  [0]=3,[9]=3,[10]=3,[12]=3,[13]=3,[32]=3,
  ['(']=2,[')']=2,['<']=2,['>']=2,['[']=2,[']']=2,
  ['{']=2,['}']=2,['/']=2,['%']=2
};
static int whitespace(unsigned c) { return c<256 && (byte_class[c]&PDF_SPACE); }
static int delimiter(unsigned c) { return c<256 && (byte_class[c]&PDF_DELIM); }
static int skip(parser *p) {
  size_t first=p->at;
  if(p->file->error.code!=EXR_OK) return 0;
  while(p->at<p->size) {
    unsigned c=p->data[p->at];
    if(whitespace(c)) p->at++;
    else if(c=='%') { while(p->at<p->size && p->data[p->at]!=10 && p->data[p->at]!=13) p->at++; }
    else break;
  }
  if(p->at-first>EXR_PDF_PARSE_WORK-p->file->work) return failed(p->file,EXR_LIMIT,"PDF parsing work budget exceeded");
  p->file->work+=p->at-first; return p->file->error.code==EXR_OK;
}
static int word(parser *p,const char *text) {
  size_t n=strlen(text);
  if(!skip(p) || n>p->size-p->at || memcmp(p->data+p->at,text,n) ||
     (p->at+n<p->size && !delimiter(p->data[p->at+n]))) return 0;
  p->at+=n; return 1;
}
static int integer_token(parser *p,uint64_t *out) {
  size_t first; uint64_t value=0;
  if(!skip(p)) return 0;
  first=p->at;
  while(p->at<p->size && p->data[p->at]>='0' && p->data[p->at]<='9') {
    unsigned digit=p->data[p->at++]-'0';
    if(p->at-first>384 || value>(UINT64_MAX-digit)/10) return failed(p->file,EXR_LIMIT,"PDF integer overflow");
    value=value*10+digit;
  }
  if(p->at==first || (p->at<p->size && !delimiter(p->data[p->at]))) return 0;
  *out=value; return 1;
}
static uint32_t value_new(exr_pdf_file *f,exr_pdf_kind kind) {
  uint32_t id; exr_pdf_value *v;
  if(f->value_count>=PDF_MAX_VALUES) { failed(f,EXR_LIMIT,"PDF value limit exceeded"); return EXR_PDF_NONE; }
  if(f->value_count>=f->value_capacity &&
     !exr_grow((void **)&f->values,&f->value_capacity,f->value_count+1,sizeof(*f->values))) {
    failed(f,EXR_MEMORY,"PDF value allocation failed"); return EXR_PDF_NONE;
  }
  id=(uint32_t)f->value_count++; v=&f->values[id]; memset(v,0,sizeof(*v));
  v->kind=kind; v->first=v->next=EXR_PDF_NONE; return id;
}
static int strings_room(exr_pdf_file *f,size_t used,size_t size) {
  return size<=PDF_MAX_STRINGS-used || failed(f,EXR_LIMIT,"PDF string payload exceeds 32 MiB");
}
static int append(exr_pdf_file *f,exr_buffer *b,const void *data,size_t size) {
  if(!strings_room(f,b->size+(b==&f->strings ? f->borrowed_real_bytes : 0),size)) return 0;
  return exr_append(b,data,size) || failed(f,EXR_MEMORY,"PDF string allocation failed");
}
static uint32_t string_new(exr_pdf_file *f,exr_pdf_kind kind,const void *data,size_t size) {
  uint32_t id; size_t offset=f->strings.size;
  if(!append(f,&f->strings,data,size)) return EXR_PDF_NONE;
  id=value_new(f,kind); if(id==EXR_PDF_NONE) return id;
  f->values[id].u.bytes.offset=(uint32_t)offset; f->values[id].u.bytes.length=(uint32_t)size; return id;
}
static int hex(unsigned c) {
  return c>='0' && c<='9' ? (int)c-'0' : c>='A' && c<='F' ? (int)c-'A'+10 : c>='a' && c<='f' ? (int)c-'a'+10 : -1;
}
enum { PDF_TOKEN_STACK = 256 };
static int token_byte(exr_pdf_file *f,exr_buffer *b,unsigned char local[PDF_TOKEN_STACK],unsigned char c) {
  if(b->size<PDF_TOKEN_STACK) { local[b->size++]=c; return 1; }
  if(b->data==(char *)local) {
    exr_buffer spill={0};
    if(!append(f,&spill,local,b->size)) return 0;
    *b=spill;
  }
  return append(f,b,&c,1);
}
static uint32_t parse_string(parser *p,int name,int hexadecimal) {
  unsigned char local[PDF_TOKEN_STACK]; exr_buffer b={(char *)local,0,sizeof(local)};
  exr_pdf_file *f=p->file; unsigned depth=1; uint32_t id=EXR_PDF_NONE; int high=-1,closed=name;
  p->at++;
  while(p->at<p->size) {
    unsigned char c=p->data[p->at++];
    if(name) {
      if(delimiter(c)) { p->at--; break; }
      if(c=='#' && p->size-p->at>=2 && hex(p->data[p->at])>=0 && hex(p->data[p->at+1])>=0) {
        c=(unsigned char)((hex(p->data[p->at])<<4)|hex(p->data[p->at+1])); p->at+=2;
      }
    } else if(hexadecimal) {
      int digit;
      if(c=='>') { closed=1; break; }
      if(whitespace(c)) continue;
      digit=hex(c); if(digit<0) { failed(f,EXR_FORMAT,"Invalid PDF hex string"); goto done; }
      if(high<0) { high=digit; continue; }
      c=(unsigned char)((high<<4)|digit); high=-1;
    } else if(c=='\\') {
      unsigned k;
      if(p->at==p->size) break;
      c=p->data[p->at++];
      if(c==10 || c==13) { if(c==13 && p->at<p->size && p->data[p->at]==10) p->at++; continue; }
      if(c>='0' && c<='7') {
        unsigned octal=c-'0';
        for(k=1;k<3 && p->at<p->size && p->data[p->at]>='0' && p->data[p->at]<='7';k++) octal=(octal<<3)|(p->data[p->at++]-'0');
        c=(unsigned char)octal;
      } else if(c=='n') c=10; else if(c=='r') c=13; else if(c=='t') c=9; else if(c=='b') c=8; else if(c=='f') c=12;
    } else if(c=='(') {
      if(++depth>128) { failed(f,EXR_LIMIT,"PDF literal string nesting exceeds 128"); goto done; }
    } else if(c==')') { if(!--depth) { closed=1; break; } }
    else if(c==13) { c=10; if(p->at<p->size && p->data[p->at]==10) p->at++; }
    if(!token_byte(f,&b,local,c)) goto done;
  }
  if(!closed) { failed(f,EXR_FORMAT,"Unterminated PDF string"); goto done; }
  if(hexadecimal && high>=0 && !token_byte(f,&b,local,(unsigned char)(high<<4))) goto done;
  id=string_new(f,name ? EXR_PDF_NAME : EXR_PDF_STRING,b.data,b.size);
done:
  if(b.data!=(char *)local) free(b.data);
  return id;
}
static uint32_t parse_value(parser *p,unsigned depth);
EXR_WEB_MINSIZE static uint32_t parse_collection(parser *p,int dict,unsigned depth,int cid_info) {
  exr_pdf_file *f=p->file; uint32_t id=value_new(f,dict ? EXR_PDF_DICT : EXR_PDF_ARRAY),previous=EXR_PDF_NONE;
  size_t count=0;
  if(id==EXR_PDF_NONE) return id;
  p->at+=dict ? 2 : 1;
  while(skip(p) && p->at<p->size) {
    uint32_t key=EXR_PDF_NONE,item;
    if(dict ? p->size-p->at>=2 && p->data[p->at]=='>' && p->data[p->at+1]=='>' : p->data[p->at]==']') {
      p->at+=dict ? 2 : 1; return id;
    }
    if(++count>262144) { failed(f,EXR_LIMIT,"PDF collection exceeds item limit"); break; }
    if(dict) {
      if(p->data[p->at]!='/') { failed(f,EXR_FORMAT,"PDF dictionary key is not a name"); break; }
      key=parse_string(p,1,0); if(key==EXR_PDF_NONE) break;
    }
    item=parse_value(p,depth+1); if(item==EXR_PDF_NONE) break;
    /* Some PostScript CMap writers end each CIDSystemInfo entry with def.
       Never consume operators in normal PDF dictionaries or nested values. */
    if(cid_info && (exr_pdf_name_is(f,key,"Registry") || exr_pdf_name_is(f,key,"Ordering") ||
                    exr_pdf_name_is(f,key,"Supplement"))) word(p,"def");
    if(dict) f->values[key].next=item;
    if(previous==EXR_PDF_NONE) f->values[id].first=dict ? key : item;
    else f->values[previous].next=dict ? key : item;
    previous=item;
  }
  failed(f,EXR_FORMAT,"Unterminated PDF array or dictionary"); return EXR_PDF_NONE;
}
/* The caller has checked the depth and advanced to a token. */
static uint32_t parse_token(parser *p,unsigned depth) {
  exr_pdf_file *f=p->file; uint32_t id; size_t first,end; int negative=0,real=0,digits=0; double n=0,fraction=0.1;
  if(++f->work>EXR_PDF_PARSE_WORK) { failed(f,EXR_LIMIT,"PDF parsing work budget exceeded"); return EXR_PDF_NONE; }
  if(p->data[p->at]=='/') return parse_string(p,1,0);
  if(p->data[p->at]=='(') return parse_string(p,0,0);
  if(p->data[p->at]=='[') return parse_collection(p,0,depth,0);
  if(p->data[p->at]=='<') {
    if(p->size-p->at>=2 && p->data[p->at+1]=='<') return parse_collection(p,1,depth,0);
    return parse_string(p,0,1);
  }
  if(p->data[p->at]=='n' && word(p,"null")) return value_new(f,EXR_PDF_NULL);
  if(p->data[p->at]=='t' && word(p,"true")) { id=value_new(f,EXR_PDF_BOOL); if(id!=EXR_PDF_NONE) f->values[id].u.integer=1; return id; }
  if(p->data[p->at]=='f' && word(p,"false")) return value_new(f,EXR_PDF_BOOL);
  first=p->at;
  if(p->data[p->at]=='-' || p->data[p->at]=='+') negative=p->data[p->at++]=='-';
  uint64_t prefix=0;
  if(PDF_SHORT_DECIMALS) {
    /* The first 15 integer digits and all of their prefixes fit in
       53 bits. Longer numbers continue in the original evaluation order. */
    while(p->at<p->size && digits<15) {
      unsigned digit=p->data[p->at]-'0';
      if(digit>9) break;
      prefix=prefix*10+digit;
      digits++;p->at++;
    }
    n=(double)prefix;
    if(p->at<p->size && p->data[p->at]=='.') {
      p->at++;real=1;
      while(p->at<p->size && digits<32) {
        unsigned digit=p->data[p->at]-'0';
        if(digit>9) break;
        n+=digit*fraction;fraction*=0.1;
        digits++;p->at++;
      }
    }
    if(p->at==p->size || delimiter(p->data[p->at])) goto token_end;
  }
  while(p->at<p->size) {
    unsigned c=p->data[p->at];
    if(c=='.' && !real) { real=1; p->at++; continue; }
    if(c<'0' || c>'9') break;
    if(real) { n+=(c-'0')*fraction; fraction*=0.1; } else n=n*10+(c-'0');
    digits++; p->at++;
    if(p->at-first>384 || !isfinite(n)) { failed(f,EXR_LIMIT,"PDF number exceeds precision limit"); return EXR_PDF_NONE; }
  }
  /* Some drawing exporters expand a tiny negative float by inserting
     leading zeros before the sign (0.0000000-37252903). Only recover a
     zero prefix and a short integer mantissa in top-level page operands. */
  if(f->content_numbers && !depth && real && !n && digits>=3 && digits<=17 &&
     p->data[first]=='0' && p->data[first+1]=='.' && p->at<p->size && p->data[p->at]=='-') {
    size_t mantissa=++p->at;
    while(p->at<p->size && p->data[p->at]>='0' && p->data[p->at]<='9') {
      if(p->at-mantissa>=9) goto bad;
      n+=(p->data[p->at++]-'0')*fraction; fraction*=.1;
    }
    if(p->at==mantissa || (digits<7 && p->at-mantissa<6)) goto bad;
    negative=1;
  }
  if(p->at<p->size && !delimiter(p->data[p->at])) goto bad;
token_end:
  if(!digits) goto bad;
  end=p->at;
  /* Content-stream operands are direct objects; indirect references are
     rejected after parsing and never appear in valid page streams. Skip the
     speculative "generation R" lookahead on every non-negative integer. */
  if(!real && !negative && n<=PDF_MAX_OBJECTS && !f->content_numbers) {
    uint64_t generation=0;int valid=1;size_t start;
    /* This is speculative reference lookahead: the next token may instead be
       a real with hundreds of digits. Do not run the checked integer parser. */
    if(!skip(p)) return EXR_PDF_NONE;
    start=p->at;
    while(p->at<p->size && p->data[p->at]>='0' && p->data[p->at]<='9') {
      generation=generation*10+(p->data[p->at++]-'0');
      if(generation>65535 || p->at-start>384) { valid=0;break; }
    }
    if(valid && p->at>start && (p->at==p->size || delimiter(p->data[p->at])) && word(p,"R")) {
      id=value_new(f,EXR_PDF_REF);
      if(id!=EXR_PDF_NONE) { f->values[id].u.ref.object=(uint32_t)n; f->values[id].u.ref.generation=(uint32_t)generation; }
      return id;
    }
    p->at=end;
  }
  /* A text matrix translation is a real operand even when the writer
     spells it without a decimal point. Preserve an out-of-range value
     for the text interpreter to reject or classify as off-page metadata.
     Keep structural integers and other operators strict. */
  if(f->content_numbers && !depth && !real && n>=0x1p63) {
    size_t at=end;
    while(at<p->size && at-end<32 && whitespace(p->data[at])) at++;
    if(p->size-at>=2 && !memcmp(p->data+at,"Tm",2) &&
       (at+2==p->size || delimiter(p->data[at+2]))) real=1;
  }
  id=value_new(f,real ? EXR_PDF_REAL : EXR_PDF_INT);
  if(id!=EXR_PDF_NONE) {
    if(real) {
      f->values[id].u.number=negative ? -n : n;
      if(f->borrow_real_text) {
        size_t size=end-first+2;
        if(!strings_room(f,f->strings.size+f->borrowed_real_bytes,size)) return EXR_PDF_NONE;
        f->borrowed_real_bytes+=size;
        /* Content callbacks borrow the input and may still serialize an operand. */
        f->values[id].first=(uint32_t)first;
      } else {
        unsigned char length[2]={(unsigned char)(end-first),(unsigned char)((end-first)>>8)};
        /* Preserve the spelling of unknown dictionary numbers in incremental edits. */
        f->values[id].first=(uint32_t)f->strings.size;
        if(!append(f,&f->strings,length,2) || !append(f,&f->strings,p->data+first,end-first)) return EXR_PDF_NONE;
      }
    }
    else if(PDF_SHORT_DECIMALS && digits<=15) f->values[id].u.integer=negative ? -(int64_t)prefix : (int64_t)prefix;
    else {
      uint64_t whole=0,maximum=negative ? (UINT64_C(1)<<63) : INT64_MAX; size_t at=first;
      if(p->data[at]=='+' || p->data[at]=='-') at++;
      for(;at<end;at++) {
        unsigned digit=p->data[at]-'0';
        if(whole>(maximum-digit)/10) { failed(f,EXR_LIMIT,"PDF integer exceeds signed 64-bit range"); return EXR_PDF_NONE; }
        whole=whole*10+digit;
      }
      f->values[id].u.integer=negative ? whole==(UINT64_C(1)<<63) ? INT64_MIN : -(int64_t)whole : (int64_t)whole;
    }
  }
  return id;
bad:
  failed(f,EXR_FORMAT,"Invalid PDF value token"); return EXR_PDF_NONE;
}
static uint32_t parse_value(parser *p,unsigned depth) {
  exr_pdf_file *f=p->file;
  if(depth>128) { failed(f,EXR_LIMIT,"PDF value nesting exceeds 128"); return EXR_PDF_NONE; }
  if(!skip(p) || p->at==p->size) {
    failed(f,EXR_FORMAT,"Invalid PDF value token"); return EXR_PDF_NONE;
  }
  return parse_token(p,depth);
}
const exr_pdf_value *exr_pdf_value_at(const exr_pdf_file *f,uint32_t id) { return f && id<f->value_count ? &f->values[id] : NULL; }
const unsigned char *exr_pdf_bytes(const exr_pdf_file *f,uint32_t id,size_t *size) {
  const exr_pdf_value *v=exr_pdf_value_at(f,id); if(size) *size=0;
  if(!v || (v->kind!=EXR_PDF_NAME && v->kind!=EXR_PDF_STRING)) return NULL;
  if(size) *size=v->u.bytes.length;
  return v->u.bytes.length ? (const unsigned char *)f->strings.data+v->u.bytes.offset : (const unsigned char *)"";
}
int exr_pdf_name_is(const exr_pdf_file *f,uint32_t id,const char *expected) {
  const exr_pdf_value *v=exr_pdf_value_at(f,id); size_t n; const unsigned char *bytes;
  if(!v || v->kind!=EXR_PDF_NAME) return 0;
  bytes=exr_pdf_bytes(f,id,&n);
  return bytes && n==strlen(expected) && !memcmp(bytes,expected,n);
}
#define name_is exr_pdf_name_is
uint32_t exr_pdf_get(exr_pdf_file *f,uint32_t dict,const char *key) {
  const exr_pdf_value *d=exr_pdf_value_at(f,dict); uint32_t at,result=EXR_PDF_NONE; size_t length=strlen(key);
  if(!d || (d->kind!=EXR_PDF_DICT && d->kind!=EXR_PDF_STREAM)) return result;
  for(at=d->first;at!=EXR_PDF_NONE;) {
    const exr_pdf_value *k=&f->values[at]; uint32_t value=k->next;
    if(++f->work>EXR_PDF_PARSE_WORK) { failed(f,EXR_LIMIT,"PDF lookup work budget exceeded"); return EXR_PDF_NONE; }
    if(k->u.bytes.length==length && !memcmp(f->strings.data+k->u.bytes.offset,key,length)) result=value;
    at=f->values[value].next;
  }
  return result;
}
/* Only remember a lookup in the immutable resource dictionaries of
   one content walk. Operand IDs are short-lived, so own the name bytes.
   Charge the full scan again, including any duplicate keys. */
uint32_t exr_pdf_resource_get(exr_pdf_file *f,uint32_t dict,const char *name,
                              exr_pdf_last_resource *last) {
  if(last->work && last->dict==dict && !strcmp(last->key,name) &&
     exr_pdf_repeat_lookup_work(f,last->work)) return last->value;
  size_t before=f->work;
  uint32_t value=exr_pdf_get(f,dict,name);
  if(value!=EXR_PDF_NONE) {
    size_t length=strlen(name);
    if(length<sizeof(last->key)) {
      last->dict=dict;last->value=value;last->work=f->work-before;
      memcpy(last->key,name,length+1);
    }
  }
  return value;
}
/* A cold stream must still parse its filter chain, reserve space and
   pay decompression work. Only a ready raw stream can skip that step. */
size_t exr_pdf_ready_image_work(const exr_pdf_file *f,uint32_t image,size_t *values) {
  if(values) *values=f->value_count;
  if(image>=f->value_count || f->values[image].kind!=EXR_PDF_STREAM || f->error.code!=EXR_OK ||
     (f->control && (f->control->cancelled || f->control->progress))) return SIZE_MAX;
  const pdf_stream *s=&f->streams[f->values[image].u.ref.object];
  return s->ready && s->codec==EXR_PDF_STREAM_RAW ? f->work : SIZE_MAX;
}
int exr_pdf_repeat_lookup_work(exr_pdf_file *f,size_t amount) {
  if(amount>EXR_PDF_PARSE_WORK || f->work>EXR_PDF_PARSE_WORK-amount) return 0;
  f->work+=amount;return 1;
}
static int direct_integer(exr_pdf_file *f,uint32_t id,uint64_t maximum,uint64_t *out) {
  const exr_pdf_value *v=exr_pdf_value_at(f,id);
  if(!v || v->kind!=EXR_PDF_INT || v->u.integer<0 || (uint64_t)v->u.integer>maximum) return 0;
  *out=(uint64_t)v->u.integer; return 1;
}
/* Memory/mapped inputs keep their original borrowed view. A paged parser
   owns just one object header or xref section, including across recursive
   resolution (e.g. an indirect stream Length). */
static int file_window(exr_pdf_file *f,size_t at,parser *p,exr_buffer *window) {
  if(!f->ranges) { *p=(parser){f,f->data,f->size,at}; return 1; }
  if(f->ranges->window(f->ranges,at,window,f->control,&f->error)!=EXR_OK) return 0;
  *p=(parser){f,(const unsigned char *)window->data,window->size,0};
  return 1;
}
static uint32_t indirect(parser *p,uint32_t object,unsigned generation,size_t base);
static uint32_t compressed_object(exr_pdf_file *f,uint32_t object);
/* Load just one active object, without following a reference in its body. */
static uint32_t load_object(exr_pdf_file *f,uint32_t object) {
  pdf_xref *x=&f->xref[object];
  if(x->state==1) { failed(f,EXR_FORMAT,"Cyclic PDF object loading"); return EXR_PDF_NONE; }
  if(!x->state) {
    uint32_t loaded=EXR_PDF_NONE;
    if(f->resolving>=64) { failed(f,EXR_LIMIT,"PDF object nesting exceeds 64"); return EXR_PDF_NONE; }
    x->state=1; f->resolving++;
    if(x->type==2) loaded=compressed_object(f,object);
    else {
      parser p; exr_buffer window={0};
      if(file_window(f,x->offset,&p,&window)) loaded=indirect(&p,object,x->generation,x->offset-p.at);
      if(window.data) free(window.data);
    }
    f->resolving--;
    if(loaded==EXR_PDF_NONE) return loaded;
    x->value=loaded; x->state=2;
  }
  return x->value;
}
static uint32_t resolve(exr_pdf_file *f,uint32_t id) {
  uint32_t seen[64]; size_t count=0,i;
  while(id!=EXR_PDF_NONE && f->error.code==EXR_OK) {
    const exr_pdf_value *v=exr_pdf_value_at(f,id); uint32_t object; unsigned generation;
    if(!v) { failed(f,EXR_FORMAT,"Invalid PDF value index"); return EXR_PDF_NONE; }
    if(v->kind!=EXR_PDF_REF) return id;
    object=v->u.ref.object; generation=v->u.ref.generation;
    if(f->loading_xref) { failed(f,EXR_FORMAT,"Indirect value in PDF cross-reference stream"); return EXR_PDF_NONE; }
    if(object>=f->xref_count || !f->xref[object].seen || !f->xref[object].type || f->xref[object].generation!=generation) return EXR_PDF_NONE;
    for(i=0;i<count;i++) if(seen[i]==object) { failed(f,EXR_FORMAT,"Cyclic PDF reference chain"); return EXR_PDF_NONE; }
    if(count==64 || f->resolving>=64) { failed(f,EXR_LIMIT,"PDF object nesting exceeds 64"); return EXR_PDF_NONE; }
    seen[count++]=object;
    id=load_object(f,object);
  }
  return EXR_PDF_NONE;
}
static int stream_bounds(parser *p,uint32_t dict,size_t *start,size_t *length) {
  exr_pdf_file *f=p->file;
  uint32_t id=exr_pdf_get(f,dict,"Length");
  uint64_t declared;
  /* A probe cannot follow indirect lengths until the index is complete.
     During a real load, a cycle or resource failure remains a hard error. */
  if(!f->probing) id=resolve(f,id);
  if(f->error.code!=EXR_OK) return 0;
  while(p->at<p->size && (p->data[p->at]==' ' || p->data[p->at]==9)) p->at++;
  if(p->at==p->size || (p->data[p->at]!=10 && p->data[p->at]!=13)) return 0;
  if(p->data[p->at++]==13 && p->at<p->size && p->data[p->at]==10) p->at++;
  *start=p->at;
  if(direct_integer(f,id,EXR_MAX_INPUT,&declared) && declared<=p->size-*start) {
    parser tail=*p;
    tail.at+=(size_t)declared;
    if(tail.at<tail.size && tail.data[tail.at]==13) tail.at++;
    if(tail.at<tail.size && tail.data[tail.at]==10) tail.at++;
    if(tail.size-tail.at>=9 && !memcmp(tail.data+tail.at,"endstream",9) && word(&tail,"endstream")) {
      size_t after=tail.at;
      if(word(&tail,"endobj")) { p->at=after; *length=(size_t)declared; return 1; }
    }
  }
  if(!f->read_only || f->error.code!=EXR_OK) return 0;
  return exr_pdf_recover_stream(p->data,p->size,*start,length,&p->at,&f->work,f->control,&f->error)==EXR_OK;
}
static uint32_t indirect(parser *p,uint32_t object,unsigned generation,size_t base) {
  exr_pdf_file *f=p->file; uint64_t number,gen; uint32_t id; size_t first=f->value_count,last,i;
  if(!integer_token(p,&number) || !integer_token(p,&gen) || number!=object || gen!=generation || !word(p,"obj")) goto bad;
  id=parse_value(p,0); if(id==EXR_PDF_NONE) return id;
  last=f->value_count;
  if(f->crypt.revision && !f->loading_xref) {
    int xref=name_is(f,exr_pdf_get(f,id,"Type"),"XRef");
    /* Signature Contents is an unencrypted byte string, even in a nested direct
       dictionary and when the optional /Type /Sig is absent. Mark it in the
       otherwise unused STRING.first field, then restore the scalar invariant. */
    for(i=first;!xref && i<last;i++) if(f->values[i].kind==EXR_PDF_DICT) {
      uint32_t contents=exr_pdf_get(f,(uint32_t)i,"Contents"),range=exr_pdf_get(f,(uint32_t)i,"ByteRange");
      if(contents!=EXR_PDF_NONE && f->values[contents].kind==EXR_PDF_STRING &&
         (name_is(f,exr_pdf_get(f,(uint32_t)i,"Type"),"Sig") ||
          (range!=EXR_PDF_NONE && f->values[range].kind==EXR_PDF_ARRAY))) f->values[contents].first=EXR_PDF_NONE-1;
    }
    for(i=first;!xref && i<last;i++) if(f->values[i].kind==EXR_PDF_STRING) {
      size_t size=f->values[i].u.bytes.length; unsigned char *data=(unsigned char *)f->strings.data+f->values[i].u.bytes.offset;
      if(f->values[i].first==EXR_PDF_NONE-1) { f->values[i].first=EXR_PDF_NONE; continue; }
      if(exr_pdf_crypt_bytes(&f->crypt,f->crypt.strings,object,generation,data,&size,f->control,&f->error)!=EXR_OK) return EXR_PDF_NONE;
      f->values[i].u.bytes.length=(uint32_t)size;
    }
  }
  if(f->values[id].kind==EXR_PDF_DICT && word(p,"stream")) {
    size_t start,length,index;
    if(f->ranges) {
      uint32_t length_value=resolve(f,exr_pdf_get(f,id,"Length")); uint64_t declared;
      parser tail; exr_buffer window={0}; int valid;
      if(!direct_integer(f,length_value,EXR_MAX_INPUT,&declared)) goto bad;
      while(p->at<p->size && (p->data[p->at]==' ' || p->data[p->at]==9)) p->at++;
      if(p->at==p->size || (p->data[p->at]!=10 && p->data[p->at]!=13)) goto bad;
      if(p->data[p->at++]==13 && p->at<p->size && p->data[p->at]==10) p->at++;
      start=base+p->at; if(declared>f->size-start) goto bad;
      length=(size_t)declared;
      valid=file_window(f,start+length,&tail,&window) && word(&tail,"endstream") && word(&tail,"endobj");
      free(window.data);
      if(!valid) goto bad;
    } else if(!stream_bounds(p,id,&start,&length)) goto bad;
    if(f->stream_count>=PDF_MAX_OBJECTS) { failed(f,EXR_LIMIT,"PDF stream count limit exceeded"); return EXR_PDF_NONE; }
    if(!exr_grow((void **)&f->streams,&f->stream_capacity,f->stream_count+1,sizeof(*f->streams))) {
      failed(f,EXR_MEMORY,"PDF stream allocation failed"); return EXR_PDF_NONE;
    }
    { unsigned xref=(unsigned)name_is(f,exr_pdf_get(f,id,"Type"),"XRef");
      index=f->stream_count++; f->streams[index]=(pdf_stream){.offset=start,.size=length,.dict=id,.parameters=EXR_PDF_NONE,.object=object,.generation=generation,.unencrypted=f->loading_xref || xref};
    }
    f->values[id].kind=EXR_PDF_STREAM; f->values[id].u.ref.object=(uint32_t)index;
    if(f->ranges) return id; /* The separate tail window included endobj. */
  }
  if(!word(p,"endobj")) goto bad;
  return id;
bad:
  failed(f,EXR_FORMAT,"Invalid PDF indirect object or stream bounds"); return EXR_PDF_NONE;
}
exr_status exr_pdf_recovery_probe(exr_pdf_file *f,exr_pdf_candidate *item,size_t *end) {
  parser p={f,f->data,f->size,item->offset};
  size_t values=f->value_count,strings=f->strings.size,streams=f->stream_count;
  uint32_t id,type;
  item->dict=EXR_PDF_NONE;
  if(item->kind==EXR_PDF_REC_TRAILER) {
    id=parse_value(&p,0);
    if(id==EXR_PDF_NONE || f->values[id].kind!=EXR_PDF_DICT) goto bad;
    item->dict=id;
  } else {
    uint64_t object,generation;
    if(!integer_token(&p,&object) || !object || !integer_token(&p,&generation) || !word(&p,"obj")) goto bad;
    if(object>=PDF_MAX_OBJECTS || generation>65535) {
      failed(f,EXR_LIMIT,"PDF recovery object number or generation exceeds limit"); goto bad;
    }
    item->object=(uint32_t)object; item->generation=(uint32_t)generation;
    p.at=item->offset;
    f->probing=1;
    id=indirect(&p,item->object,item->generation,0);
    f->probing=0;
    if(id==EXR_PDF_NONE) goto bad;
    type=exr_pdf_get(f,id,"Type");
    if(f->values[id].kind==EXR_PDF_STREAM) {
      if(name_is(f,type,"XRef")) {
        item->kind=EXR_PDF_REC_TRAILER; item->dict=id;
        f->values[id].kind=EXR_PDF_DICT;
      } else if(name_is(f,type,"ObjStm")) item->kind=EXR_PDF_REC_OBJSTM;
    } else if(name_is(f,type,"Catalog")) item->kind=EXR_PDF_REC_CATALOG;
    else if(exr_pdf_get(f,id,"Filter")!=EXR_PDF_NONE && exr_pdf_get(f,id,"O")!=EXR_PDF_NONE &&
            exr_pdf_get(f,id,"U")!=EXR_PDF_NONE) item->kind=EXR_PDF_REC_SECURITY;
  }
  *end=p.at;
  goto done;
bad:
  failed(f,EXR_FORMAT,"Invalid PDF recovery object or trailer");
done:
  /* No object is resolved or decoded during a probe. In particular, strings
     in ordinary objects must be parsed again after password authentication. */
  f->stream_count=streams;
  if(item->dict==EXR_PDF_NONE) { f->value_count=values; f->strings.size=strings; }
  return f->error.code;
}
static int xref_room(exr_pdf_file *f,size_t count) {
  size_t previous=f->xref_capacity;
  if(count>PDF_MAX_OBJECTS) return failed(f,EXR_LIMIT,"PDF object number limit exceeded");
  if(!exr_grow((void **)&f->xref,&f->xref_capacity,count,sizeof(*f->xref))) return failed(f,EXR_MEMORY,"PDF xref allocation failed");
  if(f->xref_capacity>previous) memset(f->xref+previous,0,(f->xref_capacity-previous)*sizeof(*f->xref));
  if(count>f->xref_count) f->xref_count=count;
  return 1;
}
static int array_integers(exr_pdf_file *f,uint32_t id,uint64_t *values,size_t capacity,size_t *count) {
  const exr_pdf_value *v=exr_pdf_value_at(f,id); uint32_t at;
  *count=0; if(!v || v->kind!=EXR_PDF_ARRAY) return 0;
  for(at=v->first;at!=EXR_PDF_NONE;at=f->values[at].next) {
    if(*count==capacity || !direct_integer(f,at,UINT32_MAX,&values[*count])) return 0;
    (*count)++;
  }
  return 1;
}
static int stream_xref(parser *p,size_t *previous,uint32_t *root,uint32_t *info,int hybrid,uint32_t classic_encrypt,size_t base) {
  exr_pdf_file *f=p->file; parser start=*p; uint64_t object,generation,size,widths[3],range[2],fields[3];
  uint32_t dict,id,at; const unsigned char *data; size_t length,n,row=0,pos=0,i,k,ranges=0;
  unsigned char *seen=NULL; int ok=0;
  if(!integer_token(p,&object) || !object || object>=PDF_MAX_OBJECTS || !integer_token(p,&generation) || generation) goto bad;
  f->loading_xref=1; dict=indirect(&start,(uint32_t)object,0,base);
  if(dict==EXR_PDF_NONE || f->values[dict].kind!=EXR_PDF_STREAM || !name_is(f,exr_pdf_get(f,dict,"Type"),"XRef") ||
     !direct_integer(f,exr_pdf_get(f,dict,"Size"),PDF_MAX_OBJECTS,&size) || !size ||
     /* Office writes the hybrid /XRefStm object after counting /Size, so its own number may equal /Size. */
     (object>=size && !hybrid) ||
     !array_integers(f,exr_pdf_get(f,dict,"W"),widths,3,&n) || n!=3 || !xref_room(f,(size_t)size)) goto bad;
  for(i=0;i<3;i++) { if(widths[i]>8) goto bad; row+=(size_t)widths[i]; }
  if(!row) goto bad;
  id=exr_pdf_get(f,dict,"Encrypt");
  if(hybrid && id!=EXR_PDF_NONE) {
    const exr_pdf_value *a=exr_pdf_value_at(f,id),*b=exr_pdf_value_at(f,classic_encrypt);
    /* The classic trailer is authoritative for hybrid trailer keys. Compare
       identities before resolution: the supplemental stream can replace xrefs. */
    if(!b || a->kind!=b->kind || (a->kind==EXR_PDF_REF ?
       a->u.ref.object!=b->u.ref.object || a->u.ref.generation!=b->u.ref.generation :
       a->kind!=EXR_PDF_NULL)) {
      f->xref_diagnostics.encrypt_conflicts++;
    }
  }
  if(!hybrid && !f->encrypt_seen && id!=EXR_PDF_NONE) { f->encrypt=id; f->encrypt_seen=1; }
  if(exr_pdf_get(f,dict,"XRefStm")!=EXR_PDF_NONE) goto bad;
  *info=exr_pdf_get(f,dict,"Info");
  *root=exr_pdf_get(f,dict,"Root");
  if(*root!=EXR_PDF_NONE && f->values[*root].kind!=EXR_PDF_REF) goto bad;
  *previous=SIZE_MAX; id=exr_pdf_get(f,dict,"Prev");
  if(id!=EXR_PDF_NONE) { uint64_t offset; if(!direct_integer(f,id,f->size-1,&offset)) goto bad; *previous=(size_t)offset; }
  if(exr_pdf_stream_data(f,dict,&data,&length,NULL)!=EXR_OK) goto bad;
  seen=calloc((size_t)(size+7)/8,1); if(!seen) { failed(f,EXR_MEMORY,"PDF xref validation allocation failed"); goto done; }
  id=exr_pdf_get(f,dict,"Index");
  if(id!=EXR_PDF_NONE && f->values[id].kind!=EXR_PDF_ARRAY) goto bad;
  at=id==EXR_PDF_NONE ? EXR_PDF_NONE : f->values[id].first;
  do {
    if(id==EXR_PDF_NONE) { range[0]=0; range[1]=size; }
    else {
      if(at==EXR_PDF_NONE || !direct_integer(f,at,size,&range[0])) goto bad;
      at=f->values[at].next;
      if(at==EXR_PDF_NONE || !direct_integer(f,at,size-range[0],&range[1])) goto bad;
      at=f->values[at].next;
    }
    if(range[1]>size-range[0] || range[1]>(length-pos)/row || ++ranges>262144) goto bad;
    for(i=0;i<(size_t)range[1];i++) {
      size_t number=(size_t)range[0]+i; pdf_xref *x=&f->xref[number];
      if(seen[number/8]&(1u<<(number%8))) goto bad;
      seen[number/8]|=(unsigned char)(1u<<(number%8));
      fields[0]=widths[0] ? 0 : 1; fields[1]=fields[2]=0;
      for(k=0;k<3;k++) { size_t b; for(b=0;b<(size_t)widths[k];b++) fields[k]=(fields[k]<<8)|data[pos++]; }
      if(fields[0]==1 ? fields[1]>=f->size || fields[2]>65535 :
         fields[0]==2 ? !fields[1] || fields[1]>=size || fields[2]>=PDF_MAX_OBJECTS :
         fields[0]==0 ? fields[1]>=PDF_MAX_OBJECTS || fields[2]>65535 : 0) goto bad;
      if(x->seen && x->revision==f->revision && !hybrid) goto bad;
      if(!x->seen || (hybrid && x->revision==f->revision)) {
        *x=(pdf_xref){(size_t)fields[1],EXR_PDF_NONE,f->revision,fields[0]==2 ? 0 : (unsigned)fields[2],
                     fields[0]<=2 ? (unsigned)fields[0] : 0,0,1,(uint32_t)fields[2]};
      }
    }
  } while(id!=EXR_PDF_NONE && at!=EXR_PDF_NONE);
  if(pos!=length || (id!=EXR_PDF_NONE && !ranges)) goto bad;
  if(f->revision==1 && !hybrid) f->declared_size=(size_t)size;
  if(!hybrid && f->trailer_id==EXR_PDF_NONE) f->trailer_id=exr_pdf_get(f,dict,"ID");
  ok=1; goto done;
bad:
  failed(f,EXR_FORMAT,"Invalid PDF cross-reference stream");
done:
  f->loading_xref=0; free(seen); return ok;
}
static int object_stream_index(exr_pdf_file *f,uint32_t dict,size_t index,const unsigned char *data,size_t n,size_t owner) {
  uint64_t count,first; size_t i; parser p;
  if(!f->streams[index].objects) {
    uint32_t *numbers=NULL,*offsets=NULL; unsigned char *seen=NULL;
    if(!direct_integer(f,resolve(f,exr_pdf_get(f,dict,"N")),PDF_MAX_OBJECTS,&count) || !count ||
       !direct_integer(f,resolve(f,exr_pdf_get(f,dict,"First")),n,&first) || count>first/3) goto bad;
    if(count*sizeof(uint32_t)*2>PDF_MAX_STRINGS-f->index_bytes) return failed(f,EXR_LIMIT,"PDF object stream index budget exceeded");
    numbers=calloc((size_t)count,sizeof(*numbers)); offsets=calloc((size_t)count,sizeof(*offsets)); seen=calloc(PDF_MAX_OBJECTS/8,1);
    if(!numbers || !offsets || !seen) { free(numbers); free(offsets); free(seen); return failed(f,EXR_MEMORY,"PDF object stream index allocation failed"); }
    p=(parser){f,data,(size_t)first,0};
    for(i=0;i<(size_t)count;i++) {
      uint64_t number,offset;
      if(!integer_token(&p,&number) || !number || number>=PDF_MAX_OBJECTS || !integer_token(&p,&offset) || offset>=n-first ||
         (i && offset<=offsets[i-1])) break;
      /* Some producers leave a stale entry beside the active object. A
         type-2 xref must independently identify the slot in this stream.
         Never infer a winner during reconstruction or strict editing. */
      if(seen[number/8]&(1u<<(number%8))) {
        if(!f->read_only || !owner || number>=f->xref_count) break;
        const pdf_xref *active=f->xref+number;
        if(active->type!=2 || active->offset!=owner || active->compressed_index>i ||
           (active->compressed_index<i && numbers[active->compressed_index]!=number)) break;
      }
      seen[number/8]|=(unsigned char)(1u<<(number%8)); numbers[i]=(uint32_t)number; offsets[i]=(uint32_t)offset;
    }
    free(seen);
    if(i!=(size_t)count || !skip(&p) || p.at!=p.size) { free(numbers); free(offsets); goto bad; }
    f->streams[index].objects=numbers; f->streams[index].offsets=offsets;
    f->index_bytes+=(size_t)count*sizeof(uint32_t)*2;
    f->streams[index].object_count=(size_t)count; f->streams[index].first=(size_t)first;
  }
  return 1;
bad:
  return failed(f,EXR_FORMAT,"Invalid PDF object stream index");
}
EXR_WEB_MINSIZE static uint32_t compressed_object(exr_pdf_file *f,uint32_t object) {
  pdf_xref entry=f->xref[object]; uint32_t ref=value_new(f,EXR_PDF_REF),dict,id,result;
  size_t index,n,i; const unsigned char *data; parser p;
  if(ref==EXR_PDF_NONE) return ref;
  if(entry.offset>=f->xref_count || f->xref[entry.offset].type!=1) goto bad;
  f->values[ref].u.ref.object=(uint32_t)entry.offset;
  dict=resolve(f,ref);
  if(dict==EXR_PDF_NONE || f->values[dict].kind!=EXR_PDF_STREAM || !name_is(f,exr_pdf_get(f,dict,"Type"),"ObjStm")) goto bad;
  index=f->values[dict].u.ref.object;
  /* ISO 32000-1 7.5.7: /Extends only records that this stream continues another
     one; the contained object numbers stay explicit, so reading is unchanged. The
     reference must still point at a stream. */
  { uint32_t extends=exr_pdf_get(f,dict,"Extends");
    if(extends!=EXR_PDF_NONE) {
      uint32_t target=resolve(f,extends);
      if(target==EXR_PDF_NONE || f->values[target].kind!=EXR_PDF_STREAM) {
        failed(f,EXR_FORMAT,"PDF object stream Extends is not a stream"); return EXR_PDF_NONE;
      }
    }
  }
  if(exr_pdf_stream_data(f,dict,&data,&n,NULL)!=EXR_OK || !object_stream_index(f,dict,index,data,n,entry.offset)) return EXR_PDF_NONE;
  i=entry.compressed_index;
  if(i>=f->streams[index].object_count || f->streams[index].objects[i]!=object) goto bad;
  p=(parser){f,data,n,f->streams[index].first+f->streams[index].offsets[i]};
  if(i+1<f->streams[index].object_count) p.size=f->streams[index].first+f->streams[index].offsets[i+1];
  result=parse_value(&p,0); if(result==EXR_PDF_NONE) return result;
  id=result;
  if(f->values[id].kind==EXR_PDF_REF || !skip(&p) || p.at!=p.size) goto bad;
  return result;
bad:
  failed(f,EXR_FORMAT,"Invalid compressed PDF object or object stream index"); return EXR_PDF_NONE;
}
static int read_section(exr_pdf_file *f,size_t at,size_t *previous,uint32_t *root,uint32_t *info,int hybrid,uint32_t encrypt,int *retry);
static int classic_xref(parser *p,size_t *previous,uint32_t *root,uint32_t *info,int *retry) {
  exr_pdf_file *f=p->file; uint64_t first,count,i,size; uint32_t trailer,id;
  size_t maximum=0;
  for(;;) {
    if(word(p,"trailer")) break;
    if(!integer_token(p,&first) || !integer_token(p,&count) || first>PDF_MAX_OBJECTS || count>PDF_MAX_OBJECTS-first ||
       !xref_room(f,(size_t)(first+count))) goto bad;
    if(first+count>maximum) maximum=(size_t)(first+count);
    for(i=0;i<count;i++) {
      uint64_t offset,generation; unsigned type; pdf_xref *x;
      if(!integer_token(p,&offset) || !integer_token(p,&generation) || generation>65535 || !skip(p) || p->at==p->size) goto bad;
      if(p->data[p->at]=='n') type=1; else if(p->data[p->at]=='f') type=0; else goto bad;
      p->at++; if(p->at<p->size && !delimiter(p->data[p->at])) goto bad;
      if(type ? offset>=f->size : offset>=PDF_MAX_OBJECTS) goto bad;
      x=&f->xref[first+i];
      if(x->seen && x->revision==f->revision) goto bad;
      if(!x->seen) *x=(pdf_xref){(size_t)offset,EXR_PDF_NONE,f->revision,(unsigned)generation,type,0,1,0};
    }
  }
  trailer=parse_value(p,0);
  if(trailer==EXR_PDF_NONE || f->values[trailer].kind!=EXR_PDF_DICT ||
     !direct_integer(f,exr_pdf_get(f,trailer,"Size"),PDF_MAX_OBJECTS,&size) || size<maximum || !xref_room(f,(size_t)size)) goto bad;
  if(f->revision==1) f->declared_size=(size_t)size;
  id=exr_pdf_get(f,trailer,"Encrypt");
  if(!f->encrypt_seen && id!=EXR_PDF_NONE) { f->encrypt=id; f->encrypt_seen=1; }
  id=exr_pdf_get(f,trailer,"XRefStm");
  if(id!=EXR_PDF_NONE) {
    size_t ignored_previous; uint32_t ignored_root,ignored_info;
    if(!direct_integer(f,id,f->size-1,&size)) goto bad;
    if(!read_section(f,(size_t)size,&ignored_previous,&ignored_root,&ignored_info,1,exr_pdf_get(f,trailer,"Encrypt"),NULL)) {
      if(retry) *retry=0;
      return 0;
    }
    f->xref_diagnostics.hybrid_sections++;
    f->xref_diagnostics.last_xrefstm=(size_t)size;
  }
  *info=exr_pdf_get(f,trailer,"Info");
  *root=exr_pdf_get(f,trailer,"Root");
  if(*root!=EXR_PDF_NONE && f->values[*root].kind!=EXR_PDF_REF) goto bad;
  id=exr_pdf_get(f,trailer,"Prev"); *previous=SIZE_MAX;
  if(id!=EXR_PDF_NONE) { if(!direct_integer(f,id,f->size-1,&size)) goto bad; *previous=(size_t)size; }
  if(f->trailer_id==EXR_PDF_NONE) f->trailer_id=exr_pdf_get(f,trailer,"ID");
  return 1;
bad:
  return failed(f,EXR_FORMAT,"Invalid PDF cross-reference table or trailer");
}
static int read_section(exr_pdf_file *f,size_t at,size_t *previous,uint32_t *root,uint32_t *info,int hybrid,uint32_t encrypt,int *retry) {
  parser p; exr_buffer window={0}; int ok=0;
  if(file_window(f,at,&p,&window)) {
    size_t base=at-p.at;
    if(!hybrid && word(&p,"xref")) ok=classic_xref(&p,previous,root,info,retry);
    else ok=stream_xref(&p,previous,root,info,hybrid,encrypt,base);
  }
  if(window.data) free(window.data);
  return ok;
}
void exr_pdf_close(exr_pdf_file *f) {
  size_t i; if(!f) return;
  if(f->image_cache_free) f->image_cache_free(f->image_cache);
  if(f->profiles) f->profiles_free(f->profiles);
  if(f->cmyk_profile_free) f->cmyk_profile_free(f->cmyk_profile);
  if(f->palette_profile) f->palette_profile_free(f->palette_profile);
  if(f->outline_cache_free) f->outline_cache_free(f->outline_cache);
  if(f->shape_cache_free) f->shape_cache_free(f->shape_cache);
  if(f->unicode_cache_free) f->unicode_cache_free(f->unicode_cache);
  if(f->face_cache_free) f->face_cache_free(f->face_cache);
  free(f->glyph_cache);free(f->type1_cache);
  exr_buffer_pool_clear(&f->buffer_pool);
  for(i=0;i<f->stream_count;i++) { free(f->streams[i].decoded); free(f->streams[i].objects); free(f->streams[i].offsets); }
  free(f->streams); free(f->xref); free(f->values); free(f->strings.data); exr_pdf_secret_clear(&f->crypt,sizeof(f->crypt)); free(f);
}
uint32_t exr_pdf_info(const exr_pdf_file *f) { return f ? f->info : EXR_PDF_NONE; }
exr_pdf_layer_table **exr_pdf_layer_slot(exr_pdf_file *f) { return &f->layers; }
uint32_t exr_pdf_root(const exr_pdf_file *f) { return f ? f->root : EXR_PDF_NONE; }
void exr_pdf_xref_report(const exr_pdf_file *f,exr_pdf_xref_diagnostics *out) {
  if(out) *out=f ? f->xref_diagnostics : (exr_pdf_xref_diagnostics){0};
}
void exr_pdf_revision(const exr_pdf_file *f,exr_pdf_revision_info *out) {
  if(out) *out=f ? (exr_pdf_revision_info){f->startxref,f->declared_size,f->raw_root,f->info,f->trailer_id} :
                  (exr_pdf_revision_info){0,0,EXR_PDF_NONE,EXR_PDF_NONE,EXR_PDF_NONE};
}
exr_status exr_pdf_object_identity(const exr_pdf_file *f,uint32_t value,
  uint32_t *object,uint32_t *generation,exr_error *e) {
  size_t i; const exr_pdf_value *v=exr_pdf_value_at(f,value);
  if(object) *object=EXR_PDF_NONE;
  if(generation) *generation=0;
  if(!f || !v || !object || !generation) return exr_fail(e,EXR_ARGUMENT,"Missing PDF object identity input/output");
  if(v->kind==EXR_PDF_REF) {
    i=v->u.ref.object;
    if(i<f->xref_count && f->xref[i].seen && f->xref[i].type && f->xref[i].generation==v->u.ref.generation) {
      *object=(uint32_t)i; *generation=v->u.ref.generation; return exr_fail(e,EXR_OK,"");
    }
  } else for(i=0;i<f->xref_count;i++) if(f->xref[i].seen && f->xref[i].type &&
      f->xref[i].state==2 && f->xref[i].value==value) {
    *object=(uint32_t)i; *generation=f->xref[i].generation; return exr_fail(e,EXR_OK,"");
  }
  return exr_fail(e,EXR_FORMAT,"PDF value has no active indirect object identity");
}
exr_status exr_pdf_resolved_identity(const exr_pdf_file *f,uint32_t raw,uint32_t value,
  uint32_t *object,uint32_t *generation,exr_error *e) {
  const exr_pdf_value *v=exr_pdf_value_at(f,raw);
  if(v && v->kind==EXR_PDF_REF && v->u.ref.object<f->xref_count) {
    const pdf_xref *x=&f->xref[v->u.ref.object];
    if(x->state==2 && x->value==value) return exr_pdf_object_identity(f,raw,object,generation,e);
  }
  return exr_pdf_object_identity(f,value,object,generation,e);
}
exr_status exr_pdf_real(exr_buffer *out,double value,exr_error *e) {
  char formatted[64],digits[32],text[384]; size_t count=0,point=SIZE_MAX,at=0,i=0;
  int n,negative,exponent=0,place; const char *p;
  if(!out || !isfinite(value)) return exr_fail(e,EXR_ARGUMENT,"PDF real must be finite");
  n=snprintf(formatted,sizeof(formatted),"%.17g",value);
  if(n<0 || (size_t)n>=sizeof(formatted)) return exr_fail(e,EXR_FORMAT,"PDF real formatting failed");
  p=formatted; negative=*p=='-'; if(*p=='-' || *p=='+') p++;
  while(*p && *p!='e' && *p!='E') {
    if(*p>='0' && *p<='9') {
      if(count==sizeof(digits)) return exr_fail(e,EXR_FORMAT,"PDF real precision exceeds output bounds");
      digits[count++]=*p;
    } else if(point==SIZE_MAX) point=count; /* The locale decimal separator may be multibyte. */
    p++;
  }
  if(*p) exponent=(int)strtol(p+1,NULL,10);
  if(!count || exponent < -350 || exponent > 350) return exr_fail(e,EXR_FORMAT,"Invalid formatted PDF real");
  if(point==SIZE_MAX) point=count;
  place=(int)point+exponent;
  if(negative) text[at++]='-';
  if(place<=0) {
    text[at++]='0'; text[at++]='.';
    while(place++<0) text[at++]='0';
    memcpy(text+at,digits,count); at+=count;
  } else {
    for(i=0;i<(size_t)place;i++) text[at++]=i<count ? digits[i] : '0';
    text[at++]='.';
    if(i<count) { memcpy(text+at,digits+i,count-i); at+=count-i; }
    else text[at++]='0';
  }
  if(out->size>EXR_MAX_TEXT || at>EXR_MAX_TEXT-out->size) return exr_fail(e,EXR_LIMIT,"PDF output exceeds 64 MiB");
  if(!exr_append(out,text,at)) return exr_fail(e,EXR_MEMORY,"PDF real output allocation failed");
  return exr_fail(e,EXR_OK,"");
}
typedef struct {
  const exr_pdf_file *file; exr_buffer *out; const exr_control *control; exr_error *error;
  const char *const *skip_keys; size_t skip_count,nodes;
} pdf_serializer;
static exr_status serialized(pdf_serializer *s,const void *data,size_t size) {
  exr_status status=exr_control_cancel(s->control,s->error); if(status!=EXR_OK) return status;
  if(s->out->size>EXR_MAX_TEXT || size>EXR_MAX_TEXT-s->out->size)
    return exr_fail(s->error,EXR_LIMIT,"PDF serialized values exceed 64 MiB");
  return exr_append(s->out,data,size) ? EXR_OK : exr_fail(s->error,EXR_MEMORY,"PDF value output allocation failed");
}
static exr_status serialize_bytes(pdf_serializer *s,uint32_t id,int name) {
  static const char hex_digits[]="0123456789ABCDEF";
  char chunk[1024]; size_t size,i,used=0; const unsigned char *bytes=exr_pdf_bytes(s->file,id,&size);
  exr_status status=serialized(s,name ? "/" : "<",1); if(status!=EXR_OK) return status;
  if(!bytes) return exr_fail(s->error,EXR_FORMAT,"Invalid PDF serialized string");
  for(i=0;i<size;i++) {
    unsigned c=bytes[i];
    if(used+3>sizeof(chunk)) { status=serialized(s,chunk,used); if(status!=EXR_OK) return status; used=0; }
    if(name && c>32 && c<127 && c!='#' && !delimiter(c)) chunk[used++]=(char)c;
    else {
      if(name) chunk[used++]='#';
      chunk[used++]=hex_digits[c>>4]; chunk[used++]=hex_digits[c&15];
    }
  }
  status=serialized(s,chunk,used); if(status!=EXR_OK || name) return status;
  return serialized(s,">",1);
}
static int serialize_skip(const pdf_serializer *s,uint32_t key) {
  const unsigned char *bytes; size_t size,i;
  bytes=exr_pdf_bytes(s->file,key,&size);
  for(i=0;bytes && i<s->skip_count;i++) if(strlen(s->skip_keys[i])==size && !memcmp(bytes,s->skip_keys[i],size)) return 1;
  return 0;
}
EXR_WEB_MINSIZE static exr_status serialize_value(pdf_serializer *s,uint32_t id,unsigned depth) {
  const exr_pdf_value *v=exr_pdf_value_at(s->file,id); exr_status status;
  char number[64]; int length; uint32_t at;
  if(!v) return exr_fail(s->error,EXR_FORMAT,"Invalid PDF serialized value");
  if(depth>128 || ++s->nodes>EXR_PDF_MAX_VALUES) return exr_fail(s->error,EXR_LIMIT,"PDF serialization traversal exceeds limits");
  switch(v->kind) {
    case EXR_PDF_NULL: return serialized(s,"null",4);
    case EXR_PDF_BOOL: return serialized(s,v->u.integer ? "true" : "false",v->u.integer ? 4 : 5);
    case EXR_PDF_INT:
      length=snprintf(number,sizeof(number),"%" PRId64,v->u.integer); break;
    case EXR_PDF_REAL:
      status=exr_control_cancel(s->control,s->error); if(status!=EXR_OK) return status;
      if(v->first!=EXR_PDF_NONE) {
        size_t size; const unsigned char *raw;
        if(s->file->borrow_real_text) {
          size_t end=v->first;
          if(end>=s->file->size) return exr_fail(s->error,EXR_FORMAT,"Invalid retained PDF number");
          while(end<s->file->size && !delimiter(s->file->data[end])) end++;
          return serialized(s,s->file->data+v->first,end-v->first);
        }
        if(v->first>s->file->strings.size || s->file->strings.size-v->first<2)
          return exr_fail(s->error,EXR_FORMAT,"Invalid retained PDF number");
        raw=(const unsigned char *)s->file->strings.data+v->first; size=raw[0]+((size_t)raw[1]<<8);
        if(size>s->file->strings.size-v->first-2) return exr_fail(s->error,EXR_FORMAT,"Invalid retained PDF number length");
        return serialized(s,raw+2,size);
      }
      return exr_pdf_real(s->out,v->u.number,s->error);
    case EXR_PDF_REF:
      length=snprintf(number,sizeof(number),"%" PRIu32 " %" PRIu32 " R",v->u.ref.object,v->u.ref.generation); break;
    case EXR_PDF_NAME: return serialize_bytes(s,id,1);
    case EXR_PDF_STRING: return serialize_bytes(s,id,0);
    case EXR_PDF_ARRAY:
      status=serialized(s,"[",1); if(status!=EXR_OK) return status;
      for(at=v->first;at!=EXR_PDF_NONE;) {
        const exr_pdf_value *child=exr_pdf_value_at(s->file,at);
        if(!child) return exr_fail(s->error,EXR_FORMAT,"Invalid PDF array member");
        status=serialize_value(s,at,depth+1); if(status!=EXR_OK) return status;
        at=child->next; if(at!=EXR_PDF_NONE && (status=serialized(s," ",1))!=EXR_OK) return status;
      }
      return serialized(s,"]",1);
    case EXR_PDF_DICT:
      status=serialized(s,"<<",2); if(status!=EXR_OK) return status;
      for(at=v->first;at!=EXR_PDF_NONE;) {
        const exr_pdf_value *key=exr_pdf_value_at(s->file,at),*child;
        if(!(s->nodes&1023) && (status=exr_control_cancel(s->control,s->error))!=EXR_OK) return status;
        if(!key || key->kind!=EXR_PDF_NAME || !(child=exr_pdf_value_at(s->file,key->next)))
          return exr_fail(s->error,EXR_FORMAT,"Invalid PDF dictionary member");
        if(!depth && serialize_skip(s,at)) {
          if(++s->nodes>EXR_PDF_MAX_VALUES) return exr_fail(s->error,EXR_LIMIT,"PDF serialization traversal exceeds limits");
        } else {
          status=serialized(s," ",1); if(status!=EXR_OK) return status;
          status=serialize_value(s,at,depth+1); if(status!=EXR_OK) return status;
          status=serialized(s," ",1); if(status!=EXR_OK) return status;
          status=serialize_value(s,key->next,depth+1); if(status!=EXR_OK) return status;
        }
        at=child->next;
      }
      return serialized(s," >>",3);
    case EXR_PDF_STREAM: return exr_fail(s->error,EXR_FORMAT,"PDF streams cannot be serialized as ordinary values");
    default: return exr_fail(s->error,EXR_FORMAT,"Unknown PDF serialized value kind");
  }
  if(length<0 || (size_t)length>=sizeof(number)) return exr_fail(s->error,EXR_FORMAT,"PDF integer formatting failed");
  return serialized(s,number,(size_t)length);
}
exr_status exr_pdf_serialize(const exr_pdf_file *f,uint32_t value,const char *const *skip_keys,size_t skip_count,
  exr_buffer *out,const exr_control *control,exr_error *e) {
  pdf_serializer s={f,out,control,e,skip_keys,skip_count,0}; exr_status status; size_t original,i;
  if(!f || !out || (skip_count && !skip_keys)) return exr_fail(e,EXR_ARGUMENT,"Missing PDF serialization input/output");
  if(skip_count>64) return exr_fail(e,EXR_LIMIT,"PDF serialization filter exceeds 64 keys");
  if(out->size>EXR_MAX_TEXT) return exr_fail(e,EXR_LIMIT,"PDF output exceeds 64 MiB");
  for(i=0;i<skip_count;i++) if(!skip_keys[i]) return exr_fail(e,EXR_ARGUMENT,"Missing PDF dictionary filter key");
  original=out->size; status=exr_control_cancel(control,e);
  if(status==EXR_OK) status=serialize_value(&s,value,0);
  if(status==EXR_OK) status=exr_control_cancel(control,e);
  if(status!=EXR_OK) { out->size=original; if(out->data) out->data[original]=0; return status; }
  return exr_fail(e,EXR_OK,"");
}
static exr_status result(exr_pdf_file *f,exr_error *e) { if(e) *e=f->error; return f->error.code; }
exr_status exr_pdf_resolve(exr_pdf_file *f,uint32_t id,uint32_t *out,exr_error *e) {
  if(out) *out=EXR_PDF_NONE;
  if(!f || !out) return exr_fail(e,EXR_ARGUMENT,"Missing PDF resolution input/output");
  *out=resolve(f,id); return result(f,e);
}
exr_status exr_pdf_object_by_number(exr_pdf_file *f,uint32_t number,uint32_t *id,exr_error *e) {
  uint32_t ref=value_new(f,EXR_PDF_REF);
  if(ref==EXR_PDF_NONE) return result(f,e);
  f->values[ref].u.ref.object=number;
  return exr_pdf_resolve(f,ref,id,e);
}
/* Reuse the real PDF lexer for comments, escaped keys, nested values and
   exact integer bounds. No xref or indirect resolution is needed here. */
exr_status exr_pdf_prefix_dict(const void *data,size_t size,exr_pdf_file **out,size_t *end,exr_error *e) {
  exr_pdf_file *f=calloc(1,sizeof(*f)); parser p={f,data,size,0};
  uint64_t number,generation;
  *out=NULL; *end=0;
  if(!f) return exr_fail(e,EXR_MEMORY,"PDF prefix allocation failed");
  if(integer_token(&p,&number) && number && number<PDF_MAX_OBJECTS && integer_token(&p,&generation) &&
     !generation && word(&p,"obj") && skip(&p) && p.size-p.at>=2 && !memcmp(p.data+p.at,"<<",2)) {
    f->root=parse_value(&p,0);
    if(f->root!=EXR_PDF_NONE) {
      /* Leave trailing comments to the section parser. The probe can
         end in the middle of a comment that precedes the first xref. */
      if(word(&p,"endobj")) *end=p.at;
      *out=f;
      return exr_fail(e,EXR_OK,"");
    }
  }
  exr_status status=result(f,e);
  exr_pdf_close(f);
  return status;
}
static int pdf_header(const unsigned char *bytes) {
  return !memcmp(bytes,"%PDF-",5) && bytes[6]=='.' &&
    ((bytes[5]=='1' && bytes[7]>='0' && bytes[7]<='7') || (bytes[5]=='2' && bytes[7]=='0'));
}
static int xref_start(const unsigned char *bytes,size_t size,size_t at) {
  if(at>=size || (at && !whitespace(bytes[at-1]))) return 0;
  if(size-at>=5 && !memcmp(bytes+at,"xref",4) && whitespace(bytes[at+4])) return 1;
  for(unsigned k=0;k<2;k++) {
    if(at==size || bytes[at]<'0' || bytes[at]>'9') return 0;
    while(at<size && bytes[at]>='0' && bytes[at]<='9') at++;
    if(at==size || !whitespace(bytes[at])) return 0;
    while(at<size && whitespace(bytes[at])) at++;
  }
  return size-at>=4 && !memcmp(bytes+at,"obj",3) && delimiter(bytes[at+3]);
}
static size_t nearby_xref(const unsigned char *data,size_t end,size_t at) {
  size_t i,found=SIZE_MAX,first=at>16 ? at-16 : 0;
  /* Keep a possible indirect xref-stream object at its declared offset. */
  if(at>=end || (data[at]>='0' && data[at]<='9')) return at;
  for(i=first;i<end && (i<=at || i-at<=16);i++) {
    if(end-i<5 || (i && !whitespace(data[i-1])) || memcmp(data+i,"xref",4) || !whitespace(data[i+4])) continue;
    if(found!=SIZE_MAX) return at;
    found=i;
  }
  return found==SIZE_MAX ? at : found;
}
/* Check the effective entries before handing lazy objects to the page tree.
   An in-bounds offset may still name a different object, even on a later page. */
static int xref_offsets(exr_pdf_file *f) {
  for(size_t i=0;i<f->xref_count;i++) {
    const pdf_xref *x=&f->xref[i];
    if(!(i&4095) && exr_control_cancel(f->control,&f->error)!=EXR_OK) return 0;
    if(x->type==1) {
      uint64_t object,generation;
      parser p={f,f->data,f->size,x->offset};
      if(p.at>=p.size || p.data[p.at]<'0' || p.data[p.at]>'9' || !integer_token(&p,&object) ||
         object!=i || !integer_token(&p,&generation) || generation!=x->generation || !word(&p,"obj"))
        return failed(f,EXR_FORMAT,"PDF xref offset does not match object header");
    } else if(x->type==2 && (x->offset>=f->xref_count || f->xref[x->offset].type!=1))
      return failed(f,EXR_FORMAT,"Missing PDF object stream");
  }
  return 1;
}
EXR_WEB_MINSIZE static int read_sections(exr_pdf_file *f,size_t offset,int first_only,int *retry) {
  size_t at,visited[10000],count=0,i;
  uint32_t root=EXR_PDF_NONE;
  at=f->startxref=offset;
  while(at!=SIZE_MAX) {
    uint32_t candidate,info; size_t previous;
    if(exr_control_cancel(f->control,&f->error)!=EXR_OK) return 0;
    for(i=0;i<count;i++) if(visited[i]==at) { if(retry) *retry=0; return failed(f,EXR_FORMAT,"Cyclic PDF Prev chain"); }
    if(count==10000) return failed(f,EXR_LIMIT,"PDF revision limit exceeded");
    if(!f->read_only && !f->ranges && (whitespace(f->data[at]) || f->data[at]=='%')) goto bad;
    visited[count++]=at; f->revision=(uint32_t)count;
    if(!read_section(f,at,&previous,&candidate,&info,0,EXR_PDF_NONE,retry)) return 0;
    if(root==EXR_PDF_NONE) root=candidate;
    if(f->info==EXR_PDF_NONE) f->info=info;
    at=first_only ? SIZE_MAX : previous;
  }
  if(root==EXR_PDF_NONE || f->declared_size<f->xref_count) goto bad;
  f->raw_root=root;
  { uint32_t object=f->values[root].u.ref.object;
    if(object>=f->xref_count || !f->xref[object].type || f->xref[object].generation!=f->values[root].u.ref.generation) goto bad;
  }
  return f->error.code==EXR_OK && (f->ranges || !f->read_only || xref_offsets(f));
bad:
  return failed(f,EXR_FORMAT,"Invalid PDF EOF, startxref or trailer");
}
static int read_xref(exr_pdf_file *f,size_t prefix,int *retry) {
  const unsigned char *bytes=f->data;
  parser p; size_t size=f->size,end=size,at,i; uint64_t offset;
  while(end && whitespace(bytes[end-1])) end--;
  for(i=5;i && (end<i || memcmp(bytes+end-i,"%%EOF",i));i--) {}
  if(i!=5 && !f->read_only) goto bad;
  end-=i;
  at=end;
  while(at && end-at<65536) {
    at--;
    if(end-at>=9 && !memcmp(bytes+at,"startxref",9) && (!at || whitespace(bytes[at-1]))) break;
  }
  if(end-at<9 || end-at>=65536 || memcmp(bytes+at,"startxref",9)) goto bad;
  p=(parser){f,bytes,end,at+9};
  if(!integer_token(&p,&offset) || offset>=size) goto bad;
  while(p.at<p.size && whitespace(bytes[p.at])) p.at++;
  if(p.at!=p.size) goto bad;
  /* Offsets may be physical or relative to a header added after framing.
     Rebase the entire borrowed view once, including /Prev and lazy objects. */
  if(prefix && at>=prefix && offset<size-prefix && !xref_start(bytes,size,(size_t)offset) &&
     xref_start(bytes,size,(size_t)offset+prefix)) {
    bytes+=prefix; size-=prefix; at-=prefix;
    f->data=bytes; f->size=size;
  }
  if(f->read_only) offset=nearby_xref(bytes,at,(size_t)offset);
  return read_sections(f,(size_t)offset,0,retry);
bad:
  return failed(f,EXR_FORMAT,"Invalid PDF EOF, startxref or trailer");
}
/* Apply the existing offset checks to a bounded view around startxref.
   The range provider translates subsequent logical offsets by *base. */
size_t exr_pdf_range_xref(const unsigned char *window,size_t length,size_t at,size_t prefix,size_t *base) {
  *base=prefix && at<length && prefix<length-at && !xref_start(window,length,at) &&
    xref_start(window,length,at+prefix) ? prefix : 0;
  return nearby_xref(window+*base,length-*base,at);
}

static int rebuild_xref(exr_pdf_file *f,size_t prefix,exr_pdf_recovery *index) {
  if(exr_pdf_recover_xref(f,f->data,f->size,prefix,index,&f->work,f->control,&f->error)!=EXR_OK) return 0;
  for(size_t i=0;i<index->count;i++) {
    const exr_pdf_candidate *entry=&index->items[i];
    pdf_xref *x;
    if(!entry->object) continue;
    if(!xref_room(f,(size_t)entry->object+1)) return 0;
    x=&f->xref[entry->object];
    /* The scan is ordered by physical offset. Equal generations replace
       earlier bodies only after the complete endobj has been consumed. */
    if(!x->seen || entry->generation>=x->generation)
      *x=(pdf_xref){entry->offset,EXR_PDF_NONE,1,entry->generation,1,0,1,0};
  }
  f->raw_root=index->root; f->info=index->info; f->trailer_id=index->id; f->encrypt=index->encrypt;
  f->revision=1; f->declared_size=f->xref_count;
  return 1;
}

/* Object stream indexes are inside the encrypted payload. Reconstruct them
   only after authenticating, using the same validated /N and /First entries
   that normal compressed-object resolution uses. */
static int recovered_objects(exr_pdf_file *f,const exr_pdf_recovery *index) {
  size_t count=index->count,catalog_at=0;
  uint32_t catalog=0;
  for(size_t i=0;i<index->count;i++) {
    const exr_pdf_candidate *entry=&index->items[i];
    uint32_t object=entry->object,dict;
    const unsigned char *data; size_t n,stream;
    if(!(i&1023) && exr_control_cancel(f->control,&f->error)!=EXR_OK) return 0;
    if(!object || f->xref[object].type!=1 || f->xref[object].offset!=entry->offset) continue;
    if(entry->kind==EXR_PDF_REC_CATALOG) { catalog=object; catalog_at=entry->offset; }
    if(entry->kind!=EXR_PDF_REC_OBJSTM || entry->generation) continue;
    dict=load_object(f,object);
    if(dict==EXR_PDF_NONE || f->values[dict].kind!=EXR_PDF_STREAM ||
       exr_pdf_stream_data(f,dict,&data,&n,NULL)!=EXR_OK) return failed(f,EXR_FORMAT,"Invalid recovered PDF object stream");
    stream=f->values[dict].u.ref.object;
    /* Include the duplicate-number bitmap initialization in the work cap. */
    if(f->work>EXR_PDF_PARSE_WORK-PDF_MAX_OBJECTS/8) return failed(f,EXR_LIMIT,"PDF object stream recovery work exceeded");
    f->work+=PDF_MAX_OBJECTS/8;
    if(!object_stream_index(f,dict,stream,data,n,0)) return 0;
    if(f->streams[stream].object_count>EXR_MAX_NODES-count) return failed(f,EXR_LIMIT,"PDF recovery object limit exceeded");
    count+=f->streams[stream].object_count;
    for(size_t j=0;j<f->streams[stream].object_count;j++) {
      uint32_t number=f->streams[stream].objects[j];
      pdf_xref *x;
      if(number==object) return failed(f,EXR_FORMAT,"Self-referential PDF object stream");
      if(!xref_room(f,(size_t)number+1)) return 0;
      x=&f->xref[number];
      if(x->generation || (x->type==1 && x->offset>entry->offset)) continue;
      if(x->state) return failed(f,EXR_FORMAT,"Recovered object stream replaces a loaded object");
      *x=(pdf_xref){object,EXR_PDF_NONE,1,0,2,0,1,(uint32_t)j};
      if(f->raw_root==EXR_PDF_NONE) {
        size_t values=f->value_count,strings=f->strings.size;
        uint32_t value=compressed_object(f,number);
        if(value==EXR_PDF_NONE) return 0;
        if(name_is(f,exr_pdf_get(f,value,"Type"),"Catalog")) { catalog=number; catalog_at=entry->offset; }
        f->value_count=values; f->strings.size=strings;
      }
    }
  }
  f->declared_size=f->xref_count;
  if(f->raw_root==EXR_PDF_NONE) {
    if(!catalog || (f->xref[catalog].type==1 ? f->xref[catalog].offset :
       f->xref[f->xref[catalog].offset].offset)!=catalog_at) return failed(f,EXR_FORMAT,"Missing recovered PDF catalog");
    f->raw_root=value_new(f,EXR_PDF_REF);
    if(f->raw_root==EXR_PDF_NONE) return 0;
    f->values[f->raw_root].u.ref.object=catalog;
    f->values[f->raw_root].u.ref.generation=f->xref[catalog].generation;
  }
  return f->error.code==EXR_OK;
}
static exr_pdf_file *new_file(const unsigned char *data,size_t size,const exr_control *control,int read_only) {
  exr_pdf_file *f=calloc(1,sizeof(*f));
  const char *pool=getenv("EXR_BUFFER_POOL");
  if(!f) return NULL;
  f->data=data; f->size=size; f->root=f->info=f->raw_root=f->trailer_id=f->encrypt=EXR_PDF_NONE;
  f->control=control; f->read_only=(unsigned)read_only;
  f->buffer_pool.disabled=pool && !strcmp(pool,"0");
  return f;
}
EXR_WEB_MINSIZE static exr_status finish_open(exr_pdf_file *f,const exr_pdf_recovery *index,const void *password,size_t password_size,
  const exr_pdf_crypt *saved,const exr_control *control,int allow_encrypted,exr_pdf_file **out,exr_error *e) {
  uint32_t root;
  if(f->encrypt!=EXR_PDF_NONE && f->values[f->encrypt].kind!=EXR_PDF_NULL) {
    uint32_t dict=resolve(f,f->encrypt);
    if(dict==EXR_PDF_NONE || f->values[dict].kind!=EXR_PDF_DICT) goto bad;
    if(!allow_encrypted) { failed(f,EXR_FORMAT,"Encrypted PDF requires authenticated reading; encrypted PDF writing is unsupported"); goto done; }
    if(exr_pdf_crypt_init(f,dict,f->trailer_id,password,password_size,saved,control,&f->crypt,&f->error)!=EXR_OK) goto done;
    f->encrypt=dict;
  }
  if(index && index->count && !recovered_objects(f,index)) goto done;
  f->root=resolve(f,f->raw_root);
  if(f->root==EXR_PDF_NONE || f->values[f->root].kind!=EXR_PDF_DICT) goto bad;
  root=resolve(f,exr_pdf_get(f,f->root,"Type"));
  { size_t length; const unsigned char *name=exr_pdf_bytes(f,root,&length);
    if(!name || f->values[root].kind!=EXR_PDF_NAME || length!=7 || memcmp(name,"Catalog",7)) goto bad;
  }
  if(f->error.code==EXR_OK) { f->control=NULL; *out=f; return result(f,e); }
  goto done;
bad:
  failed(f,EXR_FORMAT,"Invalid PDF header, EOF, startxref or catalog");
done:
  { exr_status status=result(f,e); exr_pdf_close(f); return status; }
}
exr_status exr_pdf_open_ranges(exr_pdf_ranges *ranges,size_t offset,int first_only,const void *password,size_t password_size,
  const exr_pdf_crypt *saved,const exr_control *control,exr_pdf_file **out,exr_error *e) {
  exr_pdf_file *f=new_file(NULL,ranges->size,control,1);
  *out=NULL;
  if(!f) return exr_fail(e,EXR_MEMORY,"PDF file allocation failed");
  f->ranges=ranges;
  if(!read_sections(f,offset,first_only,NULL)) {
    exr_status status=result(f,e); exr_pdf_close(f); return status;
  }
  return finish_open(f,NULL,password,password_size,saved,control,1,out,e);
}
EXR_WEB_MINSIZE static exr_status open_pdf(const void *data,size_t size,size_t limit,const void *password,size_t password_size,const exr_pdf_crypt *saved,
  const exr_control *control,int allow_encrypted,exr_pdf_file **out,exr_error *e) {
  const unsigned char *bytes=data; exr_pdf_file *f; size_t prefix=0,i;
  exr_pdf_recovery index={0}; int retry=allow_encrypted;
  exr_status status;
  if(!out) return exr_fail(e,EXR_ARGUMENT,"Missing PDF output");
  *out=NULL;
  if(!data || size<8 || size>limit) return exr_fail(e,size>limit ? EXR_LIMIT : EXR_ARGUMENT,"Invalid PDF input bytes");
  if(!pdf_header(bytes)) {
    if(!allow_encrypted) return exr_fail(e,EXR_FORMAT,"Invalid PDF header version");
    for(i=1;i<=size-8 && i<1024 && !pdf_header(bytes+i);i++) {}
    if(i>size-8 || i>=1024) return exr_fail(e,EXR_FORMAT,"Missing PDF header in first 1024 bytes");
    prefix=i;
  }
  f=new_file(bytes,size,control,allow_encrypted);
  if(!f) return exr_fail(e,EXR_MEMORY,"PDF file allocation failed");
  if(!read_xref(f,prefix,&retry)) {
    size_t work=f->work,decode=f->decode_work;
    int encrypted=f->encrypt!=EXR_PDF_NONE && f->values[f->encrypt].kind!=EXR_PDF_NULL;
    if(!retry || f->error.code!=EXR_FORMAT) { status=result(f,e); exr_pdf_close(f); return status; }
    /* Never merge partial xrefs, decoded streams or value IDs from the first
       attempt. The two attempts still share one work and decode allowance. */
    exr_pdf_close(f);
    f=new_file(bytes,size,control,1);
    if(!f) return exr_fail(e,EXR_MEMORY,"PDF recovery allocation failed");
    f->work=work; f->decode_work=decode;
    if(!rebuild_xref(f,prefix,&index)) { status=result(f,e); free(index.items); exr_pdf_close(f); return status; }
    if(encrypted && (f->encrypt==EXR_PDF_NONE || f->values[f->encrypt].kind==EXR_PDF_NULL)) {
      failed(f,EXR_FORMAT,"Invalid PDF header, EOF, startxref or catalog");
      status=result(f,e); free(index.items); exr_pdf_close(f); return status;
    }
  }
  status=finish_open(f,&index,password,password_size,saved,control,allow_encrypted,out,e);
  free(index.items);
  return status;
}
exr_status exr_pdf_open_snapshot(const void *data,size_t size,const exr_control *control,
                                 exr_pdf_file **out,exr_error *e) {
  return open_pdf(data,size,EXR_MAX_INPUT,NULL,0,NULL,control,0,out,e);
}
exr_status exr_pdf_open(const void *data,size_t size,exr_pdf_file **out,exr_error *e) {
  return exr_pdf_open_snapshot(data,size,NULL,out,e);
}
static int validate_edit_input(exr_pdf_file *f) {
  if(!xref_offsets(f)) return 0;
  for(size_t i=1;i<f->xref_count;i++) {
    uint32_t id,filter,at;
    int array;
    if(f->xref[i].type!=1) continue;
    id=load_object(f,(uint32_t)i);
    if(id==EXR_PDF_NONE) return 0;
    if(f->values[id].kind!=EXR_PDF_STREAM) continue;
    filter=resolve(f,exr_pdf_get(f,id,"Filter"));
    if(f->error.code!=EXR_OK) return 0;
    if(filter==EXR_PDF_NONE) continue;
    array=f->values[filter].kind==EXR_PDF_ARRAY;
    for(at=array ? f->values[filter].first : filter;at!=EXR_PDF_NONE;at=array ? f->values[at].next : EXR_PDF_NONE) {
      uint32_t name=resolve(f,at);
      if(f->error.code!=EXR_OK) return 0;
      if(name_is(f,name,"FlateDecode") || name_is(f,name,"Fl")) {
        const unsigned char *bytes; size_t n; exr_pdf_stream_codec codec; uint32_t parameters;
        if(exr_pdf_image_payload(f,id,&bytes,&n,&codec,&parameters,NULL)!=EXR_OK) return 0;
        break;
      }
    }
  }
  return f->error.code==EXR_OK;
}
exr_status exr_pdf_open_strict(const void *data,size_t size,exr_pdf_file **out,exr_error *e) {
  exr_status status=exr_pdf_open(data,size,out,e);
  if(status!=EXR_OK) return status;
  if(!validate_edit_input(*out)) {
    status=result(*out,e); exr_pdf_close(*out); *out=NULL; return status;
  }
  exr_pdf_operation_end(*out);
  return EXR_OK;
}
exr_status exr_pdf_open_password(const void *data,size_t size,size_t limit,const void *password,size_t password_size,
  const exr_pdf_crypt *saved,const exr_control *control,exr_pdf_file **out,exr_error *e) {
  if(out) *out=NULL;
  if((password_size && !password) || password_size>1024) return exr_fail(e,password_size>1024 ? EXR_LIMIT : EXR_ARGUMENT,"Invalid PDF password bytes (maximum 1024)");
  return open_pdf(data,size,limit,password,password_size,saved,control,1,out,e);
}
void exr_pdf_crypt_snapshot(const exr_pdf_file *f,exr_pdf_crypt *out) { *out=f->crypt; }
void exr_pdf_control(exr_pdf_file *f,const exr_control *control) { if(f) f->control=control; }
void **exr_pdf_image_cache_slot(exr_pdf_file *f,void (*release)(void *)) {
  if(!f) return NULL;
  f->image_cache_free=release;return &f->image_cache;
}
/* Repeated indexed figures can borrow one RGB transform for the current
   operation. Never replace it while palettes may still be using it. */
void **exr_pdf_palette_profile_slot(exr_pdf_file *f,uint32_t stream,void (*release)(void *)) {
  if(!f || !f->data || f->ranges || !release || stream==EXR_PDF_NONE ||
     (f->palette_profile && f->palette_stream!=stream)) return NULL;
  f->palette_stream=stream;f->palette_profile_free=release;
  return &f->palette_profile;
}
void **exr_pdf_profile_cache_slot(exr_pdf_file *f,void (*release)(void *)) {
  if(!f || !f->read_only || !f->data || f->ranges || !release) return NULL;
  f->profiles_free=release;
  return &f->profiles;
}
void **exr_pdf_cmyk_profile_slot(exr_pdf_file *f,void (*release)(void *)) {
  f->cmyk_profile_free=release;return &f->cmyk_profile;
}
void **exr_pdf_glyph_cache_slot(exr_pdf_file *f) { return &f->glyph_cache; }
void **exr_pdf_outline_cache_slot(exr_pdf_file *f,void (*release)(void *)) {
  if(!f || !f->data || f->ranges || !release) return NULL;
  f->outline_cache_free=release;return &f->outline_cache;
}
void **exr_pdf_shape_cache_slot(exr_pdf_file *f,void (*release)(void *)) {
  if(!f || !f->data || f->ranges || !release) return NULL;
  f->shape_cache_free=release;return &f->shape_cache;
}
void **exr_pdf_unicode_cache_slot(exr_pdf_file *f,void (*release)(void *)) {
  if(!f || !f->data || f->ranges || !release) return NULL;
  f->unicode_cache_free=release;return &f->unicode_cache;
}
void **exr_pdf_face_cache_slot(exr_pdf_file *f,void (*release)(void *)) {
  if(!f || !f->data || f->ranges || !release) return NULL;
  f->face_cache_free=release;return &f->face_cache;
}
void **exr_pdf_type1_cache_slot(exr_pdf_file *f) {
  return f && f->data && !f->ranges ? &f->type1_cache : NULL;
}
exr_buffer_pool *exr_pdf_buffer_pool(exr_pdf_file *f) {
  return f ? &f->buffer_pool : NULL;
}
void exr_pdf_operation_end(exr_pdf_file *f) {
  size_t i; if(!f) return;
  if(f->palette_profile) {
    f->palette_profile_free(f->palette_profile);f->palette_profile=NULL;
  }
  exr_buffer_pool_clear(&f->buffer_pool);
  f->buffer_pool.allocations=f->buffer_pool.reuses=0;
  /* Callers own any returned snapshots. Font programs/CID maps and recursive
     content walkers must be gone before invalidating these borrowed bytes.
     Object-stream indexes and parsed strings have separate owned storage. */
  size_t kept=0;
  for(i=0;i<f->stream_count;i++) {
    pdf_stream *s=&f->streams[i];
    if(s->ready && s->retain && s->cached<=PDF_RETAINED_STREAMS-kept) { kept+=s->cached; continue; }
    free(s->decoded); s->decoded=NULL; s->decoded_size=0; s->cached=0; s->ready=0;
  }
  f->decoded_bytes=kept; f->decode_work=0; f->work=0; f->control=NULL;
  f->partial_page=NULL;
}
typedef struct { unsigned char *data; size_t size,capacity; } pdf_output;
static int decode_work(exr_pdf_file *f,size_t amount) {
  size_t *work=f->decode_budget ? f->decode_budget : &f->decode_work;
  if(*work>EXR_PDF_DECODE_WORK || amount>EXR_PDF_DECODE_WORK-*work) return failed(f,EXR_LIMIT,"PDF decompression work budget exceeded");
  if(f->control && (*work>>16)!=((*work+amount)>>16) && exr_control_cancel(f->control,&f->error)!=EXR_OK) return 0;
  *work+=amount; return 1;
}
static int output_room(exr_pdf_file *f,pdf_output *out,size_t extra,size_t temporary) {
  size_t capacity; unsigned char *data;
  if(extra>EXR_MAX_TEXT-out->size) return failed(f,EXR_LIMIT,"PDF decoded stream exceeds 64 MiB");
  if(out->size+extra<=out->capacity) return 1;
  capacity=out->capacity ? out->capacity : 4096;
  while(capacity<out->size+extra) capacity*=2;
  if(capacity>EXR_MAX_TEXT) capacity=EXR_MAX_TEXT;
  if(temporary>EXR_MAX_INPUT-f->decoded_bytes || capacity>EXR_MAX_INPUT-f->decoded_bytes-temporary)
    return failed(f,EXR_LIMIT,"PDF decoded stream cache budget exceeded");
  data=realloc(out->data,capacity);
  if(!data) return failed(f,EXR_MEMORY,"PDF stream buffer allocation failed");
  out->data=data; out->capacity=capacity; return 1;
}
static int output_bytes(exr_pdf_file *f,pdf_output *out,const void *data,size_t size,size_t temporary) {
  if(!decode_work(f,size) || !output_room(f,out,size,temporary)) return 0;
  if(size) memcpy(out->data+out->size,data,size);
  out->size+=size; return 1;
}
static int tail_whitespace(const unsigned char *data,size_t size,size_t at) {
  while(at<size && whitespace(data[at])) at++;
  return at==size;
}
static int flate_zlib_header(const unsigned char *data,size_t size,int check_window) {
  if(size<2) return 0;
  unsigned cmf=data[0],flg=data[1];
  if(((cmf*256u+flg)%31u)!=0 || (flg&32u) || (cmf&15u)!=8u) return 0;
  if(check_window && (cmf>>4)>7u) return 0;
  return 1;
}
static uint32_t flate_adler32(uint32_t adler,const unsigned char *data,size_t len) {
  uint32_t s1=adler&0xffffu,s2=adler>>16;
#ifdef EXR_PDF_SSE2
  const __m128i zero=_mm_setzero_si128();
  const __m128i wlo=_mm_setr_epi16(16,15,14,13,12,11,10,9);
  const __m128i whi=_mm_setr_epi16(8,7,6,5,4,3,2,1);
  while(len>=16) {
    size_t chunks=len>>4;
    if(chunks>192) chunks=192;
    __m128i v_s1=zero,v_ps=zero,v_s2=zero;
    for(size_t i=0;i<chunks;i++,data+=16) {
      __m128i v=_mm_loadu_si128((const __m128i *)data);
      v_ps=_mm_add_epi32(v_ps,v_s1);
      v_s1=_mm_add_epi32(v_s1,_mm_sad_epu8(v,zero));
      v_s2=_mm_add_epi32(v_s2,_mm_madd_epi16(_mm_unpacklo_epi8(v,zero),wlo));
      v_s2=_mm_add_epi32(v_s2,_mm_madd_epi16(_mm_unpackhi_epi8(v,zero),whi));
    }
    uint32_t t_s1[4],t_ps[4],t_s2[4];
    _mm_storeu_si128((__m128i *)t_s1,v_s1);
    _mm_storeu_si128((__m128i *)t_ps,v_ps);
    _mm_storeu_si128((__m128i *)t_s2,v_s2);
    s2+=(uint32_t)(chunks*16u)*s1+(t_ps[0]+t_ps[2])*16u+t_s2[0]+t_s2[1]+t_s2[2]+t_s2[3];
    s1+=t_s1[0]+t_s1[2];
    s1%=65521u; s2%=65521u;
    len-=chunks*16u;
  }
#endif
  while(len) {
    size_t block=len<5552 ? len : 5552;
    len-=block;
    while(block--) { s1+=*data++; s2+=s1; }
    s1%=65521u; s2%=65521u;
  }
  return (s2<<16)|s1;
}
static int decode_flate(exr_pdf_file *f,const unsigned char *data,size_t size,pdf_output *out,size_t temporary,size_t *end,
                        size_t image_hint) {
  tinfl_decompressor decomp; size_t capacity,consumed=2;
  uint32_t adler=1;
  if(!flate_zlib_header(data,size,0)) return failed(f,EXR_FORMAT,"Invalid PDF Flate stream");
  tinfl_init(&decomp);
  for(capacity=4096;;capacity=capacity>EXR_MAX_TEXT/2 ? EXR_MAX_TEXT : capacity*2) {
    /* Once a substantial prefix has actually inflated, avoid copying it
       at every power of two on the way to a known image size. The hint
       never replaces stream, checksum, predictor or work validation. */
    if((capacity==65536 && image_hint>capacity && image_hint<=524288) ||
       (capacity==131072 && image_hint>524288 && image_hint<=16u*1024*1024)) {
      /* A sheet of small images can otherwise retain a half-megabyte
         allocation for every 300 KiB raster. Grow once to the predicted
         row total, then resume geometric growth if the hint was short. */
      if(temporary>EXR_MAX_INPUT-f->decoded_bytes || image_hint>EXR_MAX_INPUT-f->decoded_bytes-temporary)
        return failed(f,EXR_LIMIT,"PDF decoded stream cache budget exceeded");
      unsigned char *larger=realloc(out->data,image_hint);
      if(!larger) return failed(f,EXR_MEMORY,"PDF stream buffer allocation failed");
      out->data=larger; out->capacity=capacity=image_hint;
    } else if(capacity==131072) while(capacity<image_hint) capacity*=2;
    size_t in_bytes=size-consumed,out_bytes=capacity-out->size; tinfl_status status;
    if(!output_room(f,out,out_bytes,temporary) || !decode_work(f,capacity)) return 0;
    status=tinfl_decompress(&decomp,data+consumed,&in_bytes,out->data,out->data+out->size,&out_bytes,
      TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF);
    consumed+=in_bytes;
    if(out_bytes) adler=flate_adler32(adler,out->data+out->size,out_bytes);
    out->size+=out_bytes;
    if(status==TINFL_STATUS_DONE) {
      size_t putback=decomp.m_num_bits>>3;
      if(putback>consumed) return failed(f,EXR_FORMAT,"Invalid PDF Flate stream");
      consumed-=putback;
      if(size-consumed<4) {
        if(f->read_only && !end && out->size) return 2;
        return failed(f,EXR_FORMAT,"Invalid PDF Flate stream");
      }
      uint32_t expected=((uint32_t)data[consumed]<<24)|((uint32_t)data[consumed+1]<<16)|
        ((uint32_t)data[consumed+2]<<8)|data[consumed+3];
      consumed+=4;
      if(adler!=expected) return failed(f,EXR_FORMAT,"Invalid PDF Flate stream");
      if(end) *end=consumed;
      else if(!tail_whitespace(data,size,consumed)) return failed(f,EXR_FORMAT,"Trailing bytes in PDF Flate stream");
      return 1;
    }
    /* miniz distinguishes exhausted input from invalid codes and a wrong
       Adler-32. Inline images still require a definite encoded end. */
    if(f->read_only && !end && status==TINFL_STATUS_FAILED_CANNOT_MAKE_PROGRESS &&
       consumed==size && out->size) return 2;
    if(status!=TINFL_STATUS_HAS_MORE_OUTPUT) return failed(f,EXR_FORMAT,"Invalid PDF Flate stream");
    if(capacity==EXR_MAX_TEXT) break;
  }
  return failed(f,EXR_LIMIT,"PDF decoded stream exceeds 64 MiB");
}
static int decode_hex(exr_pdf_file *f,uint32_t id,const unsigned char *data,size_t size,pdf_output *out,size_t temporary,size_t *end) {
  size_t at; int high=-1;
  for(at=0;at<size;at++) {
    unsigned char byte; int digit;
    if(whitespace(data[at])) continue;
    if(data[at]=='>') {
      if(high>=0) { byte=(unsigned char)(high<<4); if(!output_bytes(f,out,&byte,1,temporary)) return 0; }
      if(end) { *end=at+1; return 1; }
      if(tail_whitespace(data,size,at+1)) return 1;
      /* Some drawing exports duplicate a partial endstream marker inside
         the declared CFF length. Require an explicit EOD and a full byte. */
      if(f->read_only && high<0 && out->size && size-at==9 &&
         !memcmp(data+at+1,"\r\nendstr",8) &&
         name_is(f,exr_pdf_get(f,id,"Subtype"),"CIDFontType0C")) return 1;
      break;
    }
    digit=hex(data[at]); if(digit<0) break;
    if(high<0) high=digit;
    else { byte=(unsigned char)((high<<4)|digit); high=-1; if(!output_bytes(f,out,&byte,1,temporary)) return 0; }
  }
  return failed(f,EXR_FORMAT,"Invalid PDF ASCIIHex stream");
}
EXR_WEB_MINSIZE static int decode_ascii85(exr_pdf_file *f,const unsigned char *data,size_t size,pdf_output *out,size_t temporary,size_t *end) {
  size_t at; uint64_t tuple=0; unsigned count=0;
  for(at=0;at<size;at++) {
    unsigned char bytes[4]; unsigned k;
    if(whitespace(data[at])) continue;
    if(data[at]=='~') {
      if(at+1==size || data[at+1]!='>' || (!end && !tail_whitespace(data,size,at+2)) || count==1) break;
      if(end) *end=at+2;
      if(!count) return 1;
      for(k=count;k<5;k++) tuple=tuple*85+84;
      if(tuple>UINT32_MAX) break;
      for(k=0;k<4;k++) bytes[k]=(unsigned char)(tuple>>(24-8*k));
      return output_bytes(f,out,bytes,count-1,temporary);
    }
    if(data[at]=='z') {
      if(count) break;
      memset(bytes,0,sizeof(bytes)); if(!output_bytes(f,out,bytes,4,temporary)) return 0;
    } else {
      if(data[at]<'!' || data[at]>'u') break;
      tuple=tuple*85+data[at]-'!';
      if(++count==5) {
        if(tuple>UINT32_MAX) break;
        for(k=0;k<4;k++) bytes[k]=(unsigned char)(tuple>>(24-8*k));
        if(!output_bytes(f,out,bytes,4,temporary)) return 0;
        count=0; tuple=0;
      }
    }
  }
  return failed(f,EXR_FORMAT,"Invalid PDF ASCII85 stream");
}
static int decode_runlength(exr_pdf_file *f,const unsigned char *data,size_t size,pdf_output *out,size_t temporary,size_t *end) {
  size_t at=0;
  while(at<size) {
    unsigned run=data[at++]; size_t n;
    if(run==128) {
      if(end) { *end=at; return 1; }
      if(tail_whitespace(data,size,at)) return 1;
      break;
    }
    n=run<128 ? run+1 : 257-run;
    if(run<128) {
      if(n>size-at) break;
      if(!output_bytes(f,out,data+at,n,temporary)) return 0;
      at+=n;
    } else {
      if(at==size) break;
      if(!decode_work(f,n) || !output_room(f,out,n,temporary)) return 0;
      memset(out->data+out->size,data[at++],n); out->size+=n;
    }
  }
  return failed(f,EXR_FORMAT,"Invalid PDF RunLength stream");
}
static int parameter(exr_pdf_file *f,uint32_t dict,const char *key,uint64_t maximum,uint64_t fallback,uint64_t *out) {
  uint32_t id=exr_pdf_get(f,dict,key); *out=fallback;
  return id==EXR_PDF_NONE || direct_integer(f,resolve(f,id),maximum,out);
}
static int bool_parameter(exr_pdf_file *f,uint32_t dict,const char *key,int fallback,int *out) {
  uint32_t id=exr_pdf_get(f,dict,key); const exr_pdf_value *v;
  *out=fallback;
  if(id==EXR_PDF_NONE) return 1;
  v=exr_pdf_value_at(f,resolve(f,id));
  if(!v || v->kind!=EXR_PDF_BOOL) return 0;
  *out=v->u.integer!=0; return 1;
}
static int decode_lzw(exr_pdf_file *f,const unsigned char *data,size_t size,pdf_output *out,size_t temporary,unsigned early,size_t *end) {
  uint32_t entry_pos[4096];
  uint16_t entry_len[4096];
  unsigned char entry_extra[4096];
  size_t byte=0,consumed=0; uint64_t buffer=0; unsigned buffered=0;
  unsigned width=9,next=258; int started=0,have_previous=0;
  uint32_t previous_pos=0; uint16_t previous_len=0;
  size_t *work=f->decode_budget ? f->decode_budget : &f->decode_work;
  for(;;) {
    while(buffered<width && byte<size) {
      buffer=(buffer<<8)|data[byte++];
      buffered+=8;
    }
    if(buffered<width) break;
    buffered-=width;
    unsigned code=(unsigned)((buffer>>buffered)&((1u<<width)-1u));
    buffer=buffered ? buffer&((UINT64_C(1)<<buffered)-1u) : 0;
    consumed+=width;
    int special;
    if(!started && code!=256) break;
    started=1;
    if(code==256) { width=9; next=258; have_previous=0; continue; }
    if(code==257) {
      if(end) { *end=(consumed+7)/8; return 1; }
      if(tail_whitespace(data,size,(consumed+7)/8)) return 1;
      break;
    }
    special=code==next && have_previous;
    if(code>next || (code==next && !special)) break;
    unsigned src_pos=0,prefix_len=0,full_len=0; unsigned char extra=0,first_byte=0;
    if(code<256) {
      first_byte=(unsigned char)code; full_len=1;
    } else if(special) {
      prefix_len=previous_len; src_pos=previous_pos; full_len=prefix_len+1;
    } else {
      if(code<258) break;
      src_pos=entry_pos[code]; prefix_len=entry_len[code]-1; extra=entry_extra[code];
      full_len=(unsigned)entry_len[code];
    }
    if(full_len>4096) goto bad;
    size_t amount=full_len;
    if(*work>EXR_PDF_DECODE_WORK || amount>EXR_PDF_DECODE_WORK-*work) {
      if(!decode_work(f,amount)) return 0;
    } else {
      if(f->control && (*work>>16)!=((*work+amount)>>16) && exr_control_cancel(f->control,&f->error)!=EXR_OK) return 0;
      *work+=amount;
    }
    if(out->capacity-out->size<4097 && !output_room(f,out,amount,temporary)) return 0;
    unsigned char *dst=out->data+out->size;
    if(code<256) dst[0]=(unsigned char)code;
    else {
      if(prefix_len) memcpy(dst,out->data+src_pos,prefix_len);
      if(special) dst[prefix_len]=out->data[src_pos];
      else dst[prefix_len]=(unsigned char)extra;
    }
    if(code>=256) first_byte=out->data[src_pos];
    if(have_previous && next<4096) {
      entry_pos[next]=previous_pos; entry_len[next]=(uint16_t)(previous_len+1);
      entry_extra[next]=first_byte; next++;
      if(width<12 && next+early==(1u<<width)) width++;
    }
    previous_pos=(uint32_t)out->size; previous_len=(uint16_t)full_len; have_previous=1;
    out->size+=amount;
  }
bad:
  return failed(f,EXR_FORMAT,"Invalid PDF LZW codes or terminator");
}
static unsigned sample_get(const unsigned char *data,size_t bit,unsigned bits) {
  unsigned value=0,i;
  for(i=0;i<bits;i++) value=(value<<1)|((data[(bit+i)/8]>>(7-(bit+i)%8))&1);
  return value;
}
static void sample_set(unsigned char *data,size_t bit,unsigned bits,unsigned value) {
  unsigned i;
  for(i=0;i<bits;i++) { unsigned char mask=(unsigned char)(1u<<(7-(bit+i)%8));
    data[(bit+i)/8]=(unsigned char)((data[(bit+i)/8]&~mask)|((value>>(bits-1-i))&1 ? mask : 0));
  }
}
static inline unsigned png_paeth(unsigned left,unsigned up,unsigned upper_left) {
  int p=(int)left+(int)up-(int)upper_left;
  int a=p-(int)left; if(a<0) a=-a;
  int b=p-(int)up; if(b<0) b=-b;
  int c=p-(int)upper_left; if(c<0) c=-c;
  return a<=b && a<=c ? left : b<=c ? up : upper_left;
}
/* Reconstruct one PNG predictor row, either in place or from a later
   position in the same buffer. The first row has an all-zero predecessor. */
static int png_row(unsigned char *dst,const unsigned char *src,const unsigned char *above,
                   size_t row,size_t pixel,unsigned filter) {
  if(filter>4) return 0;
  if(!filter || (filter==2 && !above)) {
    if(dst!=src) memmove(dst,src,row);
    return 1;
  }
  if(filter==2) {
    size_t x=0;
#ifdef EXR_PDF_SSE2
    for(;x+16<=row;x+=16) {
      __m128i s=_mm_loadu_si128((const __m128i *)(src+x));
      __m128i u=_mm_loadu_si128((const __m128i *)(above+x));
      _mm_storeu_si128((__m128i *)(dst+x),_mm_add_epi8(s,u));
    }
#else
    const uint64_t lo=UINT64_C(0x7f7f7f7f7f7f7f7f);
    for(;x+8<=row;x+=8) {
      uint64_t a,b;
      memcpy(&a,src+x,8);memcpy(&b,above+x,8);
      a=((a&lo)+(b&lo))^((a^b)&~lo);
      memcpy(dst+x,&a,8);
    }
#endif
    for(;x<row;x++) dst[x]=(unsigned char)(src[x]+above[x]);
    return 1;
  }
  if(filter==1 || (filter==4 && !above)) {
    if(pixel==3 && row>=3) {
      unsigned r=src[0],g=src[1],b=src[2];
      dst[0]=(unsigned char)r;dst[1]=(unsigned char)g;dst[2]=(unsigned char)b;
      size_t x=3;
      for(;x+3<=row;x+=3) {
        r=(r+src[x])&255u; g=(g+src[x+1])&255u; b=(b+src[x+2])&255u;
        dst[x]=(unsigned char)r;dst[x+1]=(unsigned char)g;dst[x+2]=(unsigned char)b;
      }
      for(;x<row;x++) dst[x]=(unsigned char)(src[x]+dst[x-3]);
      return 1;
    }
    if(pixel==1) {
      unsigned v=0;
      for(size_t x=0;x<row;x++) { v=(v+src[x])&255u; dst[x]=(unsigned char)v; }
      return 1;
    }
    if(pixel==4 && row>=4) {
      unsigned c0=src[0],c1=src[1],c2=src[2],c3=src[3];
      dst[0]=(unsigned char)c0;dst[1]=(unsigned char)c1;dst[2]=(unsigned char)c2;dst[3]=(unsigned char)c3;
      size_t x=4;
      for(;x+4<=row;x+=4) {
        c0=(c0+src[x])&255u; c1=(c1+src[x+1])&255u; c2=(c2+src[x+2])&255u; c3=(c3+src[x+3])&255u;
        dst[x]=(unsigned char)c0;dst[x+1]=(unsigned char)c1;dst[x+2]=(unsigned char)c2;dst[x+3]=(unsigned char)c3;
      }
      for(;x<row;x++) dst[x]=(unsigned char)(src[x]+dst[x-4]);
      return 1;
    }
    size_t head=pixel<row ? pixel : row;
    if(dst!=src) memmove(dst,src,head);
    for(size_t x=head;x<row;x++) dst[x]=(unsigned char)(src[x]+dst[x-pixel]);
    return 1;
  }
  if(filter==3) {
    if(!above) {
      size_t head=pixel<row ? pixel : row;
      if(dst!=src) memmove(dst,src,head);
      for(size_t x=head;x<row;x++) dst[x]=(unsigned char)(src[x]+(dst[x-pixel]>>1));
      return 1;
    }
    if(pixel==3 && row>=3) {
      unsigned r=(src[0]+(above[0]>>1))&255u,g=(src[1]+(above[1]>>1))&255u,b=(src[2]+(above[2]>>1))&255u;
      dst[0]=(unsigned char)r;dst[1]=(unsigned char)g;dst[2]=(unsigned char)b;
      size_t x=3;
      for(;x+3<=row;x+=3) {
        r=(src[x]+((r+above[x])>>1))&255u;
        g=(src[x+1]+((g+above[x+1])>>1))&255u;
        b=(src[x+2]+((b+above[x+2])>>1))&255u;
        dst[x]=(unsigned char)r;dst[x+1]=(unsigned char)g;dst[x+2]=(unsigned char)b;
      }
      for(;x<row;x++) dst[x]=(unsigned char)(src[x]+((dst[x-3]+above[x])>>1));
      return 1;
    }
    if(pixel==1) {
      unsigned v=0;
      for(size_t x=0;x<row;x++) { v=(src[x]+((v+above[x])>>1))&255u; dst[x]=(unsigned char)v; }
      return 1;
    }
    size_t head=pixel<row ? pixel : row;
    for(size_t x=0;x<head;x++) dst[x]=(unsigned char)(src[x]+(above[x]>>1));
    for(size_t x=head;x<row;x++) dst[x]=(unsigned char)(src[x]+((dst[x-pixel]+above[x])>>1));
    return 1;
  }
  /* filter == 4 (Paeth) with above != NULL */
  if(pixel==3 && row>=3) {
    unsigned lr=(src[0]+above[0])&255u,lg=(src[1]+above[1])&255u,lb=(src[2]+above[2])&255u;
    unsigned ulr=above[0],ulg=above[1],ulb=above[2];
    dst[0]=(unsigned char)lr;dst[1]=(unsigned char)lg;dst[2]=(unsigned char)lb;
    size_t x=3;
    for(;x+3<=row;x+=3) {
      unsigned ur=above[x],ug=above[x+1],ub=above[x+2];
      lr=(src[x]+png_paeth(lr,ur,ulr))&255u; ulr=ur;
      lg=(src[x+1]+png_paeth(lg,ug,ulg))&255u; ulg=ug;
      lb=(src[x+2]+png_paeth(lb,ub,ulb))&255u; ulb=ub;
      dst[x]=(unsigned char)lr;dst[x+1]=(unsigned char)lg;dst[x+2]=(unsigned char)lb;
    }
    for(;x<row;x++) dst[x]=(unsigned char)(src[x]+png_paeth(dst[x-3],above[x],above[x-3]));
    return 1;
  }
  if(pixel==1) {
    unsigned left=0,ul=0;
    for(size_t x=0;x<row;x++) {
      unsigned up=above[x];
      left=(src[x]+png_paeth(left,up,ul))&255u; ul=up;
      dst[x]=(unsigned char)left;
    }
    return 1;
  }
  size_t head=pixel<row ? pixel : row;
  for(size_t x=0;x<head;x++) dst[x]=(unsigned char)(src[x]+above[x]);
  for(size_t x=head;x<row;x++) dst[x]=(unsigned char)(src[x]+png_paeth(dst[x-pixel],above[x],above[x-pixel]));
  return 1;
}
static int undo_predictor(exr_pdf_file *f,uint32_t parameters,pdf_output *out) {
  uint64_t predictor,colors,bits,columns; size_t row,rows,at,y,x,pixel;
  if(parameters==EXR_PDF_NONE || f->values[parameters].kind==EXR_PDF_NULL) return 1;
  if(f->values[parameters].kind!=EXR_PDF_DICT || !parameter(f,parameters,"Predictor",15,1,&predictor)) goto bad;
  if(predictor==1) return 1;
  if((predictor!=2 && predictor<10) || !parameter(f,parameters,"Colors",32,1,&colors) || !colors ||
     !parameter(f,parameters,"BitsPerComponent",16,8,&bits) || (bits!=1 && bits!=2 && bits!=4 && bits!=8 && bits!=16) ||
     !parameter(f,parameters,"Columns",1048576,1,&columns) || !columns) goto bad;
  row=(size_t)((colors*bits*columns+7)/8); pixel=(size_t)((colors*bits+7)/8);
  if(predictor==2) {
    if(out->size%row || !decode_work(f,(out->size/row)*(size_t)(columns*colors))) goto bad;
    if(bits==8) {
      size_t stride=(size_t)colors;
      for(at=0;at<out->size;at+=row) for(x=stride;x<row;x++)
        out->data[at+x]=(unsigned char)(out->data[at+x]+out->data[at+x-stride]);
    } else for(at=0;at<out->size;at+=row) for(x=(size_t)colors;x<(size_t)(columns*colors);x++) {
      unsigned value=sample_get(out->data+at,x*(size_t)bits,(unsigned)bits)+sample_get(out->data+at,(x-(size_t)colors)*(size_t)bits,(unsigned)bits);
      sample_set(out->data+at,x*(size_t)bits,(unsigned)bits,value);
    }
    return 1;
  }
  if(out->size%(row+1)) goto bad;
  rows=out->size/(row+1);
  for(y=0;y<rows;y++) {
    unsigned char *dst=out->data+y*row,*src=out->data+y*(row+1);
    /* PNG Up is independent per byte. Mask the high bits before addition
       so no carry can cross a lane, even on unaligned, overlapping rows. */
    if(*src==2 && y) {
      size_t words=row/8;
      if(!decode_work(f,1+words+row%8)) return 0;
      png_row(dst,src+1,dst-row,row,pixel,2);
      continue;
    }
    if(!decode_work(f,row+1)) return 0;
    if(!png_row(dst,src+1,y ? dst-row : NULL,row,pixel,*src)) goto bad;
  }
  out->size=rows*row; return 1;
bad:
  return failed(f,EXR_FORMAT,"Invalid PDF predictor or row parameters");
}
/* Segment lengths, entropy byte stuffing and restart markers determine EOI;
   a marker-looking byte sequence inside an APP segment is ordinary data. */
static int jpeg_end(exr_pdf_file *f,const unsigned char *data,size_t size,size_t *end) {
  size_t at=2,polled=0; unsigned scan=0,started=0;
  if(size<4 || data[0]!=255 || data[1]!=216) goto bad;
  while(at<size) {
    unsigned marker,length;
    if(at-polled>=65536) { if(!decode_work(f,at-polled)) return 0; polled=at; }
    if(scan && data[at]!=255) { at++; continue; }
    if(data[at++]!=255) goto bad;
    while(at<size && data[at]==255) at++;
    if(at==size) goto bad;
    marker=data[at++];
    if(scan && (!marker || (marker>=208 && marker<=215))) continue;
    if(marker==217) { if(!started || !decode_work(f,at-polled)) goto bad; *end=at; return 1; }
    if(marker==1) continue;
    if(!marker || marker==216 || (marker>=208 && marker<=215) || size-at<2) goto bad;
    length=((unsigned)data[at]<<8)|data[at+1];
    if(length<2 || length>size-at) goto bad;
    at+=length;
    if(marker==218) { scan=started=1; }
    else if(marker!=220) scan=0;
  }
bad:
  return failed(f,EXR_FORMAT,"Invalid or unterminated PDF inline JPEG");
}
static int decode_jbig2(exr_pdf_file *f,uint32_t id,const unsigned char *src,size_t n,
                        const unsigned char *globals,size_t globals_size,size_t held,pdf_output *out) {
  uint64_t width,height,bits;
  if(!parameter(f,id,"Width",65535,0,&width) || !parameter(f,id,"Height",65535,0,&height) ||
     !parameter(f,id,"BitsPerComponent",1,1,&bits) || bits!=1 || !width || !height)
    return failed(f,EXR_FORMAT,"Invalid JBIG2 image dimensions or bit depth");
  if(f->error.code!=EXR_OK) return 0;
  if(held>EXR_MAX_INPUT-f->decoded_bytes)
    return failed(f,EXR_LIMIT,"JBIG2 input exceeds decoded stream budget");
  if(exr_pdf_jbig2_decode(src,n,globals,globals_size,(unsigned)width,(unsigned)height,
       EXR_MAX_INPUT-f->decoded_bytes-held,f->decode_budget ? f->decode_budget : &f->decode_work,
       f->control,&out->data,&out->size,&f->error)!=EXR_OK) return 0;
  out->capacity=out->size;
  return 1;
}
typedef struct {
  uint32_t width,height;
  unsigned channels,step;
  unsigned char *samples;
  const unsigned char *palette;
} reduced_image;

unsigned exr_pdf_reduce_step(uint32_t width,uint32_t height,int tile) {
  unsigned step=1;
  if(!width || !height) return step;
  if(tile && (size_t)width>EXR_PDF_DISPLAY_PIXELS/height) {
    do {
      step*=2;
    } while(((size_t)width+step-1)/step >
            (size_t)2048*2048/(((size_t)height+step-1)/step));
  } else {
    while((size_t)step*2048<width || (size_t)step*2048<height) step*=2;
  }
  return step;
}
exr_status exr_pdf_reduce_room(exr_pdf_file *file,size_t encoded,size_t pixels,size_t bytes,exr_error *error) {
  if(!file) return exr_fail(error,EXR_ARGUMENT,"Missing PDF reduced image budget state");
  if(file->decoded_bytes>EXR_MAX_INPUT || bytes>EXR_MAX_INPUT-file->decoded_bytes)
    return exr_fail(error,EXR_LIMIT,"PDF reduced image workspace exceeds stream budget");
  if(!decode_work(file,encoded) || !decode_work(file,bytes) || !decode_work(file,pixels))
    return result(file,error);
  return EXR_OK;
}
/* Keep miniz's history ring at a fixed address: an in-progress match can
   straddle calls. Assemble one box-filter band independently of the ring
   boundary, including RGB rows wider than the deflate history window. */
#include "pdf_flate_runs.h"
static int reduce_flate(exr_pdf_file *f,const unsigned char *input,size_t size,size_t held,
                        reduced_image *image,uint32_t parameters) {
  const unsigned w=image->width,h=image->height,n=image->channels,step=image->step;
  uint64_t predictor=1,colors,columns,bits;
  if(parameters!=EXR_PDF_NONE && f->values[parameters].kind!=EXR_PDF_NULL) {
    if(f->values[parameters].kind!=EXR_PDF_DICT ||
       !parameter(f,parameters,"Predictor",15,1,&predictor) ||
       (predictor!=1 && (predictor<10 ||
        !parameter(f,parameters,"BitsPerComponent",16,8,&bits) || bits!=8 ||
        !parameter(f,parameters,"Columns",16384,1,&columns) || columns!=w ||
        !parameter(f,parameters,"Colors",32,1,&colors) || colors!=n)))
      return failed(f,EXR_FORMAT,"Invalid reduced PDF image predictor");
  }
  const unsigned png=predictor>=10;
  const size_t ring=65536,row=(size_t)w*n,stride=row+png,band=stride*step,base_offset=ring+png*row;
  const unsigned output_channels=image->palette ? 4 : n;
  size_t bytes=(size_t)((w+step-1)/step)*((h+step-1)/step)*output_channels;
  size_t in=2,y=0,pending=0,available=EXR_MAX_INPUT-f->decoded_bytes;
  unsigned flags=TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
  uint32_t adler=1;
  unsigned char *buffer,*dst;
  tinfl_decompressor decomp;
  if(held>available || band+base_offset+bytes>available-held)
    return failed(f,EXR_LIMIT,"PDF reduced image workspace exceeds stream budget");
  /* Highly compressed, predictor-free planes may contain long runs.
     Account for their actual history writes and box sums instead of
     inflating every channel. The usual stream still pays per channel. */
  size_t pixels=(size_t)w*h;
  if(pixels>EXR_PDF_STREAMED_PIXELS) {
    /* A DEFLATE length/distance pair needs at least two bits for
       at most 258 bytes. Reject impossible planes before allocation. */
    if(png || image->palette || (w+step-1)/step>2048 || size>pixels/32 || size<(pixels*n+1031)/1032)
      return failed(f,EXR_LIMIT,"Oversized PDF image requires compressed runs");
    return reduce_runs(f,input,size,available-held,image,bytes);
  }
  if(!png && !image->palette && pixels>EXR_PDF_DISPLAY_PIXELS &&
     size<=pixels*n/64 && (w+step-1)/step<=2048)
    return reduce_runs(f,input,size,available-held,image,bytes);
  if(!decode_work(f,size) || !decode_work(f,bytes) ||
     !decode_work(f,png || pixels>EXR_PDF_DISPLAY_PIXELS ? stride*h : pixels)) return 0;
  if(!flate_zlib_header(input,size,1)) return failed(f,EXR_FORMAT,"Invalid PDF reduced Flate image data");
  buffer=malloc(band+base_offset); dst=image->samples=malloc(bytes);
  if(!buffer || !dst) { free(buffer); return failed(f,EXR_MEMORY,"PDF reduced image allocation failed"); }
  tinfl_init(&decomp);
  for(;;) {
    size_t take=size-in,produced=ring;
    if(exr_control_cancel(f->control,&f->error)!=EXR_OK) break;
    tinfl_status status=tinfl_decompress(&decomp,input+in,&take,buffer,buffer,&produced,flags);
    in+=take;
    if((status!=TINFL_STATUS_DONE && (status!=TINFL_STATUS_HAS_MORE_OUTPUT || produced!=ring)) ||
       produced+pending>(h-y)*stride) goto invalid;
    if(produced) adler=flate_adler32(adler,buffer,produced);
    for(size_t base=0;base<produced;) {
      unsigned ny=h-y<step ? (unsigned)(h-y) : step;
      size_t need=ny*stride-pending,chunk=need<produced-base ? need : produced-base;
      unsigned char *rows=buffer+base_offset;
      memcpy(rows+pending,buffer+base,chunk);
      base+=chunk; pending+=chunk;
      if(pending<ny*stride) break;
      pending=0;
      /* The predictor depends on the last source row, not the filtered
         preview. Keep that single row between bands, outside miniz's ring. */
      if(png) {
        const unsigned char *above=y ? buffer+ring : NULL;
        for(unsigned j=0;j<ny;j++) {
          unsigned char *line=rows+j*stride;
          if(!png_row(line+1,line+1,above,row,n,*line)) goto invalid;
          above=line+1;
        }
        memcpy(buffer+ring,above,row);
      }
      /* Complete 2x2 and 4x4 bands without palettes use fixed shifts with
         exact integer rounding identical to the general box filter. */
      unsigned x=0;
      if(!image->palette && step==2 && ny==2) {
        const unsigned char *a=rows+png,*b=a+stride;
        if(n==1) {
#ifdef EXR_PDF_SSE2
          const __m128i mask=_mm_set1_epi16(0x00ff),bias=_mm_set1_epi16(2);
          for(;x+16<=w;x+=16) {
            __m128i va=_mm_loadu_si128((const __m128i *)(a+x));
            __m128i vb=_mm_loadu_si128((const __m128i *)(b+x));
            __m128i sa=_mm_add_epi16(_mm_and_si128(va,mask),_mm_srli_epi16(va,8));
            __m128i sb=_mm_add_epi16(_mm_and_si128(vb,mask),_mm_srli_epi16(vb,8));
            __m128i avg=_mm_srli_epi16(_mm_add_epi16(_mm_add_epi16(sa,sb),bias),2);
            __m128i packed=_mm_packus_epi16(avg,avg);
            _mm_storel_epi64((__m128i *)dst,packed);
            dst+=8;
          }
#endif
          for(;x+2<=w;x+=2) *dst++=(unsigned char)((a[x]+a[x+1]+b[x]+b[x+1]+2)>>2);
        } else {
          for(;x+2<=w;x+=2) {
            const unsigned char *pa=a+3*x,*pb=b+3*x;
            dst[0]=(unsigned char)((pa[0]+pa[3]+pb[0]+pb[3]+2)>>2);
            dst[1]=(unsigned char)((pa[1]+pa[4]+pb[1]+pb[4]+2)>>2);
            dst[2]=(unsigned char)((pa[2]+pa[5]+pb[2]+pb[5]+2)>>2);
            dst+=3;
          }
        }
      } else if(!image->palette && step==4 && ny==4) {
        const unsigned char *a=rows+png,*b=a+stride,*c=b+stride,*e=c+stride;
        if(n==1) {
#ifdef EXR_PDF_SSE2
          const __m128i mask=_mm_set1_epi16(0x00ff),bias=_mm_set1_epi32(8),ones=_mm_set1_epi16(1);
          for(;x+16<=w;x+=16) {
            __m128i va=_mm_loadu_si128((const __m128i *)(a+x));
            __m128i vb=_mm_loadu_si128((const __m128i *)(b+x));
            __m128i vc=_mm_loadu_si128((const __m128i *)(c+x));
            __m128i ve=_mm_loadu_si128((const __m128i *)(e+x));
            __m128i s=_mm_add_epi16(_mm_add_epi16(_mm_and_si128(va,mask),_mm_srli_epi16(va,8)),
                                    _mm_add_epi16(_mm_and_si128(vb,mask),_mm_srli_epi16(vb,8)));
            s=_mm_add_epi16(s,_mm_add_epi16(_mm_add_epi16(_mm_and_si128(vc,mask),_mm_srli_epi16(vc,8)),
                                            _mm_add_epi16(_mm_and_si128(ve,mask),_mm_srli_epi16(ve,8))));
            __m128i sums=_mm_srli_epi32(_mm_add_epi32(_mm_madd_epi16(s,ones),bias),4);
            __m128i packed=_mm_packus_epi16(_mm_packs_epi32(sums,sums),_mm_setzero_si128());
            uint32_t out4=(uint32_t)_mm_cvtsi128_si32(packed);
            memcpy(dst,&out4,4);
            dst+=4;
          }
#endif
          for(;x+4<=w;x+=4) {
            unsigned sum=0;
            for(unsigned k=x;k<x+4;k++) sum+=a[k]+b[k]+c[k]+e[k];
            *dst++=(unsigned char)((sum+8)>>4);
          }
        } else {
          for(;x+4<=w;x+=4) {
            const unsigned char *pa=a+3*x,*pb=b+3*x,*pc=c+3*x,*pe=e+3*x;
            unsigned r=pa[0]+pa[3]+pa[6]+pa[9]+pb[0]+pb[3]+pb[6]+pb[9]+pc[0]+pc[3]+pc[6]+pc[9]+pe[0]+pe[3]+pe[6]+pe[9];
            unsigned g=pa[1]+pa[4]+pa[7]+pa[10]+pb[1]+pb[4]+pb[7]+pb[10]+pc[1]+pc[4]+pc[7]+pc[10]+pe[1]+pe[4]+pe[7]+pe[10];
            unsigned bl=pa[2]+pa[5]+pa[8]+pa[11]+pb[2]+pb[5]+pb[8]+pb[11]+pc[2]+pc[5]+pc[8]+pc[11]+pe[2]+pe[5]+pe[8]+pe[11];
            dst[0]=(unsigned char)((r+8)>>4);
            dst[1]=(unsigned char)((g+8)>>4);
            dst[2]=(unsigned char)((bl+8)>>4);
            dst+=3;
          }
        }
      }
      for(;x<w;x+=step) {
        unsigned nx=w-x<step ? w-x : step,area=nx*ny,sum[3]={0},visible=0;
        for(unsigned j=0;j<ny;j++) {
          const unsigned char *p=rows+j*stride+png+x*n;
          for(unsigned i=0;i<nx;i++) {
            const unsigned char *rgb=image->palette ? image->palette+4*p[0] : p;
            if(!image->palette || rgb[3]) {
              visible++;
              sum[0]+=rgb[0];
              if(output_channels>=3) { sum[1]+=rgb[1]; sum[2]+=rgb[2]; }
            }
            p+=n;
          }
        }
        /* Store straight RGB and box coverage. Transparent indices must
           not bleed their palette color into the visible edge. */
        for(unsigned k=0;k<(image->palette ? 3 : n);k++)
          *dst++=visible ? (unsigned char)((sum[k]+visible/2)/visible) : 0;
        if(image->palette) *dst++=(unsigned char)((255*visible+area/2)/area);
      }
      y+=ny;
    }
    if(status==TINFL_STATUS_DONE) {
      size_t putback=decomp.m_num_bits>>3;
      if(putback>in) goto invalid;
      in-=putback;
      if(size-in<4) goto invalid;
      uint32_t expected=((uint32_t)input[in]<<24)|((uint32_t)input[in+1]<<16)|
        ((uint32_t)input[in+2]<<8)|input[in+3];
      in+=4;
      if(adler!=expected || y!=h || pending || !tail_whitespace(input,size,in)) goto invalid;
      free(buffer);
      return 1;
    }
    /* First block checks back-references against actual bytes produced.
       From here on the entire history window is initialized. */
    flags&=~TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
  }
  free(buffer);
  return 0;
invalid:
  free(buffer);
  return failed(f,EXR_FORMAT,"Invalid PDF reduced Flate image data");
}
static exr_status stream_payload(exr_pdf_file *f,uint32_t id,const unsigned char **data,size_t *size,
                                   int allow_image,exr_pdf_stream_codec *codec,uint32_t *tail_parameters,
                                   reduced_image *reduction,size_t raster_bytes,exr_pdf_image_buffer *temporary,exr_error *e) {
  uint32_t filter,parameters,filters[16],parms[16],at; size_t index,count=0,n=0,i,encoded_size=0; pdf_stream source;
  exr_pdf_stream_codec terminal=EXR_PDF_STREAM_RAW; uint32_t terminal_parameters=EXR_PDF_NONE;
  const unsigned char *input; size_t input_size; pdf_output current={0};
  const unsigned char *globals=NULL; size_t globals_size=0;
  exr_crypt_method encryption=EXR_CRYPT_IDENTITY;
  if(data) *data=NULL;
  if(size) *size=0;
  if(codec) *codec=EXR_PDF_STREAM_RAW;
  if(tail_parameters) *tail_parameters=EXR_PDF_NONE;
  if(!f || !data || !size) return exr_fail(e,EXR_ARGUMENT,"Missing PDF stream inputs/outputs");
  id=resolve(f,id);
  if(id==EXR_PDF_NONE || f->values[id].kind!=EXR_PDF_STREAM) { failed(f,EXR_FORMAT,"PDF value is not a stream"); return result(f,e); }
  index=f->values[id].u.ref.object; source=f->streams[index];
  if(source.ready && !reduction) {
    if(source.codec!=EXR_PDF_STREAM_RAW && !allow_image) goto unsupported;
    *data=source.decoded ? source.decoded : f->data ? f->data+source.offset : (const unsigned char *)""; *size=source.decoded_size;
    if(codec) *codec=source.codec;
    if(tail_parameters) *tail_parameters=source.parameters;
    return result(f,e);
  }
  filter=resolve(f,exr_pdf_get(f,id,"Filter")); parameters=resolve(f,exr_pdf_get(f,id,"DecodeParms"));
  for(i=0;i<16;i++) parms[i]=EXR_PDF_NONE;
  if(filter!=EXR_PDF_NONE && f->values[filter].kind!=EXR_PDF_NULL) {
    if(f->values[filter].kind==EXR_PDF_ARRAY) {
      at=f->values[filter].first;
      while(at!=EXR_PDF_NONE) {
        uint32_t next=f->values[at].next;
        if(count==16) goto unsupported;
        filters[count++]=resolve(f,at); at=next;
      }
      if(f->read_only && count==1 && parameters!=EXR_PDF_NONE && f->values[parameters].kind==EXR_PDF_DICT) {
        /* A one-element Filter array still has exactly one parameter slot. */
        parms[0]=parameters;
      } else if(parameters!=EXR_PDF_NONE && f->values[parameters].kind!=EXR_PDF_NULL) {
        if(f->values[parameters].kind!=EXR_PDF_ARRAY) goto unsupported;
        at=f->values[parameters].first;
        while(at!=EXR_PDF_NONE) {
          uint32_t next=f->values[at].next;
          if(n==count) goto unsupported;
          parms[n++]=resolve(f,at); at=next;
        }
        if(n!=count) goto unsupported;
      }
    } else {
      filters[count++]=filter; parms[0]=parameters;
      if(f->read_only && parameters!=EXR_PDF_NONE && f->values[parameters].kind==EXR_PDF_ARRAY) {
        at=f->values[parameters].first;
        if(at==EXR_PDF_NONE || f->values[at].next!=EXR_PDF_NONE) goto unsupported;
        parms[0]=resolve(f,at);
      }
    }
  }
  if(f->error.code!=EXR_OK) goto done;
  if(f->read_only && count==1 && parms[0]!=EXR_PDF_NONE && f->values[parms[0]].kind==EXR_PDF_NULL)
    parms[0]=EXR_PDF_NONE;
  if(reduction && (source.inline_image || count!=1 || !name_is(f,filters[0],"FlateDecode"))) {
    failed(f,EXR_LIMIT,"Oversized PDF image needs a single FlateDecode filter"); goto done;
  }
  input_size=source.size;
  input=f->data ? f->data+source.offset : NULL;
  /* Empty Form XObjects sometimes retain an unused Flate filter. Only
     accept physically empty forms on the read-only path. */
  if(f->read_only && !allow_image && !input_size && count==1 &&
     name_is(f,filters[0],"FlateDecode") && parms[0]==EXR_PDF_NONE &&
     name_is(f,exr_pdf_get(f,id,"Subtype"),"Form")) count=0;
  /* Resolve globals before allocating any temporary decryption/filter buffers.
     stream_data rejects image filters, so the nested read cannot recurse into
     this path. Only stable value IDs and stream indexes survive resolution. */
  if(allow_image && count && name_is(f,filters[count-1],"JBIG2Decode")) {
    uint32_t params=parms[count-1],gid;
    if(source.inline_image || (params!=EXR_PDF_NONE && f->values[params].kind!=EXR_PDF_DICT &&
       f->values[params].kind!=EXR_PDF_NULL)) goto unsupported;
    gid=exr_pdf_get(f,params,"JBIG2Globals");
    if(gid!=EXR_PDF_NONE && f->values[gid].kind!=EXR_PDF_NULL) {
      gid=resolve(f,gid);
      if(gid==id || gid==EXR_PDF_NONE || f->values[gid].kind!=EXR_PDF_STREAM) {
        failed(f,EXR_FORMAT,"Invalid JBIG2 globals stream"); goto done;
      }
      if(exr_pdf_stream_data_retained(f,gid,&globals,&globals_size,&f->error)!=EXR_OK) goto done;
    }
  }
  if(f->crypt.revision && !source.unencrypted && !source.inline_image) {
    uint32_t type=resolve(f,exr_pdf_get(f,id,"Type"));
    encryption=name_is(f,type,"EmbeddedFile") ? f->crypt.embedded : f->crypt.streams;
    if(!f->crypt.metadata && name_is(f,type,"Metadata")) encryption=EXR_CRYPT_IDENTITY;
  }
  for(i=0;i<count;i++) if(name_is(f,filters[i],"Crypt")) {
    uint32_t name;
    if(i || source.inline_image || source.unencrypted || !f->crypt.revision) goto unsupported;
    if(parms[i]!=EXR_PDF_NONE && f->values[parms[i]].kind!=EXR_PDF_NULL && f->values[parms[i]].kind!=EXR_PDF_DICT) goto unsupported;
    name=resolve(f,exr_pdf_get(f,parms[i],"Name"));
    if(exr_pdf_crypt_filter(f,f->encrypt,name,&f->crypt,&encryption,&f->error)!=EXR_OK) goto done;
  }
  /* Source bytes must survive cache eviction while nested filters or the
     painter use them. Charge this operation-owned copy to the stream budget. */
  if(f->ranges) {
    if(input_size>EXR_MAX_INPUT-f->decoded_bytes) { failed(f,EXR_LIMIT,"PDF source stream budget exceeded"); goto done; }
    current.capacity=input_size ? input_size : 1;
    current.data=malloc(current.capacity); current.size=input_size;
    if(!current.data) { failed(f,EXR_MEMORY,"PDF stream read allocation failed"); goto done; }
    if(f->ranges->read(f->ranges,source.offset,current.data,input_size,f->control,&f->error)!=EXR_OK) goto done;
    input=current.data;
  }
  if(encryption!=EXR_CRYPT_IDENTITY) {
    if(input_size>EXR_MAX_INPUT-f->decoded_bytes) { failed(f,EXR_LIMIT,"PDF decrypted stream cache budget exceeded"); goto done; }
    if(!decode_work(f,input_size)) goto done;
    if(!current.data) {
      current.capacity=input_size ? input_size : 1; current.data=malloc(current.capacity);
      if(!current.data) { failed(f,EXR_MEMORY,"PDF decryption allocation failed"); goto done; }
      memcpy(current.data,input,input_size); current.size=input_size;
    }
    if(exr_pdf_crypt_bytes(&f->crypt,encryption,source.object,source.generation,current.data,&current.size,f->control,&f->error)!=EXR_OK) goto done;
    input=current.data; input_size=current.size;
  }
  if(reduction) {
    reduce_flate(f,input,input_size,current.capacity,reduction,parms[0]);
    goto done;
  }
  for(i=0;i<count;i++) {
    pdf_output output={0}; int ok=0,is_flate=name_is(f,filters[i],"FlateDecode") || name_is(f,filters[i],"Fl");
    int is_lzw=name_is(f,filters[i],"LZWDecode") || name_is(f,filters[i],"LZW");
    size_t *end=source.inline_image && !i ? &encoded_size : NULL;
    if(name_is(f,filters[i],"Crypt")) continue;
    if(parms[i]!=EXR_PDF_NONE && f->values[parms[i]].kind!=EXR_PDF_NULL && f->values[parms[i]].kind!=EXR_PDF_DICT) goto unsupported;
    if(allow_image && (name_is(f,filters[i],"DCTDecode") || name_is(f,filters[i],"DCT"))) {
      if(i+1!=count) goto unsupported;
      if(end) { if(!jpeg_end(f,input,input_size,end)) goto done; input_size=*end; }
      terminal=EXR_PDF_STREAM_JPEG; terminal_parameters=parms[i]; break;
    }
    if(allow_image && name_is(f,filters[i],"JPXDecode")) {
      if(i+1!=count || source.inline_image) goto unsupported;
      if(parms[i]!=EXR_PDF_NONE && f->values[parms[i]].kind!=EXR_PDF_NULL) {
        /* Quality describes the encoder. The JPEG 2000 codestream itself
           determines decoding. Do not discard other parameter keys. */
        uint32_t key=f->values[parms[i]].first;
        uint64_t quality;
        if(!f->read_only || (key!=EXR_PDF_NONE &&
           (!name_is(f,key,"Quality") || f->values[key].next==EXR_PDF_NONE ||
            f->values[f->values[key].next].next!=EXR_PDF_NONE ||
            !direct_integer(f,resolve(f,f->values[key].next),100,&quality)))) goto unsupported;
      }
      terminal=EXR_PDF_STREAM_JPX; break;
    }
    int is_jbig2=allow_image && name_is(f,filters[i],"JBIG2Decode");
    if(!end && !is_jbig2 && !decode_work(f,input_size)) goto done;
    if(is_jbig2) {
      if(i+1!=count || source.inline_image) goto unsupported;
      ok=decode_jbig2(f,id,input,input_size,globals,globals_size,current.capacity,&output);
    }
    else if(is_flate) {
      size_t hint=count==1 && parms[i]==EXR_PDF_NONE && !source.inline_image &&
        raster_bytes<=EXR_MAX_TEXT ? raster_bytes : 0;
      if(allow_image && !source.inline_image && count==1 && parms[i]!=EXR_PDF_NONE &&
         f->values[parms[i]].kind==EXR_PDF_DICT) {
        uint64_t predictor,colors,columns,bits,height;
        if(parameter(f,parms[i],"Predictor",15,1,&predictor) && predictor>=10 &&
           parameter(f,parms[i],"Colors",32,1,&colors) &&
           parameter(f,parms[i],"Columns",16384,1,&columns) &&
           parameter(f,parms[i],"BitsPerComponent",16,8,&bits) &&
           parameter(f,id,"Height",16384,0,&height)) {
          uint64_t expected=height*(1+(colors*columns*bits+7)/8);
          if(expected<=16*1024*1024) hint=(size_t)expected;
        }
        if(f->error.code!=EXR_OK) goto done;
      }
      ok=decode_flate(f,input,input_size,&output,current.capacity,end,hint);
      if(ok==2 && count==1 && parms[i]==EXR_PDF_NONE && !allow_image) f->streams[index].truncated=1;
    }
    else if(is_lzw) {
      uint64_t early;
      if(!parameter(f,parms[i],"EarlyChange",1,1,&early)) { failed(f,EXR_FORMAT,"Invalid PDF LZW EarlyChange"); goto done; }
      ok=decode_lzw(f,input,input_size,&output,current.capacity,(unsigned)early,end);
    }
    else if(name_is(f,filters[i],"ASCIIHexDecode") || name_is(f,filters[i],"AHx")) ok=decode_hex(f,id,input,input_size,&output,current.capacity,end);
    else if(name_is(f,filters[i],"ASCII85Decode") || name_is(f,filters[i],"A85")) ok=decode_ascii85(f,input,input_size,&output,current.capacity,end);
    else if(name_is(f,filters[i],"RunLengthDecode") || name_is(f,filters[i],"RL")) ok=decode_runlength(f,input,input_size,&output,current.capacity,end);
    else if(name_is(f,filters[i],"CCITTFaxDecode") || name_is(f,filters[i],"CCF")) {
      uint64_t columns=1728,rows=0; int group=0,black=0,align=0,eol=0,eob=1;
      uint32_t key_id; size_t stride,needed,*budget;
      key_id=exr_pdf_get(f,parms[i],"K");
      if(key_id!=EXR_PDF_NONE) {
        const exr_pdf_value *kv=exr_pdf_value_at(f,resolve(f,key_id));
        if(!kv || kv->kind!=EXR_PDF_INT || kv->u.integer<INT_MIN || kv->u.integer>INT_MAX) {
          failed(f,EXR_FORMAT,"Invalid CCITT parameters"); goto done;
        }
        group=(int)kv->u.integer;
      }
      if(!parameter(f,parms[i],"Columns",65535,1728,&columns) ||
         !parameter(f,parms[i],"Rows",65535,0,&rows) ||
         !bool_parameter(f,parms[i],"BlackIs1",0,&black) ||
         !bool_parameter(f,parms[i],"EncodedByteAlign",0,&align) ||
         !bool_parameter(f,parms[i],"EndOfLine",0,&eol) ||
         !bool_parameter(f,parms[i],"EndOfBlock",1,&eob)) { failed(f,EXR_FORMAT,"Invalid CCITT parameters"); goto done; }
      /* A CCITT stream may omit /Rows; the image height is the row count then. */
      if(!rows && !parameter(f,id,"Height",65535,0,&rows)) { failed(f,EXR_FORMAT,"Invalid CCITT parameters"); goto done; }
      if(!columns || !rows) { failed(f,EXR_FORMAT,"Invalid CCITT image dimensions"); goto done; }
      stride=((size_t)columns+7)/8;
      if((size_t)rows>EXR_MAX_TEXT/stride) { failed(f,EXR_LIMIT,"PDF decoded stream exceeds 64 MiB"); goto done; }
      needed=stride*(size_t)rows;
      if(current.capacity>EXR_MAX_INPUT-f->decoded_bytes || needed>EXR_MAX_INPUT-f->decoded_bytes-current.capacity) {
        failed(f,EXR_LIMIT,"PDF decoded stream cache budget exceeded"); goto done;
      }
      budget=f->decode_budget ? f->decode_budget : &f->decode_work;
      { unsigned char *samples=NULL; size_t count=0;
        if(exr_pdf_ccitt_decode(input,input_size,group,(unsigned)columns,(unsigned)rows,black,align,eol,eob,end,budget,f->control,&samples,&count,&f->error)!=EXR_OK) { free(samples); goto done; }
        free(output.data); output.data=samples; output.size=count; output.capacity=count; ok=1;
      }
    }
    else { free(output.data); goto unsupported; }
    if(ok && (is_flate || is_lzw)) ok=undo_predictor(f,parms[i],&output);
    if(!ok || (end && !decode_work(f,encoded_size))) { free(output.data); goto done; }
    free(current.data); current=output; input=current.data; input_size=current.size;
  }
  if(f->error.code!=EXR_OK) goto done;
  if(current.capacity>EXR_MAX_INPUT-f->decoded_bytes) { failed(f,EXR_LIMIT,"PDF decoded stream cache budget exceeded"); goto done; }
  /* A fresh, large preview buffer belongs to the conversion. Keep the
     allocation charged until release, without publishing a cache pointer.
     Already-cached streams returned above remain borrowed. */
  if(temporary && !source.inline_image && !source.retain &&
     terminal==EXR_PDF_STREAM_RAW && (current.capacity>=1024*1024 ||
     (current.capacity>=65536 && f->decoded_bytes>=EXR_MAX_INPUT/2))) {
    temporary->data=current.data; temporary->capacity=current.capacity;
    f->decoded_bytes+=current.capacity; *data=current.data; *size=input_size;
    return result(f,e);
  }
  f->streams[index].decoded=current.data; f->streams[index].decoded_size=input_size; f->streams[index].cached=current.capacity; f->streams[index].ready=1;
  f->streams[index].codec=terminal; f->streams[index].parameters=terminal_parameters;
  if(source.inline_image) f->streams[index].size=encoded_size;
  f->decoded_bytes+=current.capacity; *data=current.data ? current.data : f->data ? f->data+source.offset : (const unsigned char *)""; *size=input_size;
  if(codec) *codec=terminal;
  if(tail_parameters) *tail_parameters=terminal_parameters;
  return result(f,e);
unsupported:
  failed(f,EXR_FORMAT,"PDF stream filter or parameter shape is not implemented");
done:
  free(current.data); return result(f,e);
}
exr_status exr_pdf_stream_data(exr_pdf_file *f,uint32_t id,const unsigned char **data,size_t *size,exr_error *e) {
  return stream_payload(f,id,data,size,0,NULL,NULL,NULL,0,NULL,e);
}
void exr_pdf_mark_page_stream(exr_pdf_file *f,uint32_t id) {
  const pdf_stream *s=&f->streams[f->values[id].u.ref.object];
  f->partial_page=s->truncated ? s->decoded : NULL;
}
exr_status exr_pdf_stream_data_retained(exr_pdf_file *f,uint32_t id,const unsigned char **data,size_t *size,exr_error *e) {
  exr_status status=stream_payload(f,id,data,size,0,NULL,NULL,NULL,0,NULL,e);
  if(status==EXR_OK) f->streams[f->values[resolve(f,id)].u.ref.object].retain=1;
  return status;
}
exr_status exr_pdf_image_payload(exr_pdf_file *f,uint32_t id,const unsigned char **data,size_t *size,
                                  exr_pdf_stream_codec *codec,uint32_t *parameters,exr_error *e) {
  if(!codec || !parameters) {
    if(data) *data=NULL;
    if(size) *size=0;
    if(codec) *codec=EXR_PDF_STREAM_RAW;
    if(parameters) *parameters=EXR_PDF_NONE;
    return exr_fail(e,EXR_ARGUMENT,"Missing PDF image payload codec/parameters");
  }
  return stream_payload(f,id,data,size,1,codec,parameters,NULL,0,NULL,e);
}
exr_status exr_pdf_preview_payload(exr_pdf_file *f,uint32_t id,size_t raster_bytes,const unsigned char **data,size_t *size,
                                  exr_pdf_stream_codec *codec,uint32_t *parameters,exr_pdf_image_buffer *buffer,exr_error *e) {
  return stream_payload(f,id,data,size,1,codec,parameters,NULL,raster_bytes,buffer,e);
}
/* A successful preview may retain a private inflate buffer as its texture.
   Transfer it out of the stream budget only after processing all children. */
unsigned char *exr_pdf_preview_take(exr_pdf_file *f,exr_pdf_image_buffer *buffer) {
  unsigned char *data=buffer->data;
  if(data) {
    f->decoded_bytes-=buffer->capacity;
    *buffer=(exr_pdf_image_buffer){0};
  }
  return data;
}
void exr_pdf_preview_release(exr_pdf_file *f,exr_pdf_image_buffer *buffer) {
  free(exr_pdf_preview_take(f,buffer));
}
/* A producer may copy an image and its soft mask into many Form resources.
   Match only immutable, unencrypted Flate streams with identical scalar
   dictionaries and bytes. A different mask must always miss the cache. */
static int same_image_part(exr_pdf_file *f,uint32_t a,uint32_t b,int child,size_t *remaining) {
  const exr_pdf_value *x=exr_pdf_value_at(f,a),*y=exr_pdf_value_at(f,b);
  if(!x || !y || x->kind!=EXR_PDF_STREAM || y->kind!=EXR_PDF_STREAM) return 0;
  const pdf_stream *sa=f->streams+x->u.ref.object,*sb=f->streams+y->u.ref.object;
  if(sa->inline_image || sb->inline_image || !sa->size || sa->size!=sb->size ||
     sa->size>*remaining || sa->size>f->size || sa->offset>f->size-sa->size || sb->offset>f->size-sa->size) return 0;
  *remaining-=sa->size;
  if(memcmp(f->data+sa->offset,f->data+sb->offset,sa->size)) return 0;
  uint32_t left=x->first,right=y->first,ma=EXR_PDF_NONE,mb=EXR_PDF_NONE;
  for(unsigned i=0;left!=EXR_PDF_NONE && right!=EXR_PDF_NONE;i++) {
    if(i==16) return 0;
    size_t n,m;
    const unsigned char *ka=exr_pdf_bytes(f,left,&n),*kb=exr_pdf_bytes(f,right,&m);
    if(!ka || !kb || n!=m || n>64 || memcmp(ka,kb,n)) return 0;
    uint32_t va=f->values[left].next,vb=f->values[right].next;
    x=exr_pdf_value_at(f,va); y=exr_pdf_value_at(f,vb);
    if(!x || !y || x->kind!=y->kind) return 0;
    if(n==5 && !memcmp(ka,"SMask",5)) {
      if(child || ma!=EXR_PDF_NONE || x->kind!=EXR_PDF_REF) return 0;
      ma=va; mb=vb;
    } else if(x->kind==EXR_PDF_NAME) {
      ka=exr_pdf_bytes(f,va,&n);kb=exr_pdf_bytes(f,vb,&m);
      if(!ka || !kb || n!=m || n>64 || memcmp(ka,kb,n)) return 0;
    } else if((x->kind!=EXR_PDF_INT && x->kind!=EXR_PDF_BOOL) || x->u.integer!=y->u.integer) return 0;
    left=x->next;right=y->next;
  }
  if(left!=right || !name_is(f,exr_pdf_get(f,a,"Filter"),"FlateDecode") ||
     !name_is(f,exr_pdf_get(f,a,"ColorSpace"),child ? "DeviceGray" : "DeviceRGB")) return 0;
  if(child) return 1;
  if(ma==EXR_PDF_NONE) return 0;
  uint32_t first=resolve(f,ma),second=resolve(f,mb);
  return f->error.code==EXR_OK && same_image_part(f,first,second,1,remaining);
}
int exr_pdf_same_masked_image(exr_pdf_file *f,uint32_t a,uint32_t b,size_t *remaining) {
  return f->data && !f->ranges && f->encrypt==EXR_PDF_NONE && same_image_part(f,a,b,0,remaining);
}
exr_status exr_pdf_reduce_flate(exr_pdf_file *file,uint32_t stream,uint32_t *width,uint32_t *height,
                                unsigned channels,int tile,const unsigned char *palette,unsigned char **samples,exr_error *error) {
  reduced_image reduced={*width,*height,channels,1,NULL,palette};
  const unsigned char *unused; size_t size;
  *samples=NULL;
  if(!*width || !*height || *width>16384 || *height>16384 ||
     ((tile || palette) && *width>EXR_PDF_STREAMED_PIXELS/ *height) ||
     (channels!=1 && channels!=3) || (palette && channels!=1))
    return exr_fail(error,EXR_LIMIT,"Oversized PDF image exceeds reduction limits");
  /* A newly admitted zoom image can use the same 2048 by 2048 texture area
     across a wider aspect ratio. Round up both axes before testing the
     area. Compute the grid once in source coordinates for every tile. */
  reduced.step=exr_pdf_reduce_step(*width,*height,tile);
  exr_status status=stream_payload(file,stream,&unused,&size,1,NULL,NULL,&reduced,0,NULL,error);
  if(status!=EXR_OK) { free(reduced.samples); return status; }
  *samples=reduced.samples;
  *width=(*width+reduced.step-1)/reduced.step;
  *height=(*height+reduced.step-1)/reduced.step;
  return EXR_OK;
}
static int rename_inline(exr_pdf_file *f,uint32_t id,const char *name) {
  size_t offset=f->strings.size,n=strlen(name);
  if(!append(f,&f->strings,name,n)) return 0;
  f->values[id].u.bytes.offset=(uint32_t)offset; f->values[id].u.bytes.length=(uint32_t)n; return 1;
}
static int inline_space_names(exr_pdf_file *f,uint32_t id) {
  const char *long_name=name_is(f,id,"G") ? "DeviceGray" : name_is(f,id,"RGB") ? "DeviceRGB" :
    name_is(f,id,"CMYK") ? "DeviceCMYK" : name_is(f,id,"I") ? "Indexed" : NULL;
  uint32_t at;
  if(long_name) return rename_inline(f,id,long_name);
  if(f->values[id].kind==EXR_PDF_ARRAY) for(at=f->values[id].first;at!=EXR_PDF_NONE;at=f->values[at].next)
    if(!inline_space_names(f,at)) return 0;
  return 1;
}
/* Raw data has no sentinel. Resolve its sample cardinality before advancing;
   named resources belong to the containing page/Form, not the operand arena. */
static unsigned inline_components(exr_pdf_file *f,uint32_t id,exr_pdf_file *owner,uint32_t resources,unsigned depth) {
  const exr_pdf_value *v; uint32_t at; uint64_t n; size_t length; const unsigned char *bytes; char key[128];
  if(depth==16) return 0;
  id=resolve(f,id); v=exr_pdf_value_at(f,id); if(!v) return 0;
  if(name_is(f,id,"DeviceGray") || name_is(f,id,"CalGray")) return 1;
  if(name_is(f,id,"DeviceRGB") || name_is(f,id,"CalRGB") || name_is(f,id,"Lab")) return 3;
  if(name_is(f,id,"DeviceCMYK")) return 4;
  if(v->kind==EXR_PDF_NAME) {
    uint32_t spaces; if(!owner) return 0;
    bytes=exr_pdf_bytes(f,id,&length); if(!length || length>=sizeof(key) || memchr(bytes,0,length)) return 0;
    memcpy(key,bytes,length); key[length]=0;
    spaces=resolve(owner,exr_pdf_get(owner,resources,"ColorSpace"));
    return inline_components(owner,exr_pdf_get(owner,spaces,key),owner,resources,depth+1);
  }
  if(v->kind!=EXR_PDF_ARRAY || (at=v->first)==EXR_PDF_NONE) return 0;
  id=resolve(f,at); at=f->values[at].next;
  if(name_is(f,id,"Indexed") || name_is(f,id,"Separation") || name_is(f,id,"CalGray")) return 1;
  if(name_is(f,id,"CalRGB") || name_is(f,id,"Lab")) return 3;
  if(name_is(f,id,"ICCBased")) {
    return at!=EXR_PDF_NONE && direct_integer(f,resolve(f,exr_pdf_get(f,resolve(f,at),"N")),4,&n) && (n==1 || n==3 || n==4) ? (unsigned)n : 0;
  }
  if(name_is(f,id,"DeviceN") && at!=EXR_PDF_NONE) {
    v=exr_pdf_value_at(f,resolve(f,at)); if(!v || v->kind!=EXR_PDF_ARRAY) return 0;
    n=0; for(at=v->first;at!=EXR_PDF_NONE;at=f->values[at].next) if(++n>32) return 0;
    return (unsigned)n;
  }
  return 0;
}
EXR_WEB_MINSIZE static uint32_t parse_inline(parser *p,exr_pdf_file *owner,uint32_t resources) {
  static const char *short_keys[]={"BPC","CS","D","DP","F","H","IM","I","W"};
  static const char *long_keys[]={"BitsPerComponent","ColorSpace","Decode","DecodeParms","Filter","Height","ImageMask","Interpolate","Width"};
  exr_pdf_file *f=p->file; uint32_t dict=value_new(f,EXR_PDF_DICT),previous=EXR_PDF_NONE,filter,id; size_t count=0,start,index,n,i;
  uint64_t width,height,bits=1; unsigned channels; int stencil=0,filtered=0; const unsigned char *decoded; exr_pdf_stream_codec codec; uint32_t parameters;
  if(dict==EXR_PDF_NONE) return dict;
  while(skip(p) && p->at<p->size) {
    uint32_t key,item; size_t length; const unsigned char *bytes; char spelling[128];
    if(word(p,"ID")) break;
    if(++count>128) { failed(f,EXR_LIMIT,"PDF inline dictionary exceeds 128 entries"); return EXR_PDF_NONE; }
    if(p->data[p->at]!='/') goto bad;
    key=parse_string(p,1,0); if(key==EXR_PDF_NONE) return key;
    for(i=0;i<sizeof(short_keys)/sizeof(*short_keys);i++) if(name_is(f,key,short_keys[i]) && !rename_inline(f,key,long_keys[i])) return EXR_PDF_NONE;
    bytes=exr_pdf_bytes(f,key,&length); if(!length || length>=sizeof(spelling) || memchr(bytes,0,length)) goto bad;
    memcpy(spelling,bytes,length); spelling[length]=0;
    if(exr_pdf_get(f,dict,spelling)!=EXR_PDF_NONE) goto bad;
    item=parse_value(p,1); if(item==EXR_PDF_NONE) return item;
    if(!strcmp(spelling,"ColorSpace") && !inline_space_names(f,item)) return EXR_PDF_NONE;
    f->values[key].next=item;
    if(previous==EXR_PDF_NONE) f->values[dict].first=key; else f->values[previous].next=key;
    previous=item;
  }
  for(i=0;i<f->value_count;i++) if(f->values[i].kind==EXR_PDF_REF) goto bad;
  if(p->at==p->size || !whitespace(p->data[p->at])) goto bad;
  if(p->data[p->at++]==13 && p->at<p->size && p->data[p->at]==10) p->at++;
  start=p->at;
  if(!direct_integer(f,exr_pdf_get(f,dict,"Width"),UINT32_MAX,&width) || !width ||
     !direct_integer(f,exr_pdf_get(f,dict,"Height"),UINT32_MAX,&height) || !height) goto bad;
  if(width>8192 || height>8192 || width>16*1024*1024/height) { failed(f,EXR_LIMIT,"PDF inline image exceeds dimension or pixel limits"); return EXR_PDF_NONE; }
  id=exr_pdf_get(f,dict,"ImageMask"); if(id!=EXR_PDF_NONE) { if(f->values[id].kind!=EXR_PDF_BOOL) goto bad; stencil=f->values[id].u.integer!=0; }
  id=exr_pdf_get(f,dict,"BitsPerComponent");
  if((id==EXR_PDF_NONE && !stencil) || (id!=EXR_PDF_NONE && !direct_integer(f,id,16,&bits)) ||
     (bits!=1 && bits!=2 && bits!=4 && bits!=8 && bits!=16) || (stencil && bits!=1)) goto bad;
  filter=exr_pdf_get(f,dict,"Filter");
  if(filter!=EXR_PDF_NONE && f->values[filter].kind!=EXR_PDF_NULL) {
    if(f->values[filter].kind==EXR_PDF_ARRAY && f->values[filter].first==EXR_PDF_NONE) goto bad;
    filtered=1;
  }
  if(filtered) n=p->size-start;
  else {
    channels=stencil ? 1 : inline_components(f,exr_pdf_get(f,dict,"ColorSpace"),owner,resources,0);
    if(owner && owner->error.code!=EXR_OK) { f->error=owner->error; return EXR_PDF_NONE; }
    if(!channels) goto bad;
    n=(size_t)((width*channels*bits+7)/8*height); if(n>p->size-start) goto bad;
  }
  if(!exr_grow((void **)&f->streams,&f->stream_capacity,f->stream_count+1,sizeof(*f->streams))) { failed(f,EXR_MEMORY,"PDF inline stream allocation failed"); return EXR_PDF_NONE; }
  index=f->stream_count++; f->streams[index]=(pdf_stream){.offset=start,.size=n,.dict=dict,.parameters=EXR_PDF_NONE,.inline_image=(unsigned)filtered};
  f->values[dict].kind=EXR_PDF_STREAM; f->values[dict].u.ref.object=(uint32_t)index;
  if(exr_pdf_image_payload(f,dict,&decoded,&n,&codec,&parameters,&f->error)!=EXR_OK) return EXR_PDF_NONE;
  p->at=start+f->streams[index].size;
  if(p->at==p->size || !whitespace(p->data[p->at]) || !word(p,"EI")) goto bad;
  return dict;
bad:
  failed(f,EXR_FORMAT,"Invalid PDF inline image dictionary, bounds or EI terminator"); return EXR_PDF_NONE;
}
/* The bounded lookahead discards all operand objects. Recognize
   ordinary coordinates directly when there is no possible reference
   marker in this window. Decline without moving the parser so the
   full lexer retains its exact stop position on every other input. */
static inline int probe_coordinate(parser *p,double *out,exr_pdf_kind *kind) {
  size_t i=p->at;
  unsigned neg=p->data[i]=='-',digits=0;
  uint32_t whole=0;
  if(neg || p->data[i]=='+') i++;
  while(i<p->size && (unsigned)(p->data[i]-'0')<=9) {
    if(++digits>7) return 0;
    whole=10*whole+(p->data[i++]-'0');
  }
  double value=whole;
  int real=i<p->size && p->data[i]=='.';
  if(real) {
    double fraction=.1;
    i++;
    while(i<p->size && (unsigned)(p->data[i]-'0')<=9) {
      if(++digits>20) return 0;
      value+=(p->data[i++]-'0')*fraction;
      fraction*=.1;
    }
  }
  if(!digits || value>1e7 || (i<p->size && !delimiter(p->data[i]))) return 0;
  p->at=i;
  if(kind) *kind=real ? EXR_PDF_REAL : EXR_PDF_INT;
  *out=neg && (real || whole) ? -value : value;
  return 1;
}
static int probe_numbers(parser *p,double *out,size_t n,int direct) {
  for(size_t i=0;i<n;i++) {
    if(!skip(p) || p->at==p->size ||
       !strchr("+-.0123456789",p->data[p->at])) return 0;
    if(direct && probe_coordinate(p,out+i,NULL)) continue;
    uint32_t id=parse_value(p,0);
    const exr_pdf_value *v=exr_pdf_value_at(p->file,id);
    if(!v || (v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL)) return 0;
    out[i]=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
    if(!isfinite(out[i]) || fabs(out[i])>1e7) return 0;
  }
  return 1;
}

const unsigned char *exr_pdf_content_tail(const exr_pdf_file *arena,size_t *length) {
  *length=arena->size-arena->content_position;
  return arena->data+arena->content_position;
}
int exr_pdf_match_content(exr_pdf_file *arena,const unsigned char *bytes,size_t length) {
  size_t available;
  const unsigned char *tail=exr_pdf_content_tail(arena,&available);
  if(!length || length>available || (length<available && !delimiter(tail[length])) ||
     memcmp(tail,bytes,length)) return 0;
  arena->content_position+=length;
  return 1;
}
/* Bounded speculative parse. Commit only complete line pairs or one
   saved-state rectangle. Delegate uncommon numbers to the full lexer. */
unsigned exr_pdf_path_run(exr_pdf_file *arena,int lines,double values[32],size_t *work) {
  size_t start=arena->content_position,limit=arena->size-start;
  if(limit>512) limit=512;
  if(*work>128u*1024*1024-limit) return 0;
  int direct=PDF_SHORT_DECIMALS && limit && !memchr(arena->data+start,'R',limit);
  exr_pdf_file tmp={.data=arena->data,.size=arena->size,.borrow_real_text=1};
  parser p={&tmp,arena->data,start+limit,start};
  unsigned n=0;
  if(lines) {
    while(n<16 && probe_numbers(&p,values+2*n,2,direct) && word(&p,"l") &&
          (p.at==arena->size || delimiter(arena->data[p.at]))) {
      arena->content_position=p.at;
      n++;
    }
    if(n) {
      p.at=arena->content_position;
      if(word(&p,"f") && (p.at==arena->size || delimiter(arena->data[p.at]))) {
        arena->content_position=p.at;
        n|=32;
      }
    }
  } else if(word(&p,"q") && probe_numbers(&p,values,6,direct) && word(&p,"cm") &&
            probe_numbers(&p,values+6,4,direct) && word(&p,"re") && word(&p,"f") && word(&p,"Q") &&
            (p.at==arena->size || delimiter(arena->data[p.at]))) {
    arena->content_position=p.at;
    n=1;
  }
  *work+=p.at-start;
  free(tmp.values);free(tmp.strings.data);
  return n;
}
int exr_pdf_peek_image_cover(const exr_pdf_file *operands,double clip[4],double fill[4]) {
  /* A match requires both rectangle operators and the RGB operator.
     Reject a window without any 'r' before setting up the scratch
     parser. A possible match still needs the complete lexical check. */
  if(operands->content_position>=operands->size) return 0;
  size_t left=operands->size-operands->content_position;
  size_t end=operands->content_position+(left<256 ? left : 256);
  if(!memchr(operands->data+operands->content_position,'r',end-operands->content_position)) return 0;
  /* Bounded speculative lookahead. Use the same number parser and keep its
     storage, work counter and errors separate from the streaming lexer. */
  exr_pdf_file scratch={.data=operands->data,.size=operands->size,.borrow_real_text=1}; double color[3];
  parser p={&scratch,operands->data,end,operands->content_position};
  int match=word(&p,"Q") && word(&p,"q") && probe_numbers(&p,clip,4,0) &&
    word(&p,"re") && (word(&p,"W*") || word(&p,"W")) && word(&p,"n") &&
    probe_numbers(&p,color,3,0) && word(&p,"rg") && probe_numbers(&p,fill,4,0) &&
    word(&p,"re") && (word(&p,"f*") || word(&p,"f")) &&
    (p.at<operands->size ? delimiter(operands->data[p.at]) : 1);
  free(scratch.values); free(scratch.strings.data);
  return match;
}

/* Content operands reuse the object lexer in a short-lived arena. */
static exr_status syntax_ops(const void *data,size_t size,exr_pdf_operator_fn operation,void *context,int cmap,
                              size_t maximum_operands,exr_pdf_file *owner,uint32_t resources,int inline_images,size_t *decode_budget,const exr_control *control,exr_error *error) {
  exr_pdf_file *arena; parser p; uint32_t operands[1024]; size_t count=0,operations=0; exr_status status;
  if((!data && size) || !operation || !maximum_operands || maximum_operands>1024) return exr_fail(error,EXR_ARGUMENT,"Missing PDF content bytes or callback");
  if(size>EXR_MAX_TEXT) return exr_fail(error,EXR_LIMIT,"PDF content exceeds 64 MiB");
  arena=calloc(1,sizeof(*arena)); if(!arena) return exr_fail(error,EXR_MEMORY,"PDF operand arena allocation failed");
  arena->data=data; arena->size=size; arena->root=EXR_PDF_NONE; arena->control=control; p=(parser){arena,data,size,0};
  arena->decode_budget=decode_budget; arena->borrow_real_text=1;
  arena->content_numbers=owner!=NULL && inline_images;
  int partial=owner && inline_images && size && data==owner->partial_page;
  int closed_text=0,in_text=0,stream_pairs=0;
  status=exr_control_poll(control,EXR_STAGE_READ,0,size,&arena->error);
  while(status==EXR_OK && skip(&p) && p.at<p.size) {
    unsigned c=p.data[p.at]; parser probe=p;
    if(c=='/' || c=='(' || c=='<' || c=='[' || c=='+' || c=='-' || c=='.' || (c>='0' && c<='9') ||
       (c=='t' && word(&probe,"true")) || (c=='f' && word(&probe,"false")) || (c=='n' && word(&probe,"null"))) {
      uint32_t id;
      /* Stream long two-byte character tables in 100-pair batches.
         Keep the ordinary operand stack and total parse limits. */
      if(stream_pairs && count==200) {
        for(size_t j=0;j<count;j++) if(arena->values[operands[j]].kind!=EXR_PDF_STRING) {
          failed(arena,EXR_FORMAT,"Invalid streamed CMap pair"); break;
        }
        if(arena->error.code!=EXR_OK) break;
        status=operation(context,arena,"",operands,count,&arena->error);
        if(status!=EXR_OK) break;
        count=arena->value_count=arena->strings.size=arena->borrowed_real_bytes=0;
      }
      if(count==maximum_operands) { failed(arena,EXR_LIMIT,"PDF operand stack exceeds its limit"); break; }
      /* Page and form operands are direct and borrow the source text.
         Reuse the path probe's exact short-decimal arithmetic. Keep each
         token in the ordinary arena so spelling, budgets and callback
         positions match the general reader. A failed probe consumes nothing. */
      size_t first=p.at;
      double coordinate;
      exr_pdf_kind kind;
      if(PDF_SHORT_DECIMALS && arena->content_numbers &&
         ((c>='0' && c<='9') || c=='-' || c=='+' || c=='.') &&
         probe_coordinate(&p,&coordinate,&kind)) {
        if(++arena->work>EXR_PDF_PARSE_WORK) { failed(arena,EXR_LIMIT,"PDF parsing work budget exceeded"); break; }
        id=value_new(arena,kind);
        if(id==EXR_PDF_NONE) break;
        if(kind==EXR_PDF_REAL) {
          size_t bytes=p.at-first+2;
          if(!strings_room(arena,arena->strings.size+arena->borrowed_real_bytes,bytes)) break;
          arena->borrowed_real_bytes+=bytes;
          arena->values[id].first=(uint32_t)first;
          arena->values[id].u.number=coordinate;
        } else arena->values[id].u.integer=(int64_t)coordinate;
      } else if(cmap && c=='<' && size-p.at>=2 && p.data[p.at+1]=='<' && count==1 &&
         exr_pdf_name_is(arena,operands[0],"CIDSystemInfo")) {
        if(++arena->work>EXR_PDF_PARSE_WORK) { failed(arena,EXR_LIMIT,"PDF parsing work budget exceeded"); break; }
        id=parse_collection(&p,1,0,1);
      } else id=cmap ? parse_value(&p,0) : parse_token(&p,0);
      if(id==EXR_PDF_NONE) {
        /* A truncated final literal in a read-only Flate page cannot be
           shown. Close the last BT without emitting its unfinished text.
           Never recover a checksum error, a malformed prefix or an image. */
        if(partial && closed_text && in_text && c=='(' && !count && p.at==size &&
           arena->error.code==EXR_FORMAT && !strcmp(arena->error.message,"Unterminated PDF string")) {
          memset(&arena->error,0,sizeof(arena->error));
          status=operation(context,arena,"ET",operands,0,&arena->error);
          if(status!=EXR_OK && arena->error.code==EXR_OK) failed(arena,status,"PDF text recovery failed");
        }
        break;
      }
      operands[count++]=id;
    } else {
      char name[128]; size_t start=p.at,i;
      while(p.at<p.size && !delimiter(p.data[p.at])) {
        if(p.at-start==sizeof(name)-1) { failed(arena,EXR_LIMIT,"PDF content operator name exceeds 127 bytes"); break; }
        p.at++;
      }
      if(arena->error.code!=EXR_OK) break;
      if(p.at==start) { failed(arena,EXR_FORMAT,"Unexpected PDF content delimiter"); break; }
      /* Some OCR producers concatenate a device colour with BT at a
         /Contents boundary. Split only complete operator tokens with the
         expected arity. Strings, names and inline image data are untouched.
         Re-read BT normally so it gets its own operation and budget check. */
      if(owner && (p.at-start==3 || p.at-start==4) && !memcmp(p.data+p.at-2,"BT",2)) {
        if((p.at-start==3 && ((count==1 && (c=='g' || c=='G')) ||
                              (count==4 && (c=='k' || c=='K')))) ||
           (p.at-start==4 && count==3 && ((c=='r' && p.data[start+1]=='g') ||
                                           (c=='R' && p.data[start+1]=='G'))))
          p.at-=2;
      }
      memcpy(name,p.data+start,p.at-start); name[p.at-start]=0;
      if(++operations>1048576) { failed(arena,EXR_LIMIT,"PDF content operation budget exceeded"); break; }
      if(!arena->content_numbers)
        for(i=0;i<arena->value_count;i++) if(arena->values[i].kind==EXR_PDF_REF) { failed(arena,EXR_FORMAT,"Indirect reference in PDF content operands"); break; }
      if(arena->error.code!=EXR_OK) break;
      if(!strcmp(name,"BI")) {
        if(!inline_images || count) { failed(arena,EXR_FORMAT,"Unexpected PDF inline image"); break; }
        operands[0]=parse_inline(&p,owner,resources); if(operands[0]==EXR_PDF_NONE) break; count=1;
      }
      arena->content_position=p.at;
      stream_pairs=cmap && count==1 && !strcmp(name,"beginbfchar") &&
        arena->values[operands[0]].kind==EXR_PDF_INT && arena->values[operands[0]].u.integer>100;
      status=operation(context,arena,name,operands,count,&arena->error);
      if(arena->content_position!=p.at) {
        /* A validated, compiled stroke still costs one dispatch. */
        if(++operations>1048576) { failed(arena,EXR_LIMIT,"PDF content operation budget exceeded"); break; }
        p.at=arena->content_position;
      }
      if(partial) {
        if(!strcmp(name,"BT")) in_text=1;
        if(!strcmp(name,"ET")) { closed_text=1;in_text=0; }
      }
      if(status!=EXR_OK && arena->error.code==EXR_OK) failed(arena,status,"PDF content callback failed");
      if(status!=EXR_OK || arena->error.code!=EXR_OK) break;
      for(i=0;i<arena->stream_count;i++) free(arena->streams[i].decoded);
      arena->stream_count=0; arena->decoded_bytes=0;
      count=0; arena->value_count=0; arena->strings.size=0; arena->borrowed_real_bytes=0;
      if(!(operations&255)) status=exr_control_poll(control,EXR_STAGE_READ,p.at,size,&arena->error);
    }
  }
  if(arena->error.code==EXR_OK && count) failed(arena,EXR_FORMAT,"PDF content ends with operands but no operator");
  if(arena->error.code==EXR_OK) exr_control_poll(control,EXR_STAGE_READ,size,size,&arena->error);
  status=result(arena,error); exr_pdf_close(arena); return status;
}
exr_status exr_pdf_syntax_ops(const void *data,size_t size,exr_pdf_operator_fn operation,void *context,
                              size_t maximum_operands,const exr_control *control,exr_error *error) {
  return syntax_ops(data,size,operation,context,0,maximum_operands,NULL,EXR_PDF_NONE,0,NULL,control,error);
}
exr_status exr_pdf_cmap_ops(const void *data,size_t size,exr_pdf_operator_fn operation,void *context,
                            const exr_control *control,exr_error *error) {
  return syntax_ops(data,size,operation,context,1,1024,NULL,EXR_PDF_NONE,0,NULL,control,error);
}
exr_status exr_pdf_content_ops(const void *data,size_t size,exr_pdf_operator_fn operation,void *context,
                               const exr_control *control,exr_error *error) {
  return syntax_ops(data,size,operation,context,0,64,NULL,EXR_PDF_NONE,1,NULL,control,error);
}
exr_status exr_pdf_content_ops_resources(exr_pdf_file *owner,uint32_t resources,const void *data,size_t size,
  exr_pdf_operator_fn operation,void *context,size_t *decode_budget,const exr_control *control,exr_error *error) {
  return syntax_ops(data,size,operation,context,0,64,owner,resources,1,decode_budget,control,error);
}
