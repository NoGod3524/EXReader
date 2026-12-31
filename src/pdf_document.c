/* SPDX-License-Identifier: MIT */
#include "pdf_raster_internal.h"
#include "pdf_face_internal.h"
#include "pdf_latin.h"
#include FT_TRUETYPE_TABLES_H
#include <stdio.h>
#ifdef EXR_ENABLE_DIAG_BENCH
extern _Thread_local double diag_source_ms,diag_mask_ms,diag_image_ms;
extern _Thread_local size_t diag_sources,diag_masks;
#endif
#ifndef EXR_NO_POWERPOINT
#include "ppt_internal.h"
#endif
#include "font_internal.h"
#include "pdf_stream_internal.h"
typedef struct {
  unsigned char *data; size_t size,count; exr_pdf_file *file; exr_pdf_page_info *pages; exr_font *font;
  exr_metadata_entry *metadata; size_t metadata_count;
  exr_page_annotation *annotations; size_t annotation_count;
  exr_pdf_crypt crypt; exr_mapping mapping; int mapped;
  exr_pdf_source *source; exr_pdf_tree_index *tree; int indexed;
  exr_pdf_layer_table layers;
} pdf_document;
static void discard_tree(pdf_document *d) { exr_pdf_tree_free(d->tree); d->tree=NULL; }
static void discard_reader(pdf_document *d) { discard_tree(d); free(d->pages); d->pages=NULL; d->indexed=0; exr_pdf_close(d->file); d->file=NULL; }
static void release(void *context) {
  pdf_document *d=context; if(!d) return; discard_reader(d); exr_font_free(d->font);
  free(d->layers.groups);
  exr_metadata_free(d->metadata,d->metadata_count); exr_page_annotations_free(d->annotations,d->annotation_count);
  exr_pdf_secret_clear(&d->crypt,sizeof(d->crypt));
  exr_pdf_source_free(d->source);
  if(d->mapped) exr_unmap(&d->mapping); else free(d->data);
  free(d);
}
/* A first-page xref deliberately omits the rest of the page tree. Switch
   readers only when an operation needs another page or document metadata.
   A failed read is retryable, with the original authentication snapshot. */
static exr_status paged_reader(pdf_document *d,size_t page,const exr_control *control,exr_error *e) {
  exr_status status=EXR_OK;
  size_t count=0;
  int first=page==exr_pdf_first_index(d->source);
  if(!first && exr_pdf_first_object(d->source)) discard_reader(d);
  if(!d->file) {
    status=exr_pdf_source_reader(d->source,first,NULL,0,&d->crypt,control,&d->file,&count,e);
    if(status==EXR_OK && count!=d->count) status=exr_fail(e,EXR_FORMAT,"Changed PDF page count");
    if(status==EXR_OK && !(d->pages=calloc(d->count,sizeof(*d->pages))))
      status=exr_fail(e,EXR_MEMORY,"PDF page index allocation failed");
  }
  if(status==EXR_OK) {
    exr_pdf_control(d->file,control);
    if(page<d->count && !d->pages[page].user_unit)
      status=exr_pdf_page_select(d->file,&d->tree,page,exr_pdf_first_object(d->source),d->pages+page,e);
  }
  if(status!=EXR_OK) discard_reader(d);
  return status;
}
static exr_status reader(pdf_document *d,size_t page,const exr_control *control,exr_error *e) {
  exr_status status; size_t count=0;
  if(d->source) return paged_reader(d,page,control,e);
  if(d->file) return EXR_OK;
  status=exr_pdf_open_password(d->data,d->size,d->mapped ? EXR_STREAM_MAX : EXR_MAX_INPUT,NULL,0,&d->crypt,NULL,&d->file,e);
  if(status==EXR_OK) status=exr_pdf_pages(d->file,&d->pages,&count,e);
  if(status==EXR_OK && (!count || (d->count && count!=d->count))) status=exr_fail(e,EXR_FORMAT,"Invalid or changed PDF page directory");
  if(status!=EXR_OK) { discard_reader(d); return status==EXR_ARGUMENT ? exr_fail(e,EXR_FORMAT,"Invalid PDF bytes") : status; }
  d->count=count; return EXR_OK;
}
/* PDF BaseFont is usually a PostScript name. Compare a compact family stem
   so e.g. "ExampleSans-Bold" and "Example Sans,Bold" can both select an
   "Example Sans" face. Keep hyphens that are part of the family itself. */
static int fallback_family(const char *name,const char *family) {
  static const char *const suffixes[]={"Regular","Roman","Bold","Italic","Oblique","BoldItalic","BoldOblique"};
  char requested[128],candidate[128];
  size_t n=0;
  for(;*name && n<sizeof(requested)-1;name++) if(*name!=' ') requested[n++]=*name;
  requested[n]=0; n=0;
  for(;*family && n<sizeof(candidate)-1;family++) if(*family!=' ') candidate[n++]=*family;
  candidate[n]=0;
  if(exr_family_equal(requested,candidate)) return 1;
  char *suffix=strrchr(requested,',');
  if(!suffix) suffix=strrchr(requested,'-');
  if(suffix) for(size_t i=0;i<sizeof(suffixes)/sizeof(*suffixes);i++) {
    if(exr_family_equal(suffix+1,suffixes[i])) {
      *suffix=0;
      return exr_family_equal(requested,candidate);
    }
  }
  return 0;
}
/* Actual family names still win over Standard 14 substitutes. */
static int core_family(const char *name,const char *family) {
  if(!strcmp(name,"Symbol")) return exr_family_equal(family,"Chrom Symbol OTF");
  if(!strcmp(name,"ZapfDingbats")) return exr_family_equal(family,"Chrom Dingbats OTF");
  static const char *const serif[]={"Times","Times New Roman","Liberation Serif","Nimbus Roman","Chrom Serif OTF",NULL};
  static const char *const sans[]={"Helvetica","Arial","Liberation Sans","Nimbus Sans",NULL};
  static const char *const mono[]={"Courier","Courier New","Liberation Mono","Nimbus Mono PS","Chrom Fixed OTF",NULL};
  const char *const *aliases=!strncmp(name,"Times-",6) || !strncmp(name,"TimesNewRoman",13) ? serif :
    !strncmp(name,"Helvetica",9) || !strncmp(name,"Arial",5) ? sans :
    !strncmp(name,"Courier",7) ? mono : NULL;
  if(aliases) for(;*aliases;aliases++) if(exr_family_equal(family,*aliases)) return 1;
  return 0;
}
static exr_status program(void *context,const exr_pdf_font_info *info,exr_font_input *out,exr_error *e) {
  pdf_document *d=context; const char *name=info->base_name ? info->base_name : ""; size_t i,selected=SIZE_MAX; unsigned flags=exr_pdf_font_style(info),best=12;
  if(!d->font) {
    if(exr_pdf_symbol_font(info)) return EXR_OK;
    return exr_fail(e,EXR_FORMAT,"PDF font is not embedded; supply fallback_font");
  }
  if(strlen(name)>7 && name[6]=='+') name+=7;
  for(i=0;i<d->font->base_count;i++) {
    const char *family=d->font->faces[i].family;
    FT_Face face=d->font->faces[i].face;
    const char *post=FT_Get_Postscript_Name(face);
    int alias=core_family(name,family) ||
      (post && !strncmp(name,"Courier",7) && fallback_family(post,"Chrom Fixed OTF"));
    unsigned score=((flags^exr_pdf_host_style(face))&3)+
      (fallback_family(name,family) ? 0 : alias ? 4 : 8);
    if(score<best) { best=score; selected=i; }
  }
  if(selected==SIZE_MAX) return exr_fail(e,EXR_FORMAT,"No usable PDF fallback font face");
  return exr_font_source(d->font,selected,out,e);
}
static exr_status draw_ex(void *context,size_t page,const double matrix[6],const exr_draw_sink_ex *sink,const exr_control *control,exr_error *e) {
  pdf_document *d=context; exr_pdf_page_content content={0}; exr_status status=reader(d,page,control,e);
  if(status!=EXR_OK) return status;
  if(page>=d->count) return exr_fail(e,EXR_ARGUMENT,"PDF page is out of range");
  exr_pdf_control(d->file,control);
  status=exr_control_cancel(control,e);
  if(status==EXR_OK) status=exr_pdf_prepare_layers(d->file,&d->layers,e);
  if(status==EXR_OK) status=exr_pdf_content(d->file,d->pages[page].contents,&content,e);
#ifdef EXR_ENABLE_DIAG_BENCH
  const char *trace_path=getenv("EXR_ATTRIBUTION_TRACE_FILE");
  FILE *previous=exr_pdf_diag_trace;
  FILE *trace=trace_path && *trace_path ? exr_fopen(trace_path,"ab") : NULL;
  exr_pdf_diag_trace=trace;
  exr_pdf_image_cache_stats before,after;
  if(trace) exr_pdf_image_cache_report(d->file,&before);
  diag_source_ms=diag_mask_ms=diag_image_ms=0;
  diag_sources=diag_masks=0;
#endif
  if(status==EXR_OK) status=exr_pdf_paint_page_ex(d->file,&d->pages[page],content.data,content.size,matrix,sink,program,d,NULL,control,e);
#ifdef EXR_ENABLE_DIAG_BENCH
  if(trace) {
    exr_pdf_image_cache_report(d->file,&after);
    fprintf(trace,"ATTR %zu %zu %.6f %zu %.6f %zu %.6f %.6f %zu %zu\n",
      page+1,content.size,diag_source_ms,diag_sources,diag_mask_ms,diag_masks,diag_image_ms,
      after.decode_ms-before.decode_ms,after.hits-before.hits,after.misses-before.misses);
    fclose(trace);
  }
  exr_pdf_diag_trace=previous;
#endif
  free(content.owned);
  /* Failed lazy resolution/decoding can leave a sticky parser error. Rebuild
     the reader on the next request, so another page remains independently usable. */
  if(status!=EXR_OK) discard_reader(d); else exr_pdf_operation_end(d->file);
  return status;
}
exr_status exr_pdf_snapshot_begin(exr_fixed_document *document,const exr_control *control,
  exr_pdf_file **file,exr_error *e) {
  pdf_document *d=exr_fixed_provider(document,draw_ex);
  *file=NULL;
  if(!d) return exr_fail(e,EXR_ARGUMENT,"Expected an open PDF document");
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  exr_status status=reader(d,SIZE_MAX,control,e);
  if(status==EXR_OK) { exr_pdf_control(d->file,control);*file=d->file; }
  return status;
}
void exr_pdf_snapshot_end(exr_fixed_document *document,exr_pdf_file *file,exr_status status) {
  if(!document) { exr_pdf_close(file);return; }
  if(!file) return;
  if(status==EXR_OK) exr_pdf_operation_end(file);
  else discard_reader(exr_fixed_provider(document,draw_ex));
}
exr_status exr_pdf_snapshot_bytes(exr_fixed_document *document,const exr_control *control,
  const unsigned char **data,size_t *size,unsigned char **owned,exr_error *e) {
  pdf_document *d=exr_fixed_provider(document,draw_ex);
  if(!d) return exr_fail(e,EXR_ARGUMENT,"Expected an open PDF document");
  if(d->source) {
    exr_status status=exr_pdf_source_bytes(d->source,control,owned,size,e);
    if(status==EXR_OK) *data=*owned;
    return status;
  }
  if(d->size>EXR_MAX_INPUT) return exr_fail(e,EXR_LIMIT,"PDF signature input exceeds the whole-document limit");
  *data=d->data;*size=d->size;
  return EXR_OK;
}
static exr_status layer_state(exr_fixed_document *document,uint32_t object_number,int visible,int *current,exr_error *e) {
  pdf_document *d=exr_fixed_provider(document,draw_ex);
  if(current) *current=0;
  if(!d || !object_number || visible < -1 || visible>1)
    return exr_fail(e,EXR_ARGUMENT,"Invalid PDF layer, document or visibility");
  int cached=current && d->layers.count;
  exr_status status=EXR_OK;
  if(!cached) {
    status=reader(d,SIZE_MAX,NULL,e);
    if(status==EXR_OK) status=exr_pdf_prepare_layers(d->file,&d->layers,e);
    if(status!=EXR_OK) { discard_reader(d);return status; }
  }
  exr_pdf_layer *g=NULL;
  for(size_t i=0;i<d->layers.count;i++) {
    if(d->layers.groups[i].object==object_number) { g=d->layers.groups+i;break; }
  }
  if(!g) status=exr_fail(e,EXR_ARGUMENT,"Unknown PDF layer object number");
  else if(current) *current=g->visible;
  else if(g->locked) status=exr_fail(e,EXR_ARGUMENT,"PDF layer is locked");
  else if(visible<0 ? g->initial : visible) status=exr_pdf_show_group(d->file,&d->layers,g,e);
  else g->visible=0;
  if(!cached) {
    if(status==EXR_OK || status==EXR_ARGUMENT) exr_pdf_operation_end(d->file);
    else discard_reader(d);
  }
  return status==EXR_OK ? exr_fail(e,EXR_OK,"") : status;
}
exr_status exr_pdf_set_layer_visibility(exr_fixed_document *document,uint32_t object_number,int visible,exr_error *e) {
  return layer_state(document,object_number,visible,NULL,e);
}
exr_status exr_pdf_get_layer_visibility(exr_fixed_document *document,uint32_t object_number,int *visible,exr_error *e) {
  if(!visible) return exr_fail(e,EXR_ARGUMENT,"Missing PDF layer visibility output");
  return layer_state(document,object_number,0,visible,e);
}
static exr_status draw(void *context,size_t page,const double matrix[6],const exr_draw_sink *sink,const exr_control *control,exr_error *e) {
  exr_draw_sink_ex extended={0};extended.struct_size=sizeof(extended);extended.base=*sink;
  return draw_ex(context,page,matrix,&extended,control,e);
}

