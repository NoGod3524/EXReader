/* SPDX-License-Identifier: MIT */
#include "pdf_face_internal.h"
#include FT_ADVANCES_H
#include FT_OUTLINE_H
#include FT_SYNTHESIS_H
#include FT_TRUETYPE_TABLES_H
#include "pdf_symbol_glyphs.h"
#include "pdf_glyph_grid.h"
#if defined(__SSE2__) || defined(_M_X64)
#include <emmintrin.h>
#endif
typedef struct { uint32_t cid,glyph; } cid_entry;
struct exr_pdf_face { FT_Face face; FT_Library library; const void *bytes; size_t size; unsigned index;
  exr_pdf_font_kind kind; unsigned flags,composite,dingbats,encoding,standard,synthetic;
  unsigned substitute,rejected,vertical,first_char,width_count,symbols;
  double cap_scale,host_cap,x_height,target_height,figure_scale,figure_width;
  uint32_t dictionary;
  cid_entry *cids; size_t count;
  uint32_t mask_ids[256]; };
static int compare_cid(const void *a,const void *b) {
  const cid_entry *x=a,*y=b; return x->cid<y->cid ? -1 : x->cid>y->cid ? 1 : x->glyph<y->glyph ? -1 : x->glyph>y->glyph;
}
/* A proportional sans substitute has a taller lowercase and much less
   side bearing around figures than the core serif and fixed-pitch faces.
   Only derive corrections from usable design metrics of a substitute. */
static void substitute_metrics(exr_pdf_face *face,const exr_pdf_font_info *info,const TT_OS2 *os2) {
  const char *name=info->base_name;
  double em=face->face->units_per_EM;
  unsigned style=exr_pdf_font_style(info);
  if(!name || face->composite || face->rejected || !os2 || os2->version<2 || os2->version==0xffff) return;
  double cap=os2->sCapHeight/em,x=os2->sxHeight/em;
  if(cap<.55 || cap>.85 || FT_IS_FIXED_WIDTH(face->face)) return;
  if(face->standard && !strncmp(name,"Courier",7) && x>=.3 && x+.08<=cap) {
    /* Courier's lining figures generally reach above its 562-unit
       capitals. The oblique styles have a wider ink box in the same cell. */
    face->host_cap=cap;
    face->x_height=x;
    face->target_height=style&EXR_GLYPH_BOLD ? .439 : .426;
    face->figure_scale=(style==EXR_GLYPH_ITALIC ? .562 : .607)/cap;
    face->figure_width=(style&EXR_GLYPH_BOLD ? 440 : 410)+(style&EXR_GLYPH_ITALIC ? 40 : 0);
    return;
  }
  if(strlen(name)>7 && name[6]=='+') name+=7;
  if((os2->sFamilyClass>>8)!=8 && !(os2->panose[0]==2 && os2->panose[1]>=11)) return;
  if(((face->standard && !strncmp(name,"Times-",6)) || !strncmp(name,"TimesNewRoman",13) ||
      !strncmp(name,"Times New Roman",15)) && x>=.48 && x+.08<=cap) {
    face->host_cap=cap;
    face->x_height=x;
    face->target_height=style&EXR_GLYPH_BOLD ? .461 : style&EXR_GLYPH_ITALIC ? .441 : .45;
  }
}
void exr_pdf_face_close(exr_pdf_face *face) {
  if(face) { if(face->face) FT_Done_Face(face->face); free(face->cids); free(face); }
}
size_t exr_pdf_face_memory(const exr_pdf_face *face) { return face ? sizeof(*face)+face->count*sizeof(*face->cids) : 0; }
int exr_pdf_face_matches(const exr_pdf_face *face,const exr_pdf_font *font,const exr_font_input *fallback) {
  const exr_pdf_font_info *info=exr_pdf_font_description(font);
  if(!face || !info || !face->face) return 0;
  if(info->program) return !face->substitute && face->bytes==info->program && face->size==info->program_size && face->index==info->program_index;
  return face->substitute && fallback && face->bytes==fallback->data && face->size==fallback->size && face->index==fallback->face_index;
}
#include FT_MODULE_H
#include FT_SIZES_H
/* Retain only small embedded, non-composite Type 1 programs. Each
   live painter still opens an independent resource wrapper. A cache
   miss has no impact on the normal per-page library. */
enum { BOOK_FACE_SLOTS=32, PROGRAM_LIMIT=64*1024, BOOK_FACE_LIMIT=2*1024*1024 };
typedef struct {
  FT_Face face;
  FT_CharMap original;
  unsigned char *program;
  size_t size;
  uint32_t dictionary;
  unsigned index,busy,fresh;
  uint64_t used;
} book_face_slot;
typedef struct {
  struct FT_MemoryRec_ memory;
  FT_Library library;
  size_t used;
  uint64_t clock;
  book_face_slot slots[BOOK_FACE_SLOTS];
} book_faces;
typedef union {
  size_t bytes;
#ifdef _MSC_VER
  /* MSVC C has no max_align_t. Keep the payload on a malloc alignment boundary. */
  unsigned char padding[16];
#else
  max_align_t align;
#endif
} allocation_header;
static void *book_allocate(FT_Memory memory,long bytes) {
  book_faces *book=memory->user;
  if(bytes<=0 || (size_t)bytes>SIZE_MAX-sizeof(allocation_header)) return NULL;
  size_t n=sizeof(allocation_header)+(size_t)bytes;
  if(n>SIZE_MAX-book->used) return NULL;
  allocation_header *p=malloc(n);
  if(!p) return NULL;
  p->bytes=n;book->used+=n;
  return p+1;
}
static void book_free(FT_Memory memory,void *address) {
  if(!address) return;
  book_faces *book=memory->user;
  allocation_header *p=(allocation_header *)address-1;
  book->used-=p->bytes;free(p);
}
static void *book_resize(FT_Memory memory,long previous,long bytes,void *address) {
  (void)previous;
  if(!address) return book_allocate(memory,bytes);
  if(bytes<=0) { book_free(memory,address);return NULL; }
  if((size_t)bytes>SIZE_MAX-sizeof(allocation_header)) return NULL;
  book_faces *book=memory->user;
  allocation_header *p=(allocation_header *)address-1;
  size_t n=sizeof(allocation_header)+(size_t)bytes,old=p->bytes;
  if(n>SIZE_MAX-(book->used-old)) return NULL;
  p=realloc(p,n);
  if(!p) return NULL;
  p->bytes=n;book->used=book->used-old+n;
  return p+1;
}
static void book_discard(book_faces *book,book_face_slot *entry) {
  if(entry->face) FT_Done_Face(entry->face);
  book->used-=entry->size;free(entry->program);
  *entry=(book_face_slot){0};
}
void exr_pdf_book_faces_free(void *opaque) {
  book_faces *book=opaque;
  if(!book) return;
  for(unsigned i=0;i<BOOK_FACE_SLOTS;i++) book_discard(book,book->slots+i);
  if(book->library) FT_Done_Library(book->library);
  free(book);
}
static book_faces *book_create(void) {
  book_faces *book=calloc(1,sizeof(*book));
  if(!book) return NULL;
  book->used=sizeof(*book);
  book->memory=(struct FT_MemoryRec_){book,book_allocate,book_free,book_resize};
  if(FT_New_Library(&book->memory,&book->library)) { free(book);return NULL; }
  FT_Add_Default_Modules(book->library);
  FT_Set_Default_Properties(book->library);
  /* Adding the default modules has no status return. A partial library
     cannot safely stand in for the normal per-page one. */
  if(!FT_Get_Module(book->library,"psaux") || !FT_Get_Module(book->library,"psnames") ||
     !FT_Get_Module(book->library,"sfnt") || !FT_Get_Module(book->library,"truetype") ||
     !FT_Get_Module(book->library,"type1") || !FT_Get_Module(book->library,"cff") ||
     !FT_Get_Module(book->library,"pshinter") || !FT_Get_Module(book->library,"smooth")) {
    exr_pdf_book_faces_free(book);return NULL;
  }
  return book;
}
static int book_reset(book_face_slot *entry) {
  FT_Face ft=entry->face;
  if(ft->charmap!=entry->original && (!entry->original || FT_Set_Charmap(ft,entry->original))) return 0;
  FT_Set_Transform(ft,NULL,NULL);
  /* Start each checkout with a fresh size, including private hint state. */
  FT_Size old=ft->size,next=NULL;
  if(!old || FT_New_Size(ft,&next)) return 0;
  if(FT_Activate_Size(next)) { FT_Done_Size(next);return 0; }
  return FT_Done_Size(old)==0;
}
/* Never evict a checkout until every page-local reference is closed.
   The file owns both the library and a private copy of each program. */
