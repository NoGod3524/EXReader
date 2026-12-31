/* SPDX-License-Identifier: MIT */
#include "pdf_internal.h"
typedef struct { uint32_t first,last; unsigned bytes; size_t offset,length; } cmap_range;
struct exr_pdf_cmap {
  cmap_range *spaces,*mappings; size_t space_count,space_capacity,count,capacity;
  const uint32_t *reverse; /* Borrowed only while reading an Identity CIDFont. */
  int identity,bytewise;
  exr_pdf_cmap *base;
  const char *ordering;
  exr_pdf_ucs2_fn lookup;
  exr_buffer strings;
};
/* A stream chain has one parse budget. It owns its layers only after
   each one is validated, and never retains pointers into the lexer. */
typedef struct {
  exr_pdf_cmap *base;
  exr_pdf_ucs2_fn lookup;
  char inherited[128],name[128];
  int as_base,bad_name;
  size_t spaces,mappings,strings,operations;
} cmap_chain;
typedef struct {
  exr_pdf_cmap *map;
  cmap_chain *chain;
  unsigned block,begun,ended,type,simple,ordered,next,used;
  size_t expected;
} cmap_reader;
static int read_name(const exr_pdf_file *file,uint32_t id,char name[128]) {
  const exr_pdf_value *v=exr_pdf_value_at(file,id);
  size_t n;
  const unsigned char *p=exr_pdf_bytes(file,id,&n);
  if(!v || v->kind!=EXR_PDF_NAME || !p || !n || n>=128 || memchr(p,0,n)) return 0;
  if(*name && (strlen(name)!=n || memcmp(name,p,n))) return 0;
  memcpy(name,p,n); name[n]=0;
  return 1;
}
static const char *ucs2_ordering(const char *name) {
  if(!strcmp(name,"Adobe-GB1-UCS2")) return "GB1";
  if(!strcmp(name,"Adobe-Japan1-UCS2")) return "Japan1";
  if(!strcmp(name,"Adobe-CNS1-UCS2")) return "CNS1";
  if(!strcmp(name,"Adobe-Korea1-UCS2")) return "Korea1";
  return NULL;
}
static int compare_range(const void *a,const void *b) {
  const cmap_range *x=a,*y=b;
  if(x->bytes!=y->bytes) return x->bytes<y->bytes ? -1 : 1;
  return x->first<y->first ? -1 : x->first>y->first;
}
static const cmap_range *find_range(const cmap_range *ranges,size_t count,uint32_t code,unsigned bytes) {
  size_t low=0,high=count;
  while(low<high) {
    size_t middle=low+(high-low)/2;
    if(ranges[middle].bytes<bytes || (ranges[middle].bytes==bytes && ranges[middle].first<=code)) low=middle+1;
    else high=middle;
  }
  if(low && ranges[low-1].bytes==bytes && code<=ranges[low-1].last) return &ranges[low-1];
  return NULL;
}
/* GBK2K's two- and four-byte codespaces overlap as numeric prefixes,
   but have disjoint second bytes. Preserve the usual interval checks
   unless distinct byte ranges are required to resolve a prefix. */