/* Resolve a missing character from a matching face supplied by the caller.
   A subset glyph ID alone says nothing about Unicode. Require the same
   PostScript name and an unambiguous outline. TrueType requires identical
   design units and coordinates. CID CFF can rescale its em box. Keep
   this lookup local to extraction so that painting never changes. */
typedef struct { uint64_t hash; uint32_t scalar,glyph; } text_shape;
typedef struct {
  FT_Face face;
  text_shape *items;
  size_t count,index;
  int cff;
} text_reference;
typedef struct {
  const exr_pdf_font *font;
  FT_Face face;
  text_reference *reference;
  unsigned identity_profile;
  exr_pdf_cjk *japan;
  unsigned char *latin;
  int prepared;
} text_subset;
/* Keep these faces separate from the subset slots used by character
   recovery. An extra cell measurement must never evict a Unicode map. */
typedef struct {
  const exr_pdf_font *font;
  FT_Face face;
  double bounds[256][2];
} text_extents;
typedef struct {
  FT_Library library;
  text_reference references[2];
  text_subset subsets[16];
  text_extents *extents[2][2];
  unsigned reference_count,subset_count;
  size_t glyphs,points,record_bytes;
  size_t shape_work;
  struct { const exr_pdf_font *font; uint32_t values[256]; } type3[32];
  const exr_control *control;
  exr_pdf_file *file;
  exr_font *fonts;
} text_lookup;
static void release_lookup(text_lookup *l) {
  for(unsigned k=0;k<2;k++) for(unsigned i=0;i<2;i++) if(l->extents[k][i]) {
    if(l->extents[k][i]->face) FT_Done_Face(l->extents[k][i]->face);
    free(l->extents[k][i]);
  }
  for(unsigned i=0;i<l->subset_count;i++) {
    free(l->subsets[i].japan);
    free(l->subsets[i].latin);
    if(l->subsets[i].face) FT_Done_Face(l->subsets[i].face);
  }
  for(unsigned i=0;i<l->reference_count;i++) {
    text_reference *ref=l->references+i;
    if(ref->face) FT_Done_Face(ref->face);
    free(ref->items);
  }
  if(l->library) FT_Done_FreeType(l->library);
}
static int read_outline(text_lookup *l,FT_Face face,FT_UInt id) {
  if(!id || l->glyphs>=131072 || l->points>=8000000) return 0;
  l->glyphs++;
  if(FT_Load_Glyph(face,id,FT_LOAD_NO_SCALE|FT_LOAD_IGNORE_TRANSFORM) ||
     face->glyph->format!=FT_GLYPH_FORMAT_OUTLINE) return 0;
  FT_Outline *o=&face->glyph->outline;
  if((unsigned)o->n_points>8000000-l->points) { l->points=8000000;return 0; }
  l->points+=(unsigned)o->n_points;
  return 1;
}
static int load_shape(text_lookup *l,FT_Face face,FT_UInt id,uint64_t *hash) {
  if(!read_outline(l,face,id)) return 0;
  FT_Outline *o=&face->glyph->outline;
  if(o->n_points<=0 || o->n_contours<=0) return 0;
  *hash=pdf_outline_key(o);return 1;
}
static int prepare_latin(text_lookup *l,text_subset *subset,const exr_pdf_font_info *info,
                         const char *name,exr_error *error) {
  FT_Face face=subset->face;
  int bold=!strcmp(name,"Calibri-Bold");
  if(info->kind!=EXR_PDF_TRUETYPE || info->encoding_name || !(info->flags&4) ||
     name==info->base_name || (!bold && strcmp(name,"Calibri")) ||
     face->units_per_EM!=2048 || FT_HAS_GLYPH_NAMES(face) || face->num_charmaps!=1 ||
     !face->charmap || face->charmap->encoding!=FT_ENCODING_APPLE_ROMAN ||
     FT_Get_CMap_Format(face->charmap)!=6 || face->num_glyphs<5 ||
     face->num_glyphs>PDF_LATIN_LIMIT) return 1;
  uint64_t keys[PDF_LATIN_LIMIT];
  for(FT_UInt id=1;id<(FT_UInt)face->num_glyphs;id++) {
    if((id&15)==1 && exr_control_cancel(l->control,error)!=EXR_OK) return 0;
    if(!read_outline(l,face,id)) return 1;
    keys[id-1]=pdf_latin_key(&face->glyph->outline,face->glyph->advance.x);
  }
  unsigned count=(unsigned)face->num_glyphs;
  unsigned char *map=calloc(count,1);
  if(!map) { exr_fail(error,EXR_MEMORY,"PDF subset map allocation failed");return 0; }
  if(pdf_latin_order(keys,count-1,bold,map+1)) subset->latin=map;
  else free(map);
  return 1;
}
#include "pdf_identity_data.h"
enum { JP_MODERN=1,JP_LEGACY,JP_ADOBE };
/* The same Identity-H codes occur in incompatible versions of named
   families. Require two unscaled outline fingerprints at independent
   glyph IDs in addition to the family, registry and embedded format. */
static unsigned identity_profile(text_lookup *l,FT_Face face,const char *name,int cff) {
  /* Some Windows printers preserve the family name in CP932 bytes.
     Normalize only the exact names, then check the same outlines. */
  if(!strcmp(name,"\x82\x6c\x82\x72\x83\x53\x83\x56\x83\x62\x83\x4e")) name="MS-Gothic";
  if(!strcmp(name,"\x82\x6c\x82\x72\x96\xbe\x92\xa9")) name="MS-Mincho";
  static const struct {
    const char *family;
    unsigned cff,profile,a,b;
    uint64_t first,second;
  } profiles[]={
    {"MS-PGothic",0,JP_MODERN,18174,18171,UINT64_C(0x6953ec51a12e140b),UINT64_C(0x85efafb580006f23)},
    {"MS-PMincho",0,JP_MODERN,18436,18437,UINT64_C(0x8e5192a226e9e3fd),UINT64_C(0xaa919e52fea3f68f)},
    {"MS-UIGothic",0,JP_MODERN,20780,20832,UINT64_C(0x669222a8cf368e7e),UINT64_C(0x3d6c3b041c2fd0a9)},
    {"MS-Gothic",0,JP_MODERN,2146,2143,UINT64_C(0x6953ec51a12e140b),UINT64_C(0xd305b74a7bc15da5)},
    {"MS-Mincho",0,JP_MODERN,2146,2058,UINT64_C(0x3f02fca4c67a2ca4),UINT64_C(0x5e3633dbc104a1dc)},
    {"MS-Gothic",1,JP_MODERN,2146,2143,UINT64_C(0xa999e66c46a850d3),UINT64_C(0xd6288f2ceba90051)},
    {"MS-Mincho",1,JP_MODERN,2146,2058,UINT64_C(0x40a4af9fa778d20b),UINT64_C(0x1711ed6ad5340e79)},
    {"MS-Gothic",1,JP_LEGACY,2025,1940,UINT64_C(0x40c5f26d7cd5fbb0),UINT64_C(0x15a9e97a32fa25c3)},
    {"MS-Mincho",1,JP_LEGACY,2025,1940,UINT64_C(0x7aedd72476412bf0),UINT64_C(0x1401a94c863b3d9c)},
    {"IPAexMincho",0,JP_ADOBE,887,634,UINT64_C(0xad2891bdc5103a50),UINT64_C(0x9a8068f6c4b9961)},
    {"IPAexGothic",0,JP_ADOBE,887,1575,UINT64_C(0x405815d8a5ec20ef),UINT64_C(0xf6995bb5831732c4)},
  };
  for(size_t i=0;i<sizeof(profiles)/sizeof(*profiles);i++) {
    size_t n=strlen(profiles[i].family);
    if(profiles[i].cff!=(unsigned)cff || strncmp(name,profiles[i].family,n) || (name[n] && name[n]!='-')) continue;
    uint64_t key;
    if(load_shape(l,face,profiles[i].a,&key) && key==profiles[i].first &&
       load_shape(l,face,profiles[i].b,&key) && key==profiles[i].second) return profiles[i].profile;
  }
  return 0;
}
static uint32_t identity_scalar(const text_subset *subset,unsigned cid) {
  if(subset->identity_profile==JP_ADOBE) {
    unsigned char bytes[2]={(unsigned char)(cid>>8),(unsigned char)cid};
    exr_pdf_mapping m={0}; uint32_t glyph,cp; size_t at=0;
    if(subset->japan && exr_pdf_cjk_decode(subset->japan,bytes,2,&m,&glyph,NULL)==EXR_OK &&
       exr_next(m.utf8,m.size,&at,&cp) && at==m.size && cp!=0xfffd) return cp;
    return 0;
  }
  int old=subset->identity_profile==JP_LEGACY;
  const uint16_t (*pairs)[2]=old ? jp_legacy : jp_modern;
  size_t lo=0,hi=(old ? sizeof(jp_legacy) : sizeof(jp_modern))/sizeof(*pairs);
  while(lo<hi) {
    size_t mid=lo+(hi-lo)/2;
    if(pairs[mid][0]==cid) return pairs[mid][1];
    if(pairs[mid][0]<cid) lo=mid+1; else hi=mid;
  }
  return 0;
}
typedef struct { uint16_t gid,advance; uint32_t scalar; uint64_t outline; } math_shape;
#include "pdf_math_data.h"
static const math_shape *math_entry(int symbol,unsigned id) {
  const math_shape *table=symbol ? math_symbol : math_cambria;
  size_t lo=0,hi=(symbol ? sizeof(math_symbol) : sizeof(math_cambria))/sizeof(*table);
  while(lo<hi) {
    size_t mid=lo+(hi-lo)/2;
    if(table[mid].gid==id) return table+mid;
    if(table[mid].gid<id) lo=mid+1; else hi=mid;
  }
  return NULL;
}
/* A CFF conversion can preserve the original GID in both Differences
   and the CFF charset, but uses cubic outlines in a different grid. */
static uint32_t named_equation(text_lookup *l,FT_Face face,const exr_pdf_character *ch) {
  const char *name=ch->glyph_name,*post=FT_Get_Postscript_Name(face);
  if(!name || !post || !ch->declared_width || name[0]!='g' || !name[1]) return 0;
  if(strlen(post)>7 && post[6]=='+') post+=7;
  if(strcmp(post,"Cambria") || !FT_HAS_GLYPH_NAMES(face) || face->units_per_EM!=1000) return 0;
  unsigned gid=0;
  for(const char *p=name+1;*p;p++) {
    if(*p<'0' || *p>'9' || gid>6553) return 0;
    gid=gid*10+(unsigned)(*p-'0');
  }
  const math_shape *entry=math_entry(0,gid);
  if(!entry || fabs(ch->width-entry->advance*1000./2048)>.51 || l->glyphs>=131072) return 0;
  l->glyphs++;
  FT_UInt actual=FT_Get_Name_Index(face,(FT_String *)name);
  if(!actual || FT_Load_Glyph(face,actual,FT_LOAD_NO_SCALE|FT_LOAD_IGNORE_TRANSFORM) ||
     fabs(face->glyph->advance.x-ch->width)>1) return 0;
  return entry->scalar;
}
/* Some equation exporters keep the original glyph order but omit the
   math alphabet and script sizes from ToUnicode. Require both the GID
   and an exact unscaled outline fingerprint, including contour ends.
   A different font revision can use the same index for another symbol. */
static uint64_t relative_outline(const FT_Outline *o) {
  uint64_t key=(unsigned)o->n_contours;
  for(int i=0;i<o->n_points;i++) {
    key=key*65599+((uint32_t)o->points[i].x-(uint32_t)o->points[0].x);
    key=key*65599+((uint32_t)o->points[i].y-(uint32_t)o->points[0].y);
    key=key*5+FT_CURVE_TAG(o->tags[i]);
  }
  for(int i=0;i<o->n_contours;i++) key=key*65599+(unsigned)o->contours[i];
  return key;
}

/* Match reviewed glyphs in renumbered subsets. Some delimiter stems
   share both an outline and advance. Those require the original CID. */
