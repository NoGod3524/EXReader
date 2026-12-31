/* SPDX-License-Identifier: MIT */
#include "pdf_face_internal.h"
#include FT_TRUETYPE_TABLES_H
typedef struct { uint32_t first,last; size_t offset; unsigned constant; } width_range;
typedef struct { width_range *ranges; size_t count,capacity; double *values; size_t value_count,value_capacity; unsigned dimension; } width_table;
typedef struct { uint32_t code; uint16_t cid,bytes; } cid_override;
struct exr_pdf_font {
  exr_pdf_font_info info; exr_pdf_cmap *unicode; exr_pdf_cjk *cjk;
  const char *base_encoding;
  char *names[256]; double simple[256],default_width,default_vertical[2];
  unsigned explicit_default,standard_metrics,symbolic,indexed_latin,blackboard,adobe_identity;
  unsigned bitmap_profile,unicode_borrowed;
  uint32_t *supplement; /* Text-only fallback. Never changes glyph selection. */
  uint16_t *cid_map;
  cid_override *overrides;
  unsigned override_count;
  width_table widths,vertical;
  const unsigned char *cid_glyphs; size_t cid_glyph_size;
  uint32_t charprocs,resources; double matrix[6];
  FT_Face face;
  FT_Library library;
};
typedef struct { exr_pdf_file *file; exr_pdf_font_session *session; const exr_control *control; exr_error error; } font_reader;
/* Keep source glyph IDs separate from the extracted text. Some Type 3
   writers put the glyph index of a Latin TrueType face in a uni0000xxxx
   name. Only infer ASCII when several independent Differences agree on
   the entire printable range that is actually present. */
static int indexed_latin(const exr_pdf_font *font) {
  unsigned matches=0;
  if(font->info.kind!=EXR_PDF_TYPE3) return 0;
  const char *family=font->info.base_name;
  if(family && strlen(family)>7 && family[6]=='+') family+=7;
  int palatino=family && !strcmp(family,"PalatinoLinotype-Roman");
  int yahei=family && !strcmp(family,"MicrosoftYaHei");
  for(unsigned i=32;i<=126;i++) {
    const char *name=font->names[i];
    if(!name || !strcmp(name,".notdef")) continue;
    if(strncmp(name,"uni0000",7) || strlen(name)!=11) return 0;
    unsigned index=0;
    for(unsigned k=7;k<11;k++) {
      unsigned c=(unsigned char)name[k];
      if(c>='A' && c<='F') c+='a'-'A';
      if(c>='0' && c<='9') index=index*16+c-'0';
      else if(c>='a' && c<='f') index=index*16+c-'a'+10;
      else return 0;
    }
    /* Require agreement for every declared printable slot, including
       nonconsecutive punctuation in Palatino's original glyph order. */
    unsigned expected=i-29;
    if(palatino) {
      if(i>='A' && i<='Z') expected=i-62;
      else if(i>='a' && i<='z') expected=i+41;
      else if(i>='0' && i<='9') expected=i+294;
      else if(i==32) expected=561;
      else if(i==40 || i==41) expected=i+467;
      else if(i==45) expected=556;
      else return 0;
    } else if(yahei) expected=i==32 ? 3 : i-26;
    if(index!=expected) return 0;
    matches++;
  }
  return matches>=3;
}
static int family_is(const char *font,const char *family) {
  size_t n=strlen(family);
  if(strncmp(font,family,n)) return 0;
  font+=n;
  while(*font>='0' && *font<='9') font++;
  return !*font;
}
/* Adobe glyph names omit some math alphabets and sized operators.
   The entries are restricted to the corresponding font families.
   https://www-archive.mozilla.org/projects/mathml/fonts/encoding/cmex
   https://www-archive.mozilla.org/projects/mathml/fonts/encoding/cmsy
   https://www-archive.mozilla.org/projects/mathml/fonts/encoding/cmmi */
static uint32_t extension_symbol(const char *name,unsigned code) {
  static const uint16_t fences[]={40,41,91,93,0x230a,0x230b,0x2308,0x2309,123,125,0x27e8,0x27e9};
  static const uint16_t large[]={0x2211,0x220f,0x222b,0x22c3,0x22c2,0x2a04,0x22c0,0x22c1};
  static const struct {const char *name;uint16_t scalar;} forms[]={
    {"parenleft",40},{"parenright",41},{"bracketleft",91},{"bracketright",93},
    {"braceleft",123},{"braceright",125},{"angbracketleft",0x27e8},{"angbracketright",0x27e9},
    {"bracelefttp",0x23a7},{"braceleftmid",0x23a8},{"braceleftbt",0x23a9},{"braceex",0x23aa},
    {"bracerighttp",0x23ab},{"bracerightmid",0x23ac},{"bracerightbt",0x23ad},
    {"floorleft",0x230a},{"floorright",0x230b},{"ceilingleft",0x2308},{"ceilingright",0x2309},
    {"summation",0x2211},{"product",0x220f},{"coproduct",0x2210},{"integral",0x222b},
    {"union",0x22c3},{"intersection",0x22c2},{"logicaland",0x22c0},{"logicalor",0x22c1},
    {"radicaltp",0x250c},{"radicalbt",0x23b7},{"radicalvertex",0x23d0},
    {"radical",0x221a},{"hat",0x0302},{"tilde",0x0303},{"slash",47},{"backslash",92},
    {"vextendsingle",0x2223},{"vextenddouble",0x2225},{"bracehext",0x23af},
    {"bracehtipdownleft",0x23de},{"bracehtipdownright",0x23de},
    {"bracehtipupleft",0x23df},{"bracehtipupright",0x23df}
  };
  if(name) {
    for(size_t i=0;i<sizeof(forms)/sizeof(*forms);i++) {
      size_t n=strlen(forms[i].name);
      if(strncmp(name,forms[i].name,n)) continue;
      const char *suffix=name+n;
      size_t len=strcspn(suffix,".");
      static const char *const sizes[]={"","big","bigg","Big","Bigg","wide","wider","widest","text","display"};
      for(size_t j=0;j<sizeof(sizes)/sizeof(*sizes);j++)
        if(len==strlen(sizes[j]) && !memcmp(suffix,sizes[j],len)) return forms[i].scalar;
    }
    return 0;
  }
  /* Native TeX math-extension encoding without Differences. */
  if(code<12) return fences[code];
  if(code==12 || code==13) return code==12 ? 0x2223 : 0x2225;
  if(code>=16 && code<=19) return fences[code%2];
  if(code>=20 && code<30) return fences[code-18];
  if(code>=32 && code<44) return fences[code-32];
  if(code>=80 && code<96) return large[(code-80)&7];
  if(code==96 || code==97) return 0x2210;
  if(code>=98 && code<=103) return code<101 ? 0x0302 : 0x0303;
  if(code>=104 && code<112) return fences[code-102];
  if(code>=112 && code<=115) return 0x221a;
  if(code>=122 && code<=125) return code<124 ? 0x23de : 0x23df;
  return 0;
}
static size_t legacy_text(const exr_pdf_font *font,const char *glyph,unsigned code,char out[256]) {
  const char *name=font->info.base_name;
  uint32_t cp=0;
  if(!name) return 0;
  if(strlen(name)>7 && name[6]=='+') name+=7;
  if(font->info.kind==EXR_PDF_TYPE3 && glyph && !strcmp(name,"TimesNewRomanPSMT") &&
     ((code==185 && !strcmp(glyph,"uni000000ef")) || (code==178 && !strcmp(glyph,"uni000000f0")) ||
      (code==179 && !strcmp(glyph,"uni000000f1")) || (code==215 && !strcmp(glyph,"uni000000ee"))))
    return exr_pdf_encode_scalar(code,out);
  if(font->info.kind==EXR_PDF_TYPE1 && glyph && !strcmp(name,"CJHebLSm") &&
     code==33 && !strcmp(glyph,"endofword")) return exr_pdf_encode_scalar(0x200b,out);
  if(font->info.kind==EXR_PDF_TYPE1 && !strcmp(name,"tcxtt") && code==96)
    return exr_pdf_encode_scalar(96,out);
  if(font->info.kind==EXR_PDF_TRUETYPE && !font->info.program && !strcmp(name,"Symbol,Italic") &&
     code==115) return exr_pdf_encode_scalar(0x03c3,out);
  if(!strcmp(name,"Dingbats") || !strcmp(name,"ZapfDingbats") || !strcmp(name,"ITCZapfDingbats"))
    return exr_pdf_glyph_unicode(glyph,1,out);
  if(!strcmp(name,"SymbolMT") && font->symbolic && !font->names[code]) {
    if(code==190) cp=0x23af; /* horizontal arrow extension */
    else return exr_pdf_glyph_unicode(exr_pdf_encoding_glyph("SymbolSetEncoding",code),0,out);
  } else if(family_is(name,"CMEX") || !strcmp(name,"txexs") || !strcmp(name,"txexas") ||
            (glyph && !strcmp(name,"LMMathExtension10-Regular"))) {
    cp=extension_symbol(glyph,code);
  } else if(glyph && family_is(name,"LINE") && font->info.kind==EXR_PDF_TYPE1 && code<128 && glyph[0]=='a') {
    /* LaTeX line.mf uses 8*(dx-1)+(abs(dy)-1) for its coprime
       slopes and adds 64 for descending strokes. The other slots
       include distinct arrowheads. */
    static const unsigned char left[]={9,11,13,15,25,29,41,43,47,57,61};
    static const unsigned char right[]={18,21,14,23,42,30,49,51,55,58,62};
    unsigned slot=code%64,a=1+slot/8,b=1+slot%8,value=0;
    const char *p=glyph+1;
    while(*p>='0' && *p<='9' && value<=127) value=value*10+(unsigned)(*p++-'0');
    if(p>glyph+1 && !*p && value==code) {
      if(code==27) cp=0x2190;
      else if(code==45) cp=0x2192;
      else if(code==54) cp=0x2191;
      else if(code==63) cp=0x2193;
      else if(memchr(left,(int)slot,sizeof(left))) cp=code<64 ? 0x2199 : 0x2196;
      else if(memchr(right,(int)slot,sizeof(right))) cp=code<64 ? 0x2197 : 0x2198;
      else if(a<=6 && b<=6) {
        while(b) { unsigned rem=a%b;a=b;b=rem; }
        if(a==1) cp=code<64 ? 0x2571 : 0x2572;
      }
    }
  } else if(glyph && family_is(name,"LCIRCLE") && !strcmp(glyph,"a114")) {
    cp=0x2022;
  } else if(glyph && !strcmp(name,"FontAwesome5Free-Solid") && !strcmp(glyph,"play")) {
    cp=0x25b6;
  } else if(glyph && !strcmp(name,"txsyc") && !strcmp(glyph,"diamond1")) {
    cp=0x25c7;
  } else if(glyph && !strcmp(name,"MT2EXA") && code<2 &&
            !strcmp(glyph,code ? "SOH" : "NUL")) {
    /* MathTime II extension names its parenthesis glyphs NUL and SOH. */
    cp=code ? 41 : 40;
  } else if(glyph && family_is(name,"LASY")) {
    if(!strcmp(glyph,"a50")) cp=0x25a1;
    if(!strcmp(glyph,"a51")) cp=0x25c7;
    if(!strcmp(glyph,"a58")) cp=0x223c;
    if(!strcmp(glyph,"a3")) cp=0x22b3;
  } else if(glyph && !strcmp(name,"bbding")) {
    if(!strcmp(glyph,"enc-33")) cp=0x2713;
    if(!strcmp(glyph,"enc-37")) cp=0x2717;
  } else if(glyph && (!strncmp(name,"MathDesign-CH-Regular-",22) ||
                       !strncmp(name,"MathDesign-CH-Bold-",19))) {
    /* MathDesign numbers its delimiter sizes. The suffix changes the
       outline but not the corresponding character. */
    static const struct {const char *name;uint32_t scalar;} names[]={
      {"angleleft",0x27e8},{"angleright",0x27e9},{"barex",0x2223},{"radicallow",0x221a},
      {"epsilon1",0x03f5},{"star",0x22c6},{"lscript",0x2113},{"lessmuch",0x226a},
      {"greatermuch",0x226b},{"arrownortheast",0x2197},{"prime",0x2032},
      {"negationslash",0x0338},{"mapstochar",0x22a2},{"diamondmath",0x22c4},
      {"Nbbb",0x2115},{"Rbbb",0x211d},{"Zbbb",0x2124},{"square",0x25a1},
      {"squaresolid",0x25a0},{"bigstar",0x2605},{"check",0x2713},
      {"trianglerightsld",0x25b6},{"triangleleftsld",0x25c0},{"trianglesolid",0x25b2}
    };
    char base[64];size_t len=strlen(glyph);
    if(len>=sizeof(base)) return 0;
    memcpy(base,glyph,len+1);
    if(len>4 && base[len-1]>='1' && base[len-1]<='7') {
      if(!memcmp(base+len-4,"big",3)) base[len-4]=0;
      else if(!strcmp(base,"tildewide1")) base[len-1]=0;
    }
    cp=extension_symbol(base,code);
    for(size_t i=0;!cp && i<sizeof(names)/sizeof(*names);i++)
      if(!strcmp(base,names[i].name)) cp=names[i].scalar;
  } else if(glyph && (family_is(name,"MSAM") || family_is(name,"MSBM") ||
            family_is(name,"CMSY") || family_is(name,"CMBSY") || family_is(name,"Cmsy") ||
            family_is(name,"CMMI") || family_is(name,"CMMIB") || family_is(name,"wasy"))) {
    static const struct {const char *name;uint16_t scalar;} symbols[]={
      {"square",0x25a1},{"squaresolid",0x25a0},{"shiftleft",0x21b0},{"shiftright",0x21b1},
      {"check",0x2713},{"triangleinv",0x25bd},{"trianglesolid",0x25b2},{"triangle",0x25b3},
      {"rightanglesw",0x231e},{"circlering",0x229a},{"prime",0x2032},{"bardbl",0x2225},
      {"mapsto",0x21a6},{"latticetop",0x22a4},{"negationslash",0x0338},{"diamondmath",0x22c4},
      {"circledot",0x2299},{"circledivide",0x2298},{"lessmuch",0x226a},{"greatermuch",0x226b},
      {"arrowhookleft",0x21aa},{"arrowhookright",0x21a9},{"lscript",0x2113},{"star",0x22c6},
      {"vector",0x20d7},{"epsilon1",0x03f5},{"triangleright",0x25b9},{"triangleleft",0x25c3},
      {"varint",0x222b},{"varoint",0x222e},{"dispvarint",0x222b},
      {"XBox",0x2612},{"CIRCLE",0x25cf},{"rhd",0x22b3},{"beth",0x2136},{"tildewide",0x0303}
    };
    if(family_is(name,"CMSY") || family_is(name,"CMBSY")) {
      if(!strcmp(glyph,"circleminus")) cp=0x2296;
      /* LCDF texglyphlist: the separate enclosing ring in TeX's copyright mark. */
      else if(font->info.kind==EXR_PDF_TYPE1 && family_is(name,"CMSY") &&
              !strcmp(glyph,"circlecopyrt")) cp=0x20dd;
      else if(!strncmp(glyph,"angbracket",10) || !strncmp(glyph,"floor",5) ||
              !strncmp(glyph,"ceiling",7)) cp=extension_symbol(glyph,code);
    }
    for(size_t i=0;i<sizeof(symbols)/sizeof(*symbols);i++)
      if(!strcmp(glyph,symbols[i].name)) { cp=symbols[i].scalar; break; }
  }
  return cp ? exr_pdf_encode_scalar(cp,out) : 0;
}
static int bad(font_reader *r,const char *message) { if(r->error.code==EXR_OK) exr_fail(&r->error,EXR_FORMAT,"%s",message); return 0; }
static uint32_t resolve(font_reader *r,uint32_t id) {
  uint32_t out=EXR_PDF_NONE;
  if(r->error.code==EXR_OK) exr_pdf_resolve(r->file,id,&out,&r->error);
  if(out!=EXR_PDF_NONE && exr_pdf_value_at(r->file,out)->kind==EXR_PDF_NULL) out=EXR_PDF_NONE;
  return out;
}
static uint32_t get(font_reader *r,uint32_t id,const char *key) { return resolve(r,exr_pdf_get(r->file,id,key)); }
static int name_is(font_reader *r,uint32_t id,const char *name) { return exr_pdf_name_is(r->file,id,name); }
static int integer(font_reader *r,uint32_t id,uint32_t maximum,uint32_t *out) {
  const exr_pdf_value *v;
  id=resolve(r,id); v=exr_pdf_value_at(r->file,id);
  if(!v || v->kind!=EXR_PDF_INT || v->u.integer<0 || (uint64_t)v->u.integer>maximum) return 0;
  *out=(uint32_t)v->u.integer; return 1;
}
static int number(font_reader *r,uint32_t id,double *out) {
  const exr_pdf_value *v;
  id=resolve(r,id); v=exr_pdf_value_at(r->file,id);
  if(!v || (v->kind!=EXR_PDF_INT && v->kind!=EXR_PDF_REAL)) return 0;
  *out=v->kind==EXR_PDF_INT ? (double)v->u.integer : v->u.number;
  return isfinite(*out) && fabs(*out)<=1e7;
}
static char *copy_name(font_reader *r,uint32_t id) {
  size_t n; const unsigned char *data=exr_pdf_bytes(r->file,id,&n); char *copy;
  if(!data || exr_pdf_value_at(r->file,id)->kind!=EXR_PDF_NAME || !n || n>127 || memchr(data,0,n)) { bad(r,"Invalid PDF font name"); return NULL; }
  copy=exr_copy((const char *)data,n); if(!copy) exr_fail(&r->error,EXR_MEMORY,"PDF font name allocation failed"); return copy;
}
/* The fixed two-byte decoder and local overrides of a predefined
   CMap are mutually exclusive. Both use the same bounded allocation. */