static int disjoint_prefix(const cmap_range *a,const cmap_range *b) {
  int disjoint=0;
  for(unsigned i=1;i<=b->bytes;i++) {
    unsigned sb=8*(b->bytes-i),lo=(b->first>>sb)&255,hi=(b->last>>sb)&255;
    if(lo>hi) return 0;
    if(i<=a->bytes) {
      unsigned sa=8*(a->bytes-i),first=(a->first>>sa)&255,last=(a->last>>sa)&255;
      if(first>last) return 0;
      if(first>hi || last<lo) disjoint=1;
    }
  }
  return disjoint;
}
static int in_codespace(const exr_pdf_cmap *map,uint32_t first,uint32_t last,unsigned bytes) {
  const cmap_range *space=find_range(map->spaces,map->space_count,first,bytes);
  if(!space || last>space->last) return 0;
  if(map->bytewise) for(unsigned shift=0;shift<8*bytes;shift+=8) {
    unsigned a=first>>shift,b=last>>shift;
    /* When a bfrange crosses a more significant byte, its lower bytes
       must allow the full cycle, including the wrap from FF to 00. */
    if((a>>8)!=(b>>8)) { a=0; b=255; }
    if((a&255)<((space->first>>shift)&255) || (b&255)>((space->last>>shift)&255)) return 0;
  }
  return 1;
}
static int source(exr_pdf_file *arena,uint32_t id,uint32_t *code,unsigned *bytes) {
  const exr_pdf_value *v=exr_pdf_value_at(arena,id); size_t size,i; const unsigned char *data=exr_pdf_bytes(arena,id,&size);
  if(!v || v->kind!=EXR_PDF_STRING || !data || !size || size>4) return 0;
  *code=0; *bytes=(unsigned)size; for(i=0;i<size;i++) *code=(*code<<8)|data[i]; return 1;
}
int exr_pdf_cmap_utf16(const unsigned char *data,size_t size,char out[256],size_t *length) {
  size_t at=0,n=0;
  if(size%2 || size>128) return 0;
  while(at<size) {
    uint32_t cp=((uint32_t)data[at]<<8)|data[at+1]; at+=2;
    if(cp>=0xd800 && cp<=0xdbff) {
      uint32_t low;
      if(size-at<2) return 0;
      low=((uint32_t)data[at]<<8)|data[at+1]; at+=2;
      if(low<0xdc00 || low>0xdfff) return 0;
      cp=0x10000+((cp-0xd800)<<10)+low-0xdc00;
    } else if(cp>=0xdc00 && cp<=0xdfff) return 0;
    if(cp<0x80) out[n++]=(char)cp;
    else if(cp<0x800) { out[n++]=(char)(0xc0|(cp>>6)); out[n++]=(char)(0x80|(cp&63)); }
    else if(cp<0x10000) { out[n++]=(char)(0xe0|(cp>>12)); out[n++]=(char)(0x80|((cp>>6)&63)); out[n++]=(char)(0x80|(cp&63)); }
    else { out[n++]=(char)(0xf0|(cp>>18)); out[n++]=(char)(0x80|((cp>>12)&63)); out[n++]=(char)(0x80|((cp>>6)&63)); out[n++]=(char)(0x80|(cp&63)); }
  }
  out[n]=0; *length=n; return 1;
}
static int target_increment(const unsigned char *base,size_t size,uint32_t delta,unsigned char out[128]) {
  /* A single supplementary scalar must carry across the ten-bit
     payload of the low surrogate, not into its UTF-16 tag bits. */
  if(size==4 && base[0]>=0xd8 && base[0]<=0xdb && base[2]>=0xdc && base[2]<=0xdf) {
    unsigned payload=((unsigned)(base[0]&3)<<18)|((unsigned)base[1]<<10)|
                     ((unsigned)(base[2]&3)<<8)|base[3];
    if(delta>0xfffff-payload) return 0;
    payload+=delta;
    out[0]=(unsigned char)(0xd8|(payload>>18));out[1]=(unsigned char)(payload>>10);
    out[2]=(unsigned char)(0xdc|((payload>>8)&3));out[3]=(unsigned char)payload;
    return 1;
  }
  size_t i=size;
  if(size) memcpy(out,base,size);
  while(i && delta) { uint32_t value=out[--i]+(delta&255); out[i]=(unsigned char)value; delta=(delta>>8)+(value>>8); }
  return !delta;
}
static exr_status add_mapping(cmap_reader *reader,cmap_range range,exr_pdf_file *arena,uint32_t target,exr_error *error) {
  exr_pdf_cmap *map=reader->map;
  const exr_pdf_value *v=exr_pdf_value_at(arena,target); size_t size,n; const unsigned char *data=exr_pdf_bytes(arena,target,&size);
  char text[256]; unsigned char last[128],pair[4];
  /* An isolated surrogate carries no valid text. Recover it only when
     the embedded glyph independently identifies a supplementary scalar.
     Some exporters reorder the dangling low surrogates. */
  if(map->reverse && v && v->kind==EXR_PDF_STRING && data && size==2 && data[0]>=0xd8 && data[0]<=0xdf &&
     range.bytes==2 && range.first==range.last) {
    uint32_t cp=map->reverse[range.first];
    if(cp>=0x10000 && cp<=0x10ffff) {
      cp-=0x10000;
      pair[0]=(unsigned char)(0xd8+(cp>>18)); pair[1]=(unsigned char)(cp>>10);
      pair[2]=(unsigned char)(0xdc+((cp>>8)&3)); pair[3]=(unsigned char)cp;
      data=pair;size=4;
    }
  }
  /* Identity tables generated for the entire BMP can include unused
     256-code surrogate blocks. Retain their source intervals for overlap
     checks. apply_target still rejects any actual use of an invalid scalar. */
  int unused_block=map->identity && range.bytes==2 && range.first>=0xd800 &&
    range.last<=0xdfff && !(range.first&255) && range.last==range.first+255 &&
    data && size==2 && data[0]==(range.first>>8) && !data[1];
  if(!v || v->kind!=EXR_PDF_STRING || !data || (!unused_block &&
     (!exr_pdf_cmap_utf16(data,size,text,&n) ||
      !target_increment(data,size,range.last-range.first,last) || !exr_pdf_cmap_utf16(last,size,text,&n))))
    return exr_fail(error,EXR_FORMAT,"Invalid PDF ToUnicode UTF-16 target or range overflow");
  if(reader->chain->mappings==262144 || size>(size_t)32*1024*1024-reader->chain->strings)
    return exr_fail(error,EXR_LIMIT,"PDF ToUnicode mapping budget exceeded");
  reader->chain->mappings++; reader->chain->strings+=size;
  range.offset=map->strings.size; range.length=size;
  if(!exr_append(&map->strings,data,size) || !exr_grow((void **)&map->mappings,&map->capacity,map->count+1,sizeof(*map->mappings)))
    return exr_fail(error,EXR_MEMORY,"PDF ToUnicode mapping allocation failed");
  map->mappings[map->count++]=range; return EXR_OK;
}
/* A simple font can put its complete byte table in one block. The count
   must match the sole codespace, which starts at zero. */