#include "pdf_verified_text.inc"
/* Family-guarded reviewed shapes resolve a conflicting single-scalar
   ToUnicode entry only when the embedded outline and advance agree and
   no conflicting scalar shares the same key. */
static uint32_t verified_family_scalar(text_lookup *l,FT_Face face,unsigned id,const char *family) {
  uint64_t key;
  if(!id || id>=(unsigned long)face->num_glyphs || !load_shape(l,face,id,&key)) return 0;
  key=relative_outline(&face->glyph->outline);
  size_t lo=0,end=sizeof(verified_shapes)/sizeof(*verified_shapes),hi=end;
  while(lo<hi) {
    size_t mid=lo+(hi-lo)/2;
    if(verified_shapes[mid].hash<key) lo=mid+1;else hi=mid;
  }
  uint32_t scalar=0;
  for(;lo<end && verified_shapes[lo].hash==key;lo++) {
    if(verified_shapes[lo].advance!=face->glyph->advance.x ||
       strcmp(verified_families[verified_shapes[lo].family],family)) continue;
    if(scalar && scalar!=verified_shapes[lo].scalar) return 0;
    scalar=verified_shapes[lo].scalar;
  }
  return scalar;
}
static uint32_t reviewed_outline(text_lookup *l,FT_Face face,unsigned id,unsigned cid,const char *family,
                                 const char **run) {
  static const struct { uint64_t key; uint16_t advance,slot; uint32_t scalar; } entries[]={
#include "pdf_reviewed_outlines.inc"
  };
  uint64_t key;
  if(!id || id>=(unsigned long)face->num_glyphs || !load_shape(l,face,id,&key)) return 0;
  key=relative_outline(&face->glyph->outline);
  size_t lo=0,end=sizeof(entries)/sizeof(*entries),hi=end;
  while(lo<hi) {
    size_t mid=lo+(hi-lo)/2;
    if(entries[mid].key<key) lo=mid+1; else hi=mid;
  }
  for(;lo<end && entries[lo].key==key;lo++)
    if(entries[lo].advance==face->glyph->advance.x && (!entries[lo].slot || entries[lo].slot==cid))
      return entries[lo].scalar;
  lo=0;hi=end=sizeof(verified_shapes)/sizeof(*verified_shapes);
  while(lo<hi) {
    size_t mid=lo+(hi-lo)/2;
    if(verified_shapes[mid].hash<key) lo=mid+1;else hi=mid;
  }
  for(;lo<end && verified_shapes[lo].hash==key;lo++)
    if(verified_shapes[lo].advance==face->glyph->advance.x &&
       !strcmp(verified_families[verified_shapes[lo].family],family)) return verified_shapes[lo].scalar;
  for(size_t i=0;i<sizeof(verified_runs)/sizeof(*verified_runs);i++)
    if(verified_runs[i].hash==key && verified_runs[i].advance==face->glyph->advance.x &&
       !strcmp(verified_runs[i].family,family)) { *run=verified_runs[i].text;break; }
  return 0;
}
static uint32_t equation_scalar(text_lookup *l,FT_Face face,const char *name,FT_UInt id) {
  if(face->units_per_EM!=2048 || !id || id>=(unsigned long)face->num_glyphs) return 0;
  if(!strncmp(name,"CIDFont+",8)) {
    name=FT_Get_Postscript_Name(face);
    if(!name) return 0;
  }
  int symbol=!strcmp(name,"SymbolMT");
  if(!symbol && strcmp(name,"Cambria") && strcmp(name,"CambriaMath") && strcmp(name,"Cambria Math")) return 0;
  const math_shape *item=math_entry(symbol,id);
  uint64_t check;
  if(!item || !load_shape(l,face,id,&check) || face->glyph->advance.x!=item->advance) return 0;
  const FT_Outline *o=&face->glyph->outline;
  /* Bearings can translate the entire shape in an otherwise identical
     subset. Compare relative positions, tags and contour boundaries. */
  if(relative_outline(o)!=item->outline) return 0;
  if(!symbol) return item->scalar;
  const char *glyph=exr_pdf_encoding_glyph("SymbolSetEncoding",item->scalar);
  char text[256]; size_t at=0,n=glyph ? exr_pdf_glyph_unicode(glyph,0,text) : 0;
  uint32_t cp;
  if(!n || !exr_next(text,n,&at,&cp) || at!=n || (cp>=0xe000 && cp<=0xf8ff)) return 0;
  return cp;
}
static int compare_shape(const void *left,const void *right) {
  const text_shape *a=left,*b=right;
  return a->hash<b->hash ? -1 : a->hash>b->hash;
}
static int same_shape(const FT_Outline *a,const FT_Outline *b) {
  if(a->n_points!=b->n_points || a->n_contours!=b->n_contours) return 0;
  for(int i=0;i<a->n_contours;i++) if(a->contours[i]!=b->contours[i]) return 0;
  for(int i=0;i<a->n_points;i++) if(a->points[i].x!=b->points[i].x || a->points[i].y!=b->points[i].y ||
      FT_CURVE_TAG(a->tags[i])!=FT_CURVE_TAG(b->tags[i])) return 0;
  return 1;
}
/* Script styles, stretched operators and standard ligatures can lack
   cmap entries. All proposed values still have to pass the same
   outline and ambiguity checks. */
static size_t script_shapes(text_lookup *l,text_reference *ref,size_t base,exr_error *error) {
  FT_Face face=ref->face;
  size_t n=base;
  if(face->num_glyphs<=0 || face->num_glyphs>65536) return n;
  uint32_t *map=calloc(65536,sizeof(*map));
  if(!map) return n;
  for(size_t i=0;i<base;i++) {
    uint32_t id=ref->items[i].glyph;
    if(id>=65536) goto done;
    map[id]=map[id] ? UINT32_MAX : ref->items[i].scalar;
  }
  if(!exr_pdf_script_alternates(face,map,NULL)) {
    /* The script parser may have stopped partway through a lookup. */
    for(unsigned id=1;id<(unsigned)face->num_glyphs;id++)
      if(map[id]!=UINT32_MAX && (map[id]&0x80000000u)) map[id]=0;
  }
  exr_pdf_reference_variants(face,map);
  for(unsigned id=1;id<(unsigned)face->num_glyphs;id++) {
    if(!(id&127) && exr_control_cancel(l->control,error)!=EXR_OK) { n=0;break; }
    if(map[id]<=0x80000000u || map[id]==UINT32_MAX) continue;
    if(n==65536 || l->glyphs>=131072 || l->points>=8000000) { n=base;break; }
    uint64_t key;
    if(load_shape(l,face,id,&key)) ref->items[n++]=(text_shape){key,map[id]&0x7fffffffu,id};
  }
done:
  free(map);
  return n;
}
/* A raw CID-keyed CFF can have a 1000-unit grid even when the original
   OpenType face had a different em. Index the contour topology, then
   compare every point of each candidate after scaling. */
static uint64_t topology(const FT_Outline *o) {
  uint64_t key=(unsigned)o->n_contours;
  for(int i=0;i<o->n_contours;i++) key=key*65599+(unsigned)o->contours[i];
  for(int i=0;i<o->n_points;i++) key=key*5+FT_CURVE_TAG(o->tags[i]);
  return key;
}
static int cff_match(FT_Face a,FT_Face b) {
  const FT_Outline *p=&a->glyph->outline,*q=&b->glyph->outline;
  if(p->n_points!=q->n_points || p->n_contours!=q->n_contours) return 0;
  for(int i=0;i<p->n_contours;i++) if(p->contours[i]!=q->contours[i]) return 0;
  double u=a->units_per_EM,v=b->units_per_EM;
  if(u<256 || v<256) return 0;
  /* The CFF loader can truncate fractional Type 2 operands. Allow one
     design unit on each grid, capped at 1/256 em in total. Equal grids
     must match exactly. */
  double eps=u==v ? 0 : fmin(u+v,u*v/256);
  for(int i=0;i<p->n_points;i++)
    if(FT_CURVE_TAG(p->tags[i])!=FT_CURVE_TAG(q->tags[i]) ||
       fabs(p->points[i].x*v-q->points[i].x*u)>eps ||
       fabs(p->points[i].y*v-q->points[i].y*u)>eps) return 0;
  return 1;
}
/* Selected public Unicode aliases from Font Awesome metadata. Never
   emit private-use values as a substitute for missing Unicode. */
static uint32_t icon_alias(FT_Face face,FT_UInt glyph,FT_ULong code) {
  static const struct { unsigned code,scalar;const char *name; } icons[]={
    {0xf007,0x1f464,"user"},{0xf04b,0x25b6,"play"},{0xf04c,0x23f8,"pause"},
    {0xf04d,0x23f9,"stop"},{0xf060,0x2190,"arrow-left"},{0xf061,0x2192,"arrow-right"},
    {0xf062,0x2191,"arrow-up"},{0xf063,0x2193,"arrow-down"},{0xf075,0x1f5e9,"comment"},
    {0xf0f3,0x1f514,"bell"},{0xf15b,0x1f4c4,"file"},{0xf164,0x1f44d,"thumbs-up"}
  };
  const char *post=FT_Get_Postscript_Name(face);
  if(!post || (strcmp(post,"FontAwesome5Free-Solid") && strcmp(post,"FontAwesome5Free-Regular"))) return 0;
  for(size_t i=0;i<sizeof(icons)/sizeof(*icons);i++) if(icons[i].code==code) {
    char name[64];
    if(!FT_Get_Glyph_Name(face,glyph,name,sizeof(name)) && !strcmp(name,icons[i].name)) return icons[i].scalar;
  }
  return 0;
}
static text_reference *index_reference(text_lookup *l,size_t index,int cff,exr_error *error) {
  for(unsigned i=0;i<l->reference_count;i++)
    if(l->references[i].index==index && l->references[i].cff==cff) return l->references+i;
  if(l->reference_count==2) return NULL;
  text_reference *ref=l->references+l->reference_count++;
  ref->index=index;ref->cff=cff;
  exr_font_input input;
  exr_error unused={0};
  if(exr_font_source(l->fonts,index,&input,&unused)!=EXR_OK ||
     FT_New_Memory_Face(l->library,input.data,(FT_Long)input.size,input.face_index,&ref->face) ||
     FT_Select_Charmap(ref->face,FT_ENCODING_UNICODE)) return NULL;
  ref->items=malloc(65536*sizeof(*ref->items));
  if(!ref->items) return NULL;
  FT_UInt glyph;
  FT_ULong code=FT_Get_First_Char(ref->face,&glyph);
  size_t visited=0,n=0;
  while(glyph) {
    if(!(visited&127) && exr_control_cancel(l->control,error)!=EXR_OK) return NULL;
    /* A partial index cannot prove uniqueness. Discard it on exhaustion. */
    if(++visited>65536 || l->glyphs>=131072 || l->points>=8000000) return NULL;
    uint64_t key;
    uint32_t scalar=code>=0x20 && code<0xf0000 && (code<0xd800 || code>=0xf900) ? (uint32_t)code : 0;
    if(cff && code>=0xe000 && code<0xf900) scalar=icon_alias(ref->face,glyph,code);
    if((scalar || cff) && load_shape(l,ref->face,glyph,&key)) {
      if(cff) key=topology(&ref->face->glyph->outline);
      ref->items[n++]=(text_shape){key,scalar,glyph};
    }
    code=FT_Get_Next_Char(ref->face,code,&glyph);
  }
  ref->count=cff ? n : script_shapes(l,ref,n,error);
  qsort(ref->items,ref->count,sizeof(*ref->items),compare_shape);
  return ref;
}
/* TrueType glyphs from different alphabets sometimes have identical
   outlines. Compare the entire original record, including its hint
   program, only for small ambiguous sets. Never infer a script from
   the surrounding words. Table reads are local to the two open faces. */