#define CID_MAP_BYTES ((size_t)65536*sizeof(uint16_t))
typedef struct {
  void *table;
  unsigned char space[8192],seen[8192];
  unsigned section,expected,started,ended,mapped,spaces,used,body_mode,unsupported;
  const char *base;
  char name[128];
} cid_reader;
static int cid_base(cid_reader *r,exr_pdf_file *file,uint32_t id) {
  static const char *const names[]={"GBK2K-H","GBK2K-V","UniJIS-UTF8-H","UniJIS-UTF8-V"};
  for(size_t i=0;i<sizeof(names)/sizeof(*names);i++) if(exr_pdf_name_is(file,id,names[i])) {
    if(r->base && strcmp(r->base,names[i])) return 0;
    r->base=names[i];
    return 1;
  }
  return 0;
}
static unsigned cid_key(exr_pdf_file *file,uint32_t id,uint32_t *value) {
  size_t n;
  const unsigned char *s=exr_pdf_bytes(file,id,&n);
  if(!s || !n || n>4 || exr_pdf_value_at(file,id)->kind!=EXR_PDF_STRING) return 0;
  *value=0;
  for(size_t i=0;i<n;i++) *value=(*value<<8)|s[i];
  return (unsigned)n;
}
static int repeated_space(const char *base,unsigned bytes,uint32_t lo,uint32_t hi) {
  if(bytes==1) return !lo && hi==0x7f;
  if(base[0]=='G') return (bytes==2 && lo==0x8140 && hi==0xfefe) ||
    (bytes==4 && lo==0x81308130 && hi==0xfe39fe39);
  return (bytes==2 && lo==0xc080 && hi==0xdfbf) || (bytes==3 && lo==0xe08080 && hi==0xefbfbf) ||
    (bytes==4 && lo==0xf0808080 && hi==0xf7bfbfbf);
}
static int compare_override(const void *a,const void *b) {
  const cid_override *x=a,*y=b;
  return x->code<y->code ? -1 : x->code>y->code;
}
static int validate_overrides(font_reader *r,exr_pdf_font *font) {
  cid_override *entries=font->overrides;
  qsort(entries,font->override_count,sizeof(*entries),compare_override);
  for(unsigned i=0;i<font->override_count;i++) {
    unsigned width=entries[i].bytes;
    uint32_t code=entries[i].code,cid;
    unsigned char data[]={(unsigned char)(code>>24),(unsigned char)(code>>16),(unsigned char)(code>>8),(unsigned char)code};
    exr_pdf_mapping text;
    if(!(i&1023) && exr_control_poll(r->control,EXR_STAGE_READ,i,font->override_count,&r->error)!=EXR_OK) return 0;
    if((i && entries[i-1].code==code) ||
       exr_pdf_cjk_decode(font->cjk,data+4-width,width,&text,&cid,&r->error)!=EXR_OK || text.code_bytes!=width)
      return bad(r,"Conflicting or invalid PDF CID override");
  }
  return 1;
}
static const cid_override *find_override(const exr_pdf_font *font,uint32_t code) {
  unsigned lo=0,hi=font->override_count;
  while(lo<hi) {
    unsigned mid=lo+(hi-lo)/2;
    if(font->overrides[mid].code<code) lo=mid+1;
    else hi=mid;
  }
  return lo<font->override_count && font->overrides[lo].code==code ? font->overrides+lo : NULL;
}
static exr_status cid_op(void *context,exr_pdf_file *arena,const char *op,const uint32_t *args,size_t n,exr_error *e) {
  cid_reader *r=context;
  unsigned start=!strcmp(op,"begincodespacerange") ? 1 : !strcmp(op,"begincidrange") ? 2 :
    !strcmp(op,"begincidchar") ? 3 : 0;
  unsigned end=!strcmp(op,"endcodespacerange") ? 1 : !strcmp(op,"endcidrange") ? 2 :
    !strcmp(op,"endcidchar") ? 3 : 0;
  if(start) {
    const exr_pdf_value *v=n==1 ? exr_pdf_value_at(arena,args[0]) : NULL;
    if(!r->started || r->ended || r->section || !v || v->kind!=EXR_PDF_INT ||
       v->u.integer<0 || v->u.integer>100) goto invalid;
    r->section=start;r->expected=(unsigned)v->u.integer;
  } else if(end) {
    unsigned step=end==2 ? 3 : 2;
    if(r->section!=end || n!=step*r->expected) goto invalid;
    for(size_t i=0;i<n;i+=step) {
      uint32_t lo,hi,base=0;
      unsigned bytes=cid_key(arena,args[i],&lo);
      if(!bytes || (!r->base && bytes!=2)) goto invalid;
      hi=lo;
      if(end!=3 && (cid_key(arena,args[i+1],&hi)!=bytes || hi<lo)) goto invalid;
      if(end!=1) {
        const exr_pdf_value *v=exr_pdf_value_at(arena,args[i+step-1]);
        if(!v || v->kind!=EXR_PDF_INT || hi-lo>65535 || v->u.integer<0 || v->u.integer>65535-(hi-lo)) goto invalid;
        base=(unsigned)v->u.integer;
      }
      if(r->base) {
        if(end==1) {
          if((r->spaces&(1u<<bytes)) || !repeated_space(r->base,bytes,lo,hi)) goto invalid;
          r->spaces|=1u<<bytes;
        } else {
          cid_override *entries=r->table;
          if(hi-lo+1>CID_MAP_BYTES/sizeof(*entries)-r->mapped)
            return exr_fail(e,EXR_LIMIT,"PDF CID override table budget exceeded");
          for(unsigned j=0;j<=hi-lo;j++)
            entries[r->mapped++]=(cid_override){lo+j,(uint16_t)(base+j),(uint16_t)bytes};
        }
        continue;
      }
      if(end==1) r->spaces=1;
      for(unsigned k=lo;k<=hi;k++) {
        unsigned mask=1u<<(k&7);
        if(end==1) {
          if(r->space[k>>3]&mask) goto invalid;
          r->space[k>>3]|=(unsigned char)mask;
        } else {
          if(!(r->space[k>>3]&mask) || (r->seen[k>>3]&mask)) goto invalid;
          r->seen[k>>3]|=(unsigned char)mask;
          ((uint16_t *)r->table)[k]=(uint16_t)(base+k-lo);r->mapped++;
        }
      }
    }
    r->section=0;
  } else if(r->section) goto invalid;
  else if(strstr(op,"bfchar") || strstr(op,"bfrange") || strstr(op,"notdef")) {
    /* Keep the independent two-byte reader's legacy tolerance. A base
       overlay cannot silently ignore competing mapping operators. */
    r->unsupported=1;
  } else if(!strcmp(op,"usecmap")) {
    if(!r->started || r->ended || r->used || r->mapped || r->spaces || n!=1 || !cid_base(r,arena,args[0])) goto invalid;
    r->used=1;
  } else if(!strcmp(op,"def") && n) {
    const exr_pdf_value *v=n==2 ? exr_pdf_value_at(arena,args[1]) : NULL;
    if(exr_pdf_name_is(arena,args[0],"WMode")) {
      if(!v || v->kind!=EXR_PDF_INT || v->u.integer<0 || v->u.integer>1 ||
         (r->body_mode && r->body_mode!=(unsigned)v->u.integer+1)) goto invalid;
      r->body_mode=(unsigned)v->u.integer+1;
    } else if(exr_pdf_name_is(arena,args[0],"CMapType")) {
      if(!v || v->kind!=EXR_PDF_INT || v->u.integer!=1) r->unsupported=1;
    } else if(exr_pdf_name_is(arena,args[0],"CMapName")) {
      size_t len;
      const unsigned char *s=v ? exr_pdf_bytes(arena,args[1],&len) : NULL;
      if(!s || v->kind!=EXR_PDF_NAME || !len || len>=sizeof(r->name) || memchr(s,0,len) ||
         (*r->name && !exr_pdf_name_is(arena,args[1],r->name))) r->unsupported=1;
      else { memcpy(r->name,s,len); r->name[len]=0; }
    }
  } else if(!strcmp(op,"begincmap")) {
    if(r->started || n) goto invalid;
    r->started=1;
  } else if(!strcmp(op,"endcmap")) {
    if(!r->started || r->ended || n) goto invalid;
    r->ended=1;
  }
  return EXR_OK;
invalid:
  return exr_fail(e,EXR_FORMAT,"Invalid PDF CID encoding or base CMap");
}
enum { UNICODE_CACHE_ENTRIES=32, UNICODE_CACHE_LIMIT=1024*1024, CID_MAP_SOURCE_LIMIT=128*1024 };
typedef struct { uint32_t dictionary,stream; exr_pdf_cmap *map; size_t bytes; } unicode_cache_entry;
typedef struct {
  unicode_cache_entry entries[UNICODE_CACHE_ENTRIES];
  unsigned count;
  size_t bytes;
  /* One replaceable entry, decoded Encoding bytes followed by a copy
     of the table. The two share the space left by ToUnicode maps. */
  unsigned char *cid;
  size_t cid_size;
  unsigned cid_body_mode; /* 0 absent, 1 horizontal, 2 vertical. */
} unicode_cache;
static void unicode_cache_free(void *storage) {
  unicode_cache *cache=storage; if(!cache) return;
  for(unsigned i=0;i<cache->count;i++) exr_pdf_cmap_free(cache->entries[i].map);
  free(cache->cid);
  free(cache);
}
static void remember_cid_map(void **slot,const unsigned char *data,size_t n,const uint16_t *map,unsigned body_mode) {
  unicode_cache *cache=*slot;
  if(!cache) {
    cache=calloc(1,sizeof(*cache));
    if(!cache) return;
    *slot=cache;
  }
  size_t bytes=n+CID_MAP_BYTES;
  if(bytes>UNICODE_CACHE_LIMIT-cache->bytes) return;
  unsigned char *entry=realloc(cache->cid,bytes);
  if(!entry) return;
  memcpy(entry,data,n);
  memcpy(entry+n,map,CID_MAP_BYTES);
  cache->cid=entry;
  cache->cid_size=n;
  cache->cid_body_mode=body_mode;
}
static int composite_encoding(font_reader *r,uint32_t dict,uint32_t metrics,uint32_t encoding,exr_pdf_font *font) {
  char ordering[9]={0};
  const exr_pdf_value *v=exr_pdf_value_at(r->file,encoding);
  if(v && v->kind==EXR_PDF_STREAM) {
    const unsigned char *data;size_t n;
    uint32_t mode=get(r,encoding,"WMode"),vertical=0,base=get(r,encoding,"UseCMap");
    if(r->error.code!=EXR_OK || (mode!=EXR_PDF_NONE && !integer(r,mode,1,&vertical)))
      return bad(r,"Unsupported PDF CID encoding");
    if(exr_pdf_stream_data(r->file,encoding,&data,&n,&r->error)!=EXR_OK) return 0;
    /* Only reuse a completely parsed Encoding in this file. WMode is
       checked per dictionary. The CMap reader has its own parse budget
       and must run again when the caller observes its callbacks. */
    int can_cache=base==EXR_PDF_NONE && data && n && n<=CID_MAP_SOURCE_LIMIT &&
      (!r->control || (!r->control->cancelled && !r->control->progress));
    void **slot=can_cache ? exr_pdf_unicode_cache_slot(r->file,unicode_cache_free) : NULL;
    unicode_cache *cache=slot ? *slot : NULL;
    int hit=cache && cache->cid && cache->cid_size==n && !memcmp(cache->cid,data,n);
    font->cid_map=hit ? malloc(CID_MAP_BYTES) : calloc(65536,sizeof(*font->cid_map));
    if(!font->cid_map) { exr_fail(&r->error,EXR_MEMORY,"PDF CID table allocation failed");return 0; }
    unsigned body_mode=hit ? cache->cid_body_mode : 0;
    if(hit) memcpy(font->cid_map,cache->cid+n,CID_MAP_BYTES);
    else {
      cid_reader reader={.table=font->cid_map};
      if(base!=EXR_PDF_NONE && !cid_base(&reader,r->file,base)) return bad(r,"Unsupported PDF CID base CMap");
      if(exr_pdf_cmap_ops(data,n,cid_op,&reader,r->control,&r->error)!=EXR_OK) return 0;
      if(!reader.ended || (!reader.base && !reader.mapped)) return bad(r,"Incomplete PDF CID encoding");
      body_mode=reader.body_mode;
      if(reader.base) {
        uint32_t name=get(r,encoding,"CMapName");
        unsigned expected=(1u<<1)|(1u<<2)|(1u<<4);
        if(reader.base[0]!='G') expected|=1u<<3;
        unsigned base_mode=(reader.base[strlen(reader.base)-1]=='V')+1u;
        if(reader.unsupported || (reader.spaces && reader.spaces!=expected) ||
           (body_mode && body_mode!=base_mode) || !strcmp(reader.name,reader.base) ||
           (name!=EXR_PDF_NONE && (exr_pdf_value_at(r->file,name)->kind!=EXR_PDF_NAME ||
             name_is(r,name,reader.base) || (*reader.name && !name_is(r,name,reader.name)))))
          return bad(r,"Conflicting PDF CID base CMap");
        body_mode=base_mode;
        font->info.encoding_name=exr_copy(reader.base,strlen(reader.base));
        if(reader.mapped) { font->overrides=reader.table; font->override_count=reader.mapped; }
        else free(reader.table);
        font->cid_map=NULL;
      }
    }
    if(body_mode && mode!=EXR_PDF_NONE && body_mode!=vertical+1) return bad(r,"Conflicting PDF CID writing mode");
    if(font->cid_map) {
      if(body_mode) vertical=body_mode-1;
      font->info.encoding_name=exr_copy(vertical ? "Identity-V" : "Identity-H",10);
      if(!hit && slot) remember_cid_map(slot,data,n,font->cid_map,body_mode);
    }
    if(!font->info.encoding_name) { exr_fail(&r->error,EXR_MEMORY,"PDF CID name allocation failed");return 0; }
  } else font->info.encoding_name=copy_name(r,encoding);
  if(!font->info.encoding_name) return 0;
  if(!strcmp(font->info.encoding_name,"Identity-H") || !strcmp(font->info.encoding_name,"Identity-V")) {
    uint32_t system=get(r,metrics,"CIDSystemInfo");
    /* A few writers put the collection on the Type0 dictionary itself. */
    if(system==EXR_PDF_NONE) system=get(r,dict,"CIDSystemInfo");
    uint32_t registry=get(r,system,"Registry"),order=get(r,system,"Ordering");
    size_t rn,on;
    const unsigned char *reg=exr_pdf_bytes(r->file,registry,&rn),*ord=exr_pdf_bytes(r->file,order,&on);
    if(reg && rn==5 && !memcmp(reg,"Adobe",5) && ord && on<sizeof(ordering) && !memchr(ord,0,on))
      memcpy(ordering,ord,on);
    font->adobe_identity=!strcmp(ordering,"Identity");
  }
  return r->error.code==EXR_OK &&
    exr_pdf_cjk_open(font->info.encoding_name,ordering,&font->info.vertical,&font->cjk,&r->error)==EXR_OK &&
    (!font->override_count || validate_overrides(r,font));
}
static uint32_t table_word(const unsigned char *p) {
  return (uint32_t)p[0]<<24|(uint32_t)p[1]<<16|(uint32_t)p[2]<<8|p[3];
}
/* PDF producers can embed copies differing only in their TrueType name
   record and subset tag. Compare all rendering tables, never checksums. */
