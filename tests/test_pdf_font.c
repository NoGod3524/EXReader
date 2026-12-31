/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include "../src/pdf_internal.h"
static exr_error error; static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
static unsigned char *read_fixture(const char *dir,const char *name,size_t *size) {
  char path[4096]; FILE *file; long length; unsigned char *data;
  snprintf(path,sizeof(path),"%s/%s",dir,name); file=fopen(path,"rb"); CHECK(file);
  CHECK(!fseek(file,0,SEEK_END)); length=ftell(file); CHECK(length>0); rewind(file);
  *size=(size_t)length; data=malloc(*size); CHECK(data && fread(data,1,*size,file)==*size); fclose(file); return data;
}
static uint32_t font_id(exr_pdf_file *file,const char *name) {
  uint32_t fonts; OK(exr_pdf_resolve(file,exr_pdf_get(file,exr_pdf_root(file),"Fonts"),&fonts,&error));
  return exr_pdf_get(file,fonts,name);
}
static exr_pdf_character character(exr_pdf_font *font,const void *data,size_t size) {
  exr_pdf_character out; size_t at=0; OK(exr_pdf_font_next(font,data,size,&at,&out,&error)); CHECK(at==size && out.text.code_bytes==size); return out;
}
static void basic(const char *dir) {
  unsigned char *data; size_t size; exr_pdf_file *file=NULL; exr_pdf_font *font=NULL; const exr_pdf_font_info *info; exr_pdf_character out;
  data=read_fixture(dir,"pdf-fonts.pdf",&size); OK(exr_pdf_open(data,size,&file,&error));
  OK(exr_pdf_font_open(file,font_id(file,"Simple"),NULL,&font,&error)); info=exr_pdf_font_description(font);
  CHECK(info && info->kind==EXR_PDF_TRUETYPE && !info->composite && !info->vertical);
  CHECK(!strcmp(info->base_name,"ABCDEF+Primary") && !strcmp(info->encoding_name,"WinAnsiEncoding"));
  CHECK(info->program_size>100 && !memcmp(info->program,"\0\1\0\0",4));
  out=character(font,"A",1); CHECK(out.width==500 && !out.glyph_known && !strcmp(out.glyph_name,"A") && out.text.size==1 && out.text.utf8[0]=='A');
  out=character(font,"B",1); CHECK(out.width==600 && !strcmp(out.glyph_name,"B") && out.text.size==2 && !memcmp(out.text.utf8,"fi",2));
  out=character(font,"C",1); CHECK(out.width==700 && !strcmp(out.glyph_name,"uni0043") && out.text.size==3 && !memcmp(out.text.utf8,"\xe4\xb8\x80",3));
  out=character(font,"@",1); CHECK(out.width==250 && !strcmp(out.glyph_name,"at") && out.text.size==3 && !memcmp(out.text.utf8,"\xef\xbf\xbd",3)); exr_pdf_font_close(font);
  OK(exr_pdf_font_open(file,font_id(file,"Composite"),NULL,&font,&error)); info=exr_pdf_font_description(font);
  CHECK(info->kind==EXR_PDF_CID_TYPE2 && info->composite && !info->vertical && info->program_size>100);
  out=character(font,"\0\1",2); CHECK(out.cid==1 && out.glyph_known && out.glyph==3 && out.width==510 && out.vertical_advance==-1001 && out.vertical_x==250 && out.vertical_y==860 && out.text.utf8[0]=='A');
  out=character(font,"\0\2",2); CHECK(out.glyph==7 && out.width==520 && out.vertical_advance==-1002 && out.vertical_x==260 && out.vertical_y==861 && out.text.size==4 && !memcmp(out.text.utf8,"\xf0\x9f\x98\x80",4));
  out=character(font,"\0\3",2); CHECK(out.glyph==0 && out.width==900 && out.vertical_advance==-990 && out.vertical_x==450 && out.vertical_y==870 && out.text.size==3);
  out=character(font,"\0\x0a",2); CHECK(out.width==700 && out.vertical_advance==-900 && out.vertical_x==350 && out.vertical_y==850 && out.text.utf8[0]=='a');
  { size_t at=0; CHECK(exr_pdf_font_next(font,(const unsigned char *)"\0",1,&at,&out,&error)==EXR_FORMAT && !at && !out.text.size); }
  exr_pdf_font_close(font);
  OK(exr_pdf_font_open(file,font_id(file,"Vertical"),NULL,&font,&error)); CHECK(exr_pdf_font_description(font)->vertical);
  out=character(font,"\0\1",2); CHECK(out.width==510 && out.vertical_advance==-1001); exr_pdf_font_close(font);
  OK(exr_pdf_font_open(file,font_id(file,"CFF"),NULL,&font,&error)); info=exr_pdf_font_description(font);
  CHECK(info->kind==EXR_PDF_CID_TYPE0 && !info->program && !info->program_size);
  out=character(font,"\0\1",2); CHECK(out.width==1000 && !out.glyph_known && out.text.size==3); exr_pdf_font_close(font);
  CHECK(!exr_pdf_font_description(NULL)); exr_pdf_font_close(NULL); exr_pdf_close(file); free(data);
}
static void bad(const char *dir,const char *name,const char *key) {
  unsigned char *data; char path[256]; size_t size; exr_pdf_file *file=NULL; exr_pdf_font *font=(exr_pdf_font *)(uintptr_t)1;
  snprintf(path,sizeof(path),"pdf-font-bad-%s.pdf",name); data=read_fixture(dir,path,&size); OK(exr_pdf_open(data,size,&file,&error));
  CHECK(exr_pdf_font_open(file,font_id(file,key),NULL,&font,&error)==EXR_FORMAT && !font && error.code==EXR_FORMAT && error.message[0]);
  exr_pdf_close(file); free(data);
}
static int cancelled(void *context) { (void)context; return 1; }
static unsigned cancel_calls,cancel_limit;
static int count_cancel(void *context) {
  (void)context;
  cancel_calls++;
  return cancel_limit && cancel_calls>=cancel_limit;
}
typedef struct {
  const char *name;
  const char *extra;
  const char *payload;
  const char *unicode;
} cid_stream_spec;
static unsigned char *build_maps(const cid_stream_spec *specs,size_t count,const char *const *dicts,size_t *out_size) {
  size_t i,total=3+count*3,size=0,capacity=8192,offset[64],xref;
  CHECK(total<=sizeof(offset)/sizeof(*offset));
  for(i=0;i<count;i++) {
    capacity+=1024+strlen(specs[i].payload)+(specs[i].unicode ? strlen(specs[i].unicode) : 0);
  }
  unsigned char *data=malloc(capacity); CHECK(data);
#define PRINT(...) do { int n_=snprintf((char *)data+size,capacity-size,__VA_ARGS__); CHECK(n_>0 && (size_t)n_<capacity-size); size+=(size_t)n_; } while(0)
  PRINT("%%PDF-1.7\n");
  offset[1]=size; PRINT("1 0 obj\n<< /Type /Catalog /Fonts 2 0 R >>\nendobj\n");
  offset[2]=size; PRINT("2 0 obj\n<<");
  for(i=0;i<count;i++) PRINT(" /%s %zu 0 R",specs[i].name,3+i*3);
  PRINT(" >>\nendobj\n");
  for(i=0;i<count;i++) {
    size_t font_obj=3+i*3,enc_obj=4+i*3,uni_obj=5+i*3;
    size_t plen=strlen(specs[i].payload);
    size_t ulen=specs[i].unicode ? strlen(specs[i].unicode) : 0;
    offset[font_obj]=size;
    PRINT("%zu 0 obj\n<< /Type /Font /Subtype /Type0 /BaseFont /TestCJK /Encoding %zu 0 R ",font_obj,enc_obj);
    if(specs[i].unicode) PRINT("/ToUnicode %zu 0 R ",uni_obj);
    PRINT("/DescendantFonts [<< /Type /Font /Subtype /CIDFontType0 /BaseFont /TestCJK "
      "/CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) /Supplement 0 >> "
      "/DW 1000 /W [10 [410] 20 [620] 500 [730] 65535 [840]] >>] >>\nendobj\n");
    offset[enc_obj]=size;
    PRINT("%zu 0 obj\n<< %s/Length %zu >>\nstream\n",enc_obj,specs[i].extra,plen);
    CHECK(plen<capacity-size);
    if(plen) { memcpy(data+size,specs[i].payload,plen); size+=plen; }
    PRINT("\nendstream\nendobj\n");
    offset[uni_obj]=size;
    PRINT("%zu 0 obj\n<< %s/Length %zu >>\nstream\n",uni_obj,dicts && specs[i].unicode ? dicts[i] : "",ulen);
    CHECK(ulen<capacity-size);
    if(ulen) { memcpy(data+size,specs[i].unicode,ulen); size+=ulen; }
    PRINT("\nendstream\nendobj\n");
  }
  xref=size; PRINT("xref\n0 %zu\n0000000000 65535 f \n",total);
  for(i=1;i<total;i++) PRINT("%010zu 00000 n \n",offset[i]);
  PRINT("trailer\n<< /Size %zu /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",total,xref);
#undef PRINT
  *out_size=size;
  return data;
}
static unsigned char *build_cid_encoding_pdf(const cid_stream_spec *specs,size_t count,size_t *out_size) {
  return build_maps(specs,count,NULL,out_size);
}
static void inherited_maps(void) {
  static const char gb[]="begincmap /GBK2K-H usecmap /CMapType 1 def endcmap";
  static const char local[]="begincmap /GBK2K-H usecmap 2 begincidchar <d6d0> 3795 <81308436> 4559 endcidchar endcmap";
  static const char jp[]="begincmap /UniJIS-UTF8-V usecmap /WMode 1 def 1 begincidchar <e697a5> 3722 endcidchar endcmap";
  static const char fixed[]="begincmap 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "2 begincidchar <11cf> 10 <0cd4> 20 endcidchar endcmap";
  static const char base[]="begincmap /CMapName /Root def /CMapType 2 def "
    "3 begincodespacerange <00><7f> <8140><fefe> <81308130><fe39fe39> endcodespacerange "
    "1 beginbfrange <d6d0><d6d4><0041> endbfrange 1 beginbfchar <81308436><0046> endbfchar endcmap";
  static const char child[]="begincmap /Root usecmap 3 beginbfchar <d6d1><fffd> <d6d2><> <d6d3><0059> endbfchar endcmap";
  static const char leaf[]="begincmap /Child usecmap 1 beginbfchar <d6d3><005a> endbfchar endcmap";
  static const char alias[]="begincmap /CMapType 2 def endcmap";
  static const cid_stream_spec specs[]={
    {"Root","",gb,base},{"Child","",gb,child},{"Leaf","/UseCMap /GBK2K-H ",local,leaf},
    {"GB","",fixed,"begincmap /Adobe-GB1-UCS2 usecmap 1 beginbfchar <0cd4><0057> endbfchar endcmap"},
    {"JP","",fixed,"begincmap /Adobe-Japan1-UCS2 usecmap endcmap"},
    {"Dict","/UseCMap /GBK2K-V ", "begincmap endcmap",NULL},{"JIS","",jp,NULL},
    {"Loop","",gb,alias},{"LoopA","",gb,alias},{"LoopB","",gb,alias},
    {"Conflict","",gb,"begincmap /Wrong usecmap endcmap"},
    {"WrongKind","",gb,alias},{"Unbound","",gb,"begincmap /NoMap usecmap endcmap"},
    {"BadWidth","",gb,"begincmap 1 begincodespacerange <00><ff> endcodespacerange endcmap"},
    {"BadName","",gb,"begincmap /CMapName /Other def endcmap"},
    {"Repeat","",gb,"begincmap /Root usecmap /Root usecmap endcmap"},
    {"Late","",gb,"begincmap 1 beginbfchar <41><0051> endbfchar /Root usecmap endcmap"},
    {"Named","",fixed,alias},{"EncodingOnly","",local,NULL}
  };
  /* ToUnicode objects are 5, 8, 11, ... . A stream body can refer to the
     base stream by name only when that dictionary link identifies it. */
  static const char *const dicts[]={
    "/CMapName /Root ","/UseCMap 5 0 R /CMapName /Child ","/UseCMap 8 0 R ",
    "/UseCMap /Adobe-GB1-UCS2 ","","","",
    "/UseCMap 26 0 R ","/UseCMap 32 0 R ","/UseCMap 29 0 R ",
    "/UseCMap 5 0 R ","/UseCMap /GBK2K-H ","","/UseCMap 5 0 R ","/CMapName /Local /UseCMap 5 0 R ",
    "/UseCMap 5 0 R ","/UseCMap 5 0 R ","/UseCMap /Adobe-Japan1-UCS2 ",""
  };
  size_t size=0;
  CHECK(sizeof(specs)/sizeof(*specs)==sizeof(dicts)/sizeof(*dicts));
  unsigned char *data=build_maps(specs,sizeof(specs)/sizeof(*specs),dicts,&size);
  exr_pdf_file *file=NULL;
  exr_pdf_font *font=NULL;
  OK(exr_pdf_open(data,size,&file,&error));
  for(unsigned pass=0;pass<2;pass++) {
    OK(exr_pdf_font_open(file,font_id(file,"Leaf"),NULL,&font,&error));
    exr_pdf_character ch=character(font,"\xd6\xd0",2);
    CHECK(ch.cid==3795 && ch.fallback_scalar==0x6587 && ch.unicode_mapped && !strcmp(ch.text.utf8,"A"));
    ch=character(font,"\xd6\xd1",2); CHECK(ch.unicode_mapped && !strcmp(ch.text.utf8,"\xef\xbf\xbd"));
    ch=character(font,"\xd6\xd2",2); CHECK(ch.unicode_mapped && !ch.text.size);
    CHECK(!strcmp(character(font,"\xd6\xd3",2).text.utf8,"Z"));
    CHECK(!strcmp(character(font,"\xd6\xd4",2).text.utf8,"E"));
    ch=character(font,"\xce\xc4",2); CHECK(!ch.unicode_mapped && !strcmp(ch.text.utf8,"文"));
    ch=character(font,"\x81\x30\x84\x36",4); CHECK(ch.cid==4559 && !strcmp(ch.text.utf8,"F"));
    size_t at=0;
    CHECK(exr_pdf_font_next(font,(const unsigned char *)"\x81\x30\x84",3,&at,&ch,&error)==EXR_FORMAT && !at);
    exr_pdf_font_close(font);
    exr_pdf_operation_end(file);
  }
  OK(exr_pdf_font_open(file,font_id(file,"EncodingOnly"),NULL,&font,&error));
  CHECK(!strcmp(character(font,"\xd6\xd0",2).text.utf8,"文"));
  CHECK(!strcmp(character(font,"\x81\x30\x84\x36",4).text.utf8,"中"));
  exr_pdf_font_close(font);
  OK(exr_pdf_font_open(file,font_id(file,"Dict"),NULL,&font,&error));
  CHECK(exr_pdf_font_description(font)->vertical && character(font,"\xa3\xa8",2).cid==580);
  exr_pdf_font_close(font);
  OK(exr_pdf_font_open(file,font_id(file,"JIS"),NULL,&font,&error));
  exr_pdf_character ch=character(font,"日",3);
  CHECK(ch.cid==3722 && !strcmp(ch.text.utf8,"本"));
  CHECK(character(font,"\xf0\x9b\x84\xb2",4).cid==12270);
  exr_pdf_font_close(font);
  OK(exr_pdf_font_open(file,font_id(file,"GB"),NULL,&font,&error));
  ch=character(font,"\x11\xcf",2);
  CHECK(ch.cid==10 && ch.width==410 && ch.text.code==4559 && ch.unicode_mapped && !strcmp(ch.text.utf8,"中"));
  CHECK(!strcmp(character(font,"\x0c\xd4",2).text.utf8,"W"));
  exr_pdf_font_close(font);
  for(unsigned i=0;i<2;i++) {
    OK(exr_pdf_font_open(file,font_id(file,i ? "Named" : "JP"),NULL,&font,&error));
    ch=character(font,"\x0c\xd4",2);
    CHECK(ch.cid==20 && ch.width==620 && ch.text.code==3284 && !strcmp(ch.text.utf8,"日"));
    exr_pdf_font_close(font);
  }
  for(size_t i=7;i<=16;i++)
    CHECK(exr_pdf_font_open(file,font_id(file,specs[i].name),NULL,&font,&error)==EXR_FORMAT && !font);
  exr_control ctl={0}; ctl.cancelled=count_cancel;
  cancel_calls=0; cancel_limit=0;
  OK(exr_pdf_font_open(file,font_id(file,"Leaf"),&ctl,&font,&error));
  exr_pdf_font_close(font);
  CHECK(cancel_calls>6);
  cancel_limit=cancel_calls-2; cancel_calls=0;
  CHECK(exr_pdf_font_open(file,font_id(file,"Leaf"),&ctl,&font,&error)==EXR_CANCELLED && !font);
  exr_pdf_close(file); free(data);
}
static void inheritance_limits(void) {
  static const char gb[]="begincmap /GBK2K-H usecmap endcmap";
  static const char alias[]="begincmap endcmap";
  static const char with_mode[]="begincmap /WMode 1 def 1 begincodespacerange <0000><ffff> endcodespacerange "
    "1 beginnotdefrange <0000><001f> 1 endnotdefrange 1 begincidchar <0001> 10 endcidchar endcmap";
  static const cid_stream_spec specs[]={
    {"Deep","",gb,alias},{"OK","",gb,alias},{"L3","",gb,alias},{"L4","",gb,alias},
    {"L5","",gb,alias},{"L6","",gb,alias},{"L7","",gb,alias},{"L8","",gb,alias},
    {"L9","",gb,"begincmap /CMapType 2 def 1 begincodespacerange <00><7f> endcodespacerange "
      "1 beginbfchar <41><0059> endbfchar endcmap"},
    {"Limit","/UseCMap /GBK2K-H ","begincmap 1 begincidrange <8140><c140> 0 endcidrange endcmap",NULL},
    {"Conflict","/UseCMap /GBK2K-V ",gb,NULL},{"Mode","/WMode 1 ",gb,NULL},
    {"BadKey","/UseCMap /GBK2K-V ","begincmap 1 begincidchar <813084> 10 endcidchar endcmap",NULL},
    {"Dup","/UseCMap /GBK2K-H ","begincmap 2 begincidchar <8140> 10 <8140> 20 endcidchar endcmap",NULL},
    {"Unknown","","begincmap /Unregistered usecmap endcmap",NULL},
    {"Cycle","/UseCMap 49 0 R ",alias,NULL},
    {"Self","/CMapName /GBK2K-H ",gb,NULL},
    {"BodyModeConflict","/WMode 0 ",with_mode,NULL},
    {"BodyMode","",with_mode,NULL},{"SameMode","/WMode 1 ",with_mode,NULL}
  };
  static const char *const dicts[sizeof(specs)/sizeof(*specs)]={"/UseCMap 8 0 R ","/UseCMap 11 0 R ","/UseCMap 14 0 R ","/UseCMap 17 0 R ",
    "/UseCMap 20 0 R ","/UseCMap 23 0 R ","/UseCMap 26 0 R ","/UseCMap 29 0 R ",""};
  size_t size=0;
  unsigned char *data=build_maps(specs,sizeof(specs)/sizeof(*specs),dicts,&size);
  exr_pdf_file *file=NULL; exr_pdf_font *font=NULL;
  OK(exr_pdf_open(data,size,&file,&error));
  OK(exr_pdf_font_open(file,font_id(file,"OK"),NULL,&font,&error));
  CHECK(!strcmp(character(font,"A",1).text.utf8,"Y")); exr_pdf_font_close(font);
  CHECK(exr_pdf_font_open(file,font_id(file,"Deep"),NULL,&font,&error)==EXR_LIMIT && !font);
  CHECK(exr_pdf_font_open(file,font_id(file,"Limit"),NULL,&font,&error)==EXR_LIMIT && !font);
  for(unsigned i=0;i<2;i++) {
    OK(exr_pdf_font_open(file,font_id(file,i ? "SameMode" : "BodyMode"),NULL,&font,&error));
    CHECK(exr_pdf_font_description(font)->vertical && character(font,"\0\1",2).cid==10);
    exr_pdf_font_close(font);
  }
  for(size_t i=10;i<sizeof(specs)/sizeof(*specs)-2;i++)
    CHECK(exr_pdf_font_open(file,font_id(file,specs[i].name),NULL,&font,&error)==EXR_FORMAT && !font);
  exr_pdf_close(file); free(data);
}
static void check_cid_map(const exr_pdf_font *font,const unsigned char code[2],uint32_t raw,uint32_t cid,double width) {
  exr_pdf_character out; size_t at=0;
  OK(exr_pdf_font_next(font,code,2,&at,&out,&error));
  CHECK(at==2 && out.text.code_bytes==2 && out.text.code==raw && out.cid==cid && out.width==width);
}
static void custom_cid_encoding(void) {
  static const char p1[]="begincmap 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "3 begincidrange <0001> <0004> 10 <0100> <0100> 500 <fffe> <ffff> 65534 endcidrange endcmap";
  static const char p2[]="begincmap 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "3 begincidrange <0001> <0004> 20 <0100> <0100> 500 <fffe> <ffff> 65534 endcidrange endcmap";
  static const char p_head1[]="%a\nbegincmap 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "1 begincidrange <0001> <0001> 10 endcidrange endcmap";
  static const char p_head2[]="%b\nbegincmap 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "1 begincidrange <0001> <0001> 20 endcidrange endcmap";
  static const char uni[]="begincmap /CMapType 2 def 1 begincodespacerange <0000> <ffff> endcodespacerange "
    "1 beginbfchar <0001> <3042> endbfchar endcmap";
  size_t big_len=128u*1024u+1u,p1_len=strlen(p1);
  char *p_big=malloc(big_len+1); CHECK(p_big);
  memset(p_big,' ',big_len-p1_len);
  memcpy(p_big+big_len-p1_len,p1,p1_len+1);
  CHECK(strlen(p1)==strlen(p2) && strlen(p_head1)==strlen(p_head2));
  const cid_stream_spec specs[]={
    {"A","",p1,NULL},
    {"B","",p1,NULL},
    {"V","/WMode 1 ",p1,NULL},
    {"D","",p2,NULL},
    {"H1","",p_head1,NULL},
    {"H2","",p_head2,NULL},
    {"Big","",p_big,NULL},
    {"Uni","",p1,uni},
    {"UseCMap","/UseCMap /Identity-H ",p1,NULL},
    {"BadMode","/WMode 2 ",p1,NULL},
    {"Empty","","",NULL},
    {"NoEnd","","begincmap 1 begincodespacerange <0000> <ffff> endcodespacerange 1 begincidrange <0001> <0001> 10 endcidrange",NULL},
    {"NoMap","","begincmap 1 begincodespacerange <0000> <ffff> endcodespacerange endcmap",NULL},
    {"NegCnt","","begincmap 1 begincodespacerange <0000> <ffff> endcodespacerange -1 begincidrange endcidrange endcmap",NULL},
    {"NegCid","","begincmap 1 begincodespacerange <0000> <ffff> endcodespacerange 1 begincidrange <0001> <0001> -1 endcidrange endcmap",NULL},
    {"Overflow","","begincmap 1 begincodespacerange <0000> <ffff> endcodespacerange 1 begincidrange <fffe> <ffff> 65535 endcidrange endcmap",NULL},
    {"Trailing","","begincmap 1 begincodespacerange <0000> <ffff> endcodespacerange 1 begincidrange <0001> <0001> 10 endcidrange endcmap 1",NULL}
  };
  const unsigned char c0001[2]={0x00,0x01},c0004[2]={0x00,0x04},c000a[2]={0x00,0x0a};
  const unsigned char c0100[2]={0x01,0x00},cffff[2]={0xff,0xff};
  size_t size=0;
  unsigned char *data=build_cid_encoding_pdf(specs,sizeof(specs)/sizeof(*specs),&size);
  exr_pdf_file *file=NULL;
  exr_pdf_font *fa=NULL,*fb=NULL,*fv=NULL,*fd=NULL,*funi=NULL,*tmp=NULL;
  OK(exr_pdf_open(data,size,&file,&error));

  /* Measure controlled callback count cold, before populating the cache. */
  exr_control control={0}; control.cancelled=count_cancel;
  cancel_calls=0; cancel_limit=0;
  OK(exr_pdf_font_open(file,font_id(file,"A"),&control,&tmp,&error));
  unsigned cold_calls=cancel_calls;
  CHECK(cold_calls>=2);
  check_cid_map(tmp,c0001,1,10,410);
  exr_pdf_font_close(tmp);

  /* Populate cache and verify repeated opens across distinct font/stream IDs and operation_end. */
  OK(exr_pdf_font_open(file,font_id(file,"A"),NULL,&fa,&error));
  size_t mem_a=exr_pdf_font_memory(fa);
  CHECK(mem_a>=65536*sizeof(uint16_t));
  check_cid_map(fa,c0001,1,10,410);
  check_cid_map(fa,c0004,4,13,1000);
  check_cid_map(fa,c000a,10,0,1000);
  check_cid_map(fa,c0100,256,500,730);
  check_cid_map(fa,cffff,65535,65535,840);
  exr_pdf_operation_end(file);

  OK(exr_pdf_font_open(file,font_id(file,"B"),NULL,&fb,&error));
  CHECK(exr_pdf_font_memory(fb)==mem_a);
  check_cid_map(fb,c0001,1,10,410);
  check_cid_map(fb,c000a,10,0,1000);
  check_cid_map(fb,c0100,256,500,730);
  check_cid_map(fb,cffff,65535,65535,840);
  exr_pdf_operation_end(file);

  OK(exr_pdf_font_open(file,font_id(file,"V"),NULL,&fv,&error));
  CHECK(exr_pdf_font_description(fv)->vertical==1 &&
        !strcmp(exr_pdf_font_description(fv)->encoding_name,"Identity-V"));
  check_cid_map(fv,c0001,1,10,410);
  check_cid_map(fv,cffff,65535,65535,840);

  /* Controlled path must bypass cache and execute the same cancellation checks. */
  cancel_calls=0; cancel_limit=0;
  OK(exr_pdf_font_open(file,font_id(file,"B"),&control,&tmp,&error));
  CHECK(cancel_calls==cold_calls);
  check_cid_map(tmp,c0001,1,10,410);
  exr_pdf_font_close(tmp);
  cancel_calls=0; cancel_limit=2;
  CHECK(exr_pdf_font_open(file,font_id(file,"B"),&control,&tmp,&error)==EXR_CANCELLED && !tmp);

  /* Same-size payloads differing in the middle or header must never collide. */
  OK(exr_pdf_font_open(file,font_id(file,"D"),NULL,&fd,&error));
  check_cid_map(fd,c0001,1,20,620);
  check_cid_map(fa,c0001,1,10,410);
  check_cid_map(fb,c0001,1,10,410);
  exr_pdf_font_close(fd);
  OK(exr_pdf_font_open(file,font_id(file,"H1"),NULL,&tmp,&error));
  check_cid_map(tmp,c0001,1,10,410);
  exr_pdf_font_close(tmp);
  OK(exr_pdf_font_open(file,font_id(file,"H2"),NULL,&tmp,&error));
  check_cid_map(tmp,c0001,1,20,620);
  exr_pdf_font_close(tmp);

  /* Source payload exceeding CID_MAP_SOURCE_LIMIT still parses accurately without caching. */
  OK(exr_pdf_font_open(file,font_id(file,"Big"),NULL,&tmp,&error));
  check_cid_map(tmp,c0001,1,10,410);
  check_cid_map(tmp,cffff,65535,65535,840);
  exr_pdf_font_close(tmp);

  /* Unsupported, malformed, incomplete and signed-input streams must still fail. */
  {
    static const char *const bad_names[]={"UseCMap","BadMode","Empty","NoEnd","NoMap","NegCnt","NegCid","Overflow","Trailing"};
    for(size_t i=0;i<sizeof(bad_names)/sizeof(*bad_names);i++) {
      tmp=(exr_pdf_font *)(uintptr_t)1;
      CHECK(exr_pdf_font_open(file,font_id(file,bad_names[i]),NULL,&tmp,&error)==EXR_FORMAT && !tmp);
    }
  }

  /* Custom Encoding CID map coexists with cached ToUnicode mapping. */
  OK(exr_pdf_font_open(file,font_id(file,"Uni"),NULL,&funi,&error));
  {
    exr_pdf_character out; size_t at=0;
    OK(exr_pdf_font_next(funi,c0001,2,&at,&out,&error));
    CHECK(at==2 && out.text.code==1 && out.cid==10 && out.width==410 &&
          out.unicode_mapped && out.text.size==3 && !memcmp(out.text.utf8,"\xe3\x81\x82",3));
  }
  exr_pdf_font_close(funi);
  exr_pdf_operation_end(file);
  OK(exr_pdf_font_open(file,font_id(file,"Uni"),NULL,&funi,&error));
  {
    exr_pdf_character out; size_t at=0;
    OK(exr_pdf_font_next(funi,c0001,2,&at,&out,&error));
    CHECK(at==2 && out.text.code==1 && out.cid==10 && out.width==410 &&
          out.unicode_mapped && out.text.size==3 && !memcmp(out.text.utf8,"\xe3\x81\x82",3));
  }
  exr_pdf_font_close(funi);

  /* Re-opening A after eviction/failures still yields the exact original mapping. */
  OK(exr_pdf_font_open(file,font_id(file,"A"),NULL,&tmp,&error));
  check_cid_map(tmp,c0001,1,10,410);
  exr_pdf_font_close(tmp);
  exr_pdf_font_close(fa); exr_pdf_font_close(fb); exr_pdf_font_close(fv);
  exr_pdf_close(file); free(data);

  /* No cross-file contamination for identical object IDs and same-size payloads. */
  {
    const cid_stream_spec one1[]={{"A","",p1,NULL}},one2[]={{"A","",p2,NULL}};
    size_t s1=0,s2=0;
    unsigned char *d1=build_cid_encoding_pdf(one1,1,&s1);
    unsigned char *d2=build_cid_encoding_pdf(one2,1,&s2);
    exr_pdf_file *f1=NULL,*f2=NULL;
    exr_pdf_font *fa1=NULL,*fa2=NULL;
    OK(exr_pdf_open(d1,s1,&f1,&error));
    OK(exr_pdf_open(d2,s2,&f2,&error));
    OK(exr_pdf_font_open(f1,font_id(f1,"A"),NULL,&fa1,&error));
    OK(exr_pdf_font_open(f2,font_id(f2,"A"),NULL,&fa2,&error));
    check_cid_map(fa1,c0001,1,10,410);
    check_cid_map(fa2,c0001,1,20,620);
    exr_pdf_font_close(fa1);
    exr_pdf_operation_end(f1);
    OK(exr_pdf_font_open(f1,font_id(f1,"A"),NULL,&fa1,&error));
    check_cid_map(fa1,c0001,1,10,410);
    exr_pdf_font_close(fa1); exr_pdf_close(f1); free(d1);
    check_cid_map(fa2,c0001,1,20,620);
    exr_pdf_font_close(fa2);
    exr_pdf_operation_end(f2);
    OK(exr_pdf_font_open(f2,font_id(f2,"A"),NULL,&fa2,&error));
    check_cid_map(fa2,c0001,1,20,620);
    exr_pdf_font_close(fa2); exr_pdf_close(f2); free(d2);
  }
  free(p_big);
}
static void encoding_facts(void) {
  char text[256]; double width=-1;
  CHECK(!strcmp(exr_pdf_encoding_glyph("WinAnsiEncoding",160),"space"));
  CHECK(!strcmp(exr_pdf_encoding_glyph("WinAnsiEncoding",173),"hyphen"));
  CHECK(!strcmp(exr_pdf_encoding_glyph("WinAnsiEncoding",129),"bullet"));
  CHECK(!strcmp(exr_pdf_encoding_glyph("MacRomanEncoding",128),"Adieresis"));
  CHECK(!strcmp(exr_pdf_encoding_glyph("StandardEncoding",174),"fi"));
  CHECK(!strcmp(exr_pdf_encoding_glyph("MacExpertEncoding",33),"exclamsmall"));
  CHECK(!exr_pdf_encoding_glyph("WinAnsiEncoding",0) && !exr_pdf_encoding_glyph("WinAnsiEncoding",256));
  CHECK(!exr_pdf_encoding_glyph(NULL,65) && !exr_pdf_encoding_glyph("Unknown",65));
  CHECK(exr_pdf_glyph_unicode("A.swash",0,text)==1 && !strcmp(text,"A"));
  CHECK(exr_pdf_glyph_unicode("A_B.alt",0,text)==2 && !strcmp(text,"AB"));
  CHECK(exr_pdf_glyph_unicode("f_f_i",0,text)==3 && !strcmp(text,"ffi"));
  CHECK(exr_pdf_glyph_unicode("uni00410042",0,text)==2 && !strcmp(text,"AB"));
  CHECK(exr_pdf_glyph_unicode("u1F600",0,text)==4 && !memcmp(text,"\xf0\x9f\x98\x80",5));
  CHECK(exr_pdf_glyph_unicode("dalethatafpatah",0,text)==4 && !memcmp(text,"\xd7\x93\xd6\xb2",5));
  CHECK(exr_pdf_glyph_unicode("a1",1,text)==3 && !memcmp(text,"\xe2\x9c\x81",4));
  CHECK(!exr_pdf_glyph_unicode("a1",0,text) && !text[0]);
  CHECK(!exr_pdf_glyph_unicode("uniD800",0,text) && !exr_pdf_glyph_unicode("uni0041D800",0,text));
  CHECK(!exr_pdf_glyph_unicode("u110000",0,text) && !exr_pdf_glyph_unicode("u1f600",0,text));
  CHECK(!exr_pdf_glyph_unicode(".notdef",0,text) && !exr_pdf_glyph_unicode(NULL,0,text));
  CHECK(exr_pdf_glyph_unicode("A_unknown_B",0,text)==2 && !strcmp(text,"AB"));
  CHECK(exr_pdf_standard_font("Helvetica") && exr_pdf_standard_font("Courier-BoldOblique"));
  CHECK(!exr_pdf_standard_font("ABCDEF+Helvetica") && !exr_pdf_standard_font(NULL));
  CHECK(exr_pdf_standard_width("Helvetica","A",&width) && width==667);
  CHECK(exr_pdf_standard_width("Times-Roman","A",&width) && width==722);
  CHECK(exr_pdf_standard_width("Courier-Bold","A",&width) && width==600);
  CHECK(exr_pdf_standard_width("Symbol","Alpha",&width) && width==722);
  CHECK(!exr_pdf_standard_width("Helvetica","uni0041",&width) && !exr_pdf_standard_width("Unknown","A",&width));
}
static void fallback_fonts(const char *dir) {
  unsigned char *data; size_t size; exr_pdf_file *file=NULL; exr_pdf_font *font=NULL; exr_pdf_character out;
  const char *names[]={"Helvetica","Helvetica-Bold","Helvetica-Oblique","Helvetica-BoldOblique","Times-Roman","Times-Bold","Times-Italic","Times-BoldItalic","Courier","Courier-Bold","Courier-Oblique","Courier-BoldOblique","Symbol","ZapfDingbats"};
  size_t i; data=read_fixture(dir,"pdf-font-fallback.pdf",&size); OK(exr_pdf_open(data,size,&file,&error));
  for(i=0;i<sizeof(names)/sizeof(*names);i++) {
    OK(exr_pdf_font_open(file,font_id(file,names[i]),NULL,&font,&error));
    out=character(font,"A",1); CHECK(out.width>0 && out.text.size>0 && out.glyph_name); exr_pdf_font_close(font);
  }
  OK(exr_pdf_font_open(file,font_id(file,"WinAnsi"),NULL,&font,&error));
  CHECK(exr_pdf_font_description(font)->flags==32);
  out=character(font,"\xa0",1); CHECK(out.width==278 && out.text.size==1 && out.text.utf8[0]==' ');
  out=character(font,"\xad",1); CHECK(out.width==333 && out.text.size==1 && out.text.utf8[0]=='-');
  out=character(font,"A",1); CHECK(out.width==667 && out.text.size==1 && out.text.utf8[0]=='B' && !strcmp(out.glyph_name,"B")); exr_pdf_font_close(font);
  OK(exr_pdf_font_open(file,font_id(file,"Custom"),NULL,&font,&error));
  out=character(font,"A",1); CHECK(out.width==9 && !out.glyph_name && out.text.size==3); exr_pdf_font_close(font);
  OK(exr_pdf_font_open(file,font_id(file,"Names"),NULL,&font,&error));
  out=character(font,"A",1); CHECK(out.width==10 && out.text.size==3 && !memcmp(out.text.utf8,"\xef\xac\x81",3) && !strcmp(out.glyph_name,"fi"));
  out=character(font,"B",1); CHECK(out.width==20 && out.text.size==2 && !memcmp(out.text.utf8,"AB",2));
  out=character(font,"C",1); CHECK(out.width==30 && out.text.size==4 && !memcmp(out.text.utf8,"\xf0\x9f\x98\x80",4)); exr_pdf_font_close(font);
  exr_pdf_close(file); free(data);
}
int main(int argc,char **argv) {
  const char *simple[]={"unknown-encoding","flags","width-short","width-extra","first-char","differences","subtype","width-missing"};
  const char *composite[]={"encoding","descendants","w-overlap","w-truncated","w-range","w-type","w2-truncated","dw2","cid-map","program-type","program-duplicate"}; size_t i;
  CHECK(argc==2); encoding_facts(); basic(argv[1]); fallback_fonts(argv[1]); custom_cid_encoding();
  inherited_maps(); inheritance_limits();
  for(i=0;i<sizeof(simple)/sizeof(*simple);i++) bad(argv[1],simple[i],"Simple");
  for(i=0;i<sizeof(composite)/sizeof(*composite);i++) bad(argv[1],composite[i],"Composite");
  { exr_pdf_font *font=(exr_pdf_font *)(uintptr_t)1; exr_pdf_file *file=NULL; exr_control control={0}; unsigned char *data; size_t size;
    data=read_fixture(argv[1],"pdf-fonts.pdf",&size); OK(exr_pdf_open(data,size,&file,&error)); control.cancelled=cancelled;
    CHECK(exr_pdf_font_open(file,font_id(file,"Simple"),&control,&font,&error)==EXR_CANCELLED && !font);
    CHECK(exr_pdf_font_open(NULL,0,NULL,&font,&error)==EXR_ARGUMENT && !font);
    CHECK(exr_pdf_font_open(file,0,NULL,NULL,&error)==EXR_ARGUMENT); exr_pdf_close(file); free(data);
  }
  printf("%u native PDF font checks passed\n",checks); return 0;
}