enum { GLYF_LIMIT=4096 };
static size_t glyph_record(text_lookup *l,FT_Face face,FT_UInt id,unsigned char *out) {
  TT_Header *head=FT_Get_Sfnt_Table(face,ft_sfnt_head);
  FT_ULong loca=FT_MAKE_TAG('l','o','c','a'),glyf=FT_MAKE_TAG('g','l','y','f');
  if(!head || head->Index_To_Loc_Format<0 || head->Index_To_Loc_Format>1 ||
     id>=65536 || (FT_Long)id>=face->num_glyphs) return 0;
  unsigned stride=head->Index_To_Loc_Format ? 4 : 2;
  unsigned char raw[8];
  FT_ULong n=2*stride,total=0;
  if(FT_Load_Sfnt_Table(face,loca,0,NULL,&total) || total<(id+2)*stride ||
     FT_Load_Sfnt_Table(face,loca,(FT_Long)(id*stride),raw,&n) || n!=2*stride) return 0;
  uint32_t first=0,last=0;
  for(unsigned i=0;i<stride;i++) {
    first=(first<<8)|raw[i];
    last=(last<<8)|raw[i+stride];
  }
  if(stride==2) { first*=2;last*=2; }
  total=0;
  if(first>=last || last>INT32_MAX || last-first>GLYF_LIMIT ||
     FT_Load_Sfnt_Table(face,glyf,0,NULL,&total) || last>total) return 0;
  n=last-first;
  if(n>8u*1024*1024-l->record_bytes) return 0;
  l->record_bytes+=n;
  if(FT_Load_Sfnt_Table(face,glyf,first,out,&n) || n!=last-first) return 0;
  return n;
}
static const text_shape *select_shape(text_lookup *l,FT_Face subset,FT_UInt id,const text_reference *ref,size_t lo) {
  const text_shape *items=ref->items+lo,*match=NULL;
  size_t count=1;
  int ambiguous=0;
  while(lo+count<ref->count && items[count].hash==items->hash) {
    if(count==16) return NULL;
    if(items[count].scalar!=items->scalar) ambiguous=1;
    count++;
  }
  if(!ambiguous) return items;
  /* A subsetter may discard hints while keeping hmtx. Cambria Math,
     for example, uses the same outline at different advances in the
     Latin and Greek alphabets. Require an exact design-unit match. */
  FT_Pos advance=subset->glyph->metrics.horiAdvance;
  if(advance>0) {
    int multiple=0;
    for(size_t i=0;i<count;i++) {
      uint64_t key;
      if(!load_shape(l,ref->face,items[i].glyph,&key)) return NULL;
      if(ref->face->glyph->metrics.horiAdvance!=advance ||
         !same_shape(&subset->glyph->outline,&ref->face->glyph->outline)) continue;
      if(match && match->scalar!=items[i].scalar) multiple=1;
      match=items+i;
    }
    if(match && !multiple) return match;
    match=NULL;
  }
  unsigned char raw[GLYF_LIMIT],candidate[GLYF_LIMIT];
  size_t n=glyph_record(l,subset,id,raw);
  if(n<12 || (raw[0]&128)) return NULL; /* Exclude composites. */
  unsigned contours=256u*raw[0]+raw[1],at=10+2*contours;
  if(!contours || at+2>=n) return NULL;
  unsigned instructions=256u*raw[at]+raw[at+1];
  if(!instructions || at+2+instructions>=n) return NULL;
  for(size_t i=0;i<count;i++) {
    size_t m=glyph_record(l,ref->face,items[i].glyph,candidate);
    if(!m) return NULL;
    if(m==n && !memcmp(raw,candidate,n)) {
      if(match && match->scalar!=items[i].scalar) return NULL;
      match=items+i;
    }
  }
  return match;
}
/* A PDF may retain the individual vowel sign and nasal mark in ToUnicode
   but omit their composite. Accept only a pair of unscaled components,
   in Unicode order, with an explicit mapping for each one. */
static uint32_t component_pair(text_lookup *l,const exr_pdf_font *font,FT_Face ft,
                               FT_UInt id,uint32_t *tail) {
  if(!id || l->glyphs>=131072) return 0;
  l->glyphs++;
  if(FT_Load_Glyph(ft,id,FT_LOAD_NO_RECURSE|FT_LOAD_IGNORE_TRANSFORM) ||
     ft->glyph->format!=FT_GLYPH_FORMAT_COMPOSITE || ft->glyph->num_subglyphs!=2) return 0;
  uint32_t parts[2];
  for(unsigned i=0;i<2;i++) {
    FT_Int sub,x,y;FT_UInt flags;FT_Matrix m;
    if(FT_Get_SubGlyph_Info(ft->glyph,i,&sub,&flags,&x,&y,&m) || sub<=0 ||
       !(flags&FT_SUBGLYPH_FLAG_ARGS_ARE_XY_VALUES) ||
       m.xx!=65536 || m.yy!=65536 || m.xy || m.yx || (!i && (x || y)) ||
       abs(x)>ft->units_per_EM || abs(y)>ft->units_per_EM) return 0;
    parts[i]=exr_pdf_component_scalar(font,(unsigned)sub);
  }
  if(parts[0]<0x93e || parts[0]>0x94c || (parts[1]!=0x901 && parts[1]!=0x902)) return 0;
  *tail=parts[1];return parts[0];
}
/* Some SimSun subsets replace GBK-EUC-H with Identity-H. Check the
   retained full-width ellipsis by geometry too. A CID alone is never
   sufficient. TrueType and CFF may start each contour at different
   points and traverse it in opposite directions. */
static int horizontal_ellipsis(FT_Face face) {
  const FT_Outline *o=&face->glyph->outline;
  const double em=face->units_per_EM;
  if(em<128 || o->n_contours!=3 || o->n_points>144) return 0;
  unsigned slots=0;
  for(int i=0,first=0;i<3;i++) {
    int last=o->contours[i];
    if(last<first+7 || last>=o->n_points) return 0;
    double x0=em,y0=em,x1=0,y1=0;
    for(int j=first;j<=last;j++) {
      double x=o->points[j].x,y=o->points[j].y;
      if(x<x0) x0=x;
      if(x>x1) x1=x;
      if(y<y0) y0=y;
      if(y>y1) y1=y;
    }
    double x=(x0+x1)/2,y=(y0+y1)/2;
    unsigned slot=x<.33*em ? 0 : x<.67*em ? 1 : 2;
    if(fabs(x/em-(.18+.32*slot))>.025 || fabs(y/em-.36)>.025 ||
       fabs((x1-x0)/em-.15)>.025 || fabs((y1-y0)/em-.15)>.025) return 0;
    for(int j=first;j<=last;j++) {
      double r=hypot(o->points[j].x-x,o->points[j].y-y);
      if(r<.06*em || r>.1*em) return 0;
    }
    slots|=1u<<slot;first=last+1;
  }
  return slots==7;
}
/* XY-pic superimposes two individually rotated zero-width strokes.
   Preserve their angles for the region-aware composition pass. */
static unsigned tip_angle(text_lookup *l,const exr_pdf_text_glyph *g,FT_Face face,FT_UInt id,const char *name) {
  int side=!strcmp(name,"XYATIP-Medium") ? 1 : !strcmp(name,"XYBTIP-Medium") ? 2 : 0;
  uint64_t hash;
  if(!side || !id || face->units_per_EM!=1000 || !load_shape(l,face,id,&hash) ||
     face->glyph->advance.x) return 0;
  FT_Outline *o=&face->glyph->outline;
  if(o->n_points<12 || o->n_points>40 || o->n_contours!=1) return 0;
  double x=0,y=0,far=0,nearby=1000;
  for(int i=0;i<o->n_points;i++) {
    double dx=o->points[i].x,dy=o->points[i].y,r=hypot(dx,dy);
    if(r>far) { far=r; x=-dx; y=-dy; }
    nearby=fmin(nearby,r);
  }
  if(far<530 || far>560 || nearby>30) return 0;
  const double *t=g->transform;
  double u=t[0]*x+t[2]*y,v=t[1]*x+t[3]*y;
  if(!isfinite(u) || !isfinite(v) || (!u && !v)) return 0;
  return side*512+(unsigned)lround(360+atan2(v,u)*57.29577951308232)%360;
}
/* Blank glyphs have no contour hash. Require the space slot of a
   supported encoding, an empty outline and its design advance. */