int exr_pdf_same_roman_subset(const exr_pdf_font *a,const exr_pdf_font *b) {
  const exr_pdf_font_info *x=&a->info,*y=&b->info;
  if(x->kind!=EXR_PDF_TRUETYPE || y->kind!=EXR_PDF_TRUETYPE || a->unicode || b->unicode ||
     a->supplement || b->supplement || x->program_type || y->program_type ||
     !x->program || !y->program || x->program_size<12 || x->program_size!=y->program_size ||
     x->program_size>65536 || x->rejected_program || y->rejected_program ||
     x->flags!=y->flags || x->first_char!=y->first_char || x->width_count!=y->width_count ||
     x->ascent!=y->ascent || x->descent!=y->descent || x->cap_height!=y->cap_height ||
     x->program_index!=y->program_index || a->default_width!=b->default_width ||
     a->explicit_default!=b->explicit_default || a->symbolic!=b->symbolic ||
     !x->encoding_name || !y->encoding_name || strcmp(x->encoding_name,"MacRomanEncoding") ||
     strcmp(x->encoding_name,y->encoding_name) || !x->base_name || !y->base_name ||
     strspn(x->base_name,"ABCDEFGHIJKLMNOPQRSTUVWXYZ")!=6 || x->base_name[6]!='+' ||
     strspn(y->base_name,"ABCDEFGHIJKLMNOPQRSTUVWXYZ")!=6 || strcmp(x->base_name+6,y->base_name+6) ||
     memcmp(a->simple,b->simple,sizeof(a->simple))) return 0;
  for(unsigned i=0;i<256;i++) if(a->names[i] || b->names[i]) return 0;
  const unsigned char *p=x->program,*q=y->program;
  if((table_word(p)!=65536 && memcmp(p,"true",4)) || memcmp(p,q,12)) return 0;
  size_t n=table_word(p+4)>>16,limit=x->program_size;
  if(!n || n>64 || 12+16*n>limit) return 0;
  size_t compared=0;
  for(size_t i=0;i<n;i++) {
    const unsigned char *u=p+12+16*i,*v=q+12+16*i;
    size_t offset=table_word(u+8),length=table_word(u+12);
    if(memcmp(u,v,4) || memcmp(u+8,v+8,8) || offset>limit || length>limit-offset ||
       length>limit-compared) return 0;
    compared+=length;
    if(memcmp(u,"name",4) && memcmp(p+offset,q+offset,length)) return 0;
  }
  return 1;
}
static uint32_t next(exr_pdf_file *file,uint32_t id) { return id==EXR_PDF_NONE ? id : exr_pdf_value_at(file,id)->next; }
static int compare_width(const void *a,const void *b) {
  const width_range *x=a,*y=b; return x->first<y->first ? -1 : x->first>y->first;
}
static int add_width(font_reader *r,width_table *table,double value) {
  if(!(table->value_count&1023) && exr_control_cancel(r->control,&r->error)!=EXR_OK) return 0;
  if(table->value_count>=(size_t)65536*table->dimension) { exr_fail(&r->error,EXR_LIMIT,"PDF font metric budget exceeded"); return 0; }
  if(!exr_grow((void **)&table->values,&table->value_capacity,table->value_count+1,sizeof(*table->values))) {
    exr_fail(&r->error,EXR_MEMORY,"PDF font metric allocation failed"); return 0;
  }
  table->values[table->value_count++]=value; return 1;
}
static int widths(font_reader *r,uint32_t id,width_table *table,unsigned dimension) {
  const exr_pdf_value *v; uint32_t at; size_t i;
  table->dimension=dimension;
  if(id==EXR_PDF_NONE) return 1;
  v=exr_pdf_value_at(r->file,id); if(v->kind!=EXR_PDF_ARRAY) return bad(r,"PDF CID widths are not an array");
  at=v->first;
  while(at!=EXR_PDF_NONE && r->error.code==EXR_OK) {
    width_range range={0}; uint32_t value; double metric; size_t entries;
    if(!integer(r,at,65535,&range.first)) goto invalid;
    at=next(r->file,at); if(at==EXR_PDF_NONE) goto invalid;
    value=resolve(r,at); v=exr_pdf_value_at(r->file,value); if(!v) goto invalid;
    range.offset=table->value_count;
    if(v->kind==EXR_PDF_ARRAY) {
      uint32_t member=v->first;
      while(member!=EXR_PDF_NONE) {
        uint32_t following=next(r->file,member);
        if(!number(r,member,&metric) || !add_width(r,table,metric)) goto invalid;
        member=following;
      }
      entries=table->value_count-range.offset;
      if(!entries || entries%dimension || entries/dimension>65536-range.first) goto invalid;
      range.last=range.first+(uint32_t)(entries/dimension)-1; at=next(r->file,at);
    } else {
      unsigned k;
      if(!integer(r,value,65535,&range.last) || range.last<range.first) goto invalid;
      range.constant=1; at=next(r->file,at);
      for(k=0;k<dimension;k++) {
        uint32_t following=next(r->file,at);
        if(!number(r,at,&metric) || !add_width(r,table,metric)) goto invalid;
        at=following;
      }
    }
    if(table->count==65536) { exr_fail(&r->error,EXR_LIMIT,"PDF font metric range budget exceeded"); return 0; }
    if(!exr_grow((void **)&table->ranges,&table->capacity,table->count+1,sizeof(*table->ranges))) { exr_fail(&r->error,EXR_MEMORY,"PDF metric range allocation failed"); return 0; }
    table->ranges[table->count++]=range;
  }
  if(table->count) qsort(table->ranges,table->count,sizeof(*table->ranges),compare_width);
  for(i=1;i<table->count;i++) if(table->ranges[i].first<=table->ranges[i-1].last) goto invalid;
  return r->error.code==EXR_OK;
invalid:
  return bad(r,"Invalid, overlapping or incomplete PDF CID width ranges");
}
static const double *lookup_width(const width_table *table,uint32_t code) {
  size_t low=0,high=table->count;
  while(low<high) { size_t mid=low+(high-low)/2; if(table->ranges[mid].first<=code) low=mid+1; else high=mid; }
  if(low && code<=table->ranges[low-1].last) {
    const width_range *range=&table->ranges[low-1];
    return table->values+range->offset+(range->constant ? 0 : (size_t)(code-range->first)*table->dimension);
  }
  return NULL;
}
static int simple_encoding(font_reader *r,uint32_t id,exr_pdf_font *font) {
  uint32_t differences=EXR_PDF_NONE; const exr_pdf_value *v=exr_pdf_value_at(r->file,id);
  const char *base=font->info.base_name,*builtin=NULL;
  if(font->info.kind!=EXR_PDF_TYPE3 && exr_pdf_standard_font(base))
    builtin=!strcmp(base,"Symbol") ? "SymbolSetEncoding" :
      !strcmp(base,"ZapfDingbats") ? "ZapfDingbatsEncoding" : "StandardEncoding";
  if(v && v->kind==EXR_PDF_DICT) { differences=get(r,id,"Differences"); id=get(r,id,"BaseEncoding"); }
  else if(v && v->kind!=EXR_PDF_NAME) return bad(r,"Invalid PDF simple font Encoding");
  if(id!=EXR_PDF_NONE) {
    font->info.encoding_name=copy_name(r,id); if(!font->info.encoding_name) return 0;
    const char *encoding=font->info.encoding_name;
    /* Some producers explicitly name the font's own symbolic encoding. */
    if(builtin && (!strcmp(encoding,builtin) || (!strcmp(base,"Symbol") && !strcmp(encoding,"SymbolEncoding"))))
      font->base_encoding=builtin;
    else if(!strcmp(encoding,"WinAnsiEncoding") || !strcmp(encoding,"MacRomanEncoding") ||
            !strcmp(encoding,"MacExpertEncoding") || !strcmp(encoding,"StandardEncoding"))
      font->base_encoding=encoding;
    else return bad(r,"Unknown PDF simple font encoding");
  } else font->base_encoding=builtin;
  if(differences!=EXR_PDF_NONE) {
    uint32_t at; unsigned code=256;
    v=exr_pdf_value_at(r->file,differences); if(v->kind!=EXR_PDF_ARRAY) return bad(r,"PDF font Differences are not an array");
    at=v->first;
    while(at!=EXR_PDF_NONE) {
      uint32_t following=next(r->file,at),value=resolve(r,at); v=exr_pdf_value_at(r->file,value);
      if(v && v->kind==EXR_PDF_INT) { uint32_t start; if(!integer(r,value,255,&start)) return bad(r,"Invalid PDF Differences code"); code=start; }
      else {
        char *name;
        if(code>255 || !(name=copy_name(r,value))) return bad(r,"Invalid PDF Differences glyph name");
        free(font->names[code]); font->names[code++]=name;
      }
      at=following;
    }
  }
  return r->error.code==EXR_OK;
}
static int type3(font_reader *r,uint32_t dict,exr_pdf_font *font) {
  uint32_t matrix=get(r,dict,"FontMatrix"),box=get(r,dict,"FontBBox"),at; const exr_pdf_value *v; double bounds[4]; size_t i;
  font->charprocs=get(r,dict,"CharProcs"); font->resources=get(r,dict,"Resources");
  v=exr_pdf_value_at(r->file,font->charprocs); if(!v || v->kind!=EXR_PDF_DICT) return bad(r,"PDF Type3 CharProcs is not a dictionary");
  v=exr_pdf_value_at(r->file,font->resources); if(v && v->kind!=EXR_PDF_DICT) return bad(r,"PDF Type3 Resources is not a dictionary");
  v=exr_pdf_value_at(r->file,matrix); if(!v || v->kind!=EXR_PDF_ARRAY) return bad(r,"PDF Type3 requires FontMatrix");
  at=v->first;
  for(i=0;i<6;i++) { uint32_t following=next(r->file,at); if(!number(r,at,font->matrix+i)) return bad(r,"Invalid PDF Type3 FontMatrix"); font->matrix[i]*=1000; at=following; }
  if(at!=EXR_PDF_NONE) return bad(r,"Invalid PDF Type3 FontMatrix length");
  v=exr_pdf_value_at(r->file,box); if(!v || v->kind!=EXR_PDF_ARRAY) return bad(r,"PDF Type3 requires FontBBox");
  at=v->first;
  for(i=0;i<4;i++) { uint32_t following=next(r->file,at); if(!number(r,at,bounds+i)) return bad(r,"Invalid PDF Type3 FontBBox"); at=following; }
  /* With a reflected vertical axis some producers list y in page order.
     Normalize the box only. The glyph still uses the original matrix. */
  if(bounds[1]>bounds[3] && font->matrix[0]>0 && !font->matrix[1] && !font->matrix[2] && font->matrix[3]<0) {
    double y=bounds[1]; bounds[1]=bounds[3]; bounds[3]=y;
  }
  if(at!=EXR_PDF_NONE || bounds[0]>bounds[2] || bounds[1]>bounds[3]) return bad(r,"Invalid PDF Type3 FontBBox dimensions");
  font->info.ascent=-HUGE_VAL; font->info.descent=HUGE_VAL;
  for(i=0;i<4;i++) {
    double x=bounds[(i==1 || i==2) ? 2 : 0],y=bounds[i>=2 ? 3 : 1];
    font->info.type3_quad[i*2]=font->matrix[0]*x+font->matrix[2]*y+font->matrix[4];
    y=font->info.type3_quad[i*2+1]=font->matrix[1]*x+font->matrix[3]*y+font->matrix[5];
    if(y>font->info.ascent) font->info.ascent=y;
    if(y<font->info.descent) font->info.descent=y;
  }
  return 1;
}
/* pdfTeX packs METAFONT bitmaps into anonymous Type 3 programs. A name
   like a49 alone has no Unicode meaning. Require a complete matching
   subset of the bbm10 uppercase or bbm digit metrics (in 1/10000 em),
   the pdfTeX resource convention and a square PK coordinate grid. */