static FT_Face book_lookup(book_faces *book,const exr_pdf_font_info *info) {
  book_face_slot *target=NULL;
  for(unsigned j=0;j<BOOK_FACE_SLOTS;j++) {
    book_face_slot *s=book->slots+j;
    if(s->busy) continue;
    if(!s->face) { if(!target || target->face) target=s;continue; }
    if(s->dictionary==info->dictionary && s->index==info->program_index &&
       s->size==info->program_size && !memcmp(s->program,info->program,s->size)) {
      if(!s->fresh && !book_reset(s)) { book_discard(book,s);return NULL; }
      if(FT_Reference_Face(s->face)) return NULL;
      s->fresh=0;s->used=++book->clock;s->busy=1;return s->face;
    }
    if(!target || s->used<target->used) target=s;
  }
  if(!target || book->used>BOOK_FACE_LIMIT-info->program_size) return NULL;
  unsigned char *program=malloc(info->program_size);
  if(!program) return NULL;
  memcpy(program,info->program,info->program_size);
  FT_Face ft=NULL;
  if(FT_New_Memory_Face(book->library,program,(FT_Long)info->program_size,
                        (FT_Long)info->program_index,&ft)) { free(program);return NULL; }
  if(!exr_pdf_scalable_face(ft) || FT_HAS_MULTIPLE_MASTERS(ft) ||
     book->used>SIZE_MAX-info->program_size || FT_Reference_Face(ft)) {
    FT_Done_Face(ft);free(program);return NULL;
  }
  book_discard(book,target);
  *target=(book_face_slot){ft,ft->charmap,program,info->program_size,info->dictionary,info->program_index,1,0,++book->clock};
  book->used+=target->size;
  return ft;
}
void *exr_pdf_book_face_prepare(void **storage,const exr_pdf_font_info *info,unsigned *slot) {
  if(!storage || !info || !info->program || !info->program_size ||
     info->kind!=EXR_PDF_TYPE1 || info->composite ||
     info->program_size>PROGRAM_LIMIT || info->program_index>INT_MAX) return NULL;
  book_faces *book=*storage;
  if(!book) *storage=book=book_create();
  if(!book) return NULL;
  book_face_slot *target=NULL;
  for(unsigned j=0;j<BOOK_FACE_SLOTS;j++) {
    book_face_slot *s=book->slots+j;
    if(s->busy) continue;
    if(!s->face) { if(!target || target->face) target=s;continue; }
    if(s->dictionary==info->dictionary && s->index==info->program_index &&
       s->size==info->program_size && !memcmp(s->program,info->program,s->size)) {
      s->used=++book->clock;
      if(slot) *slot=j;
      return s->face;
    }
    if(!target || s->used<target->used) target=s;
  }
  if(!target || book->used>BOOK_FACE_LIMIT-info->program_size) return NULL;
  unsigned char *program=malloc(info->program_size);
  if(!program) return NULL;
  memcpy(program,info->program,info->program_size);
  FT_Face ft=NULL;
  if(FT_New_Memory_Face(book->library,program,(FT_Long)info->program_size,
                        (FT_Long)info->program_index,&ft)) { free(program);return NULL; }
  if(ft->num_faces!=1 || !exr_pdf_scalable_face(ft) || FT_HAS_MULTIPLE_MASTERS(ft) ||
     book->used>SIZE_MAX-info->program_size) {
    FT_Done_Face(ft);free(program);return NULL;
  }
  book_discard(book,target);
  *target=(book_face_slot){ft,ft->charmap,program,info->program_size,info->dictionary,info->program_index,0,1,++book->clock};
  book->used+=target->size;
  if(slot) *slot=(unsigned)(target-book->slots);
  return ft;
}
void exr_pdf_book_face_finish(void **storage,unsigned slot) {
  if(!storage || !*storage || slot>=BOOK_FACE_SLOTS) return;
  book_faces *book=*storage;
  book_face_slot *s=book->slots+slot;
  if(!s->face || s->busy) return;
  if(s->face->charmap!=s->original && (!s->original || FT_Set_Charmap(s->face,s->original)))
    book_discard(book,s);
}
void exr_pdf_end_book_faces(void **slot) {
  if(!slot || !*slot) return;
  book_faces *book=*slot;
  /* Includes glyph storage and driver allocations, not just source bytes.
     Do not constrain a running render with a retention limit. */
  for(unsigned i=0;i<BOOK_FACE_SLOTS;i++) book->slots[i].busy=0;
  while(book->used>BOOK_FACE_LIMIT-PROGRAM_LIMIT) {
    book_face_slot *victim=NULL;
    for(unsigned i=0;i<BOOK_FACE_SLOTS;i++) {
      book_face_slot *s=book->slots+i;
      if(s->face && (!victim || s->used<victim->used)) victim=s;
    }
    if(!victim) break;
    book_discard(book,victim);
  }
  if(book->used>BOOK_FACE_LIMIT) { exr_pdf_book_faces_free(book);*slot=NULL; }
}
static exr_status face_open_impl(FT_Library library,FT_Library *lazy_library,const exr_pdf_font *font,const exr_font_input *fallback,
                                 const exr_pdf_face *shared,exr_pdf_face **out,const exr_control *control,exr_error *error,void **storage) {
  const exr_pdf_font_info *info=exr_pdf_font_description(font); const unsigned char *bytes; size_t size,i; unsigned index=0; exr_pdf_face *face; exr_status status=EXR_OK;
  if(!out) return exr_fail(error,EXR_ARGUMENT,"Missing PDF face output");
  *out=NULL;
  if((!library && !lazy_library) || !info) return exr_fail(error,EXR_ARGUMENT,"Invalid PDF face input");
  if(!library) library=*lazy_library;
  if(control && control->cancelled && exr_control_cancel(control,error)!=EXR_OK) return EXR_CANCELLED;
  bytes=info->program; size=info->program_size; index=info->program_index;
  if(!bytes && fallback && fallback->data && fallback->size) {
    if(fallback->face_index>INT_MAX) return exr_fail(error,EXR_ARGUMENT,"Invalid PDF fallback face index");
    bytes=fallback->data; size=fallback->size; index=fallback->face_index;
  }
  if(!bytes && !exr_pdf_symbol_font(info)) return exr_fail(error,EXR_FORMAT,"PDF font requires an embedded or host-provided program");
  if(bytes && (!size || size>(info->program ? EXR_MAX_TEXT : EXR_MAX_INPUT) || size>LONG_MAX)) return exr_fail(error,EXR_LIMIT,"PDF font program exceeds budget");
  book_faces *book=storage ? *storage : NULL;
  if(shared && book && shared->library==book->library) library=book->library;
  if(shared && (shared->library!=library || !exr_pdf_face_matches(shared,font,fallback))) return exr_fail(error,EXR_ARGUMENT,"PDF shared font program does not match");
  face=calloc(1,sizeof(*face)); if(!face) return exr_fail(error,EXR_MEMORY,"PDF face allocation failed"); face->kind=info->kind; face->flags=info->flags; face->composite=info->composite;
  face->library=library; face->bytes=bytes; face->size=size; face->index=index;
  face->substitute=!info->program; face->rejected=info->rejected_program; face->vertical=info->vertical;
  face->dictionary=info->dictionary;
  face->first_char=info->first_char; face->width_count=info->width_count;
  face->dingbats=info->base_name && !strcmp(info->base_name,"ZapfDingbats"); face->encoding=info->encoding_name!=NULL; face->standard=exr_pdf_standard_font(info->base_name);
  face->symbols=exr_pdf_symbol_font(info);
  if(!bytes) goto ready; /* The two symbol alphabets are self-contained. */
  if(shared) {
    if(FT_Reference_Face(shared->face)) { status=exr_fail(error,EXR_FORMAT,"Cannot retain shared PDF font program"); goto done; }
    face->face=shared->face;
  } else {
    if(storage && info->program && info->kind==EXR_PDF_TYPE1 && !info->composite &&
       size<=PROGRAM_LIMIT && index<=INT_MAX && (!control || (!control->cancelled && !control->progress))) {
      if(!book) *storage=book=book_create();
      if(book) {
        face->face=book_lookup(book,info);
        if(face->face) face->library=book->library;
      }
    }
    if(!face->face && info->program && library) {
      FT_Face inspected=exr_pdf_font_inspected_face(font,library);
      if(inspected) {
        if(FT_Reference_Face(inspected)) { status=exr_fail(error,EXR_FORMAT,"Cannot retain inspected PDF font program"); goto done; }
        face->face=inspected;
      }
    }
    if(!face->face) {
      if(!library && lazy_library) {
        if(!*lazy_library && FT_Init_FreeType(lazy_library)) {
          status=exr_fail(error,EXR_MEMORY,"PDF font library initialization failed"); goto done;
        }
        library=*lazy_library; face->library=library;
      }
      if(FT_New_Memory_Face(library,bytes,(FT_Long)size,(FT_Long)index,&face->face)) {
        status=exr_fail(error,EXR_FORMAT,"Invalid scalable PDF font program"); goto done;
      }
    }
  }
  if(!exr_pdf_scalable_face(face->face)) {
    status=exr_fail(error,EXR_FORMAT,"Invalid scalable PDF font program"); goto done;
  }
  /* A single fallback program can be shared by several PDF font resources.
     Keep the missing styles on the resource, never on the shared face. */
  if(!info->program) {
    face->synthetic=exr_pdf_font_style(info)&~exr_pdf_host_style(face->face);
    /* Match the requested cap line when the substitute provides a close
       metric. Emboldening adds height of its own. */
    const TT_OS2 *os2=FT_Get_Sfnt_Table(face->face,ft_sfnt_os2);
    substitute_metrics(face,info,os2);
    if(info->cap_height && os2 && os2->version>=2 && os2->version!=0xffff && os2->sCapHeight>0) {
      double cap=(double)os2->sCapHeight/face->face->units_per_EM;
      if(face->synthetic&EXR_GLYPH_BOLD) cap+=1./24;
      double scale=info->cap_height/(cap*1000);
      if(scale>=.8 && scale<=1.2) face->cap_scale=scale;
    }
  }
  if(info->program && info->kind==EXR_PDF_CID_TYPE0) {
    FT_Bool keyed=0;
    if(FT_Get_CID_Is_Internally_CID_Keyed(face->face,&keyed) || !keyed) { status=exr_fail(error,EXR_FORMAT,"PDF CID CFF program is not CID-keyed"); goto done; }
    /* Raw CID faces load by CID; only SFNT-wrapped CFF uses contiguous GIDs.
       Its public num_glyphs is a CID range, not a CFF CharStrings count. */
    if(FT_IS_CID_KEYED(face->face)) goto ready;
    face->count=(size_t)face->face->num_glyphs; face->cids=calloc(face->count,sizeof(*face->cids));
    if(!face->cids) { status=exr_fail(error,EXR_MEMORY,"PDF CID glyph index allocation failed"); goto done; }
    for(i=0;i<face->count;i++) {
      FT_UInt cid;
      if(!(i&255) && (status=exr_control_cancel(control,error))!=EXR_OK) goto done;
      if(FT_Get_CID_From_Glyph_Index(face->face,(FT_UInt)i,&cid) || cid>65535) { status=exr_fail(error,EXR_FORMAT,"Invalid PDF font CID"); goto done; }
      face->cids[i]=(cid_entry){cid,(uint32_t)i};
    }
    qsort(face->cids,face->count,sizeof(*face->cids),compare_cid);
  }
ready:
  status=exr_control_cancel(control,error);
done:
  if(status==EXR_OK) { *out=face; if(error) memset(error,0,sizeof(*error)); } else exr_pdf_face_close(face);
  return status;
}
exr_status exr_pdf_face_open_page(FT_Library library,const exr_pdf_font *font,const exr_font_input *fallback,
                                  const exr_pdf_face *shared,exr_pdf_face **out,const exr_control *control,exr_error *error,void **storage) {
  return face_open_impl(library,NULL,font,fallback,shared,out,control,error,storage);
}
exr_status exr_pdf_face_open_lazy(FT_Library *library,const exr_pdf_font *font,const exr_font_input *fallback,
                                  const exr_pdf_face *shared,exr_pdf_face **out,const exr_control *control,exr_error *error,void **storage) {
  return face_open_impl(NULL,library,font,fallback,shared,out,control,error,storage);
}
exr_status exr_pdf_face_open(FT_Library library,const exr_pdf_font *font,const exr_font_input *fallback,
                              exr_pdf_face **out,const exr_control *control,exr_error *error) {
  return exr_pdf_face_open_page(library,font,fallback,NULL,out,control,error,NULL);
}
exr_status exr_pdf_face_open_shared(FT_Library library,const exr_pdf_font *font,const exr_font_input *fallback,const exr_pdf_face *shared,
                                     exr_pdf_face **out,const exr_control *control,exr_error *error) {
  return exr_pdf_face_open_page(library,font,fallback,shared,out,control,error,NULL);
}
/* A host substitute does not have the source font's vertical CIDs.
   Prefer Unicode vertical punctuation when the substitute provides it.
   The original character stays in the extraction stream. */