static int checked_space(FT_Face face,unsigned id,unsigned cid,const char *name,int kind) {
  unsigned em=face->units_per_EM,advance=0;
  if(kind==EXR_PDF_TYPE1 && !strcmp(name,"TT262oI00") && cid==18 && id==4) advance=451;
  if(kind==EXR_PDF_TYPE1 && !strcmp(name,"TT362oI00") && cid==9 && id==9) advance=448;
  if(kind==EXR_PDF_TRUETYPE && cid==32 && id==3 && !strcmp(name,"LinLibertine")) advance=512;
  if(kind==EXR_PDF_TRUETYPE && cid==33 && id==1 && !strcmp(name,"Calibri")) advance=463;
  if(kind==EXR_PDF_TRUETYPE && cid==32 && em==256 &&
     (!strcmp(name,"MS-Gothic+1") || !strcmp(name,"MS-Mincho+2"))) advance=128;
  if(kind==EXR_PDF_TYPE1 && !strcmp(name,"Cambria") && em==1000) advance=220;
  if(kind==EXR_PDF_CID_TYPE0 && id==3 && cid==3 && em==1000) {
    if(!strcmp(name,"MicrosoftYaHei-GBK-EUC-H")) advance=296;
    if(!strcmp(name,"MicrosoftYaHei-Bold-GBK-EUC-H")) advance=298;
  }
  if(kind==EXR_PDF_CID_TYPE2 && id==cid) {
    if(cid==1 && em==2048 && !strcmp(name,"Meiryo")) advance=696;
    if(cid==3 && em==2048) {
      if(!strcmp(name,"TimesNewRomanPSMT") || !strcmp(name,"TimesNewRomanPS-BoldMT")) advance=512;
      if(!strcmp(name,"ArialMT") || !strcmp(name,"Arial-BoldMT") ||
         !strcmp(name,"AlbanyAMT") || !strcmp(name,"AlbanyAMT,Bold")) advance=569;
      if(!strcmp(name,"Calibri")) advance=463;
      if(!strcmp(name,"Tahoma")) advance=640;
    }
    if(cid==3 && em==256 && !strcmp(name,"\x82\x6c\x82\x72\x83\x53\x83\x56\x83\x62\x83\x4e")) advance=128;
    if(cid==3 && em==2048 && !strcmp(name,"SymbolMT")) advance=512;
    if(cid==3 && em==1000 && !strcmp(name,"MT-Extra")) advance=310;
    if(cid==4 && em==1000 && !strncmp(name,"Z@R",3) && strstr(name,".tmp")) advance=277;
    if(cid==16076 && em==256 && !strncmp(name,"lroSVbN",7)) advance=78;
  }
  return advance && id && id<(unsigned long)face->num_glyphs &&
    !FT_Load_Glyph(face,id,FT_LOAD_NO_SCALE|FT_LOAD_IGNORE_TRANSFORM) &&
    face->glyph->format==FT_GLYPH_FORMAT_OUTLINE && !face->glyph->outline.n_points &&
    face->glyph->advance.x==(FT_Pos)advance;
}
static text_subset *text_subset_face(text_lookup *l,const exr_pdf_text_glyph *g,
                                     const exr_pdf_font_info *info,int cff,int prepare,exr_error *error) {
  const char *name=info->base_name;
  if(strlen(name)>7 && name[6]=='+') name+=7;
  unsigned i=0;
  while(i<l->subset_count && l->subsets[i].font!=g->font) i++;
  if(i==16) return NULL;
  text_subset *subset=l->subsets+i;
  if(i==l->subset_count) {
    l->subset_count++; subset->font=g->font;
    if(!l->library && FT_Init_FreeType(&l->library)) return NULL;
    if(FT_New_Memory_Face(l->library,info->program,(FT_Long)info->program_size,info->program_index,&subset->face))
      return NULL;
    if((cff && !FT_IS_CID_KEYED(subset->face)) ||
       (info->kind==EXR_PDF_TRUETYPE && FT_Select_Charmap(subset->face,FT_ENCODING_APPLE_ROMAN) &&
        FT_Select_Charmap(subset->face,FT_ENCODING_MS_SYMBOL))) {
      FT_Done_Face(subset->face);subset->face=NULL;return NULL;
    }
  }
  if(prepare && subset->face && !subset->prepared) {
    subset->prepared=1;
    if(!prepare_latin(l,subset,info,name,error)) return NULL;
    if(exr_pdf_unmapped_identity(g->font)) {
      subset->identity_profile=identity_profile(l,subset->face,name,cff);
      if(subset->identity_profile==JP_ADOBE) {
        unsigned vertical;
        if(exr_pdf_cjk_open("Identity-H","Japan1",&vertical,&subset->japan,error)!=EXR_OK) return NULL;
      }
    }
    size_t length=strlen(name);
    if(cff && length>11 && (!strcmp(name+length-11,"-Identity-H") || !strcmp(name+length-11,"-Identity-V")))
      length-=11;
    for(size_t j=0;l->fonts && j<l->fonts->base_count;j++) {
      const char *post=FT_Get_Postscript_Name(l->fonts->faces[j].face);
      if(!post || length!=strlen(post) || memcmp(name,post,length)) continue;
      if(!cff && subset->face->units_per_EM!=l->fonts->faces[j].face->units_per_EM) continue;
      subset->reference=index_reference(l,j,cff,error);
      break;
    }
  }
  return subset->face ? subset : NULL;
}
static uint32_t resolve_shape(text_lookup *l,const exr_pdf_text_glyph *g,uint32_t *tail,unsigned *fragment,
                              const char **run,exr_error *error) {
  const exr_pdf_font_info *info=exr_pdf_font_description(g->font);
  if(info->kind==EXR_PDF_TYPE3) return exr_pdf_blackboard_scalar(l->file,g->font,g->character.cid);
  int cff=info->kind==EXR_PDF_CID_TYPE0 && info->program_type && !strcmp(info->program_type,"CIDFontType0C");
  int named=info->kind==EXR_PDF_TYPE1 && info->program_type && !strcmp(info->program_type,"Type1C") &&
    g->character.glyph_name && g->character.glyph_name[0]=='g';
  int type1=info->kind==EXR_PDF_TYPE1;
  if(!info->program || !info->base_name ||
      (!cff && !type1 && info->kind!=EXR_PDF_CID_TYPE2 && info->kind!=EXR_PDF_TRUETYPE)) return 0;
  const char *name=info->base_name;
  if(strlen(name)>7 && name[6]=='+') name+=7;
  int dots=info->composite && g->character.cid==258 && g->character.width==1000 &&
    info->encoding_name && !strcmp(info->encoding_name,"Identity-H") &&
    (!strcmp(name,"SimSun-GBK-EUC-H") || !strcmp(name,"\xe5\xae\x8b\xe4\xbd\x93-GBK-EUC-H"));
  text_subset *subset=text_subset_face(l,g,info,cff,1,error);
  if(!subset) return 0;
  text_reference *ref=subset->reference;
  if(type1) {
    FT_Face face=subset->face;
    if(!FT_HAS_GLYPH_NAMES(face)) return 0;
    const char *glyph=g->character.glyph_name;
    FT_UInt index=glyph ? FT_Get_Name_Index(face,(FT_String *)glyph) : 0;
    if(!g->character.unicode_mapped && glyph && !strcmp(glyph,"g3") &&
       checked_space(face,index,g->character.cid,name,info->kind)) return 32;
    if(!glyph && (!FT_Select_Charmap(face,FT_ENCODING_ADOBE_CUSTOM) ||
                  !FT_Select_Charmap(face,FT_ENCODING_ADOBE_STANDARD)))
      index=FT_Get_Char_Index(face,g->character.cid);
    *fragment=tip_angle(l,g,face,index,name);
    if(*fragment) return 0;
    uint32_t cp=reviewed_outline(l,face,index,g->character.cid,name,run);
    if(cp || *run || !named || g->character.unicode_mapped) return cp;
    return named_equation(l,face,&g->character);
  }
  FT_UInt id=cff ? g->character.cid :
    g->character.glyph_known ? g->character.glyph : FT_Get_Char_Index(subset->face,g->character.cid);
  uint64_t key,check;
  if(info->kind==EXR_PDF_TRUETYPE && !id && subset->face->charmap &&
     subset->face->charmap->encoding==FT_ENCODING_MS_SYMBOL)
    id=FT_Get_Char_Index(subset->face,0xf000+g->character.cid);
  if(subset->latin && id<(unsigned long)subset->face->num_glyphs)
    return pdf_latin_scalar(subset->latin[id],g->character.unicode_mapped,run);
  if(!g->character.unicode_mapped && checked_space(subset->face,id,g->character.cid,name,info->kind)) return 32;
  if(!g->character.unicode_mapped || g->character.text.size==3) {
    uint32_t cp=reviewed_outline(l,subset->face,id,g->character.cid,name,run);
    if(cp || *run || g->character.unicode_mapped || (info->kind==EXR_PDF_TRUETYPE && info->encoding_name)) return cp;
  }
  if(subset->identity_profile && id && id<(unsigned long)subset->face->num_glyphs && id==g->character.cid) {
    uint32_t cp=identity_scalar(subset,id);
    if(cp) return cp;
  }
  if(!g->character.unicode_mapped && info->kind==EXR_PDF_CID_TYPE2) {
    if(info->encoding_name && !strcmp(info->encoding_name,"Identity-H") && g->character.glyph_known) {
      uint32_t math=equation_scalar(l,subset->face,name,id);
      if(math) return math;
    }
    uint32_t base=component_pair(l,g->font,subset->face,id,tail);
    if(base) return base;
  }
  if(!dots && (!ref || !ref->count)) return 0;
  if(!load_shape(l,subset->face,id,&key)) return 0;
  if(dots && horizontal_ellipsis(subset->face)) return 0x2026;
  if(!ref || !ref->count) return 0;
  if(cff) key=topology(&subset->face->glyph->outline);
  size_t lo=0,hi=ref->count;
  while(lo<hi) {
    size_t mid=lo+(hi-lo)/2;
    if(ref->items[mid].hash<key) lo=mid+1; else hi=mid;
  }
  if(lo==ref->count || ref->items[lo].hash!=key) return 0;
  if(cff) {
    uint32_t result=0;
    for(size_t j=lo;j<ref->count && ref->items[j].hash==key;j++) {
      const text_shape *item=ref->items+j;
      if(j-lo>=64 || !load_shape(l,ref->face,item->glyph,&check)) return 0;
      if(!cff_match(subset->face,ref->face)) continue;
      if(!item->scalar || (result && result!=item->scalar)) return 0;
      result=item->scalar;
    }
    return result;
  }
  const text_shape *match=select_shape(l,subset->face,id,ref,lo);
  if(!match || !load_shape(l,ref->face,match->glyph,&check) ||
     !same_shape(&subset->face->glyph->outline,&ref->face->glyph->outline)) return 0;
  if(match->scalar&EXR_PDF_LETTER_PAIR) {
    *tail=match->scalar&255;
    return (match->scalar>>8)&255;
  }
  return match->scalar;
}
static uint32_t explicit_conflict_scalar(text_lookup *l,const exr_pdf_text_glyph *g) {
  const exr_pdf_font_info *info=exr_pdf_font_description(g->font);
  if(info->kind!=EXR_PDF_CID_TYPE2 || !info->composite || info->vertical ||
     !info->program || !info->base_name || !info->encoding_name ||
     strcmp(info->encoding_name,"Identity-H")) return 0;
  const char *name=info->base_name;
  if(strlen(name)>7 && name[6]=='+') name+=7;
  int known=0;
  for(size_t i=0;i<sizeof(verified_families)/sizeof(*verified_families);i++)
    if(!strcmp(verified_families[i],name)) { known=1;break; }
  if(!known) return 0;
  text_subset *subset=text_subset_face(l,g,info,0,0,NULL);
  if(!subset || !g->character.glyph_known || !g->character.glyph) return 0;
  return verified_family_scalar(l,subset->face,g->character.glyph,name);
}

/* Preserve content order and the exact mapping of each glyph. Inferred
   separators occupy gaps between the UTF-8 ranges, with no invented quad. */
typedef struct {
  text_lookup lookup;
  exr_buffer bytes;
  exr_text_region *regions;
  size_t count,capacity;
  exr_pdf_text_cursor cursor;
  int fragments;
  unsigned plots,legacy,fractions;
} text_builder;
#include "pdf_plot_text.h"

static char mapped_separator(const text_builder *b,const exr_pdf_text_glyph *g) {
  size_t at;
  uint32_t cp;
  if(!b->bytes.size || !g->separator) return 0;
  at=b->bytes.size-1;
  while(at && ((unsigned char)b->bytes.data[at]&0xc0)==0x80) at--;
  if(!exr_next(b->bytes.data,b->bytes.size,&at,&cp) || exr_fixed_text_space(cp)) return 0;
  at=0;
  if(!exr_next(g->character.text.utf8,g->character.text.size,&at,&cp) || exr_fixed_text_space(cp)) return 0;
  return g->separator;
}
#include "pdf_type3_text.h"
/* A Type 1 math font can store a three-em descender for extensible
   delimiters. A small accent in the same font must not cover the line
   below. Some simple TrueType fonts also include considerable leading
   above cap height, obscuring adjacent table rows. Only tighten cells
   when the embedded outline confirms the ink fits. */
static void measured_bounds(text_lookup *l,const exr_pdf_text_glyph *g,
                            const exr_pdf_font_info *f,double *lo,double *hi) {
  unsigned code=g->character.cid;
  if(!f->program || code>255) return;
  int latin=f->kind==EXR_PDF_TRUETYPE;
  double center=(*lo+*hi)*.5;
  if(latin) {
    if(*hi-*lo<1500 || *hi<=1000 || center<=0 || center>=500 ||
       f->cap_height<=0 || f->cap_height>center+500 || (f->flags&4) ||
       code<33 || code>126 || !f->encoding_name || strcmp(f->encoding_name,"WinAnsiEncoding") ||
       !g->character.glyph_name || g->character.text.size!=1 ||
       (unsigned char)g->character.text.utf8[0]!=code) return;
    const char *expected=exr_pdf_encoding_glyph("WinAnsiEncoding",code);
    if(!expected || strcmp(expected,g->character.glyph_name)) return;
  } else if(*lo>=-1500 || *hi<=0 || *hi-*lo<=2000) return;
  text_extents **slots=l->extents[latin];
  unsigned i=0;
  while(i<2 && slots[i] && slots[i]->font!=g->font) i++;
  if(i==2) return;
  text_extents *u=slots[i];
  if(!u) {
    u=calloc(1,sizeof(*u));if(!u) return;
    slots[i]=u;u->font=g->font;
    if((!l->library && FT_Init_FreeType(&l->library)) ||
       FT_New_Memory_Face(l->library,f->program,(FT_Long)f->program_size,f->program_index,&u->face)) return;
  }
  FT_Face face=u->face;
  if(!face || !face->units_per_EM) return;
  double *q=u->bounds[code];
  if(q[0]==q[1]) {
    q[0]=*lo;q[1]=*hi;
    const char *name=g->character.glyph_name;
    FT_UInt id=0;
    if(latin) {
      if(!FT_Select_Charmap(face,FT_ENCODING_UNICODE)) id=FT_Get_Char_Index(face,code);
    } else if(name) id=FT_Get_Name_Index(face,(FT_String *)name);
    else if(!f->encoding_name && (!FT_Select_Charmap(face,FT_ENCODING_ADOBE_CUSTOM) ||
       !FT_Select_Charmap(face,FT_ENCODING_ADOBE_STANDARD))) id=FT_Get_Char_Index(face,code);
    if(id && !FT_Load_Glyph(face,id,FT_LOAD_NO_SCALE|FT_LOAD_IGNORE_TRANSFORM|FT_LOAD_NO_BITMAP) &&
       face->glyph->format==FT_GLYPH_FORMAT_OUTLINE) {
      FT_Glyph_Metrics *m=&face->glyph->metrics;
      double scale=1000.0/face->units_per_EM;
      double a=((double)m->horiBearingY-m->height)*scale,b=m->horiBearingY*scale;
      if(a<b && a>=*lo && b<=*hi) {
        if(latin) {
          /* Preserve the original center and at least one em, expanding
             symmetrically for descenders or other protruding ink. */
          double half=fmax(500,fmax(center-a,b-center));
          q[0]=center-half;q[1]=center+half;
        } else {
          /* An above-baseline mark can sit directly over a subscript.
             Its empty space down to the baseline belongs to neither. */
          q[0]=a;q[1]=b;
        }
      }
    }
  }
  *lo=q[0];*hi=q[1];
}
static int overlapping_rows(const double *p,const double *q) {
  /* The midline of each cell must lie inside the other. */
  return fabs((p[1]-q[1])+(p[5]-q[5]))<fmin(p[5]-p[1],q[5]-q[1]);
}
/* Compressed closing punctuation often has a full-em font width but only
   a half-em advance. Use the next origin on the same line as the boundary.
   Preserve the UTF-8 and the provider's hit-test order. */