static int blackboard(font_reader *r,uint32_t dict,const exr_pdf_font *f) {
  static const uint16_t caps[]={
    8528,8111,8250,8667,7833,7556,8875,8528,4639,6167,8806,7278,10194,
    8528,8806,7833,8806,8389,6583,8250,8528,8528,11306,8528,8528,7139
  };
  if(f->info.kind!=EXR_PDF_TYPE3 || f->info.base_name || f->unicode ||
     f->matrix[0]<2 || f->matrix[0]>25 || f->matrix[0]!=f->matrix[3] ||
     f->matrix[1] || f->matrix[2] || f->matrix[4] || f->matrix[5] ||
     f->info.ascent<600 || f->info.ascent>760 || f->info.descent>10 || f->info.descent< -260) return 0;
  uint32_t id=exr_pdf_get(r->file,dict,"Name");
  size_t n;
  const unsigned char *name=exr_pdf_bytes(r->file,id,&n);
  if(!name || n<2 || n>10 || exr_pdf_value_at(r->file,id)->kind!=EXR_PDF_NAME || name[0]!='F') return 0;
  for(size_t j=1;j<n;j++) if(name[j]<'0' || name[j]>'9') return 0;
  unsigned present=0,design=0;
  for(unsigned i=0;i<256;i++) {
    const char *s=f->names[i];
    if(!s || !strcmp(s,".notdef")) {
      if(f->simple[i]) return 0;
      continue;
    }
    if(i!='1' && i!='2' && (i<'A' || i>'Z')) return 0;
    static const uint16_t digits[]={7917,7176,6726,6320,6157,6028,5845,5390};
    unsigned size=0;
    /* The smaller optical size of double-struck I has wider serifs. */
    if(i=='I' && fabs(f->simple[i]-516)<.2) size=3;
    for(unsigned j=0;j<sizeof(digits)/sizeof(*digits);j++) {
      if(i>='A' && j!=5) continue;
      double metric=(i<'A' ? digits[j] : caps[i-'A'])*.1;
      if(fabs(f->simple[i]-metric)<=.06+.005*f->matrix[0]) size=j+1;
    }
    if(s[0]!='a' || s[1]!='0'+(int)(i/10) || s[2]!='0'+(int)(i%10) || s[3] ||
       !size || (design && design!=size) ||
       exr_pdf_get(r->file,f->charprocs,s)==EXR_PDF_NONE) return 0;
    design=size;
    present++;
  }
  return present!=0;
}
/* Some DVI printers assign generated names, not Unicode names, to
   bitmap glyphs. Confirm the encoding convention across the subset
   and require a matching stencil CharProc before emitting text. */