static FT_UInt vertical_glyph(FT_Face ft,uint32_t cp) {
  static const uint16_t forms[]={
    /* U+FE10..FE19 */
    0xff0c,0x3001,0x3002,0xff1a,0xff1b,0xff01,0xff1f,0x3016,0x3017,0x2026,
    /* U+FE30..FE48 */
    [0xfe30-0xfe10]=0x2025,0x2014,0x2013,0xff3f,0,0xff08,0xff09,0xff5b,0xff5d,0x3014,0x3015,0x3010,0x3011,
    0x300a,0x300b,0x3008,0x3009,0x300c,0x300d,0x300e,0x300f,0,0,0xff3b,0xff3d
  };
  if((cp>=0x2013 && cp<=0x2026) || (cp>=0x3001 && cp<=0x3017) || (cp>=0xff01 && cp<=0xff5d))
    for(unsigned i=0;i<sizeof(forms)/sizeof(*forms);i++)
      if(cp==forms[i]) return FT_Get_Char_Index(ft,0xfe10+i);
  return 0;
}
static FT_UInt substitute_glyph(const exr_pdf_face *face,uint32_t cp) {
  FT_UInt vertical=face->vertical ? vertical_glyph(face->face,cp) : 0;
  return vertical ? vertical : FT_Get_Char_Index(face->face,cp);
}
static FT_UInt unicode_glyph(const exr_pdf_face *face,const exr_pdf_character *ch) {
  FT_Face ft=face->face;
  uint32_t cp,selector;
  size_t at=0;
  if(FT_Select_Charmap(ft,FT_ENCODING_UNICODE)) return 0;
  if(!exr_next(ch->text.utf8,ch->text.size,&at,&cp)) cp=0xfffd;
  /* Prefer the encoded glyph when ToUnicode describes different text.
     A compatibility character may only exist under its semantic alias. */
  if(ch->fallback_scalar && ch->fallback_scalar!=cp) {
    FT_UInt encoded=substitute_glyph(face,ch->fallback_scalar);
    if(encoded) return encoded;
  }
  if(cp==0xfffd) return 0;
  if(at<ch->text.size && exr_next(ch->text.utf8,ch->text.size,&at,&selector) &&
     ((selector>=0xe0100 && selector<=0xe01ef) || (selector>=0xfe00 && selector<=0xfe0f))) {
    FT_UInt variant=FT_Face_GetCharVariantIndex(ft,cp,selector);
    if(variant) return variant;
  }
  return substitute_glyph(face,cp);
}
static FT_UInt symbol_glyph(FT_Face ft,unsigned code) {
  static const unsigned bases[]={0xf000,0,0xf100,0xf200};
  if(!FT_Select_Charmap(ft,FT_ENCODING_MS_SYMBOL)) {
    for(size_t i=0;i<sizeof(bases)/sizeof(*bases);i++) {
      FT_UInt glyph=FT_Get_Char_Index(ft,bases[i]+code);
      if(glyph) return glyph;
    }
  }
  return 0;
}
/* Resolve Differences by glyph name. ToUnicode may describe entirely
   different text, so it must not select the painted symbol. */