static int byte_table(const cmap_reader *r,int64_t count) {
  const cmap_range *space=r->map->spaces;
  return r->simple && r->map->space_count==1 && space->bytes==1 && !space->first && (int64_t)space->last+1==count;
}
static exr_status cmap_operation(void *context,exr_pdf_file *arena,const char *name,const uint32_t *values,size_t count,exr_error *error) {
  cmap_reader *r=context; exr_pdf_cmap *map=r->map; unsigned block=0; size_t i;
  if(++r->chain->operations>1048576) return exr_fail(error,EXR_LIMIT,"PDF ToUnicode operation budget exceeded");
  if(!strcmp(name,"usecmap")) {
    if(!r->begun || r->ended || r->block || r->used || map->count || map->space_count || count!=1 ||
       (r->chain->base && !*r->chain->inherited) || !read_name(arena,values[0],r->chain->inherited))
      goto invalid;
    r->used=1; return EXR_OK;
  }
  if(!strcmp(name,"begincmap")) { if(count || r->begun) goto invalid; r->begun=1; return EXR_OK; }
  if(!strcmp(name,"endcmap")) { if(count || !r->begun || r->ended || r->block) goto invalid; r->ended=1; return EXR_OK; }
  if(!strcmp(name,"begincodespacerange")) block=1;
  else if(!strcmp(name,"beginbfchar")) block=2;
  else if(!strcmp(name,"beginbfrange")) block=3;
  if(block) {
    const exr_pdf_value *v=count==1 ? exr_pdf_value_at(arena,values[0]) : NULL;
    if(!r->begun || r->ended || r->block || !v || v->kind!=EXR_PDF_INT || v->u.integer<0) goto invalid;
    if(v->u.integer>100 && !(block==2 && ((map->identity && v->u.integer<=65536) ||
       byte_table(r,v->u.integer)))) goto invalid;
    /* The seven-bit table keeps the ordinary pair rules. Any other long
       table lists every code once, in order, and occurs once per CMap. */
    r->ordered=r->simple && v->u.integer>100 && v->u.integer!=128;
    r->block=block; r->expected=(size_t)v->u.integer; return EXR_OK;
  }
  if(!strcmp(name,"endcodespacerange")) block=1;
  else if(!strcmp(name,"endbfchar") || !*name) block=2;
  else if(!strcmp(name,"endbfrange")) block=3;
  if(block) {
    size_t stride=block==3 ? 3 : 2;
    if(block!=r->block) goto invalid;
    if(!*name) {
      if(count!=200 || r->expected<=100) goto invalid;
      r->expected-=100;
    } else if(count!=r->expected*stride) {
      /* A few simple-font writers append an uncounted padded space pair.
         Keep both operands subject to normal range and conflict checks. */
      if(!r->simple || block!=2 || !r->expected || r->expected>=100 ||
         count!=2*r->expected+2 || map->space_count!=1 || map->spaces[0].bytes!=2 ||
         map->spaces[0].first || map->spaces[0].last!=65535) goto invalid;
      for(i=count-2;i<count;i++) {
        uint32_t code; unsigned width;
        if(!source(arena,values[i],&code,&width) || width!=2 || code!=32) goto invalid;
      }
    }
    for(i=0;i<count;i+=stride) {
      cmap_range range={0}; unsigned bytes; exr_status status;
      if(!source(arena,values[i],&range.first,&range.bytes)) goto invalid;
      range.last=range.first;
      if(r->ordered && (range.bytes!=1 || range.first!=r->next++)) goto invalid;
      if(block!=2 && (!source(arena,values[i+1],&range.last,&bytes) || bytes!=range.bytes || range.first>range.last)) goto invalid;
      if(block==1) {
        if(r->chain->spaces++==256) return exr_fail(error,EXR_LIMIT,"PDF ToUnicode codespace budget exceeded");
        if(!exr_grow((void **)&map->spaces,&map->space_capacity,map->space_count+1,sizeof(*map->spaces))) return exr_fail(error,EXR_MEMORY,"PDF codespace allocation failed");
        map->spaces[map->space_count++]=range;
      } else {
        uint32_t target=values[i+(block==3 ? 2 : 1)]; const exr_pdf_value *v=exr_pdf_value_at(arena,target);
        if(block==3 && v && v->kind==EXR_PDF_ARRAY) {
          uint32_t at=v->first; uint64_t code=range.first;
          while(at!=EXR_PDF_NONE) {
            uint32_t next=exr_pdf_value_at(arena,at)->next; cmap_range single=range;
            if(code>range.last) goto invalid;
            single.first=single.last=(uint32_t)code++;
            status=add_mapping(r,single,arena,at,error); if(status!=EXR_OK) return status;
            at=next;
          }
          if(code!=(uint64_t)range.last+1) goto invalid;
        } else { status=add_mapping(r,range,arena,target,error); if(status!=EXR_OK) return status; }
      }
    }
    if(*name) r->block=0;
    return EXR_OK;
  }
  if(r->block) goto invalid;
  if(!strcmp(name,"def") && count && exr_pdf_value_at(arena,values[0])->kind==EXR_PDF_NAME) {
    size_t n; const unsigned char *key=exr_pdf_bytes(arena,values[0],&n);
    if(n==8 && !memcmp(key,"CMapName",8) && (count!=2 || !read_name(arena,values[1],r->chain->name)))
      r->chain->bad_name=1;
    if(n==8 && !memcmp(key,"CMapType",8)) {
      const exr_pdf_value *v=count==2 ? exr_pdf_value_at(arena,values[1]) : NULL;
      if(!v || v->kind!=EXR_PDF_INT || v->u.integer!=2) goto invalid;
      r->type=2;
    }
  }
  if(strstr(name,"cidchar") || strstr(name,"cidrange") || strstr(name,"notdef")) goto invalid;
  return EXR_OK;
invalid:
  return exr_fail(error,EXR_FORMAT,"Invalid PDF ToUnicode CMap block or operands");
}
void exr_pdf_cmap_free(exr_pdf_cmap *map) {
  while(map) {
    exr_pdf_cmap *base=map->base;
    free(map->spaces); free(map->mappings); free(map->strings.data); free(map);
    map=base;
  }
}
size_t exr_pdf_cmap_memory(const exr_pdf_cmap *map) {
  size_t bytes=0;
  for(;map;map=map->base)
    bytes+=sizeof(*map)+(map->space_capacity+map->capacity)*sizeof(cmap_range)+map->strings.capacity;
  return bytes;
}
static int placeholder(const exr_pdf_cmap *map,const cmap_range *range) {
  if(range->length!=2) return 0;
  const unsigned char *s=(const unsigned char *)map->strings.data+range->offset;
  if(s[0]==0xff && s[1]==0xfd) return 2;
  return s[0]>=0xe0 && s[0]<=0xf8;
}
static exr_status parse_map(const void *data,size_t size,unsigned code_bytes,int fixed,const uint32_t *reverse,
                            cmap_chain *chain,const exr_control *control,exr_pdf_cmap **out,exr_error *error) {
  cmap_reader r={0}; exr_pdf_cmap *map; size_t i,j; exr_status status;
  cmap_chain single={0};
  if(!chain) chain=&single;
  r.chain=chain;
  if(!out) return exr_fail(error,EXR_ARGUMENT,"Missing PDF ToUnicode CMap output");
  *out=NULL; map=calloc(1,sizeof(*map)); if(!map) return exr_fail(error,EXR_MEMORY,"PDF CMap allocation failed");
  map->identity=fixed && code_bytes==2;
  r.simple=fixed && code_bytes==1;
  map->reverse=reverse;
  r.map=map; status=exr_pdf_cmap_ops(data,size,cmap_operation,&r,control,error);
  map->reverse=NULL;
  if(status!=EXR_OK) goto done;
  if(!r.begun || !r.ended || r.block) goto invalid;
  if(chain->bad_name && (chain->as_base || chain->base || *chain->inherited)) goto invalid;
  if(*chain->inherited && !strcmp(chain->name,chain->inherited)) goto invalid;
  if(!chain->base && *chain->inherited) {
    map->ordering=ucs2_ordering(chain->inherited);
    if(!map->ordering || !chain->lookup || code_bytes!=2) goto invalid;
    map->lookup=chain->lookup;
  }
  if(!map->space_count && (chain->base || map->ordering)) {
    size_t n=chain->base ? chain->base->space_count : 1;
    if(n>256-chain->spaces) { status=exr_fail(error,EXR_LIMIT,"PDF ToUnicode codespace budget exceeded"); goto done; }
    chain->spaces+=n;
    map->spaces=malloc(n*sizeof(cmap_range));
    if(!map->spaces) { status=exr_fail(error,EXR_MEMORY,"PDF codespace allocation failed"); goto done; }
    map->space_count=map->space_capacity=n;
    if(chain->base) memcpy(map->spaces,chain->base->spaces,n*sizeof(cmap_range));
    else map->spaces[0]=(cmap_range){0,65535,2,0,0};
  }
  if(!map->space_count) goto invalid;
  /* Some CAD writers partition numeric values at 256 regardless of the
     font's actual byte width. Accept only the full partition, with uniform
     source widths independently confirmed by a simple or Identity font.
     Never reinterpret individual mappings or guess a variable-width code. */
  if(fixed && map->space_count==2 && map->count) {
    const cmap_range *lo=&map->spaces[0],*hi=&map->spaces[1];
    if(lo->bytes==2) { lo=&map->spaces[1]; hi=&map->spaces[0]; }
    if(lo->bytes==1 && lo->first==0 && lo->last==255 &&
       hi->bytes==2 && hi->first==256 && hi->last==65535) {
      for(i=0;i<map->count;i++) if(map->mappings[i].bytes!=code_bytes) goto invalid;
      map->spaces[0]=(cmap_range){0,code_bytes==1 ? 255u : 65535u,code_bytes,0,0};
      map->space_count=1;
    }
  }
  /* A font's ToUnicode entry establishes the mapping type when a producer
     omits CMapType. Explicit wrong types are rejected in cmap_operation.
     Require a nonempty mapping with a matching font codespace. */
  if(!r.type && !chain->base && !map->ordering && (!code_bytes || !map->count || map->space_count!=1 ||
                 map->spaces[0].bytes!=code_bytes)) goto invalid;
  /* Adobe simple-font ToUnicode streams sometimes declare the full two-byte
     codespace while spelling their byte codes with one or two hex bytes.
     Only the font's known single-byte encoding makes this unambiguous. */
  if(code_bytes==1 && map->space_count==1 && map->spaces[0].bytes==2 &&
     map->spaces[0].first==0 && map->spaces[0].last==65535) {
    for(i=0;i<map->count;i++) {
      if(map->mappings[i].bytes>2 || map->mappings[i].last>255) goto invalid;
      map->mappings[i].bytes=1;
    }
    map->spaces[0].bytes=1; map->spaces[0].last=255;
  }
  qsort(map->spaces,map->space_count,sizeof(*map->spaces),compare_range);
  if(map->count) qsort(map->mappings,map->count,sizeof(*map->mappings),compare_range);
  for(i=0;i<map->space_count;i++) for(j=0;j<i;j++) {
    const cmap_range *a=&map->spaces[j],*b=&map->spaces[i]; unsigned shift=8*(b->bytes-a->bytes);
    if(a->last>=(b->first>>shift) && a->first<=(b->last>>shift)) {
      if(!shift || !disjoint_prefix(a,b)) goto invalid;
      map->bytewise=1;
    }
  }
  if(!map->bytewise) {
    size_t merged=0;
    for(i=0;i<map->space_count;i++) {
      if(merged && map->spaces[merged-1].bytes==map->spaces[i].bytes && (uint64_t)map->spaces[merged-1].last+1==map->spaces[i].first)
        map->spaces[merged-1].last=map->spaces[i].last;
      else map->spaces[merged++]=map->spaces[i];
    }
    map->space_count=merged;
  }
  /* An inherited map can omit or repeat the parent codespace. Never
     reinterpret an inherited key under a conflicting byte width. */
  if(chain->base) {
    if(map->space_count!=chain->base->space_count) goto invalid;
    for(i=0;i<map->space_count;i++) {
      const cmap_range *a=map->spaces+i,*b=chain->base->spaces+i;
      if(a->first!=b->first || a->last!=b->last || a->bytes!=b->bytes) goto invalid;
    }
  }
  if(map->ordering && (map->space_count!=1 || map->spaces[0].bytes!=2 ||
     map->spaces[0].first || map->spaces[0].last!=65535)) goto invalid;
  size_t kept=0;
  for(i=0;i<map->count;i++) {
    const cmap_range *range=&map->mappings[i];
    if(!(i&1023)) { status=exr_control_poll(control,EXR_STAGE_READ,i,map->count,error); if(status!=EXR_OK) goto done; }
    if(kept && range->bytes==map->mappings[kept-1].bytes && range->first<=map->mappings[kept-1].last) {
      cmap_range *prev=&map->mappings[kept-1];
      /* Some simple fonts list a placeholder and its actual target.
         Keep real conflicts, overlapping ranges and standalone maps strict. */
      if(code_bytes!=1 || range->bytes!=1 || prev->first!=range->first ||
         prev->last!=range->first || range->last!=range->first) goto invalid;
      if(r.simple && range->length && prev->length==range->length) {
        const char *lhs=map->strings.data+prev->offset,*rhs=map->strings.data+range->offset;
        if(!memcmp(lhs,rhs,range->length)) continue;
        /* Some simple-font writers fill unused slots with NUL or the
           noncharacter U+FFFF before appending an explicit space. */
        if(range->length==2) {
          int left_empty=!memcmp(lhs,"\0\0",2) || !memcmp(lhs,"\xff\xff",2);
          int right_empty=!memcmp(rhs,"\0\0",2) || !memcmp(rhs,"\xff\xff",2);
          if(left_empty && !memcmp(rhs,"\0 ",2)) { *prev=*range; continue; }
          if(right_empty && !memcmp(lhs,"\0 ",2)) continue;
          if(!memcmp(lhs,"\xff\xff",2) && !memcmp(rhs,"\xff\xfd",2)) { *prev=*range; continue; }
          if(!memcmp(rhs,"\xff\xff",2) && !memcmp(lhs,"\xff\xfd",2)) continue;
        }
      }
      int a=placeholder(map,prev),b=placeholder(map,range);
      if(a==b) goto invalid;
      if(a>b) *prev=*range;
      continue;
    }
    if(!in_codespace(map,range->first,range->last,range->bytes)) goto invalid;
    map->mappings[kept++]=*range;
  }
  map->count=kept;
  map->base=chain->base;
  *out=map; return EXR_OK;
invalid:
  status=exr_fail(error,EXR_FORMAT,"Missing, overlapping or ambiguous PDF ToUnicode codespaces/mappings");
done:
  exr_pdf_cmap_free(map); return status;
}
/* Resolve the dictionary links first. IDs refer to terminal objects,
   so aliases cannot hide cycles. No recursion or shared parent ownership. */