enum { BITMAP_ROMAN=1, BITMAP_SYMBOL, BITMAP_EXTENSION, BITMAP_MONO };
static unsigned bitmap_profile(const exr_pdf_font *f) {
  static const char digits[]="0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
  if(f->info.kind!=EXR_PDF_TYPE3 || f->info.base_name ||
     f->matrix[1] || f->matrix[2] || f->matrix[4] || f->matrix[5]) return 0;
  int roman=f->matrix[0]>=5 && f->matrix[0]<=20 && f->matrix[0]==f->matrix[3] && !f->base_encoding;
  if(!roman && (f->matrix[0]!=1000 || f->matrix[3]!=-1000 || !f->base_encoding ||
     strcmp(f->base_encoding,"WinAnsiEncoding"))) return 0;
  unsigned count=0,nums=0,letters=0;
  double advance=0;
  for(unsigned i=0;i<256;i++) {
    const char *n=f->names[i];
    if(!n || !strcmp(n,".notdef")) continue;
    if(roman) {
      if(strlen(n)!=3 || n[0]!='x' || n[1]!=digits[i/16] || n[2]!=digits[i%16]) return 0;
      if(i>='0' && i<='9') {
        if(f->simple[i]<440 || f->simple[i]>620 || (nums && fabs(advance-f->simple[i])>1)) return 0;
        advance=f->simple[i]; nums++;
      }
      if((i>='a' && i<='z') || (i>='A' && i<='Z')) letters++;
    } else if(strlen(n)!=2 || n[0]!='A'+(int)(i/36) || n[1]!=digits[i%36]) return 0;
    count++;
  }
  if(roman) return nums>=3 || (letters>=8 && f->names['i'] && f->simple['i']>=230 &&
    f->simple['i']<=350 && f->names['a'] && f->simple['a']>=450 && f->simple['a']<=590) ? BITMAP_ROMAN : 0;
  if(count>=3 && f->names[1] && f->names[50] && f->names[209] &&
     f->simple[209]>f->simple[1] && f->simple[1]>f->simple[50] && f->simple[50]>0)
    return BITMAP_SYMBOL;
  if(count<6) return 0;
  /* Calculator listings use the same base-36 naming convention as the
     equation stencils, but have uniform advances and a slashed zero
     just before the printable ASCII slots. */
  if(f->names[31] && f->names['1'] && f->names[':'] && f->names['A'] &&
     f->names['E'] && f->names['I'] && f->names['T'] && f->names['X'] &&
     f->simple[31]>0) {
    for(unsigned i=0;i<256;i++)
      if(f->names[i] && f->simple[i]!=f->simple[31]) return 0;
    return BITMAP_MONO;
  }
  if(f->names[1] && f->names[4] && f->names[63] && f->names[66] && f->names[124] &&
     f->simple[1]>f->simple[4] && f->simple[63]>f->simple[66]) return BITMAP_SYMBOL;
  if(f->names[97] && f->names[98] && f->names[187] && f->simple[97]==f->simple[98] &&
     f->simple[97]>f->simple[187] && ((f->names[99] && f->names[179]) ||
     (f->names[34] && f->names[35] && f->names[36] && f->names[39])))
    return BITMAP_EXTENSION;
  return 0;
}
static uint32_t bitmap_scalar(unsigned profile,unsigned code,unsigned w,unsigned h) {
  if(profile==BITMAP_MONO) {
    if(code==31 && h>w && h<2*w) return '0';
    return code>=33 && code<=126 ? code : 0;
  }
  if(profile==BITMAP_ROMAN) {
    if(code==21 && w>8*h) return 0x2013;
    if(code==16) return 0x201c;
    if(code==17) return 0x201d;
    if(code==27) return 0xfb00;
    if(code==28) return 0xfb01;
    if((code>='A' && code<='Z') || (code>='a' && code<='z') ||
       (code>='0' && code<='9') || (code && code<128 && strchr("%&()+,-.:;=?@[]",(int)code))) return code;
    return 0;
  }
  if(profile==BITMAP_EXTENSION) {
    if(code==7 && h>8*w) return '|';
    if(code==34 || code==35) return '{';
    if(code>=36 && code<=39) return 0x23a7+(code==37 ? 2 : code==38 ? 1 : code==39 ? 3 : 0);
    if(code>=44 && code<=46) return 0x23ab+(code==45 ? 2 : code==46 ? 1 : 0);
    if(code==102) return 0x23b7;
    if(code==103) return 0x23d0;
    if(code>=97 && code<=101) return 0x221a;
    if(code==179 || code==187) return 0x222b;
    if(code==182 || code==190) return 0x222e;
    return 0;
  }
  if(profile!=BITMAP_SYMBOL) return 0;
  if(code==1) return w>6*h ? 0x2212 : 0;
  if(code==221 && w>6*h) return 0x23af;
  if(code==48 && abs((int)w-(int)h)<=2) return 0xb0;
  if(code==4) return w==h ? 0x22c5 : 0;
  if(code==124) return h>6*w ? '|' : 0;
  static const uint16_t symbols[][2]={
    {2,0x00d7},{5,0x2218},{6,0x2217},{8,0x00b1},{9,0x2213},{18,0x223c},{19,0x2248},
    {33,0x226a},{49,0x2032},{50,0x2033},{51,0x2034},{52,0x2057},
    {56,0x221e},{63,0x221a},{66,0x2202},{116,'{'},{117,'}'},{160,'<'},{161,'>'},
    {164,0x2264},{165,0x2265},{168,0x2264},{169,0x2265},{208,0x2190},{209,0x2192},
    {216,0x2194},{240,0x21d0},{241,0x21d2},{244,0x21d4}
  };
  for(size_t j=0;j<sizeof(symbols)/sizeof(*symbols);j++) if(symbols[j][0]==code) return symbols[j][1];
  return 0;
}
static unsigned mask_dimension(const char **cursor) {
  const char *p=*cursor;
  unsigned n=0;
  while(*p>='0' && *p<='9' && n<512) n=10*n+(unsigned)(*p++-'0');
  *cursor=p;return n;
}
uint32_t exr_pdf_blackboard_scalar(exr_pdf_file *file,const exr_pdf_font *font,unsigned code) {
  const unsigned char *data;size_t n;
  uint32_t id;exr_error ignored={0};
  if((!font->blackboard && !font->bitmap_profile) || code>255 || !font->names[code] || !font->simple[code]) return 0;
  if(exr_pdf_resolve(file,exr_pdf_get(file,font->charprocs,font->names[code]),&id,&ignored)!=EXR_OK ||
     exr_pdf_stream_data(file,id,&data,&n,&ignored)!=EXR_OK || n<64 || n>32768) return 0;
  char header[192];
  size_t prefix=n<sizeof(header)-1 ? n : sizeof(header)-1;
  memcpy(header,data,prefix);header[prefix]=0;
  if(font->bitmap_profile) {
    const char *begin=strstr(header," d1\nq");
    const char *bi=begin ? strstr(begin," cm\nBI\n") : NULL;
    const char *p=bi ? strstr(bi,"/W ") : NULL;
    if(!p || !strstr(bi,"/IM true\n") || !strstr(bi,"/BPC 1\n") || !strstr(bi,"\nID ")) return 0;
    p+=3;
    unsigned w=mask_dimension(&p);
    if(strncmp(p,"\n/H ",4)) return 0;
    p+=4;
    unsigned h=mask_dimension(&p);
    if(!w || !h || w>512 || h>512) return 0;
    return bitmap_scalar(font->bitmap_profile,code,w,h);
  }
  const char *p=strstr(header," d1\nq\n");
  if(!p || !(p=strstr(p," cm\nBI\n/W "))) return 0;
  p+=sizeof(" cm\nBI\n/W ")-1;
  unsigned w=mask_dimension(&p);
  if(strncmp(p,"\n/H ",4)) return 0;
  p+=4;
  unsigned h=mask_dimension(&p);
  static const char image[]="\n/IM true\n/BPC 1\n/D [1 0]\nID ";
  if(w<8 || w>512 || h<20 || h>512 || strncmp(p,image,sizeof(image)-1)) return 0;
  size_t start=(size_t)(p-header)+sizeof(image)-1,stride=(w+7)/8;
  if(start+stride*h+6!=n || memcmp(data+n-6,"\nEI\nQ\n",6)) return 0;
  /* For a single digit one, verify two distinct upright strokes across
     the middle of the mask. Plain Computer Modern has only one. */
  if(code=='1' || code=='I') {
    for(unsigned y=h/3;y<2*h/3;y++) {
      unsigned prev=0,stems=0;
      for(unsigned x=0;x<w;x++) {
        unsigned bit=(data[start+y*stride+x/8]>>(7-x%8))&1;
        stems+=bit && !prev;prev=bit;
      }
      if(stems!=2) return 0;
    }
  }
  switch(code) {
    case '1':case '2':return 0x1d7d8+code-'0';
    case 'C':return 0x2102;case 'H':return 0x210d;case 'N':return 0x2115;
    case 'P':return 0x2119;case 'Q':return 0x211a;case 'R':return 0x211d;case 'Z':return 0x2124;
    default:return 0x1d538+code-'A';
  }
}
void exr_pdf_font_close(exr_pdf_font *font) {
  size_t i; if(!font) return;
  if(font->face) FT_Done_Face(font->face);
  free((void *)font->info.base_name); free((void *)font->info.encoding_name); free((void *)font->info.program_type);
  for(i=0;i<256;i++) free(font->names[i]);
  free(font->supplement);
  free(font->cid_map); free(font->overrides);
  if(!font->unicode_borrowed) exr_pdf_cmap_free(font->unicode);
  free(font->cjk); free(font->widths.ranges); free(font->widths.values); free(font->vertical.ranges); free(font->vertical.values); free(font);
}
FT_Face exr_pdf_font_inspected_face(const exr_pdf_font *font,FT_Library library) {
  return font && font->face && font->info.program && font->library==library ? font->face : NULL;
}
void exr_pdf_font_session_clear(exr_pdf_font_session *session) {
  if(session && session->library) {
    FT_Done_FreeType((FT_Library)session->library);
    session->library=NULL;
  }
}
const exr_pdf_font_info *exr_pdf_font_description(const exr_pdf_font *font) { return font ? &font->info : NULL; }
unsigned exr_pdf_font_style(const exr_pdf_font_info *info) {
  const char *name=info->base_name ? info->base_name : "";
  unsigned style=0;
  if(strlen(name)>7 && name[6]=='+') name+=7;
  if(strstr(name,"Bold") || (info->flags&262144)) style|=EXR_GLYPH_BOLD;
  if(strstr(name,"Italic") || strstr(name,"Oblique") || (info->flags&64)) style|=EXR_GLYPH_ITALIC;
  return style;
}
/* Older OCR writers use Windows family/style names for unembedded
   WinAnsi fonts. Keep the original BaseFont for selection and metadata. */
static const char *substitute_metrics(const exr_pdf_font *font) {
  static const char *const families[][5]={
    {"TimesNewRoman","Times-Roman","Times-Bold","Times-Italic","Times-BoldItalic"},
    {"Arial","Helvetica","Helvetica-Bold","Helvetica-Oblique","Helvetica-BoldOblique"},
    {"CourierNew","Courier","Courier-Bold","Courier-Oblique","Courier-BoldOblique"}
  };
  static const char *const styles[]={"",",Bold",",Italic",",BoldItalic"};
  const char *name=font->info.base_name;
  if(!name || font->info.kind!=EXR_PDF_TRUETYPE || !font->base_encoding ||
     strcmp(font->base_encoding,"WinAnsiEncoding")) return NULL;
  for(size_t i=0;i<sizeof(families)/sizeof(*families);i++) {
    size_t n=strlen(families[i][0]);
    if(strncmp(name,families[i][0],n)) continue;
    for(size_t j=0;j<sizeof(styles)/sizeof(*styles);j++)
      if(!strcmp(name+n,styles[j])) return families[i][j+1];
  }
  return NULL;
}
/* Adobe core font AFM CapHeight values for fonts without a descriptor. */
static double standard_cap_height(const char *name) {
  if(!exr_pdf_standard_font(name)) return 0;
  if(!strncmp(name,"Helvetica",9)) return 718;
  if(!strncmp(name,"Courier",7)) return 562;
  if(!strcmp(name,"Times-Roman")) return 662;
  if(!strcmp(name,"Times-Italic")) return 653;
  if(!strcmp(name,"Times-Bold")) return 676;
  if(!strcmp(name,"Times-BoldItalic")) return 669;
  return 0;
}
size_t exr_pdf_font_memory(const exr_pdf_font *font) {
  size_t bytes=0,i; const char *names[3];
  if(!font) return 0;
  bytes=sizeof(*font)+exr_pdf_cmap_memory(font->unicode)+exr_pdf_cjk_memory(font->cjk)+(font->widths.capacity+font->vertical.capacity)*sizeof(width_range)+
    (font->widths.value_capacity+font->vertical.value_capacity)*sizeof(double);
  if(font->supplement) bytes+=256*sizeof(*font->supplement);
  if(font->cid_map || font->overrides) bytes+=CID_MAP_BYTES;
  names[0]=font->info.base_name; names[1]=font->info.encoding_name; names[2]=font->info.program_type;
  for(i=0;i<3;i++) if(names[i]) bytes+=strlen(names[i])+1;
  for(i=0;i<256;i++) if(font->names[i]) bytes+=strlen(font->names[i])+1;
  return bytes;
}
/* An untyped FontFile2 may contain arbitrary bytes. Only substitute for
   an identifiable font: an SFNT signature, typed dictionary, descriptor
   metadata or a character map provides that evidence. */
static int identified_program(font_reader *r,uint32_t dict,uint32_t descriptor,const exr_pdf_font *font) {
  const exr_pdf_font_info *info=&font->info;
  if(info->kind!=EXR_PDF_TRUETYPE || info->program_type || font->unicode) return 1;
  if(info->program_size>=4 && (!memcmp(info->program,"\0\1\0\0",4) || !memcmp(info->program,"true",4) ||
                               !memcmp(info->program,"OTTO",4) || !memcmp(info->program,"ttcf",4))) return 1;
  return name_is(r,get(r,dict,"Type"),"Font") || name_is(r,get(r,descriptor,"Type"),"FontDescriptor") ||
         get(r,descriptor,"FontName")!=EXR_PDF_NONE || get(r,descriptor,"Flags")!=EXR_PDF_NONE;
}
/* Collections occasionally survive subsetting. Match the PDF's declared
   name exactly and keep the face index in both the reader and paint cache. */
static FT_Error embedded_face(FT_Library library,exr_pdf_font_info *info,FT_Face *out) {
  FT_Error rc=FT_New_Memory_Face(library,info->program,(FT_Long)info->program_size,info->program_index,out);
  if(rc || (*out)->num_faces==1) return rc;
  const char *name=info->base_name;
  if(name && strlen(name)>7 && name[6]=='+') name+=7;
  while(name && info->kind==EXR_PDF_CID_TYPE2 && (*out)->num_faces<=16) {
    const char *post=FT_Get_Postscript_Name(*out);
    if(post && !strcmp(name,post)) return 0;
    if(info->program_index+1>=(unsigned)(*out)->num_faces) break;
    FT_Done_Face(*out); *out=NULL;
    rc=FT_New_Memory_Face(library,info->program,(FT_Long)info->program_size,++info->program_index,out);
    if(rc) return rc;
  }
  FT_Done_Face(*out); *out=NULL;
  return FT_Err_Invalid_Argument;
}
/* The painter requests a host substitute only for an absent program.
   Probe the declared font before that decision. Keep stream validation,
   resource limits and cancellation independent of outline recovery. */
static int latin_family(const char *name) {
  if(!name) return 0;
  if(strlen(name)>7 && name[6]=='+') name+=7;
  static const char *const families[]={"TimesNewRoman","TimesNewRomanPSMT","TimesNewRomanPS-ItalicMT",
    "Arial","ArialMT","Arial-BoldItalicMT","DejaVuSans","MS-Gothic+1",
    "MS-PGothic","MS-UIGothic","MS-Gothic","MS-Mincho"};
  for(size_t i=0;i<sizeof(families)/sizeof(*families);i++) {
    size_t len=strlen(families[i]);
    if(!strncmp(name,families[i],len) && (!name[len] || name[len]==',')) return 1;
  }
  return 0;
}
static void supplement_scalar(font_reader *r,exr_pdf_font *font,unsigned code,const char *name) {
  char text[256]; size_t at=0,n=name ? exr_pdf_glyph_unicode(name,0,text) : 0;
  if(!n) n=legacy_text(font,name,code,text);
  uint32_t cp;
  if(!n || !exr_next(text,n,&at,&cp) || at!=n) return;
  /* Older glyph lists give the brace pieces private Adobe codes.
     Prefer their standardized mathematical bracket components. */
  if(cp>=0xe000 && cp<=0xf8ff) {
    n=legacy_text(font,name,code,text); at=0;
    if(!n || !exr_next(text,n,&at,&cp) || at!=n) return;
  }
  if(cp<32 || (cp>=127 && cp<160) || cp==0xfffd || (cp>=0xe000 && cp<=0xf8ff) || cp>=0xf0000) return;
  if(!font->supplement) {
    font->supplement=calloc(256,sizeof(*font->supplement));
    if(!font->supplement) { exr_fail(&r->error,EXR_MEMORY,"PDF text fallback allocation failed"); return; }
  }
  font->supplement[code]=cp;
}
uint32_t exr_pdf_supplement_scalar(const exr_pdf_font *font,unsigned code) {
  return code<256 && font->supplement ? font->supplement[code] : 0;
}
/* For simple Type 1 fonts with an explicit base encoding or ToUnicode,
   inspection can only validate the program and supply extra scalars.
   Dictionaries are stable within a file. This inspection cache retains
   no stream pointers, charmaps or FreeType objects. */