static unsigned symbol_code(const exr_pdf_face *face,const exr_pdf_character *ch) {
  const char *encoding=face->dingbats ? "ZapfDingbatsEncoding" : "SymbolSetEncoding";
  if(!ch->glyph_name) return 0;
  if(ch->glyph_name==exr_pdf_encoding_glyph(encoding,ch->cid)) return ch->cid;
  for(unsigned i=32;i<256;i++) {
    const char *name=exr_pdf_encoding_glyph(encoding,i);
    if(name && !strcmp(ch->glyph_name,name)) return i;
  }
  return 0;
}
static FT_UInt simple_glyph(const exr_pdf_face *face,const exr_pdf_character *ch) {
  FT_Face ft=face->face;
  FT_UInt glyph=0;
  int truetype=face->kind==EXR_PDF_TRUETYPE && !face->substitute;
  int symbolic=truetype && (face->flags&4);
  const char *name=ch->glyph_name;
  if(symbolic) {
    glyph=symbol_glyph(ft,ch->cid);
    if(!glyph && !FT_Select_Charmap(ft,FT_ENCODING_APPLE_ROMAN)) glyph=FT_Get_Char_Index(ft,ch->cid);
    if(glyph) return glyph;
  }
  if(name) {
    char text[256];
    size_t n,at=0;
    uint32_t cp;
    if(!strcmp(name,".notdef")) return 0;
    if(FT_HAS_GLYPH_NAMES(ft)) glyph=FT_Get_Name_Index(ft,(FT_String *)name);
    if(glyph) return glyph;
    n=exr_pdf_glyph_unicode(name,face->dingbats,text);
    if(exr_next(text,n,&at,&cp) && at==n && !FT_Select_Charmap(ft,FT_ENCODING_UNICODE))
      glyph=FT_Get_Char_Index(ft,cp);
    if(glyph) return glyph;
  }
  if(face->symbols && symbol_code(face,ch)) return 0;
  if(face->substitute) return unicode_glyph(face,ch);
  if(!truetype) {
    if(!name && !face->encoding && !face->standard &&
       (!FT_Select_Charmap(ft,FT_ENCODING_ADOBE_CUSTOM) || !FT_Select_Charmap(ft,FT_ENCODING_ADOBE_STANDARD)))
      return FT_Get_Char_Index(ft,ch->cid);
    return 0;
  }
  if(!symbolic && (glyph=symbol_glyph(ft,ch->cid))!=0) return glyph;
  if(!FT_Select_Charmap(ft,FT_ENCODING_APPLE_ROMAN)) {
    /* A Differences name can be at a different byte in MacRoman. */
    unsigned mac;
    if(name && exr_pdf_mac_roman_code(name,&mac)) {
      glyph=FT_Get_Char_Index(ft,mac);
      if(glyph) return glyph;
    }
    glyph=FT_Get_Char_Index(ft,ch->cid);
    if(glyph) return glyph;
  }
  if(!name && !FT_Select_Charmap(ft,FT_ENCODING_UNICODE)) {
    glyph=FT_Get_Char_Index(ft,ch->cid);
    if(glyph) return glyph;
  }
  /* A subset with neither Unicode nor post names may have kept the
     original GIDs, or just the declared consecutive range after GID 0. */
  if(FT_Select_Charmap(ft,FT_ENCODING_UNICODE)) {
    if(name && !strncmp(name,"gid",3) && name[3]) {
      unsigned gid=0;
      const char *s=name+3;
      while(*s>='0' && *s<='9') {
        gid=gid*10+(unsigned)(*s++-'0');
        if(gid>=(uint64_t)ft->num_glyphs) return 0;
      }
      if(!*s) return gid;
    }
    if(ch->cid && ch->cid<(uint64_t)ft->num_glyphs) return ch->cid;
    if(face->width_count+1==(uint64_t)ft->num_glyphs && ch->cid-face->first_char<face->width_count)
      return ch->cid-face->first_char+1;
  }
  return 0;
}
exr_status exr_pdf_face_glyph(exr_pdf_face *face,const exr_pdf_character *ch,uint32_t *out,exr_error *error) {
  FT_UInt glyph=0; FT_Face ft;
  if(out) *out=0;
  if(!face || !ch || !out) return exr_fail(error,EXR_ARGUMENT,"Missing PDF glyph input/output");
  ft=face->face;
  if(!face->composite && ch->cid>255) return exr_fail(error,EXR_ARGUMENT,"Invalid PDF simple font character code");
  if(!ft) return exr_fail(error,EXR_OK,"");
  if(face->composite && face->substitute) glyph=unicode_glyph(face,ch);
  else if(face->kind==EXR_PDF_CID_TYPE2) glyph=ch->glyph_known ? ch->glyph : 0;
  else if(face->kind==EXR_PDF_CID_TYPE0) {
    if(FT_IS_CID_KEYED(ft)) {
      glyph=ch->cid;
      if(glyph<(uint64_t)ft->num_glyphs) {
        int status=FT_Load_Glyph(ft,glyph,FT_LOAD_NO_SCALE|FT_LOAD_NO_HINTING|FT_LOAD_NO_BITMAP|FT_LOAD_IGNORE_TRANSFORM);
        if(status==FT_Err_Invalid_Argument) glyph=0; /* Missing subset CID -> .notdef. */
        else if(status) return exr_fail(error,EXR_FORMAT,"Cannot load PDF CID outline");
      }
    } else {
      size_t low=0,high=face->count;
      while(low<high) { size_t mid=low+(high-low)/2; if(face->cids[mid].cid<ch->cid) low=mid+1; else high=mid; }
      if(low<face->count && face->cids[low].cid==ch->cid) glyph=face->cids[low].glyph;
    }
  } else glyph=simple_glyph(face,ch);
  *out=glyph<(uint64_t)ft->num_glyphs ? glyph : 0;
  if(error) memset(error,0,sizeof(*error));
  return EXR_OK;
}
/* Match advances in design units. The pen, vertical origin and extraction
   quad already use PDF metrics. Only the outline's x coordinates change.
   An implicit DW is not evidence that a valid embedded glyph needs repair. */
static double width_scale(const exr_pdf_face *face,const exr_pdf_character *ch,FT_Pos advance) {
  if(advance<=0 || ch->width<=0 || (!ch->declared_width &&
     !(face->substitute && (ch->standard_width || face->composite)))) return 1;
  return ch->width*face->face->units_per_EM/(1000.*advance);
}
/* Fit only the ink. The pen and extraction regions use PDF advances.
   Classify by the encoded name since ToUnicode can describe other text. */
typedef struct { double height,figure; int center,lowercase,fractional; } glyph_fit;
int exr_pdf_substitute_fractional(const exr_pdf_face *face,const exr_pdf_character *ch) {
  return face->host_cap && (!face->figure_width || ch->width==600);
}
static glyph_fit substitute_fit(const exr_pdf_face *face,const exr_pdf_character *ch) {
  glyph_fit fit={1,0,0,0,0};
  const char *name=ch->glyph_name;
  if(!exr_pdf_substitute_fractional(face,ch)) return fit;
  fit.fractional=1;
  int lower=name && name[0]>='a' && name[0]<='z' && !name[1];
  if(!face->figure_width) fit.lowercase=lower;
  else {
    fit.center=1;
    if(lower) fit.height=face->target_height/face->x_height;
    else if(name && name[0]>='A' && name[0]<='Z' && !name[1]) fit.height=.562/face->host_cap;
    else if(name) {
      for(unsigned i='0';i<='9';i++)
        if(!strcmp(name,exr_pdf_encoding_glyph("StandardEncoding",i))) {
          fit.height=face->figure_scale; fit.figure=face->figure_width; break;
        }
    }
  }
  return fit;
}
static double courier_scale(double scale,double figure,double ink) {
  if(figure && ink>0 && figure>=.5*ink && figure<=2*ink) return figure/ink;
  /* Keep side bearings on narrow letters and punctuation. */
  return fmin(scale,1.6);
}
/* Preserve ascenders and descenders while matching the lowercase body.
   Interpolate the correction back to zero at the cap line. */
static double lowercase_y(const exr_pdf_face *face,double y,double em) {
  double cap=em*face->host_cap,x=em*face->x_height;
  if(y<=0 || y>=cap) return y;
  return y+em*(face->target_height-face->x_height)*(y<=x ? y/x : (cap-y)/(cap-x));
}
#define SHAPE_POINTS 192
#define SHAPE_CONTOURS 24
#define SHAPE_SLOTS 2048
#define SHAPE_ARENA_POINTS 65536
#define SHAPE_ARENA_ENDS 16384
/* Scaled outlines serve many fractional origins and, for embedded fonts,
   persist across pages keyed on the PDF font dictionary ID. Variable-length
   point data lives in a bump arena protected by arena_gen; substitute entries
   are scoped to a single page via page_gen so no dangling pointers remain. */
typedef struct {
  const exr_pdf_face *face;
  double sx,sy,width,fit;
  uint32_t dictionary,cid,glyph,pts_off,ends_off,arena_gen,page_gen,units_per_em;
  unsigned declared,known,style,fractional,substitute;
  int flags;
  unsigned short count,contours;
  FT_BBox box;
} scaled_shape;
struct exr_pdf_shape_cache {
  scaled_shape entries[SHAPE_SLOTS];
  FT_Vector points[SHAPE_ARENA_POINTS];
  FT_Vector design[SHAPE_ARENA_POINTS];
  unsigned char tags[SHAPE_ARENA_POINTS];
  unsigned short ends[SHAPE_ARENA_ENDS];
  uint32_t pts_used,ends_used,arena_gen,page_gen;
  unsigned char pixels[32*32];
};
void exr_pdf_shape_cache_begin_page(exr_pdf_shape_cache *cache) {
  if(!cache) return;
  if(!++cache->page_gen) cache->page_gen=1;
}
/* The input is bounded to 16384 in magnitude. Subtracting its
   truncated integer gives the exact fractional part, including the
   representable values immediately below a half. */