static void adjacent_cells(text_builder *b,exr_text_region *r) {
  exr_text_region *prev=b->regions+b->count-1;
  const char *s=b->bytes.data;
  double *q=r->quad,*p=prev->quad;
  int digit=r->end-r->start==1 && s[r->start]>='0' && s[r->start]<='9';
  if(prev->flags || q[0]!=q[6] || q[1]!=q[3] || p[0]!=p[6] || p[1]!=p[3] || q[5]<=q[1]) return;
  /* A font change can insert a synthetic space between two adjacent
     regions. Never cross an inferred line break. */
  if(prev->end!=r->start && !(digit && prev->end+1==r->start && s[prev->end]==' ')) return;
  if(digit && q[0]<q[2] && prev->end-prev->start==1 && s[prev->start]==' ') {
    /* Some page numbers are placed over a run of positioning spaces.
       Visit each contiguous run at most once. Other rows are unaffected. */
    size_t end=prev->end;
    for(size_t j=b->count;j;j--) {
      exr_text_region *space=b->regions+j-1;
      if(space->flags || space->end!=end || end-space->start!=1 || s[space->start]!=' ') break;
      double *a=space->quad;
      if(a[0]==a[6] && a[1]==a[3] && a[0]<a[2] && q[0]<a[2] && a[0]<q[2] && overlapping_rows(a,q))
        a[2]=a[4]=fmax(a[0],q[0]);
      end=space->start;
    }
    return;
  }
  if((digit || r->end-r->start==3) && p[0]<p[2] &&
     q[0]<p[2] && p[0]<q[2] && q[0]<q[2]) {
    size_t at=r->start;uint32_t close,next;
    if(digit) {
      /* Numeric runs often switch from a full-width CJK font to a
         proportional face. Require each vertical midpoint to fall
         inside the other cell before shortening punctuation or blanks. */
      if(!overlapping_rows(p,q)) return;
    } else if(p[1]!=q[1] || p[5]!=q[5] || !exr_next(s,r->end,&at,&next) || at!=r->end ||
              !((next>=0x3041 && next<=0x30ff) || (next>=0x3400 && next<=0x4dbf) ||
                (next>=0x4e00 && next<=0x9fff) || (next>=0xac00 && next<=0xd7a3))) return;
    /* A spacing correction can move a glyph back over a preceding blank.
       Only the unoccupied portion is still a selectable space. */
    if(prev->end-prev->start==1 && exr_fixed_text_space((unsigned char)s[prev->start])) {
      p[2]=p[4]=fmax(p[0],q[0]);
      return;
    }
    double step=q[0]-p[0],width=p[2]-p[0];
    at=prev->start;
    if(step<.25*width || (!digit && step>.75*width) || prev->end-at!=3 ||
       !exr_next(s,prev->end,&at,&close) || at!=prev->end) return;
    if(close==0x3001 || close==0x3002 || (close>=0x3009 && close<=0x3011 && (close&1)) ||
       close==0xff09 || close==0xff0c || close==0xff0e || close==0xff3d || close==0xff5d ||
       close==0x2019 || close==0x201d || (digit && (close==0xff1a || close==0xff1b)))
      p[2]=p[4]=q[0];
  }
  /* Some exports place an empty paragraph on each line behind the
     artwork. Anchor interior blank lines as carets, leaving possible
     trailing and leading spaces at the ends of the run intact. */
  if(b->count<2 || r->end-r->start!=1 || s[r->start]!=' ' ||
     prev->end-prev->start!=1 || s[prev->start]!=' ' || p[0]!=q[0]) return;
  exr_text_region *first=prev-1;
  double *f=first->quad,em=q[5]-q[1],gap=p[1]-q[1];
  if(first->flags || first->end!=prev->start || first->end-first->start!=1 ||
     s[first->start]!=' ' || f[0]!=q[0] || f[0]!=f[6] || f[1]!=f[3] ||
     gap<em || gap>3*em || fabs(f[1]-p[1]-gap)>.01*em ||
     fabs(f[5]-f[1]-em)>.01*em || fabs(p[5]-p[1]-em)>.01*em) return;
  p[2]=p[4]=q[0];
}
static exr_status collect_text(void *context,const exr_pdf_text_glyph *g,exr_error *e) {
  text_builder *b=context; exr_text_region r={0}; size_t i,n=g->character.text.size;
  const exr_pdf_font_info *font=exr_pdf_font_description(g->font); double points[8];
  size_t maximum=(size_t)64*1024*1024/sizeof(r);
  if(!n) return EXR_OK;
  const char *utf8=g->character.text.utf8;
  char resolved[256];
  size_t decoded=0;
  uint32_t explicit_cp=0;
  /* A printable ASCII destination on a glyph whose reviewed outline names a
     different character is a broken producer map (renumbered subsets or
     punctuation mapped to space). Keep explicit non-ASCII mappings so math
     alphabets, compatibility forms and language punctuation stay faithful. */
  if(g->character.unicode_mapped && n && !(n==1 && !utf8[0]) &&
     !(n==3 && !memcmp(utf8,"\xef\xbf\xbd",3)) &&
     exr_next(utf8,n,&decoded,&explicit_cp) && decoded==n &&
     explicit_cp>=0x20 && explicit_cp<=0x7e) {
    uint32_t verified=explicit_conflict_scalar(&b->lookup,g);
    if(verified && verified!=explicit_cp) {
      n=exr_pdf_encode_scalar(verified,resolved);
      utf8=resolved;
    }
  }
  /* A control slot with no character in WinAnsi can be an unresolved
     index in one copy of a repeated diagram. Never decode it by code. */
  if(n==3 && !memcmp(utf8,"\xef\xbf\xbd",3) && font->kind==EXR_PDF_TRUETYPE &&
     font->program && font->encoding_name && !strcmp(font->encoding_name,"WinAnsiEncoding") &&
     g->character.unicode_mapped && !g->character.glyph_name && g->character.cid<32 &&
     g->character.cid==font->first_char && g->rendering_mode==0) {
    r.flags|=16384u<<8; b->fragments=1;
  }
  if(g->rendering_mode==3 && font->kind==EXR_PDF_TYPE1 && !font->program &&
     !font->encoding_name && !g->character.unicode_mapped && font->base_name &&
     !strcmp(font->base_name,"Times-Roman") && g->character.cid<=255) {
    unsigned byte=g->character.cid;
    if(byte>=129 && byte<=152 && !g->character.width && n==3 && !memcmp(utf8,"\xef\xbf\xbd",3))
      b->fractions++;
    if((byte==176 || byte==215) && n==3 && !memcmp(utf8,"\xef\xbf\xbd",3)) {
      n=exr_pdf_encode_scalar(byte,resolved);utf8=resolved;
    }
    if(!byte || byte==239) b->legacy++;
    if(!byte || byte>=128 || (byte>='0' && byte<='9')) {
      r.flags|=(4096+byte)<<8;
      b->fragments=1;
    }
  }
  if(n==3 && !memcmp(utf8,"\xef\xbf\xbd",3) && font->kind==EXR_PDF_TRUETYPE &&
     !font->program && font->encoding_name && !strcmp(font->encoding_name,"WinAnsiEncoding") &&
     font->base_name && !strcmp(font->base_name,"Arial") && !g->character.glyph_name &&
     g->character.unicode_mapped && (g->character.cid==10 || g->character.cid==13)) {
    resolved[0]=(char)g->character.cid; utf8=resolved; n=1;
  }
  if(font->kind==EXR_PDF_TYPE3 && ((n==3 && !memcmp(utf8,"\xef\xbf\xbd",3)) ||
     (!g->character.unicode_mapped && n>=2 && !utf8[0]))) {
    unsigned cp=type3_recover(&b->lookup,g);
    if(cp) { n=exr_pdf_encode_scalar(cp,resolved); utf8=resolved; }
  }
  int nul=n==1 && !utf8[0] && g->character.unicode_mapped && font->kind==EXR_PDF_CID_TYPE2;
  if(nul || (n==3 && !memcmp(utf8,"\xef\xbf\xbd",3) &&
     (!g->character.unicode_mapped || (font->program && font->kind!=EXR_PDF_TYPE3)))) {
    unsigned code=exr_pdf_tex_fragment(font,&g->character);
    uint32_t tail=0;
    uint32_t scalar=code || g->character.unicode_mapped ? 0 : exr_pdf_supplement_scalar(g->font,g->character.cid);
    const char *run=NULL;
    if(!code && !scalar) scalar=resolve_shape(&b->lookup,g,&tail,&code,&run,e);
    if(run && !nul) {
      utf8=run;n=strlen(run);
      if((r.flags>>8)==16384) r.flags&=255;
    }
    if(code) { r.flags|=code<<8;b->fragments=1; }
    if(e && e->code!=EXR_OK) return e->code;
    /* Some producers use a single NUL for a Latin ligature. Only an
       exact reference outline for a ligature may replace that value. */
    if(nul && (scalar<0xfb00 || scalar>0xfb06)) scalar=0;
    if(scalar) {
      if((r.flags>>8)==16384) r.flags&=255;
      if((scalar==0x23df || scalar==0x23af) && font->kind==EXR_PDF_TYPE1 &&
         g->character.glyph_name) {
        const char *glyph=g->character.glyph_name;
        unsigned part=!strcmp(glyph,"dcurlyleft") ? 2048 : !strcmp(glyph,"udcurlymod") ? 2049 :
          !strcmp(glyph,"dcurlymid") ? 2050 : !strcmp(glyph,"dcurlyright") ? 2051 : 0;
        if(part) { r.flags|=part<<8; b->fragments=1; }
      }
      n=exr_pdf_encode_scalar(scalar,resolved); utf8=resolved;
      if(tail) {
        char extra[256];size_t k=exr_pdf_encode_scalar(tail,extra);
        memcpy(resolved+n,extra,k);n+=k;
      }
    }
  }
  if(n==3 && !memcmp(utf8,"\xef\xbf\xbd",3) && g->rendering_mode==3 &&
     font->kind==EXR_PDF_CID_TYPE2 && g->character.cid==65535 && g->character.unicode_mapped &&
     font->encoding_name && !strcmp(font->encoding_name,"Identity-H")) {
    r.flags|=PLOT_MARK; b->plots++;
  }
  char separator=mapped_separator(b,g);
  if(n+(separator!=0)>((size_t)32*1024*1024-1)-b->bytes.size || b->count==maximum)
    return exr_fail(e,EXR_LIMIT,"PDF text snapshot exceeds byte/region budget");
  if(b->count==b->capacity) {
    size_t next=b->capacity ? b->capacity*2 : 64; exr_text_region *copy;
    if(next>maximum) next=maximum;
    copy=realloc(b->regions,next*sizeof(r)); if(!copy) return exr_fail(e,EXR_MEMORY,"PDF text regions allocation failed");
    b->regions=copy; b->capacity=next;
  }
  if(separator && !exr_append(&b->bytes,&separator,1)) return exr_fail(e,EXR_MEMORY,"PDF text allocation failed");
  r.start=b->bytes.size; r.end=r.start+n;
  if(font->kind==EXR_PDF_TYPE3) memcpy(points,font->type3_quad,sizeof(points));
  else if(font->vertical) {
    /* First edge follows vertical text advance; thickness is declared width. */
    double x=g->character.vertical_x,y=g->character.vertical_y,w=g->character.width,a=g->character.vertical_advance;
    double p[8]={x-w/2,y,x-w/2,y+a,x+w/2,y+a,x+w/2,y}; memcpy(points,p,sizeof(p)); r.flags|=EXR_REGION_VERTICAL;
  } else {
    double lo=font->descent,hi=font->ascent;
    if(!r.flags && (font->kind==EXR_PDF_TYPE1 || (font->kind==EXR_PDF_TRUETYPE &&
       hi-lo>=1500 && utf8==g->character.text.utf8))) measured_bounds(&b->lookup,g,font,&lo,&hi);
    double p[8]={0,lo,g->character.width,lo,g->character.width,hi,0,hi}; memcpy(points,p,sizeof(p));
  }
  if(g->rendering_mode==3 || g->rendering_mode==7) r.flags|=EXR_REGION_INVISIBLE;
  for(i=0;i<4;i++) {
    r.quad[i*2]=g->transform[0]*points[i*2]+g->transform[2]*points[i*2+1]+g->transform[4];
    r.quad[i*2+1]=g->transform[1]*points[i*2]+g->transform[3]*points[i*2+1]+g->transform[5];
    if(!isfinite(r.quad[i*2]) || !isfinite(r.quad[i*2+1]) || fabs(r.quad[i*2])>1e7 || fabs(r.quad[i*2+1])>1e7)
      return exr_fail(e,EXR_LIMIT,"PDF text quad exceeds coordinate budget");
  }
  if(!exr_append(&b->bytes,utf8,n)) return exr_fail(e,EXR_MEMORY,"PDF text allocation failed");
  if(b->count && !r.flags && font->kind!=EXR_PDF_TYPE3) adjacent_cells(b,&r);
  b->cursor=(exr_pdf_text_cursor){r.start,r.end};
  b->regions[b->count++]=r; return EXR_OK;
}
const exr_pdf_mcid_range *exr_pdf_text_mcids(const exr_fixed_text *text,size_t *count) {
  size_t bytes;
  const exr_pdf_mcid_range *ranges=exr_fixed_text_extra(text,&bytes);
  if(count) *count=bytes/sizeof(*ranges);
  return ranges;
}
static exr_status text(void *context,size_t page,const exr_control *control,exr_fixed_text **out,exr_error *e) {
  pdf_document *d=context; text_builder b={0}; exr_pdf_page_content content={0}; exr_status status=reader(d,page,control,e);
  exr_pdf_mcid_range *ranges=NULL; size_t count=0;
  b.lookup.fonts=d->font;b.lookup.control=control;b.lookup.file=d->file;
  *out=NULL; if(status!=EXR_OK) return status;
  if(page>=d->count) return exr_fail(e,EXR_ARGUMENT,"PDF page is out of range");
  exr_pdf_control(d->file,control);
  status=exr_control_cancel(control,e);
  if(status==EXR_OK) status=exr_pdf_content(d->file,d->pages[page].contents,&content,e);
  if(status==EXR_OK) status=exr_pdf_marked_text_ops(d->file,d->pages[page].resources,content.data,content.size,
    collect_text,&b,&b.cursor,&ranges,&count,control,e);
  if(status==EXR_OK && (b.plots || b.legacy || b.fractions))
    status=plot_recover(&b,&content,ranges,count,control,e);
  if(status==EXR_OK && b.fragments)
    status=exr_pdf_tex_compose(&b.bytes,b.regions,&b.count,ranges,count,control,e);
  if(status==EXR_OK) status=exr_fixed_text_create_extra(b.bytes.data,b.bytes.size,b.regions,b.count,
    ranges,count*sizeof(*ranges),control,out,e);
  release_lookup(&b.lookup);
  free(ranges); free(content.owned); free(b.bytes.data); free(b.regions);
  if(status!=EXR_OK) discard_reader(d); else exr_pdf_operation_end(d->file);
  return status;
}
/* ISO 32000 text strings: PDFDocEncoding, BOM UTF-16BE and PDF 2 UTF-8.
   Do not reuse font encodings: Info text is unrelated to a page font. */