typedef struct {
  size_t bytes;
  uint32_t dict,has_supplement;
  uint32_t supplement[256];
} type1_check;
#define TYPE1_BITS 7u
#define TYPE1_CHECKS (1u<<TYPE1_BITS)
static int inspect_program(font_reader *r,uint32_t dict,uint32_t descriptor,exr_pdf_font *font) {
  exr_pdf_font_info *info=&font->info;
  FT_Library library=NULL;
  FT_Face ft=NULL;
  FT_CharMap original=NULL;
  FT_Error rc=0;
  int usable=0,owned_library=0,from_book=0;
  unsigned book_slot=0;
  if(r->error.code!=EXR_OK || exr_control_cancel(r->control,&r->error)!=EXR_OK) return 0;
  if(!info->program_size) {
    if(!identified_program(r,dict,descriptor,font)) return bad(r,"Empty PDF font program");
    info->program=NULL; info->rejected_program=1;
    return 1;
  }
  type1_check *check=NULL;
  if(info->kind==EXR_PDF_TYPE1 && !font->supplement && (font->base_encoding || font->unicode)) {
    void **slot=exr_pdf_type1_cache_slot(r->file);
    if(slot && !*slot) *slot=calloc(TYPE1_CHECKS,sizeof(*check));
    if(slot && *slot) {
      /* Probe a bounded neighbourhood. Math-heavy pages often switch
         among many different, repeatedly used subset dictionaries. */
      uint32_t first=(uint32_t)(dict*2654435761u)>>(32-TYPE1_BITS);
      type1_check *entries=*slot;
      for(unsigned j=0;j<8;j++) {
        check=entries+((first+j)&(TYPE1_CHECKS-1));
        if(!check->bytes || check->dict==dict) break;
      }
      if(check->dict==dict && check->bytes==info->program_size) {
        if(check->has_supplement) {
          font->supplement=malloc(sizeof(check->supplement));
          if(!font->supplement) {
            exr_fail(&r->error,EXR_MEMORY,"PDF text fallback allocation failed");return 0;
          }
          memcpy(font->supplement,check->supplement,sizeof(check->supplement));
        }
        return 1;
      }
    }
  }
  /* Eligible small Type 1 subsets open directly into the document's
     book-face cache so cold pages parse each program once. */
  if(r->session && r->session->book_storage && r->session->book_prepare &&
     info->kind==EXR_PDF_TYPE1 && !info->composite &&
     (!r->control || (!r->control->cancelled && !r->control->progress))) {
    ft=(FT_Face)r->session->book_prepare(r->session->book_storage,info,&book_slot);
    if(ft) { from_book=1; usable=1; }
  }
  if(!from_book) {
    if(r->session) {
      if(!r->session->library) {
        FT_Library created=NULL;
        if(FT_Init_FreeType(&created)) {
          exr_fail(&r->error,EXR_MEMORY,"PDF font library initialization failed"); return 0;
        }
        r->session->library=created;
      }
      library=(FT_Library)r->session->library;
    } else {
      if(FT_Init_FreeType(&library)) {
        exr_fail(&r->error,EXR_MEMORY,"PDF font library initialization failed"); return 0;
      }
      owned_library=1;
    }
    rc=embedded_face(library,info,&ft);
    original=ft ? ft->charmap : NULL;
    usable=!rc && exr_pdf_scalable_face(ft);
    if(usable && info->kind==EXR_PDF_CID_TYPE0) {
      FT_Bool keyed=0;
      rc=FT_Get_CID_Is_Internally_CID_Keyed(ft,&keyed);
      usable=!rc && keyed;
    }
  }
  if(usable && info->kind==EXR_PDF_TRUETYPE) {
    int mac=!FT_Select_Charmap(ft,FT_ENCODING_APPLE_ROMAN);
    int symbol=!FT_Select_Charmap(ft,FT_ENCODING_MS_SYMBOL);
    font->symbolic=(info->flags&4) && symbol;
    if(!font->base_encoding && mac && !symbol && FT_Select_Charmap(ft,FT_ENCODING_UNICODE))
      font->base_encoding="MacRomanEncoding";
    /* Symbolic TrueType subsets without an Encoding or ToUnicode can still
       carry independent Microsoft-symbol and Apple-Roman cmaps that map
       the same byte codes to the same glyphs. Accept only a complete
       F000..F0FF symbol cmap whose entries all agree with MacRoman. */
    if(latin_family(info->base_name) && (info->flags&4) && !font->base_encoding && !font->unicode) {
      unsigned named=0,count=0; FT_UInt glyphs[256]={0}, glyph; FT_ULong code;
      for(unsigned i=0;i<256;i++) if(font->names[i]) named++;
      if(!named && FT_Select_Charmap(ft,FT_ENCODING_UNICODE) &&
         !FT_Select_Charmap(ft,FT_ENCODING_MS_SYMBOL)) {
        code=FT_Get_First_Char(ft,&glyph);
        while(glyph) {
          if(code<0xf000 || code>0xf0ff) break;
          unsigned index=(unsigned)(code-0xf000);
          if(glyphs[index] || count>=256) break;
          glyphs[index]=glyph; count++;
          code=FT_Get_Next_Char(ft,code,&glyph);
        }
        if(!glyph && count>=3 && !FT_Select_Charmap(ft,FT_ENCODING_APPLE_ROMAN)) {
          int agree=1;
          for(unsigned i=0;i<256;i++) if(glyphs[i] && FT_Get_Char_Index(ft,i)!=glyphs[i]) {
            agree=0; break;
          }
          if(agree) for(unsigned i=32;i<127;i++) if(glyphs[i])
            supplement_scalar(r,font,i,exr_pdf_encoding_glyph("MacRomanEncoding",i));
        }
      }
    }
  }
  /* A subset may provide ToUnicode only for ligatures. Look up the
     remaining codes in the embedded custom encoding, never by slot
     number or PDF font name. Keep this evidence off the paint path. */
  if(usable && info->kind==EXR_PDF_TYPE1 && !font->base_encoding && font->unicode &&
     FT_HAS_GLYPH_NAMES(ft) && !FT_Select_Charmap(ft,FT_ENCODING_ADOBE_CUSTOM)) {
    for(unsigned i=0;i<256;i++) if(!font->names[i]) {
      FT_UInt gid=FT_Get_Char_Index(ft,i); char name[128];
      if(gid && !FT_Get_Glyph_Name(ft,gid,name,sizeof(name)) && name[0])
        supplement_scalar(r,font,i,name);
    }
  }
  /* Type 1 dictionaries can specify only Differences. In that case
     the embedded Adobe charmap supplies the remaining glyph names. */
  if(usable && info->kind==EXR_PDF_TYPE1 && !font->base_encoding && !font->unicode &&
     FT_HAS_GLYPH_NAMES(ft) && (!FT_Select_Charmap(ft,FT_ENCODING_ADOBE_CUSTOM) ||
                               !FT_Select_Charmap(ft,FT_ENCODING_ADOBE_STANDARD))) {
    for(unsigned i=0;i<256;i++) if(!font->names[i]) {
      FT_UInt gid=FT_Get_Char_Index(ft,i); char name[128];
      if(!gid || FT_Get_Glyph_Name(ft,gid,name,sizeof(name)) || !name[0]) continue;
      font->names[i]=malloc(strlen(name)+1);
      if(!font->names[i]) { exr_fail(&r->error,EXR_MEMORY,"PDF font encoding allocation failed");break; }
      memcpy(font->names[i],name,strlen(name)+1);
    }
  }
  if(from_book) {
    if(r->session->book_finish) r->session->book_finish(r->session->book_storage,book_slot);
  } else {
    int keep=r->session && r->session->retain_face && usable && ft && r->error.code==EXR_OK;
    if(keep && original && ft->charmap!=original && FT_Set_Charmap(ft,original)) keep=0;
    if(keep) {
      font->face=ft;
      font->library=library;
      ft=NULL;
    }
    if(ft) FT_Done_Face(ft);
    if(owned_library) FT_Done_FreeType(library);
  }
  if(rc==FT_Err_Out_Of_Memory) {
    exr_fail(&r->error,EXR_MEMORY,"PDF embedded face allocation failed"); return 0;
  }
  if(check && usable && r->error.code==EXR_OK) {
    check->dict=dict;check->bytes=info->program_size;
    check->has_supplement=font->supplement!=NULL;
    if(font->supplement) memcpy(check->supplement,font->supplement,sizeof(check->supplement));
  }
  if(!usable && identified_program(r,dict,descriptor,font)) {
    info->program=NULL; info->program_size=0; info->rejected_program=1;
  }
  return 1;
}
/* Some math fonts give script-style glyphs no direct cmap entry. Invert
   only a single ssty AlternateSubst lookup, with no chained substitutions.
   All offsets are relative to their parent table. Never use a partial map. */
static unsigned table16(const unsigned char *p,size_t at) {
  return ((unsigned)p[at]<<8)|p[at+1];
}
static int script_alternates(const unsigned char *p,size_t size,uint32_t *reverse,FT_Long glyphs) {
  if(size<10 || table16(p,0)!=1) return 0;
  size_t features=table16(p,6),lookups=table16(p,8),feature=0;
  if(features+2>size || lookups+2>size) return 0;
  unsigned count=table16(p,features);
  if(features+2+6*count>size) return 0;
  for(unsigned i=0;i<count;i++) {
    size_t rec=features+2+6*i;
    if(memcmp(p+rec,"ssty",4)) continue;
    if(feature) return 0;
    feature=features+table16(p,rec+4);
  }
  if(!feature || feature+6>size || table16(p,feature+2)!=1) return 0;
  unsigned index=table16(p,feature+4);
  if(index>=table16(p,lookups) || lookups+4+2*index>size) return 0;
  size_t lookup=lookups+table16(p,lookups+2+2*index);
  if(lookup+8>size || table16(p,lookup+4)!=1) return 0;
  unsigned type=table16(p,lookup);
  size_t sub=lookup+table16(p,lookup+6);
  if(type==7) {
    if(sub+8>size || table16(p,sub)!=1) return 0;
    type=table16(p,sub+2);
    size_t offset=((size_t)table16(p,sub+4)<<16)|table16(p,sub+6);
    if(offset>size-sub) return 0;
    sub+=offset;
  }
  if(type!=3 || sub+6>size || table16(p,sub)!=1) return 0;
  size_t cov=sub+table16(p,sub+2);
  unsigned sets=table16(p,sub+4);
  if(!sets || sets>8192 || sub+6+2*sets>size || cov+4>size) return 0;
  unsigned format=table16(p,cov),ranges=table16(p,cov+2),slot=0,last=0;
  if((format!=1 && format!=2) || cov+4+(format==1 ? 2 : 6)*ranges>size) return 0;
  for(unsigned j=0;j<ranges;j++) {
    size_t pos=cov+4+(format==1 ? 2 : 6)*j;
    unsigned first=table16(p,pos),end=format==1 ? first : table16(p,pos+2);
    if(first<=last || end<first || (FT_Long)end>=glyphs || (format==2 && table16(p,pos+4)!=slot)) return 0;
    last=end;
    for(unsigned base=first;base<=end;base++) {
      if(slot>=sets) return 0;
      size_t set=sub+table16(p,sub+6+2*slot++);
      if(set+2>size) return 0;
      unsigned n=table16(p,set);
      if(!n || n>16 || set+2+2*n>size) return 0;
      uint32_t cp=reverse[base];
      if(cp>0x10ffff) return 0;
      for(unsigned k=0;k<n;k++) {
        unsigned gid=table16(p,set+2+2*k);
        if(!gid || (FT_Long)gid>=glyphs || reverse[gid]) return 0;
        /* Mark inferred entries until the entire lookup is validated. */
        reverse[gid]=0x80000000u|cp;
      }
    }
  }
  return slot==sets;
}
int exr_pdf_script_alternates(FT_Face face,uint32_t *reverse,exr_error *error) {
  FT_ULong length=0,tag=FT_MAKE_TAG('G','S','U','B');
  if(FT_Load_Sfnt_Table(face,tag,0,NULL,&length) || !length || length>1024*1024) return 0;
  unsigned char *table=malloc(length);
  if(!table) { exr_fail(error,EXR_MEMORY,"PDF script lookup allocation failed");return 0; }
  int ok=!FT_Load_Sfnt_Table(face,tag,0,table,&length) && script_alternates(table,length,reverse,face->num_glyphs);
  free(table);
  return ok;
}
/* A small subset of Office math fonts carries only one UTF-16 code unit
   for a supplementary glyph. Identity encoding and CIDToGID are required
   to use the embedded Unicode charmap as independent evidence. */