static inline FT_Pos shape_round(double value) {
  FT_Pos whole=(FT_Pos)value;
  double fraction=value-whole;
  return whole+(fraction>=.5)-(fraction<=-.5);
}
static int scale_points(FT_Vector *out,const FT_Vector *design,int count,double sx,double sy) {
  for(int i=0;i<count;i++) {
    double px=design[i].x*sx,py=design[i].y*sy;
    if(!(fabs(px)<=16384 && fabs(py)<=16384)) return 0;
    out[i].x=shape_round(px);out[i].y=shape_round(py);
  }
  return 1;
}
/* The same embedded outline can have several horizontal fits within
   a line. Always scale from the unrounded design coordinates. */
static int refit_shape(exr_pdf_shape_cache *cache,scaled_shape *s,const exr_pdf_face *face,const double m[6]) {
  if(s->substitute || face->substitute || !s->units_per_em || !(m[0]*1000*s->fit<=256)) return 0;
  FT_Vector *pts=cache->points+s->pts_off;
  const FT_Vector *des=cache->design+s->pts_off;
  double sx=64*(m[0]*1000)*s->fit/s->units_per_em;
  /* Horizontal fit may change between consecutive occurrences on
     a line. Retain the exact vertical coordinates and bounds. */
  if(s->sy==m[3]) {
    FT_Pos left=16384,right=-16384;
    for(int i=0;i<s->count;i++) {
      double px=des[i].x*sx;
      if(!(fabs(px)<=16384)) { s->arena_gen=0;return 0; }
      FT_Pos x=shape_round(px);
      pts[i].x=x;
      if(x<left) left=x;
      if(x>right) right=x;
    }
    s->box.xMin=left;s->box.xMax=right;s->sx=m[0];
    return 1;
  }
  double sy=64*(-m[3]*1000)/s->units_per_em;
  if(!scale_points(pts,des,s->count,sx,sy)) { s->arena_gen=0;return 0; }
  FT_Outline outline={s->contours,s->count,pts,cache->tags+s->pts_off,cache->ends+s->ends_off,s->flags};
  FT_Outline_Get_CBox(&outline,&s->box);
  s->sx=m[0];s->sy=m[3];
  return 1;
}
static unsigned shape_style(const exr_pdf_face *face,const exr_pdf_character *ch) {
  if(!face->substitute) return 0;
  unsigned style=ch->standard_width;
  const char *name=ch->glyph_name;
  if(name && name[0] && !name[1]) {
    if(name[0]>='A' && name[0]<='Z') style|=2;
    if(name[0]>='a' && name[0]<='z') style|=4;
  }
  return style;
}
/* Cache the absence of an outline too: spaces and other empty glyphs
   otherwise reload and inspect the face on every occurrence. */