exr_status exr_pdf_metadata_string(exr_pdf_file *file,uint32_t id,char **out,exr_error *e) {
  static const uint16_t accents[]={0x02d8,0x02c7,0x02c6,0x02d9,0x02dd,0x02db,0x02da,0x02dc};
  static const uint16_t symbols[]={0x2022,0x2020,0x2021,0x2026,0x2014,0x2013,0x0192,0x2044,0x2039,0x203a,0x2212,0x2030,0x201e,0x201c,0x201d,0x2018,0x2019,0x201a,0x2122,0xfb01,0xfb02,0x0141,0x0152,0x0160,0x0178,0x017d,0x0131,0x0142,0x0153,0x0161,0x017e};
  exr_status status; const exr_pdf_value *v; const unsigned char *data; size_t size,at=0; int utf16=0,utf8=0; exr_buffer b={0};
  *out=NULL; status=exr_pdf_resolve(file,id,&id,e); if(status!=EXR_OK) return status;
  v=exr_pdf_value_at(file,id); if(!v || v->kind==EXR_PDF_NULL) return EXR_OK;
  if(v->kind!=EXR_PDF_STRING) return exr_fail(e,EXR_FORMAT,"PDF metadata value is not a text string");
  data=exr_pdf_bytes(file,id,&size); if(size>65536) return exr_fail(e,EXR_LIMIT,"PDF metadata value exceeds 64 KiB");
  if(size>=2 && data[0]==0xfe && data[1]==0xff) { utf16=1; at=2; }
  else if(size>=3 && data[0]==0xef && data[1]==0xbb && data[2]==0xbf) { utf8=1; at=3; }
  while(at<size) {
    uint32_t cp;
    if(utf16) {
      if(size-at<2) goto invalid;
      cp=((uint32_t)data[at]<<8)|data[at+1]; at+=2;
      if(cp>=0xd800 && cp<=0xdbff) {
        uint32_t low; if(size-at<2) goto invalid;
        low=((uint32_t)data[at]<<8)|data[at+1]; at+=2; if(low<0xdc00 || low>0xdfff) goto invalid;
        cp=0x10000+((cp-0xd800)<<10)+(low-0xdc00);
      } else if(cp>=0xdc00 && cp<=0xdfff) goto invalid;
    } else if(utf8) { if(!exr_next((const char *)data,size,&at,&cp)) goto invalid; }
    else {
      cp=data[at++];
      if(cp==0x7f || cp==0x9f || cp==0xad) goto invalid;
      if(cp>=0x18 && cp<=0x1f) cp=accents[cp-0x18];
      else if(cp>=0x80 && cp<=0x9e) cp=symbols[cp-0x80];
      else if(cp==0xa0) cp=0x20ac;
    }
    if(!cp) goto invalid;
    if(!exr_codepoint(&b,cp)) { status=exr_fail(e,EXR_MEMORY,"PDF metadata allocation failed"); goto done; }
    if(b.size>65536) { status=exr_fail(e,EXR_LIMIT,"Decoded PDF metadata exceeds 64 KiB"); goto done; }
  }
  if(!b.data) b.data=exr_copy("",0);
  if(!b.data) { status=exr_fail(e,EXR_MEMORY,"PDF metadata allocation failed"); goto done; }
  *out=b.data; return EXR_OK;
invalid:
  status=exr_fail(e,EXR_FORMAT,"Invalid PDF metadata text encoding");
done:
  free(b.data); return status;
}
static exr_status merge_xmp(pdf_document *d,const exr_control *control,exr_error *e) {
  uint32_t id; const exr_pdf_value *v; const unsigned char *data; size_t size,i,j,n=0,bytes=0;
  exr_metadata_entry *xmp=NULL,*merged; size_t xcount=0; exr_status status;
  status=exr_pdf_resolve(d->file,exr_pdf_get(d->file,exr_pdf_root(d->file),"Metadata"),&id,e); if(status!=EXR_OK) return status;
  v=exr_pdf_value_at(d->file,id); if(!v || v->kind==EXR_PDF_NULL) return EXR_OK;
  if(v->kind!=EXR_PDF_STREAM) return exr_fail(e,EXR_FORMAT,"PDF Metadata is not a stream");
  status=exr_pdf_stream_data(d->file,id,&data,&size,e); if(status!=EXR_OK) return status;
  status=exr_metadata_read_xmp(data,size,control,&xmp,&xcount,e); if(status!=EXR_OK) return status;
  /* XMP replaces Info values of the same key; repeated XMP values keep order. */
  for(i=0;i<d->metadata_count;i++) {
    for(j=0;j<xcount;j++) if(!strcmp(d->metadata[i].key,xmp[j].key)) break;
    if(j<xcount) { free((void *)d->metadata[i].key); free((void *)d->metadata[i].value); }
    else d->metadata[n++]=d->metadata[i];
  }
  d->metadata_count=n;
  if(xcount>4096-n) { status=exr_fail(e,EXR_LIMIT,"PDF metadata exceeds 4096 values"); goto done; }
  for(i=0;i<n;i++) bytes+=strlen(d->metadata[i].key)+strlen(d->metadata[i].value)+2;
  for(i=0;i<xcount;i++) bytes+=strlen(xmp[i].key)+strlen(xmp[i].value)+2;
  if(bytes>(size_t)8*1024*1024) { status=exr_fail(e,EXR_LIMIT,"PDF metadata exceeds 8 MiB"); goto done; }
  if(xcount) {
    merged=realloc(d->metadata,(n+xcount)*sizeof(*merged)); if(!merged) { status=exr_fail(e,EXR_MEMORY,"PDF metadata merge allocation failed"); goto done; }
    d->metadata=merged; memcpy(d->metadata+n,xmp,xcount*sizeof(*xmp)); d->metadata_count=n+xcount; free(xmp); xmp=NULL;
  }
done:
  exr_metadata_free(xmp,xcount); return status;
}
static exr_status metadata(void *context,const exr_control *control,const exr_metadata_entry **out,size_t *count,exr_error *e) {
  static const char *names[]={"Title","Author","Subject","Keywords","Creator","Producer","CreationDate","ModDate"};
  static const char *keys[]={"http://purl.org/dc/terms/title","http://purl.org/dc/terms/creator","http://purl.org/dc/terms/description","http://ns.adobe.com/pdf/1.3/Keywords","http://ns.adobe.com/xap/1.0/CreatorTool","http://ns.adobe.com/pdf/1.3/Producer","http://ns.adobe.com/xap/1.0/CreateDate","http://ns.adobe.com/xap/1.0/ModifyDate"};
  pdf_document *d=context; uint32_t info; const exr_pdf_value *v; exr_status status; size_t i;
  *out=NULL; *count=0;
  exr_metadata_free(d->metadata,d->metadata_count); d->metadata=NULL; d->metadata_count=0;
  status=reader(d,SIZE_MAX,control,e); if(status!=EXR_OK) return status;
  exr_pdf_control(d->file,control);
  status=exr_pdf_resolve(d->file,exr_pdf_info(d->file),&info,e); if(status!=EXR_OK) goto done;
  v=exr_pdf_value_at(d->file,info); if(!v || v->kind==EXR_PDF_NULL) goto read_xmp;
  if(v->kind!=EXR_PDF_DICT) { status=exr_fail(e,EXR_FORMAT,"PDF Info is not a dictionary"); goto done; }
  d->metadata=calloc(8,sizeof(*d->metadata)); if(!d->metadata) { status=exr_fail(e,EXR_MEMORY,"PDF metadata allocation failed"); goto done; }
  for(i=0;i<8;i++) {
    char *value=NULL; status=exr_control_poll(control,EXR_STAGE_READ,i,8,e); if(status!=EXR_OK) goto done;
    status=exr_pdf_metadata_string(d->file,exr_pdf_get(d->file,info,names[i]),&value,e); if(status!=EXR_OK) goto done;
    if(value) {
      char *key=exr_copy(keys[i],strlen(keys[i])); if(!key) { free(value); status=exr_fail(e,EXR_MEMORY,"PDF metadata key allocation failed"); goto done; }
      d->metadata[d->metadata_count++]=(exr_metadata_entry){key,value};
    }
  }
read_xmp:
  status=merge_xmp(d,control,e); if(status!=EXR_OK) goto done;
  *out=d->metadata; *count=d->metadata_count;
done:
  if(status!=EXR_OK) discard_reader(d); else exr_pdf_operation_end(d->file);
  return status;
}
static exr_status annotations(void *context,size_t page,const exr_control *control,const exr_page_annotation **out,size_t *count,exr_error *e) {
  pdf_document *d=context; exr_status status;
  *out=NULL; *count=0; exr_page_annotations_free(d->annotations,d->annotation_count); d->annotations=NULL; d->annotation_count=0;
  status=reader(d,page,control,e); if(status!=EXR_OK) return status;
  if(page>=d->count) return exr_fail(e,EXR_ARGUMENT,"PDF annotation page is out of range");
  /* Internal destinations need the page object -> index mapping. Only
     materialize that directory for a requested annotation snapshot. */
  if(d->source && !d->indexed && d->pages[page].annotations!=EXR_PDF_NONE) {
    exr_pdf_page_info *pages=NULL; size_t n=0;
    status=paged_reader(d,SIZE_MAX,control,e);
    if(status==EXR_OK) status=exr_pdf_page_index(d->file,&pages,&n,e);
    if(status==EXR_OK && n!=d->count) status=exr_fail(e,EXR_FORMAT,"Changed PDF page count");
    if(status!=EXR_OK) { free(pages); discard_reader(d); return status; }
    free(d->pages); d->pages=pages; d->indexed=1; discard_tree(d);
  }
  exr_pdf_control(d->file,control);
  if(d->pages[page].annotations!=EXR_PDF_NONE) status=exr_pdf_prepare_layers(d->file,&d->layers,e);
  if(status==EXR_OK)
    status=exr_pdf_page_annotations(d->file,d->pages[page].annotations,d->pages,d->count,control,&d->annotations,&d->annotation_count,e);
  if(status!=EXR_OK) discard_reader(d); else { exr_pdf_operation_end(d->file); *out=d->annotations; *count=d->annotation_count; }
  return status;
}
exr_status exr_fixed_open_options_copy(const exr_fixed_open_options *input,exr_fixed_open_options *out,exr_error *e) {
  size_t i,minimum=offsetof(exr_fixed_open_options,control)+sizeof(out->control); memset(out,0,sizeof(*out));
  if(!input) return EXR_OK;
  if(input->struct_size<minimum || input->struct_size>4096) return exr_fail(e,EXR_ARGUMENT,"Invalid fixed open options size");
  for(i=sizeof(*out);i<input->struct_size;i++) if(((const unsigned char *)input)[i]) return exr_fail(e,EXR_ARGUMENT,"Unsupported fixed open options extension");
  if((input->struct_size>offsetof(exr_fixed_open_options,pdf_password) && input->struct_size<offsetof(exr_fixed_open_options,pdf_password)+sizeof(out->pdf_password)) ||
     (input->struct_size>offsetof(exr_fixed_open_options,pdf_password_size) && input->struct_size<offsetof(exr_fixed_open_options,pdf_password_size)+sizeof(out->pdf_password_size)) ||
     (input->struct_size>offsetof(exr_fixed_open_options,pdf_security) && input->struct_size<offsetof(exr_fixed_open_options,pdf_security)+sizeof(out->pdf_security)))
    return exr_fail(e,EXR_ARGUMENT,"Truncated PDF open options field");
  memcpy(out,input,input->struct_size<sizeof(*out) ? input->struct_size : sizeof(*out));
  if(out->pdf_password_size && !out->pdf_password) return exr_fail(e,EXR_ARGUMENT,"Missing PDF password bytes");
  if(out->pdf_password_size>1024) return exr_fail(e,EXR_LIMIT,"PDF password exceeds 1024 bytes");
  if(out->pdf_security && (out->pdf_security->struct_size<sizeof(*out->pdf_security) || out->pdf_security->struct_size>4096))
    return exr_fail(e,EXR_ARGUMENT,"Invalid PDF security info size");
  return EXR_OK;
}
static exr_status geometry(const exr_pdf_page_info *p,exr_page_geometry *g,exr_error *e) {
  for(size_t k=0;k<2;k++) { g->bounds[k]=fmax(p->crop[k],p->media[k]); g->bounds[k+2]=fmin(p->crop[k+2],p->media[k+2]); }
  if(g->bounds[0]>=g->bounds[2] || g->bounds[1]>=g->bounds[3])
    return exr_fail(e,EXR_FORMAT,"PDF page crop has no MediaBox intersection");
  g->unit_scale=p->user_unit; g->rotation=p->rotation;
  return EXR_OK;
}
static exr_status load_geometry(void *context,size_t page,const exr_control *control,exr_page_geometry *out,exr_error *e) {
  pdf_document *d=context;
  exr_status status=paged_reader(d,page,control,e);
  if(status!=EXR_OK) return status;
  status=geometry(&d->pages[page],out,e);
  exr_pdf_operation_end(d->file);
  return status;
}
static exr_status finish_open(pdf_document *d,const char *title,const exr_fixed_open_options *options,
                              exr_fixed_document **out,exr_error *e) {
  exr_fixed_page *pages=NULL; exr_fixed_input input={0}; exr_status status; size_t i;
  size_t first=d->source ? exr_pdf_first_index(d->source) : 0;
  size_t end=d->source ? first+1 : d->count;
  pages=calloc(d->count,sizeof(*pages)); if(!pages) { status=exr_fail(e,EXR_MEMORY,"PDF fixed directory allocation failed"); goto done; }
  for(i=first;i<end;i++) {
    status=exr_control_poll(&options->control,EXR_STAGE_READ,i,d->count,e); if(status!=EXR_OK) goto done;
    status=geometry(&d->pages[i],&pages[i].geometry,e); if(status!=EXR_OK) goto done;
  }
  status=exr_pdf_page_labels(d->file,pages,d->count,strlen(title),&options->control,e);
  if(status!=EXR_OK) {
    if(status==EXR_MEMORY || status==EXR_CANCELLED || status==EXR_IO) goto done;
    /* Optional metadata is all-or-nothing. A bad indirect reference may have
       left a sticky error, so recreate the lazy reader on its next use. */
    for(i=0;i<d->count;i++) { free((void *)pages[i].label); pages[i].label=NULL; }
    discard_reader(d);
  } else exr_pdf_operation_end(d->file);
  input.struct_size=sizeof(input); input.title=title; input.pages=pages; input.page_count=d->count; input.draw=draw;input.draw_ex=draw_ex; input.context=d; input.release=release; input.text=text; input.metadata=metadata; input.annotations=annotations;
  status=exr_control_poll(&options->control,EXR_STAGE_READ,d->count,d->count,e);
  if(status==EXR_OK) status=exr_fixed_create_lazy(&input,d->source ? load_geometry : NULL,out,e);
  if(status==EXR_OK && options->pdf_security) {
    exr_pdf_security_info info={0}; info.struct_size=options->pdf_security->struct_size; info.encrypted=!!d->crypt.revision;
    info.revision=d->crypt.revision; info.key_bits=d->crypt.length*8; info.owner_authenticated=d->crypt.owner;
    info.permissions=info.encrypted ? d->crypt.permissions : UINT32_MAX; info.metadata_encrypted=info.encrypted && d->crypt.metadata;
    memcpy(options->pdf_security,&info,sizeof(info));
  }
done:
  if(pages) for(i=0;i<d->count;i++) free((void *)pages[i].label);
  free(pages); if(status!=EXR_OK) release(d); return status;
}
/* Takes bytes on every path; no second whole-file copy for file-based opens. */
static exr_status open_data(unsigned char *data,size_t size,const char *title,const exr_fixed_open_options *options,
                            exr_mapping *mapping,int mapped,exr_fixed_document **out,exr_error *e) {
  pdf_document *d=NULL; exr_status status;
  if(exr_control_cancel(&options->control,e)!=EXR_OK) {
    if(mapped) exr_unmap(mapping); else free(data);
    return EXR_CANCELLED;
  }
  d=calloc(1,sizeof(*d));
  if(!d) {
    if(mapped) exr_unmap(mapping); else free(data);
    return exr_fail(e,EXR_MEMORY,"PDF document allocation failed");
  }
  d->data=data; d->size=size; d->mapped=mapped;
  if(mapped) { d->mapping=*mapping; memset(mapping,0,sizeof(*mapping)); }
  d->font=options->fallback_font; exr_font_ref(d->font);
  status=exr_pdf_open_password(data,size,mapped ? EXR_STREAM_MAX : EXR_MAX_INPUT,options->pdf_password,options->pdf_password_size,NULL,&options->control,&d->file,e);
  if(status==EXR_ARGUMENT) status=exr_fail(e,EXR_FORMAT,"Invalid PDF bytes");
  if(status==EXR_OK) {
    exr_pdf_crypt_snapshot(d->file,&d->crypt);
    exr_pdf_control(d->file,&options->control);
    status=exr_pdf_pages(d->file,&d->pages,&d->count,e);
  }
  if(status==EXR_OK && !d->count) status=exr_fail(e,EXR_FORMAT,"PDF has no pages");
  if(status!=EXR_OK) { release(d); return status; }
  return finish_open(d,title,options,out,e);
}
exr_status exr_pdf_open_paged(exr_pdf_source *source,const exr_fixed_open_options *options,
                               exr_fixed_document **out,exr_error *e) {
  pdf_document *d=calloc(1,sizeof(*d));
  exr_status status;
  if(!d) { exr_pdf_source_free(source); return exr_fail(e,EXR_MEMORY,"PDF document allocation failed"); }
  d->source=source; d->font=options->fallback_font; exr_font_ref(d->font);
  for(int fast=1;fast>=0;fast--) {
    status=exr_pdf_source_reader(source,fast,options->pdf_password,options->pdf_password_size,NULL,
                                 &options->control,&d->file,&d->count,e);
    if(status!=EXR_OK) break;
    d->pages=calloc(d->count,sizeof(*d->pages));
    if(!d->pages) { status=exr_fail(e,EXR_MEMORY,"PDF page index allocation failed"); break; }
    exr_pdf_crypt_snapshot(d->file,&d->crypt);
    status=paged_reader(d,exr_pdf_first_index(source),&options->control,e);
    if(status!=EXR_FORMAT || !exr_pdf_first_object(source)) break;
  }
  if(status!=EXR_OK) { release(d); return status; }
  return finish_open(d,"",options,out,e);
}
#ifdef EXR_NO_POWERPOINT
static exr_status powerpoint_disabled(exr_error *e) {
  return exr_fail(e,EXR_UNSUPPORTED,"PowerPoint reading is disabled in this build");
}
#endif
exr_status exr_fixed_open_memory(exr_format format,const void *data,size_t size,const exr_fixed_open_options *input,exr_fixed_document **out,exr_error *e) {
  exr_fixed_open_options options; unsigned char *copy; exr_status status;
  if(!out) return exr_fail(e,EXR_ARGUMENT,"Missing fixed document output");
  *out=NULL;
#ifdef EXR_NO_POWERPOINT
  if(format==EXR_PPT || format==EXR_PPTX) return powerpoint_disabled(e);
#else
  /* Let the PPT reader classify empty/truncated bytes as EXR_FORMAT and apply
     its own 256 MiB stream budget. A valid zero-slide PPT still has a CFB. */
  if(format==EXR_PPT) {
    status=exr_fixed_open_options_copy(input,&options,e); if(status!=EXR_OK) return status;
    if(exr_control_cancel(&options.control,e)!=EXR_OK) return EXR_CANCELLED;
    return exr_ppt_open_memory(data,size,&options,out,e);
  }
#endif
  if(!data || !size || size>EXR_MAX_INPUT) return exr_fail(e,size>EXR_MAX_INPUT ? EXR_LIMIT : EXR_ARGUMENT,"Invalid fixed document bytes");
  if(!exr_format_is_fixed(format)) return exr_fail(e,EXR_FORMAT,"No built-in fixed reader for this format");
  status=exr_fixed_open_options_copy(input,&options,e); if(status!=EXR_OK) return status;
  if(exr_control_cancel(&options.control,e)!=EXR_OK) return EXR_CANCELLED;
  copy=malloc(size); if(!copy) return exr_fail(e,EXR_MEMORY,"Fixed input copy allocation failed"); memcpy(copy,data,size);
  if(format==EXR_CBZ) return exr_cbz_open_owned(copy,size,"",&options,out,e);
#ifndef EXR_NO_POWERPOINT
  if(format==EXR_PPTX) return exr_pptx_open_owned(copy,size,"",&options,out,e);
#endif
  return open_data(copy,size,"",&options,NULL,0,out,e);
}
/* Takes ownership of mapping on every path. Used by the streaming library for
   PDF import snapshots and stored PDFs paged into an anonymous mapping. */