static int retry_identity(font_reader *r,exr_pdf_font *font,const void *data,size_t size) {
  const exr_pdf_font_info *info=&font->info;
  FT_Library lib=NULL; FT_Face ft=NULL; uint32_t *reverse=NULL; int ok=0,owned=0;
  if(r->error.code!=EXR_FORMAT || info->kind!=EXR_PDF_CID_TYPE2 || font->cid_glyphs ||
     !info->program_size || (strcmp(info->encoding_name,"Identity-H") && strcmp(info->encoding_name,"Identity-V"))) return 0;
  if(r->session) {
    if(!r->session->library) {
      FT_Library created=NULL;
      if(FT_Init_FreeType(&created)) return 0;
      r->session->library=created;
    }
    lib=(FT_Library)r->session->library;
  } else {
    if(FT_Init_FreeType(&lib)) return 0;
    owned=1;
  }
  if(embedded_face(lib,&font->info,&ft) || !exr_pdf_scalable_face(ft) || FT_Select_Charmap(ft,FT_ENCODING_UNICODE)) goto done;
  reverse=calloc(65536,sizeof(*reverse));
  if(!reverse) { exr_fail(&r->error,EXR_MEMORY,"PDF reverse charmap allocation failed"); goto done; }
  FT_UInt gid; FT_ULong cp=FT_Get_Next_Char(ft,0xffff,&gid);
  if(!gid || cp>0x10ffff) goto done;
  for(unsigned i=0;gid && cp<=0x10ffff && i<65536;i++) {
    if(!(i%1024) && exr_control_cancel(r->control,&r->error)!=EXR_OK) goto done;
    if(gid<65536) reverse[gid]=reverse[gid] ? UINT32_MAX : (uint32_t)cp;
    cp=FT_Get_Next_Char(ft,cp,&gid);
  }
  if(gid && cp<=0x10ffff) goto done;
  memset(&r->error,0,sizeof(r->error));
  ok=exr_pdf_cmap_parse_identity(data,size,reverse,r->control,&font->unicode,&r->error)==EXR_OK;
  if(!ok && r->error.code==EXR_FORMAT && exr_pdf_script_alternates(ft,reverse,&r->error)) {
    for(unsigned i=0;i<65536;i++) if(reverse[i]!=UINT32_MAX) reverse[i]&=0x7fffffffu;
    memset(&r->error,0,sizeof(r->error));
    ok=exr_pdf_cmap_parse_identity(data,size,reverse,r->control,&font->unicode,&r->error)==EXR_OK;
  }
done:
  free(reverse);if(ft) FT_Done_Face(ft); if(owned) FT_Done_FreeType(lib); return ok;
}
static int font_to_unicode(font_reader *r,exr_pdf_font *font,uint32_t to_unicode) {
  int controlled=r->control && (r->control->cancelled || r->control->progress);
  void **slot=controlled ? NULL : exr_pdf_unicode_cache_slot(r->file,unicode_cache_free);
  unicode_cache *cache=slot ? *slot : NULL;
  if(cache) for(unsigned i=0;i<cache->count;i++) if(cache->entries[i].dictionary==font->info.dictionary &&
     cache->entries[i].stream==to_unicode) {
    font->unicode=cache->entries[i].map;
    font->unicode_borrowed=1;
    return 1;
  }
  int fixed=!font->info.composite || (font->info.encoding_name &&
    (!strcmp(font->info.encoding_name,"Identity-H") || !strcmp(font->info.encoding_name,"Identity-V")));
  int ok=exr_pdf_cmap_parse_stream(r->file,to_unicode,font->info.composite ? 2 : 1,fixed,
      exr_pdf_cjk_ucs2,r->control,&font->unicode,&r->error)==EXR_OK;
  if(!ok && r->error.code==EXR_FORMAT && font->info.program_size && fixed && font->info.composite &&
     exr_pdf_get(r->file,to_unicode,"UseCMap")==EXR_PDF_NONE) {
    const unsigned char *data; size_t size;
    exr_error original=r->error;
    if(exr_pdf_stream_data_retained(r->file,to_unicode,&data,&size,&r->error)!=EXR_OK) return 0;
    r->error=original;
    ok=retry_identity(r,font,data,size);
  }
  if(ok && font->unicode && slot) {
    if(!cache) { cache=calloc(1,sizeof(*cache)); if(cache) *slot=cache; }
    size_t bytes=cache ? exr_pdf_cmap_memory(font->unicode) : 0;
    if(cache && cache->count<UNICODE_CACHE_ENTRIES && bytes<=UNICODE_CACHE_LIMIT-cache->bytes) {
      /* ToUnicode keeps its original budget. No open font borrows cid. */
      if(cache->cid && CID_MAP_BYTES+cache->cid_size>UNICODE_CACHE_LIMIT-cache->bytes-bytes) {
        free(cache->cid);
        cache->cid=NULL;
        cache->cid_size=0;
      }
      cache->entries[cache->count++]=(unicode_cache_entry){font->info.dictionary,to_unicode,font->unicode,bytes};
      cache->bytes+=bytes;
      font->unicode_borrowed=1;
    }
  }
  return ok;
}
exr_status exr_pdf_font_open_session(exr_pdf_file *file,uint32_t dict,exr_pdf_font_session *session,const exr_control *control,exr_pdf_font **out,exr_error *error) {
  font_reader r={0}; exr_pdf_font *font; uint32_t subtype,metrics,descriptor,encoding,id,to_unicode; const exr_pdf_value *v; size_t i;
  unsigned embedded=0;
  if(!out) return exr_fail(error,EXR_ARGUMENT,"Missing PDF font output");
  *out=NULL; if(!file) return exr_fail(error,EXR_ARGUMENT,"Missing PDF font file");
  r.file=file; r.session=session; r.control=control; font=calloc(1,sizeof(*font)); if(!font) return exr_fail(error,EXR_MEMORY,"PDF font allocation failed");
  if(exr_control_cancel(control,&r.error)!=EXR_OK) goto done;
  dict=resolve(&r,dict); v=exr_pdf_value_at(file,dict); if(!v || v->kind!=EXR_PDF_DICT) goto invalid;
  font->info.dictionary=dict;
  subtype=get(&r,dict,"Subtype"); encoding=get(&r,dict,"Encoding"); metrics=dict; to_unicode=get(&r,dict,"ToUnicode");
  if(name_is(&r,subtype,"Type0")) {
    uint32_t descendants=get(&r,dict,"DescendantFonts"),first;
    font->info.composite=1;
    v=exr_pdf_value_at(file,descendants);
    if(!v || v->kind!=EXR_PDF_ARRAY || (first=v->first)==EXR_PDF_NONE || next(file,first)!=EXR_PDF_NONE) goto invalid;
    metrics=resolve(&r,first); v=exr_pdf_value_at(file,metrics); if(!v || v->kind!=EXR_PDF_DICT) goto invalid;
    subtype=get(&r,metrics,"Subtype");
    if(name_is(&r,subtype,"CIDFontType2")) font->info.kind=EXR_PDF_CID_TYPE2;
    else if(name_is(&r,subtype,"CIDFontType0")) font->info.kind=EXR_PDF_CID_TYPE0;
    else goto invalid;
    if(!composite_encoding(&r,dict,metrics,encoding,font)) goto done;
  } else if(name_is(&r,subtype,"Type3")) {
    font->info.kind=EXR_PDF_TYPE3;
    if(encoding==EXR_PDF_NONE) { bad(&r,"PDF Type3 requires Encoding"); goto done; }
  } else if(name_is(&r,subtype,"TrueType")) font->info.kind=EXR_PDF_TRUETYPE;
  else if(name_is(&r,subtype,"Type1") || name_is(&r,subtype,"MMType1")) font->info.kind=EXR_PDF_TYPE1;
  else { bad(&r,"PDF font Subtype is not implemented yet"); goto done; }
  id=get(&r,dict,"BaseFont"); if(id==EXR_PDF_NONE) id=get(&r,metrics,"BaseFont");
  if(id!=EXR_PDF_NONE) { font->info.base_name=copy_name(&r,id); if(!font->info.base_name) goto done; }
  descriptor=get(&r,metrics,"FontDescriptor"); v=exr_pdf_value_at(file,descriptor);
  if(v && v->kind!=EXR_PDF_DICT) goto invalid;
  font->info.ascent=800; font->info.descent=-200;
  int oversized_box=0;
  id=get(&r,descriptor,"FontBBox");
  if(id!=EXR_PDF_NONE) {
    double box[4]; uint32_t at;
    v=exr_pdf_value_at(file,id); if(!v || v->kind!=EXR_PDF_ARRAY) goto invalid; at=v->first;
    for(i=0;i<4;i++) { if(!number(&r,at,&box[i])) goto invalid; at=next(file,at); }
    if(at!=EXR_PDF_NONE || box[0]>box[2] || box[1]>box[3]) goto invalid;
    double height=box[3]-box[1];
    oversized_box=box[2]-box[0]>2000 && (height>2000 || (font->info.composite && height>=1500));
    if(box[1]<box[3]) { font->info.ascent=box[3]; font->info.descent=box[1]; }
  }
  { double ascent=font->info.ascent,descent=font->info.descent;
    id=get(&r,descriptor,"Ascent");
    int explicit_ascent=id!=EXR_PDF_NONE;
    if(id!=EXR_PDF_NONE && !number(&r,id,&ascent)) {
      const exr_pdf_value *metric=exr_pdf_value_at(file,id);
      if(!metric || metric->kind!=EXR_PDF_INT || !font->info.composite ||
         metric->u.integer<=10000000 || get(&r,descriptor,"FontBBox")==EXR_PDF_NONE) goto invalid;
      /* A corrupt ascent is not a usable coordinate. Keep the validated box. */
      explicit_ascent=0;
      ascent=font->info.ascent;
    }
    id=get(&r,descriptor,"Descent"); if(id!=EXR_PDF_NONE && !number(&r,id,&descent)) goto invalid;
    /* Some exporters copy the extrema of every glyph in a CJK or math font
       into both line metrics. Even a 1.5-em CID box can cover superscript
       digits on the next line in a closely spaced table.
       Keep the declared midline and use one em for the logical text cell
       only when both metrics repeat an oversized, centered font box. */
    if(oversized_box && (font->info.composite || font->info.kind==EXR_PDF_TRUETYPE) &&
       !font->info.vertical &&
       explicit_ascent && id!=EXR_PDF_NONE &&
       ascent==font->info.ascent && descent==font->info.descent) {
      double center=(ascent+descent)*.5;
      if(center>0 && center<500) { ascent=center+500;descent=center-500; }
    }
    if(ascent>descent) { font->info.ascent=ascent; font->info.descent=descent; }
  }
  id=get(&r,descriptor,"Flags");
  if(id!=EXR_PDF_NONE) {
    uint32_t flags; if(!integer(&r,id,UINT32_MAX,&flags)) goto invalid; font->info.flags=flags;
  }
  if(!font->info.composite && font->info.kind!=EXR_PDF_TYPE3) {
    double height;
    id=get(&r,descriptor,"CapHeight");
    font->info.cap_height=id!=EXR_PDF_NONE && number(&r,id,&height) && height>0 ?
      height : standard_cap_height(font->info.base_name);
  }
  if(font->info.kind==EXR_PDF_TYPE3 && !type3(&r,dict,font)) goto done;
  if(font->info.composite) {
    font->default_width=1000; font->default_vertical[0]=880; font->default_vertical[1]=-1000;
    id=get(&r,metrics,"DW"); if(id!=EXR_PDF_NONE && !number(&r,id,&font->default_width)) goto invalid;
    font->explicit_default=id!=EXR_PDF_NONE;
    id=get(&r,metrics,"DW2"); if(id!=EXR_PDF_NONE) {
      uint32_t at; v=exr_pdf_value_at(file,id); if(v->kind!=EXR_PDF_ARRAY) goto invalid; at=v->first;
      for(i=0;i<2;i++) { if(!number(&r,at,&font->default_vertical[i])) goto invalid; at=next(file,at); }
      if(at!=EXR_PDF_NONE) goto invalid;
    }
    if(!widths(&r,get(&r,metrics,"W"),&font->widths,1) || !widths(&r,get(&r,metrics,"W2"),&font->vertical,3)) goto done;
    id=get(&r,metrics,"CIDToGIDMap");
    if(id!=EXR_PDF_NONE && !name_is(&r,id,"Identity")) {
      if(font->info.kind!=EXR_PDF_CID_TYPE2 || exr_pdf_stream_data_retained(file,id,&font->cid_glyphs,&font->cid_glyph_size,&r.error)!=EXR_OK) goto invalid;
      if(font->cid_glyph_size%2 || font->cid_glyph_size>131072) goto invalid;
    }
  } else {
    uint32_t first,last,at;
    id=get(&r,descriptor,"MissingWidth"); if(id!=EXR_PDF_NONE && !number(&r,id,&font->default_width)) goto invalid;
    font->explicit_default=id!=EXR_PDF_NONE;
    for(i=0;i<256;i++) font->simple[i]=font->default_width;
    if(!simple_encoding(&r,encoding,font)) goto done;
    id=get(&r,metrics,"Widths"); v=exr_pdf_value_at(file,id);
    if(!v) {
      const char *afm=font->info.base_name;
      if(!exr_pdf_standard_font(afm))
        afm=descriptor==EXR_PDF_NONE ? substitute_metrics(font) : NULL;
      if(font->info.kind==EXR_PDF_TYPE3 || !afm) {
        bad(&r,"PDF nonstandard simple font requires Widths"); goto done;
      }
      if(!font->info.cap_height) font->info.cap_height=standard_cap_height(afm);
      font->standard_metrics=1;
      for(i=0;i<256;i++) exr_pdf_standard_width(afm,
        font->names[i] ? font->names[i] : exr_pdf_encoding_glyph(font->base_encoding,(unsigned)i),&font->simple[i]);
    } else {
      if(v->kind!=EXR_PDF_ARRAY) goto invalid;
      at=v->first;
      if(!integer(&r,get(&r,metrics,"FirstChar"),255,&first) || !integer(&r,get(&r,metrics,"LastChar"),255,&last) || first>last) goto invalid;
      font->info.first_char=first; font->info.width_count=last-first+1;
      for(i=first;i<=last;i++) { if(!number(&r,at,&font->simple[i])) goto invalid; at=next(file,at); }
      if(at!=EXR_PDF_NONE) goto invalid;
    }
    if(font->info.kind==EXR_PDF_TYPE3) for(i=0;i<256;i++) {
      font->simple[i]*=font->matrix[0];
    }
  }
  if(font->info.kind!=EXR_PDF_TYPE3) { const char *keys[]={"FontFile","FontFile2","FontFile3"};
    for(i=0;i<3;i++) {
      id=get(&r,descriptor,keys[i]); if(id==EXR_PDF_NONE) continue;
      if((i==0 && font->info.kind!=EXR_PDF_TYPE1) ||
         (i==1 && font->info.kind!=EXR_PDF_TRUETYPE && font->info.kind!=EXR_PDF_CID_TYPE2)) goto invalid;
      if(embedded++ || exr_pdf_stream_data_retained(file,id,&font->info.program,&font->info.program_size,&r.error)!=EXR_OK) goto invalid;
      if(font->info.program_size>EXR_MAX_TEXT) { exr_fail(&r.error,EXR_LIMIT,"PDF embedded font exceeds 64 MiB"); goto done; }
      if(i==2) {
        uint32_t program_type=get(&r,id,"Subtype");
        if(!name_is(&r,program_type,"OpenType") &&
           !(font->info.kind==EXR_PDF_TYPE1 && name_is(&r,program_type,"Type1C")) &&
           !(font->info.kind==EXR_PDF_CID_TYPE0 && name_is(&r,program_type,"CIDFontType0C"))) goto invalid;
        font->info.program_type=copy_name(&r,program_type); if(!font->info.program_type) goto done;
      }
    }
  }
  /* Painting a validated embedded CID-keyed composite font uses CID/glyph
     metrics only; callers that extract text parse ToUnicode separately.
     CIDFontType2 keeps ToUnicode available because its identity recovery
     can validate script alternates in the embedded program. */
  int defer_unicode=to_unicode!=EXR_PDF_NONE && session && session->glyph_paint_only &&
    font->info.kind==EXR_PDF_CID_TYPE0 && font->info.composite && font->info.program;
  if(to_unicode!=EXR_PDF_NONE && !defer_unicode && !font_to_unicode(&r,font,to_unicode)) goto done;
  font->indexed_latin=indexed_latin(font);
  font->blackboard=blackboard(&r,dict,font);
  font->bitmap_profile=bitmap_profile(font);
  if(embedded && !inspect_program(&r,dict,descriptor,font)) goto done;
  if(defer_unicode && (!font->info.program || !font->info.composite) &&
     !font_to_unicode(&r,font,to_unicode)) goto done;
  if(font->info.kind==EXR_PDF_TRUETYPE && !font->base_encoding && !(font->info.flags&4))
    font->base_encoding="WinAnsiEncoding";
  if(r.error.code==EXR_OK && exr_control_cancel(control,&r.error)==EXR_OK) { *out=font; font=NULL; } goto done;
invalid:
  bad(&r,"Invalid PDF font dictionary, widths or program");
done:
  exr_pdf_font_close(font); if(error) *error=r.error; return r.error.code;
}
exr_status exr_pdf_font_open(exr_pdf_file *file,uint32_t dict,const exr_control *control,exr_pdf_font **out,exr_error *error) {
  return exr_pdf_font_open_session(file,dict,NULL,control,out,error);
}
/* The original PDF character codes can be recovered from component GIDs
   only when both the encoding and the CIDToGID mapping are identities. */