static int outline_empty(const FT_Outline *outline) {
  if(!outline || !outline->n_points || !outline->n_contours) return 1;
  FT_BBox box;
  FT_Outline_Get_CBox(outline,&box);
  return box.xMin==box.xMax || box.yMin==box.yMax;
}
static void cache_empty_shape(exr_pdf_shape_cache *sc,scaled_shape *saved,const exr_pdf_face *face,
                              const exr_pdf_character *ch,const double m[6],FT_Face ft,
                              const FT_Outline *outline,double fit,int fractional,int glyph,int centered) {
  if(!sc || !saved || (!glyph && face->substitute) || centered) return;
  if(!outline_empty(outline) || (outline->flags&FT_OUTLINE_OVERLAP)) return;
  saved->face=face->substitute ? face : NULL;
  saved->dictionary=face->substitute ? 0 : face->dictionary;
  saved->substitute=face->substitute;
  saved->page_gen=face->substitute ? sc->page_gen : 0;
  saved->arena_gen=sc->arena_gen;
  saved->pts_off=0; saved->ends_off=0;
  saved->units_per_em=(uint32_t)ft->units_per_EM;
  saved->fit=fit;
  saved->cid=ch->cid; saved->sx=m[0]; saved->sy=m[3];
  saved->known=ch->glyph_known; saved->glyph=ch->glyph;
  saved->width=ch->width; saved->declared=ch->declared_width;
  saved->style=shape_style(face,ch); saved->fractional=fractional;
  saved->count=0; saved->contours=0; saved->flags=0;
  saved->box=(FT_BBox){0,0,0,0};
}
typedef struct {
  unsigned char *base;
  size_t stride;
  const unsigned char *coverage;
  void *bitmap;
  void (*pixel)(void *bitmap,int x,int y,unsigned alpha);
  int curve_opaque,dx,dy,h;
} direct_span_ctx;
static int small_mask(FT_Library library,FT_Outline *outline,unsigned w,unsigned h,unsigned char *bits) {
#ifdef EXR_SMALL_GLYPH_GRID
  if(exr_pdf_glyph_grid(outline,w,h,bits)) return 1;
#endif
  memset(bits,0,(size_t)w*h);
  FT_Bitmap bitmap={0};
  bitmap.rows=h; bitmap.width=w; bitmap.pitch=(int)w;
  bitmap.pixel_mode=FT_PIXEL_MODE_GRAY; bitmap.num_grays=256; bitmap.buffer=bits;
  return !FT_Outline_Get_Bitmap(library,outline,&bitmap);
}
static int render_direct(FT_Library library,FT_Outline *outline,int gx,int gy,unsigned w,unsigned h,
                         const exr_pdf_glyph_direct *direct,exr_status *out_status) {
  if(!direct || !outline || !w || !h || w>32 || h>32) return 0;
  direct_span_ctx ctx={0};
  ctx.h=(int)h;
  ctx.pixel=direct->pixel;
  int ok=direct->begin(direct->context,gx,gy,w,h,&ctx.base,&ctx.stride,&ctx.coverage,
                       &ctx.curve_opaque,&ctx.bitmap,&ctx.dx,&ctx.dy,out_status);
  if(ok<=0) return ok;
  unsigned char bits[32*32];
  if(!small_mask(library,outline,w,h,bits)) return 0;
  const unsigned char *cov=ctx.coverage;
  const int co=ctx.curve_opaque;
  uint32_t color=direct->color;
  if(color!=255u) {
    unsigned sr=color>>24,sg=(color>>16)&255,sb=(color>>8)&255;
    for(unsigned j=0;j<h;j++) {
      unsigned char *p=ctx.base+(size_t)j*ctx.stride;
      const unsigned char *row=bits+(size_t)j*w;
      for(unsigned x=0;x<w;x++,p+=4) {
        unsigned raw=row[x];
        if(!raw) continue;
        unsigned curved=cov ? cov[raw] : raw;
        if(!p[3]) {
          p[0]=(unsigned char)sr;p[1]=(unsigned char)sg;p[2]=(unsigned char)sb;
          p[3]=(unsigned char)curved;
          continue;
        }
        unsigned dr=p[0],dg=p[1],db=p[2];
        if(p[3]==255) {
          unsigned t=256-curved;
          unsigned vr=((sr*(curved+1))>>8)+((p[0]*t)>>8);
          unsigned vg=((sg*(curved+1))>>8)+((p[1]*t)>>8);
          unsigned vb=((sb*(curved+1))>>8)+((p[2]*t)>>8);
          p[0]=(unsigned char)(vr<sr && vr<dr ? (sr<dr?sr:dr) : vr);
          p[1]=(unsigned char)(vg<sg && vg<dg ? (sg<dg?sg:dg) : vg);
          p[2]=(unsigned char)(vb<sb && vb<db ? (sb<db?sb:db) : vb);
          continue;
        }
        unsigned alpha=curved,da=p[3];
        unsigned denominator=alpha*255+da*(255-alpha);
        p[0]=(unsigned char)((sr*alpha*255+dr*da*(255-alpha)+denominator/2)/denominator);
        p[1]=(unsigned char)((sg*alpha*255+dg*da*(255-alpha)+denominator/2)/denominator);
        p[2]=(unsigned char)((sb*alpha*255+db*da*(255-alpha)+denominator/2)/denominator);
        p[3]=(unsigned char)((denominator+127)/255);
      }
    }
  } else for(unsigned j=0;j<h;j++) {
    unsigned char *base=ctx.base+(size_t)j*ctx.stride;
    const unsigned char *row=bits+(size_t)j*w;
    unsigned x=0;
#if defined(__SSE2__) || defined(_M_X64)
    if(!cov && w>=4) {
      __m128i zero=_mm_setzero_si128();
      for(;x+4<=w;x+=4) {
        __m128i old=_mm_loadu_si128((const __m128i *)(base+4*x));
        if(_mm_movemask_epi8(_mm_cmpeq_epi8(old,zero))!=0xffff) break;
        uint32_t m; memcpy(&m,row+x,4);
        __m128i alpha=_mm_slli_epi32(_mm_unpacklo_epi16(_mm_unpacklo_epi8(_mm_cvtsi32_si128((int)m),zero),zero),24);
        _mm_storeu_si128((__m128i *)(base+4*x),alpha);
      }
    }
#endif
    for(;x<w;x++) {
      unsigned char *p=base+4*x;
      unsigned raw=row[x];
      if(!raw) continue;
      unsigned curved=cov ? cov[raw] : raw;
      unsigned char inv=(unsigned char)(255-curved);
      uint32_t old;
      memcpy(&old,p,4);
      if(!old) {
        p[3]=(unsigned char)(co ? curved : raw);
        continue;
      }
      if(old==UINT32_MAX) {
        if(inv!=255) { p[0]=inv; p[1]=inv; p[2]=inv; }
        continue;
      }
      if(raw==255 && curved==255) {
        p[0]=0; p[1]=0; p[2]=0; p[3]=255;
        continue;
      }
      unsigned opa_a=co ? curved : raw;
      unsigned t=256-curved;
      if(p[3]==255) {
        p[0]=(unsigned char)((p[0]*t)>>8);
        p[1]=(unsigned char)((p[1]*t)>>8);
        p[2]=(unsigned char)((p[2]*t)>>8);
      } else if(!p[3]) {
        p[0]=p[1]=p[2]=0; p[3]=(unsigned char)opa_a;
      } else if(opa_a && ctx.pixel) {
        ctx.pixel(ctx.bitmap,ctx.dx+(int)x,ctx.dy+(int)j,opa_a);
      }
    }
  }
  *out_status=EXR_OK;
  return 1;
}
static int paint_shape(exr_pdf_shape_cache *cache,scaled_shape *s,FT_Library library,const double m[6],
                       exr_bitmap *mask,int *x,int *y,int *painted,exr_raster_work *work,
                       const exr_pdf_glyph_direct *direct,exr_status *out_status) {
  double phases=s->fractional ? 64 : 4;
  double origin=floor(m[4]*phases+.5)/phases;
  int baseline=(int)floor(m[5]+.5);
  FT_Pos dx=(FT_Pos)((origin-floor(origin))*64);
  FT_Pos dy=s->fractional ? (FT_Pos)round((baseline-m[5])*64) : 0;
  FT_BBox b={s->box.xMin+dx,s->box.yMin+dy,s->box.xMax+dx,s->box.yMax+dy};
  if(b.xMin< -256*64 || b.yMin< -256*64 || b.xMax>256*64 || b.yMax>256*64) return 0;
  int left=(int)floor(b.xMin/64.),bottom=(int)floor(b.yMin/64.);
  int w=(int)ceil(b.xMax/64.)-left,h=(int)ceil(b.yMax/64.)-bottom;
  if(w<1 || h<1 || w>32 || h>32) return 0;
  /* Reserve exactly the same work as the cold path. Let that path report
     a budget error if there is too little left for both operations. */
  size_t cost=(s->fractional ? 6u : 4u)*(size_t)s->count+1+(size_t)((b.xMax-b.xMin)/64+2)*((b.yMax-b.yMin)/64+2);
  if(!exr_vector_work_fits(work,cost)) return 0;
  int gx=(int)floor(origin)+left,gy=baseline-bottom-h;
  const FT_Vector *src=cache->points+s->pts_off;
  FT_Vector points[SHAPE_POINTS];
  FT_Pos sx=dx-left*64,sy=dy-bottom*64;
  for(int i=0;i<s->count;i++) {
    points[i].x=src[i].x+sx;
    points[i].y=src[i].y+sy;
  }
  FT_Outline outline={s->contours,s->count,points,cache->tags+s->pts_off,cache->ends+s->ends_off,s->flags};
  if(direct) {
    exr_status ds=EXR_OK;
    int dr=render_direct(library,&outline,gx,gy,(unsigned)w,(unsigned)h,direct,&ds);
    if(dr<0) { *out_status=ds; return -1; }
    if(dr>0) {
      work->used+=cost;
      *painted=1;
      return 1;
    }
  }
  if(!small_mask(library,&outline,(unsigned)w,(unsigned)h,cache->pixels)) return 0;
  work->used+=cost;
  *x=gx;*y=gy;
  *mask=(exr_bitmap){(uint32_t)w,(uint32_t)h,(uint32_t)w,cache->pixels,1};
  return 1;
}
exr_status exr_pdf_face_mask(exr_pdf_face *face,const exr_pdf_character *ch,const double m[6],
                              exr_bitmap *mask,int *x,int *y,exr_raster_work *work,
                              const exr_control *control,exr_error *error) {
  return exr_pdf_face_mask_cached(face,ch,m,mask,x,y,work,control,error,NULL);
}
exr_status exr_pdf_face_mask_cached(exr_pdf_face *face,const exr_pdf_character *ch,const double m[6],
                              exr_bitmap *mask,int *x,int *y,exr_raster_work *work,
                              const exr_control *control,exr_error *error,exr_pdf_shape_cache **cache) {
  int painted=0;
  return exr_pdf_face_mask_direct(face,ch,m,mask,x,y,&painted,work,control,error,cache,NULL);
}
exr_status exr_pdf_face_mask_direct(exr_pdf_face *face,const exr_pdf_character *ch,const double m[6],
                              exr_bitmap *mask,int *x,int *y,int *painted,exr_raster_work *work,
                              const exr_control *control,exr_error *error,exr_pdf_shape_cache **cache,
                              const exr_pdf_glyph_direct *direct) {
  FT_Face ft=face->face;
  FT_GlyphSlot slot;
  FT_BBox box;
  FT_Fixed advance;
  uint32_t glyph;
  FT_F26Dot6 width,height;
  double origin,em,em_x,scale=1,advance_x=0;
  exr_status status;
  memset(mask,0,sizeof(*mask));
  if(painted) *painted=0;
  if(m[1] || m[2] || m[0]<.001 || m[0]>.096 || m[3]>-.001 || m[3]<-.096 ||
     fabs(m[4])>1e7-256 || fabs(m[5])>1e7-256) return EXR_OK;
  if(control && control->cancelled && exr_control_cancel(control,error)!=EXR_OK) return EXR_CANCELLED;
  scaled_shape *saved=NULL;
  exr_pdf_shape_cache *sc=NULL;
  /* Embedded fonts key on PDF dictionary ID so shapes persist across pages.
     Substitute fonts include synthetic weight/slant and stay scoped to the
     current page via page_gen and face pointer. */
  if(cache && ft && (!face->substitute || !face->composite) && (face->substitute || face->dictionary)) {
    if(!*cache) {
      exr_pdf_shape_cache *fresh=malloc(sizeof(**cache));
      if(fresh) {
        memset(fresh->entries,0,sizeof(fresh->entries));
        fresh->pts_used=0; fresh->ends_used=0;
        fresh->arena_gen=1; fresh->page_gen=1;
        *cache=fresh;
      }
    }
    sc=*cache;
    if(sc) {
      uint32_t hash=ch->cid+(face->substitute ? (uint32_t)((uintptr_t)face>>4) : face->dictionary*7919u);
      if(face->substitute && m[0]>0 && m[3]<0) hash+=(unsigned)(m[0]*64000.)+257u*(unsigned)(-m[3]*64000.);
      uint32_t first=(hash*2654435761u)>>21;
      for(unsigned j=0;j<8;j++) {
        scaled_shape *e=&sc->entries[(first+j)&(SHAPE_SLOTS-1)];
        int live=e->arena_gen==sc->arena_gen && (!e->substitute || e->page_gen==sc->page_gen);
        if(!live) { saved=e; break; }
        int match=!face->substitute
          ? (!e->substitute && e->dictionary==face->dictionary && e->cid==ch->cid && e->width==ch->width)
          : (e->substitute && e->face==face && e->cid==ch->cid && e->width==ch->width && e->sx==m[0] && e->sy==m[3]);
        saved=e;
        if(match) break;
      }
      if(saved && saved->arena_gen==sc->arena_gen &&
         saved->substitute==face->substitute &&
         (face->substitute ? (saved->page_gen==sc->page_gen && saved->face==face) : saved->dictionary==face->dictionary) &&
         saved->cid==ch->cid && saved->width==ch->width &&
         saved->known==ch->glyph_known && saved->glyph==ch->glyph &&
         saved->declared==ch->declared_width && saved->style==shape_style(face,ch) &&
         ((saved->count==0 && saved->contours==0) ||
          (saved->sx==m[0] && saved->sy==m[3]) ||
          (exr_vector_work_fits(work,6*(size_t)saved->count+1) && refit_shape(sc,saved,face,m)))) {
        if(!saved->count && !saved->contours) {
          if(!exr_vector_work(work,1))
            return exr_fail(error,EXR_LIMIT,"PDF glyph mask exceeds work budget");
          mask->channels=1;
          return EXR_OK;
        }
        exr_status ds=EXR_OK;
        int pr=paint_shape(sc,saved,face->library,m,mask,x,y,painted,work,direct,&ds);
        if(pr<0) return ds;
        if(pr>0) return EXR_OK;
      }
    }
  }
  /* A simple font has one encoding per byte, including when the host
     supplies its outlines. IDs are scoped to this specific face.
     CID-keyed Type 0 faces validate CID existence by loading the glyph, so
     defer that single load to the outline path below instead of loading twice. */
  int cid_loaded=0;
  if(!face->composite && ch->cid<256 && face->mask_ids[ch->cid])
    glyph=face->mask_ids[ch->cid]-1;
  else if(ft && !face->substitute && face->kind==EXR_PDF_CID_TYPE0 && FT_IS_CID_KEYED(ft)) {
    if(face->synthetic || (!ft->size->metrics.x_ppem && FT_Set_Pixel_Sizes(ft,64,64))) return EXR_OK;
    glyph=ch->cid<(uint64_t)ft->num_glyphs ? ch->cid : 0;
    int ft_status=glyph ? FT_Load_Glyph(ft,glyph,FT_LOAD_NO_SCALE|FT_LOAD_NO_BITMAP|FT_LOAD_IGNORE_TRANSFORM) : FT_Err_Invalid_Argument;
    if(ft_status==FT_Err_Invalid_Argument) {
      glyph=0;
      if(FT_Load_Glyph(ft,0,FT_LOAD_NO_SCALE|FT_LOAD_NO_BITMAP|FT_LOAD_IGNORE_TRANSFORM)) return EXR_OK;
    } else if(ft_status) return exr_fail(error,EXR_FORMAT,"Cannot load PDF CID outline");
    cid_loaded=1;
  } else {
    status=exr_pdf_face_glyph(face,ch,&glyph,error);
    if(status!=EXR_OK) return status;
    if(!face->composite && ch->cid<256) face->mask_ids[ch->cid]=glyph+1;
  }
  if(!ft || (!glyph && face->symbols)) return EXR_OK; /* Use the outline instead of GID 0. */
  slot=ft->glyph;
  em_x=m[0]*1000; em=-m[3]*1000;
  glyph_fit adjust=glyph ? substitute_fit(face,ch) : (glyph_fit){1,0,0,0,0};
  int fractional=adjust.fractional || !face->substitute;
  FT_Vector raw_design[SHAPE_POINTS];
  int have_design=0;
  double saved_fit=1;
  if(!face->substitute) {
    /* Keep the same design-space advance as the outline path. CFF does
       not guarantee fast advances. Use the loaded unscaled metrics. */
    /* FreeType bounds the bitmap against the active ppem even when
       the outline was loaded unscaled. */
    if(!cid_loaded &&
       (face->synthetic || (!ft->size->metrics.x_ppem && FT_Set_Pixel_Sizes(ft,64,64)) ||
        FT_Load_Glyph(ft,glyph,FT_LOAD_NO_SCALE|FT_LOAD_NO_BITMAP|FT_LOAD_IGNORE_TRANSFORM))) return EXR_OK;
    if(slot->format!=FT_GLYPH_FORMAT_OUTLINE || FT_Outline_Check(&slot->outline)) return EXR_OK;
    if(glyph) scale=width_scale(face,ch,slot->metrics.horiAdvance>0 ? slot->metrics.horiAdvance : slot->metrics.width);
    if(!isfinite(scale) || scale<=0 || em_x*scale>256) return EXR_OK;
    double sx=64*em_x*scale/ft->units_per_EM,sy=64*em/ft->units_per_EM;
    if(!exr_vector_work(work,6*(size_t)slot->outline.n_points+1))
      return exr_fail(error,EXR_LIMIT,"PDF glyph mask exceeds work budget");
    if(outline_empty(&slot->outline)) {
      saved_fit=scale;
      cache_empty_shape(sc,saved,face,ch,m,ft,&slot->outline,scale,fractional,glyph,adjust.center);
      mask->channels=1;return EXR_OK;
    }
    if(saved && !adjust.center && slot->outline.n_points<=SHAPE_POINTS && slot->outline.n_contours<=SHAPE_CONTOURS &&
       !(slot->outline.flags&FT_OUTLINE_OVERLAP)) {
      saved_fit=scale;
      have_design=1;
      memcpy(raw_design,slot->outline.points,(size_t)slot->outline.n_points*sizeof(FT_Vector));
    }
    if(!scale_points(slot->outline.points,slot->outline.points,slot->outline.n_points,sx,sy)) return EXR_OK;
    goto position;
  }
  if(glyph && ch->width>0) {
    if(FT_Get_Advance(ft,glyph,FT_LOAD_NO_SCALE|FT_LOAD_IGNORE_TRANSFORM|FT_ADVANCE_FLAG_FAST_ONLY,&advance) || advance<=0)
      return EXR_OK;
    scale=width_scale(face,ch,advance);
    advance_x=(double)advance*em_x/ft->units_per_EM;
    /* Ordinary unembedded simple /Widths can include extra tracking.
       Keep the established grid-fit policy for these explicit advances. */
    if(face->substitute && !face->composite && !face->rejected && !ch->standard_width) {
      if(scale<.5 || ((scale>2 || !fractional) && advance_x-ch->width*m[0]<.25)) scale=1;
    }
    if(em_x*scale<1 || (!adjust.center && em_x*scale>256)) return EXR_OK;
  }
  /* Only adjust plain Latin capitals. A small change in the requested em
     can flip an entire stem at tiny sizes, so ignore sub-half-pixel changes.
     Snap vertical size to a quarter pixel before FreeType grid fitting. */
  if(!adjust.center && face->cap_scale && fabs(face->cap_scale-1)*em>=.5 && ch->glyph_name &&
     ch->glyph_name[0]>='A' && ch->glyph_name[0]<='Z' && !ch->glyph_name[1]) em*=face->cap_scale;
  em*=adjust.height;
  width=(FT_F26Dot6)floor(em_x*64+.5);
  height=fractional ? (FT_F26Dot6)floor(em*64+.5) : (FT_F26Dot6)floor(em*4+.5)*16;
  FT_Int32 flags=fractional ? FT_LOAD_NO_HINTING : FT_LOAD_FORCE_AUTOHINT|FT_LOAD_TARGET_LIGHT;
  if(FT_Set_Char_Size(ft,width,height,72,72) ||
     FT_Load_Glyph(ft,glyph,FT_LOAD_NO_BITMAP|FT_LOAD_IGNORE_TRANSFORM|flags) ||
     slot->format!=FT_GLYPH_FORMAT_OUTLINE || FT_Outline_Check(&slot->outline)) return EXR_OK;
  if(!exr_vector_work(work,(4+2*fractional+3*adjust.center)*(size_t)slot->outline.n_points+1))
    return exr_fail(error,EXR_LIMIT,"PDF glyph mask exceeds work budget");
  if(outline_empty(&slot->outline)) {
    cache_empty_shape(sc,saved,face,ch,m,ft,&slot->outline,scale,fractional,glyph,adjust.center);
    mask->channels=1; return EXR_OK;
  }
  if((face->synthetic&EXR_GLYPH_BOLD) && FT_Outline_EmboldenXY(&slot->outline,(width+12)/24,(height+12)/24))
    return EXR_OK;
  if(fractional) {
    /* At small sizes an unhinted stem can lose most of its coverage
       between pixels. Darken by at most 3/16 px about the stem center. */
    if(!(face->synthetic&EXR_GLYPH_BOLD) && !(ft->style_flags&FT_STYLE_FLAG_BOLD)) {
      FT_Pos strong=(FT_Pos)fmin(12,floor(em+.5)),light=strong/2;
      FT_Pos dx=adjust.figure ? light : strong,dy=adjust.figure ? strong : light;
      if(FT_Outline_EmboldenXY(&slot->outline,dx,dy)) return EXR_OK;
      FT_Outline_Translate(&slot->outline,-dx/2,-dy/2);
    }
    if(adjust.lowercase) for(int i=0;i<slot->outline.n_points;i++) {
      FT_Vector *p=slot->outline.points+i;
      p->y=(FT_Pos)round(lowercase_y(face,p->y,em*64));
    }
  }
  if(face->synthetic&EXR_GLYPH_ITALIC) {
    FT_BBox upright;
    FT_Outline_Get_CBox(&slot->outline,&upright);
    FT_GlyphSlot_Oblique(slot);
    /* An oblique grid-fitted substitute already occupies extra columns.
       Count the shear once when widening the hinted mask. */
    if(ch->standard_width && scale>1 && advance_x>0) {
      FT_Outline_Get_CBox(&slot->outline,&box);
      double extra=((double)box.xMax-box.xMin-((double)upright.xMax-upright.xMin))/64;
      if(extra>0) scale=fmax(1,scale-extra/advance_x);
    }
  }
  if(adjust.center) {
    FT_Outline_Get_CBox(&slot->outline,&box);
    scale=courier_scale(scale,adjust.figure,((double)box.xMax-box.xMin)/(64*m[0]));
  }
  /* Fit after hinting so FT_Set_Char_Size's integer ppem rounding cannot
     replace a fractional PDF width. When the two side bearings together
     occupy less than a pixel, snap the ink to the rounded cell edges. */
  if(scale!=1) {
    FT_Matrix fit={0,0,0,65536};
    FT_Pos shift=0;
    if(ch->standard_width && scale<1 && !fractional) {
      FT_Outline_Get_CBox(&slot->outline,&box);
      double left=box.xMin/64.,right=advance_x-box.xMax/64.;
      double cell=floor(advance_x*scale+.5);
      if(cell>=1 && box.xMax>box.xMin && left>=0 && right>=0 && (left+right)*scale<1) {
        scale=cell*64/((double)box.xMax-box.xMin);
        shift=-(FT_Pos)floor(box.xMin*scale+.5);
      }
    }
    fit.xx=(FT_Fixed)floor(scale*65536+.5);
    FT_Outline_Transform(&slot->outline,&fit);
    if(shift) FT_Outline_Translate(&slot->outline,shift,0);
  }
  /* Center the finished ink, including synthetic shear, inside the cell. */
  if(adjust.center) {
    FT_Outline_Get_CBox(&slot->outline,&box);
    FT_Outline_Translate(&slot->outline,(FT_Pos)round((ch->width*m[0]*64-box.xMin-box.xMax)/2),0);
  }
  /* Hinted stems need an integer baseline. Unhinted substitutes retain
     the PDF origin in both axes to the full 26.6 precision. */
position:;
  if(saved && sc && (glyph || !face->substitute) && !adjust.center &&
     slot->outline.n_points>0 && slot->outline.n_points<=SHAPE_POINTS &&
     slot->outline.n_contours>0 && slot->outline.n_contours<=SHAPE_CONTOURS &&
     !(slot->outline.flags&FT_OUTLINE_OVERLAP)) {
    uint32_t np=(uint32_t)slot->outline.n_points,nc=(uint32_t)slot->outline.n_contours;
    if(sc->pts_used+np>SHAPE_ARENA_POINTS || sc->ends_used+nc>SHAPE_ARENA_ENDS) {
      sc->pts_used=0; sc->ends_used=0;
      if(!++sc->arena_gen) sc->arena_gen=1;
    }
    uint32_t po=sc->pts_used,eo=sc->ends_used;
    sc->pts_used+=np; sc->ends_used+=nc;
    saved->face=face->substitute ? face : NULL;
    saved->dictionary=face->substitute ? 0 : face->dictionary;
    saved->substitute=face->substitute;
    saved->page_gen=face->substitute ? sc->page_gen : 0;
    saved->arena_gen=sc->arena_gen;
    saved->pts_off=po; saved->ends_off=eo;
    saved->units_per_em=(uint32_t)ft->units_per_EM;
    saved->fit=saved_fit;
    saved->cid=ch->cid;saved->sx=m[0];saved->sy=m[3];
    saved->known=ch->glyph_known;saved->glyph=ch->glyph;
    saved->width=ch->width;saved->declared=ch->declared_width;
    saved->style=shape_style(face,ch);saved->fractional=fractional;
    saved->count=(unsigned short)np;saved->contours=(unsigned short)nc;
    saved->flags=slot->outline.flags&~FT_OUTLINE_OWNER;
    if(have_design) memcpy(sc->design+po,raw_design,np*sizeof(FT_Vector));
    memcpy(sc->points+po,slot->outline.points,np*sizeof(FT_Vector));
    memcpy(sc->ends+eo,slot->outline.contours,nc*sizeof(short));
    memcpy(sc->tags+po,slot->outline.tags,np);
    FT_Outline_Get_CBox(&slot->outline,&saved->box);
  }
  double phases=fractional ? 64 : 4;
  origin=floor(phases*m[4]+.5)/phases;
  FT_Outline_Translate(&slot->outline,(FT_Pos)((origin-floor(origin))*64),
                       fractional ? (FT_Pos)round((floor(m[5]+.5)-m[5])*64) : 0);
  FT_Outline_Get_CBox(&slot->outline,&box);
  if(box.xMin< -256*64 || box.yMin< -256*64 || box.xMax>256*64 || box.yMax>256*64) return EXR_OK;
  if(!exr_vector_work(work,(size_t)((box.xMax-box.xMin)/64+2)*((box.yMax-box.yMin)/64+2)))
    return exr_fail(error,EXR_LIMIT,"PDF glyph bitmap exceeds work budget");
  if(direct && !(slot->outline.flags&FT_OUTLINE_OVERLAP)) {
    int left=(int)floor(box.xMin/64.),bottom=(int)floor(box.yMin/64.);
    int w=(int)ceil(box.xMax/64.)-left,h=(int)ceil(box.yMax/64.)-bottom;
    if(w>=1 && h>=1 && w<=32 && h<=32) {
      int gx=(int)floor(origin)+left,gy=(int)floor(m[5]+.5)-bottom-h;
      FT_Outline_Translate(&slot->outline,-left*64,-bottom*64);
      exr_status ds=EXR_OK;
      int dr=render_direct(face->library,&slot->outline,gx,gy,(unsigned)w,(unsigned)h,direct,&ds);
      if(dr<0) return ds;
      if(dr>0) {
        if(painted) *painted=1;
        return EXR_OK;
      }
      FT_Outline_Translate(&slot->outline,left*64,bottom*64);
    }
  }
  if(FT_Render_Glyph(slot,FT_RENDER_MODE_NORMAL) || slot->bitmap.pixel_mode!=FT_PIXEL_MODE_GRAY || !slot->bitmap.buffer ||
     slot->bitmap.pitch<(int)slot->bitmap.width) return EXR_OK;
  *x=(int)floor(origin)+slot->bitmap_left; *y=(int)floor(m[5]+.5)-slot->bitmap_top;
  *mask=(exr_bitmap){slot->bitmap.width,slot->bitmap.rows,(uint32_t)slot->bitmap.pitch,slot->bitmap.buffer,1};
  return EXR_OK;
}
exr_status exr_pdf_face_outline(exr_pdf_face *face,const exr_pdf_character *ch,exr_vector_segment **out,
                                 size_t *count,exr_raster_work *work,const exr_control *control,exr_error *error) {
  uint32_t glyph; exr_status status;
  if(out) *out=NULL;
  if(count) *count=0;
  if(!out || !count) return exr_fail(error,EXR_ARGUMENT,"Missing PDF outline output");
  status=exr_pdf_face_glyph(face,ch,&glyph,error);
  if(status!=EXR_OK) return status;
  if(!glyph && face->symbols)
    return symbol_outline(symbol_code(face,ch),face->dingbats,ch->width,out,count,work,control,error);
  status=exr_font_outline_styled(face->face,glyph,face->synthetic,out,count,work,control,error);
  if(status==EXR_OK && glyph && *count) {
    const FT_Glyph_Metrics *metrics=&face->face->glyph->metrics;
    double scale=width_scale(face,ch,metrics->horiAdvance>0 ? metrics->horiAdvance : metrics->width);
    glyph_fit adjust=substitute_fit(face,ch);
    double offset=0;
    if(adjust.center) {
      FT_BBox box;
      double unit=1000./face->face->units_per_EM;
      FT_Outline_Get_CBox(&face->face->glyph->outline,&box);
      scale=courier_scale(scale,adjust.figure,((double)box.xMax-box.xMin)*unit);
      offset=.5*(ch->width-((double)box.xMin+box.xMax)*unit*scale);
    } else if(scale==1 && !adjust.lowercase) return EXR_OK;
    if(work && !exr_vector_work(work,*count)) {
      status=exr_fail(error,EXR_LIMIT,"PDF glyph scaling exceeds work budget"); goto fail;
    }
    for(size_t i=0;i<*count;i++) {
      exr_vector_segment *s=*out+i;
      unsigned n=s->verb==EXR_VECTOR_CUBIC ? 3 : s->verb==EXR_VECTOR_QUAD ? 2 : s->verb==EXR_VECTOR_CLOSE ? 0 : 1;
      if(!(i&255) && (status=exr_control_cancel(control,error))!=EXR_OK) goto fail;
      for(unsigned j=0;j<n;j++) {
        exr_vector_point *p=s->points+j;
        p->x=p->x*scale+offset;
        p->y=adjust.lowercase ? lowercase_y(face,p->y,1000) : p->y*adjust.height;
        if(!isfinite(p->x) || !isfinite(p->y) || fabs(p->x)>1e7 || fabs(p->y)>1e7) {
          status=exr_fail(error,EXR_LIMIT,"Scaled PDF outline exceeds coordinate budget"); goto fail;
        }
      }
    }
  }
  return status;
fail:
  free(*out); *out=NULL; *count=0;
  return status;
}