exr_status exr_pdf_cmap_parse_stream(exr_pdf_file *file,uint32_t stream,unsigned width,int fixed,
  exr_pdf_ucs2_fn lookup,const exr_control *control,exr_pdf_cmap **out,exr_error *error) {
  uint32_t ids[8];
  size_t depth=0,total=0;
  cmap_chain chain={0};
  exr_status status;
  if(!file || !out) return exr_fail(error,EXR_ARGUMENT,"Missing PDF ToUnicode stream input/output");
  *out=NULL;
  chain.lookup=lookup;
  for(;;) {
    uint32_t id;
    status=exr_control_cancel(control,error);
    if(status!=EXR_OK) return status;
    status=exr_pdf_resolve(file,stream,&id,error);
    if(status!=EXR_OK) return status;
    const exr_pdf_value *v=exr_pdf_value_at(file,id);
    if(depth && v && v->kind==EXR_PDF_NAME) {
      if(!read_name(file,id,chain.inherited)) goto invalid;
      break;
    }
    if(!v || v->kind!=EXR_PDF_STREAM) goto invalid;
    for(size_t i=0;i<depth;i++) if(id==ids[i])
      return exr_fail(error,EXR_FORMAT,"Cyclic PDF ToUnicode UseCMap");
    if(depth==sizeof(ids)/sizeof(*ids)) return exr_fail(error,EXR_LIMIT,"PDF ToUnicode inheritance depth exceeded");
    ids[depth++]=id;
    stream=exr_pdf_get(file,id,"UseCMap");
    if(stream==EXR_PDF_NONE) break;
  }
  while(depth) {
    uint32_t id=ids[--depth],name=exr_pdf_get(file,id,"CMapName");
    const unsigned char *data;
    size_t size;
    exr_pdf_cmap *layer=NULL;
    chain.name[0]=0;
    chain.as_base=depth!=0;
    chain.bad_name=0;
    if(name!=EXR_PDF_NONE && (depth || chain.base || *chain.inherited)) {
      status=exr_pdf_resolve(file,name,&name,error);
      if(status!=EXR_OK) goto done;
      if(!read_name(file,name,chain.name)) goto invalid;
    }
    status=exr_control_cancel(control,error);
    if(status!=EXR_OK) goto done;
    status=exr_pdf_stream_data_retained(file,id,&data,&size,error);
    if(status!=EXR_OK) goto done;
    if(size>EXR_MAX_TEXT-total) { status=exr_fail(error,EXR_LIMIT,"PDF ToUnicode source budget exceeded"); goto done; }
    total+=size;
    status=parse_map(data,size,width,fixed,NULL,&chain,control,&layer,error);
    if(status!=EXR_OK) goto done;
    chain.base=layer;
    memcpy(chain.inherited,chain.name,strlen(chain.name)+1);
  }
  *out=chain.base;
  return EXR_OK;
invalid:
  status=exr_fail(error,EXR_FORMAT,"Invalid PDF ToUnicode base CMap or name");
done:
  exr_pdf_cmap_free(chain.base);
  return status;
}
exr_status exr_pdf_cmap_parse_identity(const void *data,size_t size,const uint32_t *reverse,const exr_control *control,exr_pdf_cmap **out,exr_error *error) {
  return parse_map(data,size,2,1,reverse,NULL,control,out,error);
}
exr_status exr_pdf_cmap_parse_fixed(const void *data,size_t size,unsigned width,const exr_control *control,exr_pdf_cmap **out,exr_error *error) {
  return parse_map(data,size,width,width==1 || width==2,NULL,NULL,control,out,error);
}
int exr_pdf_cmap_simple_gap(const exr_pdf_cmap *map,unsigned code) {
  return (map->count || map->base) && map->spaces[0].bytes==1 && !find_range(map->spaces,map->space_count,code,1);
}
exr_status exr_pdf_cmap_parse_width(const void *data,size_t size,unsigned code_bytes,const exr_control *control,exr_pdf_cmap **out,exr_error *error) {
  return parse_map(data,size,code_bytes,0,NULL,NULL,control,out,error);
}
exr_status exr_pdf_cmap_parse(const void *data,size_t size,const exr_control *control,exr_pdf_cmap **out,exr_error *error) {
  return exr_pdf_cmap_parse_width(data,size,0,control,out,error);
}
static exr_status apply_target(const exr_pdf_cmap *map,exr_pdf_mapping *text,int *mapped,exr_error *error) {
  const cmap_range *range=NULL;
  unsigned char target[128];
  /* An explicit empty target and U+FFFD are both successful mappings. */
  for(;map;map=map->base) {
    range=find_range(map->mappings,map->count,text->code,text->code_bytes);
    if(range) break;
    if(map->ordering && text->code_bytes==2) {
      int found=map->lookup(map->ordering,text->code,text);
      if(found<0) return exr_fail(error,EXR_MEMORY,"Cannot unpack CMap tables");
      if(mapped) *mapped=found;
      return EXR_OK;
    }
  }
  if(mapped) *mapped=range!=NULL;
  if(range) {
    const unsigned char *base=range->length ? (const unsigned char *)map->strings.data+range->offset : NULL;
    if(!target_increment(base,range->length,text->code-range->first,target) ||
       !exr_pdf_cmap_utf16(target,range->length,text->utf8,&text->size))
      return exr_fail(error,EXR_FORMAT,"PDF ToUnicode range produces invalid UTF-16");
  }
  return EXR_OK;
}
exr_status exr_pdf_cmap_apply(const exr_pdf_cmap *map,exr_pdf_mapping *text,int *mapped,exr_error *error) {
  /* The Identity encoding has already selected the CID. A partial
     ToUnicode table cannot change glyph selection for an omitted CID. */
  if(map->identity && map->count && text->code_bytes==2 && map->space_count==1 &&
     map->spaces[0].bytes==2 && text->code<=65535)
    return apply_target(map,text,mapped,error);
  if(!in_codespace(map,text->code,text->code,text->code_bytes))
    return exr_fail(error,EXR_FORMAT,"PDF character code is outside ToUnicode codespaces");
  return apply_target(map,text,mapped,error);
}
exr_status exr_pdf_cmap_next(const exr_pdf_cmap *map,const unsigned char *data,size_t size,size_t *at,exr_pdf_mapping *out,exr_error *error) {
  uint32_t code=0; unsigned bytes; exr_status status;
  if(out) memset(out,0,sizeof(*out));
  if(!map || !data || !at || *at>=size || !out) return exr_fail(error,EXR_ARGUMENT,"Missing PDF CMap character input/output");
  for(bytes=1;bytes<=4 && bytes<=size-*at;bytes++) {
    code=(code<<8)|data[*at+bytes-1];
    if(in_codespace(map,code,code,bytes)) break;
  }
  if(bytes>4 || bytes>size-*at) return exr_fail(error,EXR_FORMAT,"PDF character code is outside ToUnicode codespaces");
  out->code=code; out->code_bytes=bytes;
  memcpy(out->utf8,"\xef\xbf\xbd",4); out->size=3;
  status=apply_target(map,out,NULL,error);
  if(status!=EXR_OK) { memset(out,0,sizeof(*out)); return status; }
  *at+=bytes;
  if(error) memset(error,0,sizeof(*error));
  return EXR_OK;
}