int exr_pdf_unmapped_identity(const exr_pdf_font *font) {
  return font->adobe_identity && !font->unicode && !font->cid_glyphs && !font->info.vertical;
}
uint32_t exr_pdf_component_scalar(const exr_pdf_font *font,unsigned id) {
  exr_pdf_mapping text={0};
  uint32_t cp;size_t at=0;int mapped=0;
  if(font->info.kind!=EXR_PDF_CID_TYPE2 || font->cid_glyphs || id>65535 || !font->unicode ||
     !font->info.encoding_name || strcmp(font->info.encoding_name,"Identity-H")) return 0;
  text.code=id;text.code_bytes=2;
  if(exr_pdf_cmap_apply(font->unicode,&text,&mapped,NULL)!=EXR_OK || !mapped ||
     !exr_next(text.utf8,text.size,&at,&cp) || at!=text.size) return 0;
  return cp;
}
exr_status exr_pdf_font_next(const exr_pdf_font *font,const unsigned char *data,size_t size,size_t *at,exr_pdf_character *out,exr_error *error) {
  uint32_t cid; const double *metric; int gap=0,mapped=0;
  if(out) memset(out,0,sizeof(*out));
  if(!font || !data || !at || !out || *at>=size) return exr_fail(error,EXR_ARGUMENT,"Missing PDF font character input/output");
  if(font->cjk) {
    size_t pos=0;
    const unsigned char *encoded=data+*at;
    unsigned char translated[2];
    if(font->cid_map && size-*at>=2) {
      unsigned value=font->cid_map[256u*encoded[0]+encoded[1]];
      translated[0]=(unsigned char)(value>>8);translated[1]=(unsigned char)value;
      encoded=translated;
    }
    exr_status status=exr_pdf_cjk_decode(font->cjk,encoded,size-*at,&out->text,&cid,error);
    if(status!=EXR_OK) return status;
    if(font->cid_map) out->text.code=256u*data[*at]+data[*at+1];
    if(font->override_count) {
      const cid_override *entry=find_override(font,out->text.code);
      if(entry) {
        cid=entry->cid;
        const char *ordering=font->info.encoding_name[0]=='G' ? "GB1" : "Japan1";
        int found=exr_pdf_cjk_ucs2(ordering,cid,&out->text);
        if(found<0) return exr_fail(error,EXR_MEMORY,"Cannot unpack CMap tables");
        if(!found) {
          memcpy(out->text.utf8,"\xef\xbf\xbd",4); out->text.size=3;
        }
      }
    }
    if(font->unicode) {
      uint32_t cp;
      if(exr_next(out->text.utf8,out->text.size,&pos,&cp) && cp!=0xfffd) out->fallback_scalar=cp;
    }
  } else {
    cid=data[*at];
    out->text.code=cid; out->text.code_bytes=1;
    out->glyph_name=font->names[cid] ? font->names[cid] : exr_pdf_encoding_glyph(font->base_encoding,cid);
    gap=font->unicode && exr_pdf_cmap_simple_gap(font->unicode,cid);
  }
  if(font->unicode && !gap) {
    exr_status status=exr_pdf_cmap_apply(font->unicode,&out->text,&mapped,error);
    if(status!=EXR_OK) { memset(out,0,sizeof(*out)); return status; }
  }
  /* A single NUL is a common placeholder in math subsets. Recover it
     only from an explicit, independently decodable glyph name. */
  if(mapped && !font->cjk && out->text.size==1 && !out->text.utf8[0] && font->names[cid]) {
    char named[256];
    size_t n=exr_pdf_glyph_unicode(font->names[cid],0,named);
    if(n && named[0]) { memcpy(out->text.utf8,named,n+1);out->text.size=n; }
  }
  if(!font->cjk && !mapped) {
    /* A partial ToUnicode table may omit math symbols. Use only explicit
       glyph names, verified font encodings or the declared base encoding
       in the absence of a CMap. Preserve explicit empty mappings. */
    if(font->indexed_latin && cid>=32 && cid<=126 && font->names[cid] && font->names[cid][0]=='u')
      out->text.size=exr_pdf_encode_scalar(cid,out->text.utf8);
    else if(font->names[cid] || ((!font->unicode || gap) && !font->symbolic))
      out->text.size=exr_pdf_glyph_unicode(out->glyph_name,0,out->text.utf8);
    if(!out->text.size)
      out->text.size=legacy_text(font,out->glyph_name,cid,out->text.utf8);
    if(!out->text.size) { memcpy(out->text.utf8,"\xef\xbf\xbd",4); out->text.size=3; }
  }
  out->unicode_mapped=mapped;
  out->cid=cid; out->width=font->default_width;
  if(font->info.composite) {
    metric=lookup_width(&font->widths,cid); if(metric) out->width=metric[0];
    out->declared_width=metric!=NULL || font->explicit_default;
    if(font->info.kind==EXR_PDF_CID_TYPE2) {
      out->glyph_known=1;
      out->glyph=font->cid_glyphs ? (cid<font->cid_glyph_size/2 ?
        ((uint32_t)font->cid_glyphs[2*cid]<<8)|font->cid_glyphs[2*cid+1] : 0) : cid;
    }
  } else {
    out->width=font->simple[cid];
    out->declared_width=cid-font->info.first_char<font->info.width_count || font->explicit_default;
    out->standard_width=font->standard_metrics;
  }
  out->vertical_advance=font->default_vertical[1]; out->vertical_x=out->width/2; out->vertical_y=font->default_vertical[0];
  metric=lookup_width(&font->vertical,cid);
  if(metric) { out->vertical_advance=metric[0]; out->vertical_x=metric[1]; out->vertical_y=metric[2]; }
  *at+=out->text.code_bytes;
  if(error) memset(error,0,sizeof(*error));
  return EXR_OK;
}
/* Painting uses glyph metrics and outlines, not the Unicode mapping. Keep the
   complete text decoder for extraction and public callbacks, and decode only
   the two-byte CID for a horizontal Identity composite face while painting. */
exr_status exr_pdf_font_next_paint(const exr_pdf_font *font,const unsigned char *data,size_t size,size_t *at,exr_pdf_character *out,exr_error *error) {
  uint32_t cid; const double *metric;
  if(!font || !data || !at || !out || *at>=size) return exr_fail(error,EXR_ARGUMENT,"Missing PDF font character input/output");
  if(!font->cjk || !font->info.composite || !font->info.program || font->info.vertical ||
     !font->adobe_identity || font->cid_map || !exr_pdf_cjk_identity(font->cjk))
    return exr_pdf_font_next(font,data,size,at,out,error);
  if(size-*at<2) return exr_fail(error,EXR_FORMAT,"Invalid or truncated PDF composite character code");
  cid=((uint32_t)data[*at]<<8)|data[*at+1];
  out->text.code=cid; out->text.code_bytes=2; out->text.size=0;
  out->glyph_name=NULL; out->fallback_scalar=0; out->unicode_mapped=0;
  out->glyph_known=0; out->glyph=0; out->standard_width=0;
  out->cid=cid; out->width=font->default_width;
  metric=lookup_width(&font->widths,cid); if(metric) out->width=metric[0];
  out->declared_width=metric!=NULL || font->explicit_default;
  if(font->info.kind==EXR_PDF_CID_TYPE2) {
    out->glyph_known=1;
    out->glyph=font->cid_glyphs ? (cid<font->cid_glyph_size/2 ?
      ((uint32_t)font->cid_glyphs[2*cid]<<8)|font->cid_glyphs[2*cid+1] : 0) : cid;
  }
  out->vertical_advance=font->default_vertical[1];
  out->vertical_x=out->width/2;
  out->vertical_y=font->default_vertical[0];
  *at+=2;
  if(error) memset(error,0,sizeof(*error));
  return EXR_OK;
}
uint32_t exr_pdf_direct_proc(exr_pdf_file *file,const exr_pdf_font *font,unsigned code) {
  uint32_t id; exr_error ignored={0};
  if(code>255 || !font->names[code] ||
     exr_pdf_resolve(file,exr_pdf_get(file,font->charprocs,font->names[code]),&id,&ignored)!=EXR_OK)
    return EXR_PDF_NONE;
  return id;
}
exr_status exr_pdf_font_type3(exr_pdf_file *file,const exr_pdf_font *font,uint32_t code,
  uint32_t *stream,uint32_t *resources,double matrix[6],exr_error *error) {
  const char *name; uint32_t id; const exr_pdf_value *v; exr_status status;
  if(!file || !font || font->info.kind!=EXR_PDF_TYPE3 || code>255 || !stream || !resources || !matrix)
    return exr_fail(error,EXR_ARGUMENT,"Invalid PDF Type3 glyph lookup");
  name=font->names[code] ? font->names[code] : exr_pdf_encoding_glyph(font->base_encoding,code);
  id=name ? exr_pdf_get(file,font->charprocs,name) : EXR_PDF_NONE;
  status=exr_pdf_resolve(file,id,&id,error); if(status!=EXR_OK) return status;
  v=exr_pdf_value_at(file,id);
  if(!v || v->kind==EXR_PDF_NULL) {
    status=exr_pdf_resolve(file,exr_pdf_get(file,font->charprocs,".notdef"),&id,error); if(status!=EXR_OK) return status;
    v=exr_pdf_value_at(file,id);
  }
  if(v && v->kind==EXR_PDF_NULL) id=EXR_PDF_NONE;
  else if(v && v->kind!=EXR_PDF_STREAM) return exr_fail(error,EXR_FORMAT,"PDF Type3 CharProc is not a stream");
  *stream=id; *resources=font->resources; memcpy(matrix,font->matrix,sizeof(font->matrix));
  return exr_fail(error,EXR_OK,"");
}