exr_status exr_fixed_open_mapped(exr_format format,exr_mapping *mapping,const exr_fixed_open_options *input,
                                 exr_fixed_document **out,exr_error *e) {
  exr_fixed_open_options options; exr_status status;
  if(out) *out=NULL;
  if(!mapping || !mapping->address || !mapping->size) return exr_fail(e,EXR_ARGUMENT,"Invalid mapped fixed document");
  if(format!=EXR_PDF) { exr_unmap(mapping);return exr_fail(e,EXR_UNSUPPORTED,"Mapped fixed reading is available for PDF"); }
  if(!out) { exr_unmap(mapping);return exr_fail(e,EXR_ARGUMENT,"Missing fixed document output"); }
  status=exr_fixed_open_options_copy(input,&options,e);
  if(status!=EXR_OK) { exr_unmap(mapping);return status; }
  return open_data((unsigned char *)mapping->address,mapping->size,"",&options,mapping,1,out,e);
}
exr_status exr_fixed_open(const char *path,const exr_fixed_open_options *input,exr_fixed_document **out,exr_error *e) {
  exr_fixed_open_options options; unsigned char *data=NULL; size_t size=0; exr_status status; const char *title,*at; exr_mapping mapping={0};
  int pptx,mapped;
  if(!out) return exr_fail(e,EXR_ARGUMENT,"Missing fixed document output");
  *out=NULL; if(!path) return exr_fail(e,EXR_ARGUMENT,"Missing fixed document path");
  status=exr_fixed_open_options_copy(input,&options,e); if(status!=EXR_OK) return status;
  if(exr_control_cancel(&options.control,e)!=EXR_OK) return EXR_CANCELLED;
  title=path; for(at=path;*at;at++) if(*at=='/' || *at=='\\') title=at+1;
  at=strrchr(title,'.');
  pptx=at && exr_link_case_equal(at,".pptx");
  if(pptx || (at && exr_link_case_equal(at,".ppt"))) {
#ifdef EXR_NO_POWERPOINT
    return powerpoint_disabled(e);
#else
    if(!pptx) return exr_ppt_open_file(path,&options,out,e);
    status=exr_read(path,&data,&size,e);if(status!=EXR_OK) return status;
    return exr_pptx_open_owned(data,size,title,&options,out,e);
#endif
  }
  if(at && (at[0]=='.' && (at[1]=='c' || at[1]=='C') && (at[2]=='b' || at[2]=='B') && (at[3]=='z' || at[3]=='Z') && !at[4])) return exr_cbz_open_file(path,title,&options,out,e);
  status=exr_map_file(path,&mapping,e);
  mapped=status==EXR_OK;
  if(mapped) {
    data=mapping.address; size=mapping.size;
    if(size>=8 && !memcmp(data,"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1",8)) {
#ifdef EXR_NO_POWERPOINT
      status=powerpoint_disabled(e);
#else
      status=exr_ppt_open_memory(data,size,&options,out,e);
#endif
      exr_unmap(&mapping);return status;
    }
  } else {
    status=exr_read(path,&data,&size,e); if(status!=EXR_OK) return status;
  }
  if(size>=2 && !memcmp(data,"PK",2)) {
    exr_format format=EXR_CUSTOM;
    status=exr_zip_format(data,size,&format,e);
    if(status==EXR_OK && format==EXR_PPTX) {
#ifdef EXR_NO_POWERPOINT
      status=powerpoint_disabled(e);
#else
      if(mapped) {
        if(size>EXR_MAX_INPUT) { exr_unmap(&mapping);return exr_fail(e,EXR_LIMIT,"PPTX input exceeds 128 MiB"); }
        data=malloc(size);
        if(!data) { exr_unmap(&mapping);return exr_fail(e,EXR_MEMORY,"PPTX input allocation failed"); }
        memcpy(data,mapping.address,size);exr_unmap(&mapping);
      }
      return exr_pptx_open_owned(data,size,title,&options,out,e);
#endif
    }
    if(status!=EXR_OK) {
      if(mapped) exr_unmap(&mapping); else free(data);
      return status;
    }
  }
  return open_data(data,size,title,&options,mapped ? &mapping : NULL,mapped,out,e);
}
