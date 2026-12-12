/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include "../src/pdf_internal.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdarg.h>
static exr_error error;
static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"form check line %d failed: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
#include "pdf_reader_fixture.h"
static unsigned char pdf[262144],original[262144];
static size_t length,offset[256];
static void add(const char *text) { size_t n=strlen(text); CHECK(n<sizeof(pdf)-length); memcpy(pdf+length,text,n); length+=n; pdf[length]=0; }
static void fmt(const char *pattern,...) { char text[8192]; va_list args; int n; va_start(args,pattern); n=vsnprintf(text,sizeof(text),pattern,args); va_end(args); CHECK(n>=0 && (size_t)n<sizeof(text)); add(text); }
static void object(unsigned id,const char *body) { offset[id]=length; fmt("%u 0 obj\n%s\nendobj\n",id,body); }
/* Original generated corpus: 36 fields, inherited names/values/constraints,
   39 widgets, radio exports, pair options, multiple selection and two pages. */
static void source(unsigned mode) {
  unsigned i,page; char text[8192]; size_t at,xref; length=0; memset(offset,0,sizeof(offset)); add("%PDF-1.7\n");
  if(mode==24) object(1,"<< /Type /Catalog /Pages 2 0 R /AcroForm 8 0 R >>");
  else object(1,mode==17 ? "<< /Type /Catalog /Pages 2 0 R >>" : mode==9 ? "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R 44 0 R 45 0 R 46 0 R 47 0 R 48 0 R 49 0 R 50 0 R 51 0 R 52 0 R 53 0 R 54 0 R 55 0 R] /NeedAppearances true >> >>" : mode==16 ? "<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R /Perms << /DocMDP 54 0 R >> >>" : "<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R >>");
  object(2,"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>");
  for(page=0;page<2;page++) {
    at=(size_t)snprintf(text,sizeof(text),"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Annots [");
    for(i=21;i<=55;i++) if(i!=48 && i!=49 && i%2==page) at+=(size_t)snprintf(text+at,sizeof(text)-at,"%u 0 R ",i);
    at+=(size_t)snprintf(text+at,sizeof(text)-at,"%u 0 R %u 0 R %u 0 R] >>",100+page,102+page,104+page); object(3+page,text);
  }
  snprintf(text,sizeof(text),"<< /Fields [6 0 R 44 0 R 45 0 R 46 0 R 47 0 R 48 0 R 49 0 R 50 0 R 51 0 R 52 0 R 53 0 R 54 0 R 55 0 R] /NeedAppearances true %s >>",mode==6 ? "/XFA (record only)" : ""); object(5,text);
  at=(size_t)snprintf(text,sizeof(text),"<< /T (person) /FT /Tx /Ff 0 /MaxLen 12 /V (inherited) /DV (default) /DA (/Helv 10 Tf 0 g) /Q 1 %s /Kids [",mode==7 ? "/AA << /K << /S /JavaScript /JS (never executed) >> >>" : "");
  for(i=20;i<44;i++) at+=(size_t)snprintf(text+at,sizeof(text)-at,"%u 0 R ",mode==24 && i==20 ? 60 : i);
  snprintf(text+at,sizeof(text)-at,"%s] >>",mode==2 ? "6 0 R" : mode==21 ? "<< /Parent 6 0 R /T (direct) /FT /Tx >>" : ""); object(6,text);
  object(7,"<< /Type /XObject /Subtype /Form /BBox [0 0 100 20] /Length 0 >>\nstream\nendstream");
  if(mode==24) { object(8,"5 0 R"); object(60,"20 0 R"); object(61,"100 0 R"); }
  for(i=20;i<44;i++) {
    static const char *const unsupported[]={"/Ff 4096","/Ff 8192","/Ff 16777216","/Ff 33554432","/Ff 1048576"};
    const char *constraint=i==21 && mode==1 ? "/FT 42" : i==21 && mode==3 ? "/Ff 1" : i==21 && mode==4 ? "/Ff 2" : i==21 && mode==5 ? "/MaxLen 2" : i==21 && mode>=10 && mode<=14 ? unsupported[mode-10] : "";
    snprintf(text,sizeof(text),"<< /Parent %u 0 R /T (text%02u) %s %s %s >>",i==21 && mode==20 ? 5 : 6,i==21 && mode==19 ? 0 : i-20,
      i==20 ? (mode==24 ? "/Kids [61 0 R 101 0 R]" : "/Kids [100 0 R 101 0 R]") : "/Type /Annot /Subtype /Widget /Rect [10 10 110 30] /AP << /N 7 0 R >>",
      constraint,
      i==21 && mode==8 ? "/MK << /R 90 >>" : ""); object(i,text);
  }
  for(i=44;i<48;i++) { snprintf(text,sizeof(text),"<< /FT /Btn /T (check%u) /Type /Annot /Subtype /Widget /Rect [10 35 30 55] /V /Off /AP << /N << /Off 7 0 R /Yes 7 0 R >> >> >>",i-44); object(i,text); }
  for(i=48;i<50;i++) { snprintf(text,sizeof(text),"<< /FT /Btn /Ff %u /T (radio%u) /Kids [%u 0 R %u 0 R] /V /Off >>",mode==23 ? 32768u+(1u<<25) : 32768u,i-48,102+(i-48)*2,103+(i-48)*2); object(i,text); }
  for(i=50;i<54;i++) { snprintf(text,sizeof(text),"<< /FT /Ch /Ff %u /T (choice%u) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] /Opt [(A) [(B) (V)]] /V (A) /AP << /N 7 0 R >> >>",i==50 && mode==15 ? 393216u : i==52 ? 2097152u : i==53 ? 131072u : 0u,i-50); object(i,text); }
  object(54,"<< /FT /Sig /T (signature) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] >>");
  object(55,"<< /FT /Btn /Ff 65536 /T (push) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] >>");
  for(i=100;i<106;i++) {
    snprintf(text,sizeof(text),"<< /Type /Annot /Subtype /Widget /Parent %u 0 R /Rect %s /AP << /N %s >> >>",i<102 ? 20 : i<104 ? 48 : 49,i<102 ? "[10 10 110 30]" : "[10 40 110 60]",
      i<102 ? "7 0 R" : i%2 && mode!=22 && mode!=23 ? "<< /Off 7 0 R /Blue 7 0 R >>" : "<< /Off 7 0 R /Red 7 0 R >>"); object(i,text);
  }
  xref=length; add("xref\n0 106\n0000000000 65535 f \n");
  for(i=1;i<106;i++) if(offset[i]) fmt("%010zu 00000 n \n",offset[i]); else add("0000000000 00000 f \n");
  fmt("trailer\n<< /Size 106 /Root 1 0 R /ID [<1234> <5678>] >>\nstartxref\n%zu\n%%%%EOF\n",xref);
  memcpy(original,pdf,length);
}
static exr_pdf_form_field *read_fields(const void *data,size_t size,size_t *n) {
  exr_pdf_form_field *fields=NULL; OK(exr_pdf_form_read(data,size,NULL,&fields,n,&error)); return fields;
}
static const exr_pdf_form_field *named(const exr_pdf_form_field *f,size_t n,const char *name) {
  size_t i; for(i=0;i<n;i++) if(!strcmp(f[i].name,name)) return f+i; CHECK(0); return NULL;
}
static int cancelled(void *context) { return *(int *)context; }
static void final_cancel(void *context,exr_stage stage,uint64_t done,uint64_t total) { if(stage==EXR_STAGE_EXPORT && done==total) *(int *)context=1; }
static void shape_cancel(void *context,exr_stage stage,uint64_t done,uint64_t total) { (void)done; (void)total; if(stage==EXR_STAGE_SHAPE) *(int *)context=1; }
static void failure(unsigned mode,const char *name,const char *value,exr_status expected) {
  const char *values[]={value}; exr_pdf_form_change c={name,values,1}; void *out=(void *)1; size_t n=99; source(mode);
  CHECK(exr_pdf_form_write(pdf,length,&c,1,NULL,&out,&n,&error)==expected); CHECK(!out && !n && !memcmp(pdf,original,length));
}
static uint32_t get(exr_pdf_file *file,uint32_t dict,const char *key) { uint32_t id; OK(exr_pdf_resolve(file,exr_pdf_get(file,dict,key),&id,&error)); return id; }
static int name_is(exr_pdf_file *file,uint32_t id,const char *name) { size_t n; const unsigned char *s=exr_pdf_bytes(file,id,&n); return s && n==strlen(name) && !memcmp(s,name,n); }
static void appearance_request(const void *data,size_t size) {
  exr_pdf_file *file=NULL; uint32_t form,request; const exr_pdf_value *value;
  OK(exr_pdf_open(data,size,&file,&error)); form=get(file,exr_pdf_root(file),"AcroForm");
  request=get(file,form,"NeedAppearances"); value=exr_pdf_value_at(file,request);
  CHECK(value && value->kind==EXR_PDF_BOOL && value->u.integer); exr_pdf_close(file);
}
static void appearances(const void *data,size_t size) {
  exr_pdf_file *file=NULL; exr_pdf_page_info *pages=NULL; size_t count=0,i,seen=0; OK(exr_pdf_open(data,size,&file,&error)); OK(exr_pdf_pages(file,&pages,&count,&error)); CHECK(count==2);
  for(i=0;i<count;i++) {
    uint32_t annotations=get(file,pages[i].object,"Annots"),at=exr_pdf_value_at(file,annotations)->first;
    while(at!=EXR_PDF_NONE) {
      uint32_t next=exr_pdf_value_at(file,at)->next,widget,ap,normal; OK(exr_pdf_resolve(file,at,&widget,&error)); ap=get(file,widget,"AP");
      if(ap!=EXR_PDF_NONE) {
        const unsigned char *bytes; size_t n; normal=get(file,ap,"N");
        if(exr_pdf_value_at(file,normal)->kind==EXR_PDF_DICT) {
          uint32_t state=get(file,widget,"AS"); CHECK(state!=EXR_PDF_NONE); normal=get(file,normal,name_is(file,state,"Off") ? "Off" : name_is(file,state,"Yes") ? "Yes" : name_is(file,state,"Blue") ? "Blue" : "Red");
        }
        OK(exr_pdf_stream_data(file,normal,&bytes,&n,&error)); CHECK(n>0); seen++;
      }
      at=next;
    }
  }
  CHECK(seen==37); free(pages); exr_pdf_close(file);
}
static void render(const void *data,size_t size,exr_font *font,int expect_ink) {
  exr_fixed_open_options options={0}; exr_fixed_document *doc=NULL; exr_bitmap bitmap={0}; size_t page,x,y,ink;
  options.struct_size=sizeof(options); options.fallback_font=font; OK(exr_fixed_open_memory(EXR_PDF,data,size,&options,&doc,&error));
  for(page=0;page<2;page++) { OK(exr_fixed_render(doc,page,1,NULL,&bitmap,&error)); ink=0;
    for(y=52;y<68;y++) for(x=15;x<105;x++) if(bitmap.pixels[y*bitmap.stride+x*bitmap.channels]<100) ink++;
    CHECK((ink>0)==expect_ink); exr_bitmap_free(&bitmap);
  }
  exr_fixed_free(doc);
}
static void deep_source(void) {
  unsigned i; size_t xref; char text[256]; length=0; memset(offset,0,sizeof(offset)); add("%PDF-1.7\n");
  object(1,"<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [10 0 R] >> >>"); object(2,"<< /Type /Pages /Count 1 /Kids [3 0 R] >>"); object(3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>");
  for(i=10;i<76;i++) { snprintf(text,sizeof(text),"<< /T (n) %s",i==10 ? "" : "/Parent "); offset[i]=length; fmt("%u 0 obj\n%s",i,text); if(i!=10) fmt("%u 0 R ",i-1); if(i<75) fmt("/Kids [%u 0 R] >>\nendobj\n",i+1); else add("/FT /Tx >>\nendobj\n"); }
  xref=length; add("xref\n0 76\n0000000000 65535 f \n"); for(i=1;i<76;i++) if(offset[i]) fmt("%010zu 00000 n \n",offset[i]); else add("0000000000 00000 f \n"); fmt("trailer\n<< /Root 1 0 R /Size 76 >>\nstartxref\n%zu\n%%%%EOF\n",xref);
}
static void layout_modes(void) {
  for(unsigned mode=10;mode<=12;mode+=2) {
    const char *value=mode==10 ? "A\r\nB\nC" : "123";
    exr_pdf_form_change change={"person.text01",&value,1};
    void *written=NULL;
    size_t size=0,count=0,runs=0;
    source(mode);
    OK(exr_pdf_form_write_ex(pdf,length,&change,1,NULL,&written,&size,&error));
    CHECK(size>length && !memcmp(written,pdf,length));
    exr_pdf_form_field *fields=read_fields(written,size,&count);
    const exr_pdf_form_field *field=named(fields,count,"person.text01");
    CHECK(field->value_count==1 && !strcmp(field->values[0],value));
    for(size_t at=length;at+5<=size;at++)
      if(!memcmp((const unsigned char *)written+at,"Tj ET",5)) runs++;
    CHECK(runs==3);
    exr_pdf_form_free(fields,count);
    exr_free(written);
    value="abcdefghijklm";
    CHECK(exr_pdf_form_write_ex(pdf,length,&change,1,NULL,&written,&size,&error)==EXR_ARGUMENT && !written && !size);
  }
}
/* Inspect the latest widget, not a substring of an obsolete revision. */
static size_t occurrences(const unsigned char *bytes,size_t n,const char *part) {
  size_t len=strlen(part),matches=0;
  for(size_t at=0;at+len<=n;at++) if(!memcmp(bytes+at,part,len)) matches++;
  return matches;
}
static void widget_check(const void *data,size_t size,int combo,int selection,size_t rows,const char *first,const char *last) {
  exr_pdf_file *file=NULL;
  exr_pdf_page_info *pages=NULL;
  const unsigned char *ap;
  size_t n;
  uint32_t widget;
  OK(exr_pdf_open(data,size,&file,&error));
  OK(exr_pdf_pages(file,&pages,&n,&error)); CHECK(n==2);
  uint32_t at=exr_pdf_value_at(file,get(file,pages[0].object,"Annots"))->first;
  if(combo) at=exr_pdf_value_at(file,at)->next;
  OK(exr_pdf_resolve(file,at,&widget,&error));
  uint32_t indices=get(file,widget,"I");
  if(selection<0) CHECK(indices==EXR_PDF_NONE);
  else {
    const exr_pdf_value *array=exr_pdf_value_at(file,indices);
    CHECK(array && array->kind==EXR_PDF_ARRAY);
    const exr_pdf_value *v=exr_pdf_value_at(file,array->first);
    CHECK(v && v->kind==EXR_PDF_INT && v->u.integer==selection && v->next==EXR_PDF_NONE);
  }
  uint32_t normal=get(file,get(file,widget,"AP"),"N");
  OK(exr_pdf_stream_data(file,normal,&ap,&n,&error));
  if(occurrences(ap,n,"q 1 0 0 1 ")!=rows)
    fprintf(stderr,"Expected %zu rows for widget %u, appearance %.*s\n",rows,widget,(int)(n<1024 ? n : 1024),(const char *)ap);
  CHECK(occurrences(ap,n,"q 1 0 0 1 ")==rows);
  if(first) CHECK(occurrences(ap,n,first)>0);
  if(last) CHECK(occurrences(ap,n,last)>0);
  free(pages); exr_pdf_close(file);
}
static void choice_modes(void) {
  enum { combo=1<<17, edit=1<<18, multi=1<<21 };
  const struct { unsigned flags; const char *options,*value; exr_status status; } cases[]={
    {combo|edit,"","other",EXR_OK},
    {combo|edit,"/Opt []","other",EXR_OK},
    {combo|edit,"/Opt [(A) (A)]","other",EXR_FORMAT},
    {combo,"/Opt [(A)]","other",EXR_ARGUMENT},
    {edit,"/Opt [(A)]","A",EXR_UNSUPPORTED},
    {combo|edit|multi,"/Opt [(A)]","A",EXR_UNSUPPORTED},
    {combo|edit|1,"","other",EXR_ARGUMENT},
    {combo|edit|2,"","",EXR_ARGUMENT}
  };
  for(size_t i=0;i<sizeof(cases)/sizeof(*cases);i++) {
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>");
    sample_object(2,"<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
    sample_object(3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Annots [4 0 R] >>");
    char field[256];
    snprintf(field,sizeof(field),"<< /FT /Ch /T (entry) /Type /Annot /Subtype /Widget /Rect [10 10 110 30] /Ff %u %s >>",
      cases[i].flags,cases[i].options);
    sample_object(4,field); sample_end();
    exr_pdf_form_change change={"entry",&cases[i].value,1};
    void *written=(void *)1;
    size_t size=99,n;
    CHECK(exr_pdf_form_write_ex(sample_pdf,sample_length,&change,1,NULL,&written,&size,&error)==cases[i].status);
    if(cases[i].status==EXR_OK) {
      exr_pdf_form_field *fields=read_fields(written,size,&n);
      CHECK(n==1 && fields[0].value_count==1 && !strcmp(fields[0].values[0],cases[i].value));
      CHECK(fields[0].option_count==0);
      exr_pdf_form_free(fields,n); exr_free(written);
    } else CHECK(!written && !size);
  }
}
static void wrap_and_combo(exr_font *font) {
  sample_tagged(tagged_ops,tagged_kids);
  const char *value="one two three",*custom="Coast";
  exr_pdf_form_change changes[]={{"notes",&value,1},{"city",&custom,1}};
  void *written=NULL,*updated=NULL;
  size_t size=0,next=0,n;
  OK(exr_pdf_form_write_ex(sample_pdf,sample_length,changes,2,NULL,&written,&size,&error));
  CHECK(size>sample_length && !memcmp(written,sample_pdf,sample_length));
  exr_pdf_form_field *fields=read_fields(written,size,&n);
  CHECK(!strcmp(named(fields,n,"notes")->values[0],value));
  CHECK(!strcmp(named(fields,n,"city")->values[0],custom));
  CHECK(named(fields,n,"city")->option_count==2 && !strcmp(named(fields,n,"city")->options[0].label,"Alpha"));
  exr_pdf_form_free(fields,n);
  widget_check(written,size,0,-1,3,"<6F6E65> Tj","<7468726565> Tj");
  widget_check(written,size,1,-1,0,"<436F617374> Tj",NULL);
  custom="A";
  OK(exr_pdf_form_write_ex(written,size,changes+1,1,NULL,&updated,&next,&error));
  CHECK(next>size && !memcmp(updated,written,size));
  widget_check(updated,next,1,0,0,"<416C706861> Tj",NULL);
  fields=read_fields(updated,next,&n); CHECK(!strcmp(named(fields,n,"city")->values[0],"A"));
  exr_pdf_form_free(fields,n); exr_free(written); exr_free(updated);
  changes[1].value_count=0;
  OK(exr_pdf_form_write_ex(sample_pdf,sample_length,changes+1,1,NULL,&written,&size,&error));
  widget_check(written,size,1,-1,0,"<> Tj",NULL);
  exr_free(written); changes[1].value_count=1;
  custom="a\nb";
  CHECK(exr_pdf_form_write_ex(sample_pdf,sample_length,changes,2,NULL,&written,&size,&error)==EXR_ARGUMENT && !written && !size);
  const char *multiple[]={"A","other"};
  exr_pdf_form_change invalid={"city",multiple,2};
  CHECK(exr_pdf_form_write_ex(sample_pdf,sample_length,&invalid,1,NULL,&written,&size,&error)==EXR_ARGUMENT && !written && !size);
  CHECK(exr_pdf_form_write(sample_pdf,sample_length,changes+1,1,NULL,&written,&size,&error)==EXR_UNSUPPORTED);
  const struct { const char *value; size_t rows; const char *first,*last; } cases[]={
    {"WWWWWWW",3,"<575757> Tj","<57> Tj"},
    {"iiiiiiiiii",1,"<69696969696969696969> Tj",NULL},
    {"one three\r\n\rthree\n",5,"<6F6E65> Tj","<> Tj"},
    {"one   two",2,"<6F6E65> Tj","<74776F> Tj"},
    {"",1,"<> Tj",NULL}
  };
  for(size_t i=0;i<sizeof(cases)/sizeof(*cases);i++) {
    value=cases[i].value;
    OK(exr_pdf_form_write_ex(sample_pdf,sample_length,changes,1,NULL,&written,&size,&error));
    widget_check(written,size,0,-1,cases[i].rows,cases[i].first,cases[i].last);
    fields=read_fields(written,size,&n);
    CHECK(!strcmp(named(fields,n,"notes")->values[0],value));
    exr_pdf_form_free(fields,n); exr_free(written);
  }
  /* At 900 units per glyph, three CJK characters fit inside the margins. */
  exr_pdf_form_write_options options=exr_pdf_form_write_defaults(); options.font=font;
  value="\xe7\x94\xb2\xe4\xb9\x99\xe7\x94\xb2\xe4\xb9\x99\xe7\x94\xb2\xe4\xb9\x99\xe7\x94\xb2";
  custom="\xe4\xb9\x99\xf0\x9f\x98\x80";
  CHECK(exr_pdf_form_write_ex(sample_pdf,sample_length,changes,1,NULL,&written,&size,&error)==EXR_UNSUPPORTED && !written && !size);
  OK(exr_pdf_form_write_ex(sample_pdf,sample_length,changes,2,&options,&written,&size,&error));
  widget_check(written,size,0,-1,3," cm\n","f\n");
  widget_check(written,size,1,-1,0," cm\n","f\n");
  fields=read_fields(written,size,&n);
  CHECK(!strcmp(named(fields,n,"notes")->values[0],value));
  CHECK(!strcmp(named(fields,n,"city")->values[0],custom));
  exr_pdf_form_free(fields,n); exr_free(written);
  /* Overflow and cancellation must be atomic even after layout has begun. */
  int stop=0;
  options.control=(exr_control){.context=&stop,.cancelled=cancelled,.progress=shape_cancel};
  CHECK(exr_pdf_form_write_ex(sample_pdf,sample_length,changes,1,&options,&written,&size,&error)==EXR_CANCELLED && !written && !size);
  char many[4097]; memset(many,'\n',sizeof(many)-1); many[4096]=0; value=many;
  CHECK(exr_pdf_form_write_ex(sample_pdf,sample_length,changes,1,NULL,&written,&size,&error)==EXR_LIMIT && !written && !size);
}
int main(int argc,char **argv) {
  layout_modes(); choice_modes();
  exr_pdf_form_field *fields=NULL; const exr_pdf_form_field *field; size_t n,i,output_size=0; void *output=NULL,*second=NULL; size_t second_size=0;
  exr_pdf_form_change changes[34]; char names[34][32]; const char *values[34][2]; exr_font *font=NULL; exr_pdf_form_write_options options=exr_pdf_form_write_defaults();
  CHECK(argc==3); OK(exr_font_open(argv[1],&font,&error)); source(0); fields=read_fields(pdf,length,&n); CHECK(n==36);
  wrap_and_combo(font);
  field=named(fields,n,"person.text00"); CHECK(field->kind==EXR_PDF_FIELD_TEXT && field->widget_count==2 && field->max_length==12 && !strcmp(field->values[0],"inherited") && !strcmp(field->default_values[0],"default"));
  CHECK(field->widgets[0].page==0 && field->widgets[1].page==1); CHECK(named(fields,n,"signature")->issues&EXR_PDF_FORM_UNSUPPORTED); CHECK(named(fields,n,"push")->kind==EXR_PDF_FIELD_PUSHBUTTON);
  CHECK(named(fields,n,"choice0")->option_count==2 && !strcmp(named(fields,n,"choice0")->options[1].label,"V")); exr_pdf_form_free(fields,n);
  for(i=0;i<34;i++) {
    if(i<24) { snprintf(names[i],sizeof(names[i]),"person.text%02zu",i); values[i][0]="AVA"; }
    else if(i<28) { snprintf(names[i],sizeof(names[i]),"check%zu",i-24); values[i][0]="Yes"; }
    else if(i<30) { snprintf(names[i],sizeof(names[i]),"radio%zu",i-28); values[i][0]="Blue"; }
    else { snprintf(names[i],sizeof(names[i]),"choice%zu",i-30); values[i][0]="A"; }
    values[i][1]="B"; changes[i]=(exr_pdf_form_change){names[i],values[i],i==32 ? 2 : 1};
  }
  options.font=font; OK(exr_pdf_form_write(pdf,length,changes,34,&options,&output,&output_size,&error)); CHECK(output_size>length && !memcmp(output,pdf,length)); CHECK(!memcmp(pdf,original,length));
  appearance_request(output,output_size); fields=read_fields(output,output_size,&n); CHECK(n==36);
  for(i=0;i<34;i++) { field=named(fields,n,names[i]); CHECK(field->value_count==changes[i].value_count && !strcmp(field->values[0],values[i][0])); }
  exr_pdf_form_free(fields,n); appearances(output,output_size); render(output,output_size,font,1);
  values[0][0]="\xe7\x94\xb2\xe4\xb9\x99\xf0\x9f\x98\x80"; OK(exr_pdf_form_write(output,output_size,changes,1,&options,&second,&second_size,&error));
  fields=read_fields(second,second_size,&n); CHECK(!strcmp(named(fields,n,"person.text00")->values[0],values[0][0])); exr_pdf_form_free(fields,n); render(second,second_size,font,1); exr_free(second); exr_free(output); output=NULL;
  /* Only this field has painted content, so the ink check cannot be satisfied
     by another field. Unicode outlines reopen without the borrowed font. */
  source(9); OK(exr_pdf_form_write(pdf,length,changes,1,&options,&output,&output_size,&error));
  appearance_request(output,output_size); fields=read_fields(output,output_size,&n); CHECK(!strcmp(fields[0].values[0],values[0][0])); exr_pdf_form_free(fields,n); render(output,output_size,NULL,1);
  changes[0].value_count=0; OK(exr_pdf_form_write(output,output_size,changes,1,NULL,&second,&second_size,&error)); render(second,second_size,NULL,0);
  fields=read_fields(second,second_size,&n); CHECK(named(fields,n,"person.text00")->value_count==1 && !*named(fields,n,"person.text00")->values[0]); exr_pdf_form_free(fields,n); exr_free(second); exr_free(output);
  changes[0].value_count=1; values[0][0]="AVA"; source(9); OK(exr_pdf_form_write(pdf,length,changes,1,NULL,&output,&output_size,&error)); render(output,output_size,font,1); exr_free(output);
  source(0); OK(exr_pdf_form_write(pdf,length,NULL,0,NULL,&output,&output_size,&error)); CHECK(output_size==length && output!=pdf && !memcmp(output,pdf,length)); exr_free(output);
  failure(3,"person.text01","A",EXR_ARGUMENT); failure(4,"person.text01","",EXR_ARGUMENT); failure(5,"person.text01","AVA",EXR_ARGUMENT);
  failure(6,"person.text00","A",EXR_UNSUPPORTED); failure(7,"person.text00","A",EXR_UNSUPPORTED); failure(8,"person.text01","A",EXR_UNSUPPORTED);
  failure(0,"signature","A",EXR_UNSUPPORTED); failure(0,"push","A",EXR_UNSUPPORTED); failure(0,"missing","A",EXR_ARGUMENT);
  failure(0,"choice0","absent",EXR_ARGUMENT); failure(0,"check0","absent",EXR_ARGUMENT); failure(0,"person.text00","\xff",EXR_ENCODING);
  failure(0,"person.text00","\xe7\x94\xb2",EXR_UNSUPPORTED);
  for(i=10;i<=14;i++) failure((unsigned)i,"person.text01","A",EXR_UNSUPPORTED);
  failure(15,"choice0","A",EXR_UNSUPPORTED); failure(16,"person.text00","A",EXR_FORMAT); failure(21,"person.direct","A",EXR_UNSUPPORTED);
  failure(22,"radio0","Red",EXR_UNSUPPORTED);
  { const char *selected[]={"Red"}; exr_pdf_form_change c={"radio0",selected,1}; exr_pdf_file *file=NULL; uint32_t fields_array,at,radio,kids; size_t j,seen=0;
    source(23); OK(exr_pdf_form_write(pdf,length,&c,1,NULL,&output,&output_size,&error));
    fields=read_fields(output,output_size,&n); CHECK(!strcmp(named(fields,n,"radio0")->values[0],"Red")); exr_pdf_form_free(fields,n);
    OK(exr_pdf_open(output,output_size,&file,&error)); fields_array=get(file,get(file,exr_pdf_root(file),"AcroForm"),"Fields");
    at=exr_pdf_value_at(file,fields_array)->first;
    for(j=0;j<5;j++) { CHECK(at!=EXR_PDF_NONE); at=exr_pdf_value_at(file,at)->next; }
    OK(exr_pdf_resolve(file,at,&radio,&error)); kids=get(file,radio,"Kids"); at=exr_pdf_value_at(file,kids)->first;
    while(at!=EXR_PDF_NONE) { uint32_t next=exr_pdf_value_at(file,at)->next,widget;
      OK(exr_pdf_resolve(file,at,&widget,&error)); CHECK(name_is(file,get(file,widget,"AS"),"Red")); seen++; at=next;
    }
    CHECK(seen==2); appearance_request(output,output_size); exr_pdf_close(file); exr_free(output); output=NULL;
  }
  for(i=1;i<=2;i++) { source((unsigned)i); fields=(exr_pdf_form_field *)1; n=99; CHECK(exr_pdf_form_read(pdf,length,NULL,&fields,&n,&error)==EXR_FORMAT && !fields && !n); }
  for(i=19;i<=20;i++) { source((unsigned)i); fields=(exr_pdf_form_field *)1; n=99; CHECK(exr_pdf_form_read(pdf,length,NULL,&fields,&n,&error)==EXR_FORMAT && !fields && !n); }
  source(17); fields=(exr_pdf_form_field *)1; n=99; OK(exr_pdf_form_read(pdf,length,NULL,&fields,&n,&error)); CHECK(!fields && !n);
  OK(exr_pdf_form_write(pdf,length,NULL,0,NULL,&output,&output_size,&error));
  CHECK(output_size==length && output!=pdf && !memcmp(output,pdf,length)); exr_free(output);
  failure(17,"person.text00","A",EXR_ARGUMENT);
  {
    const char *value[]={"alias"};
    exr_pdf_form_change change={"person.text00",value,1};
    exr_pdf_file *file=NULL;
    uint32_t form,id,generation;
    source(24);
    OK(exr_pdf_form_write(pdf,length,&change,1,NULL,&output,&output_size,&error));
    fields=read_fields(output,output_size,&n); field=named(fields,n,change.name);
    CHECK(field->value_count==1 && !strcmp(field->values[0],value[0]));
    CHECK(field->widget_count==2 && field->widgets[0].page==0 && field->widgets[1].page==1);
    exr_pdf_form_free(fields,n);
    OK(exr_pdf_open(output,output_size,&file,&error));
    form=get(file,exr_pdf_root(file),"AcroForm");
    OK(exr_pdf_object_identity(file,form,&id,&generation,&error)); CHECK(id==5 && generation==0);
    exr_pdf_close(file); exr_free(output);
  }
  source(0);
  { exr_pdf_form_change duplicate[]={changes[0],changes[0]}; CHECK(exr_pdf_form_write(pdf,length,duplicate,2,NULL,&output,&output_size,&error)==EXR_ARGUMENT && !output && !output_size); }
  { const char *missing[]={"B"}; exr_pdf_form_change c={"person.text00",missing,1}; options=exr_pdf_form_write_defaults(); options.font=font;
    CHECK(exr_pdf_form_write(pdf,length,&c,1,&options,&output,&output_size,&error)==EXR_UNSUPPORTED && error.code==EXR_UNSUPPORTED && !output && !output_size && !memcmp(pdf,original,length)); }
  { const char *rtl[]={"A \xd7\x90"}; exr_pdf_form_change c={"person.text00",rtl,1};
    CHECK(exr_pdf_form_write(pdf,length,&c,1,&options,&output,&output_size,&error)==EXR_UNSUPPORTED && strstr(error.message,"directional") && !output && !output_size); }
  { const char *visible[]={"A"}; exr_pdf_form_change c={"person.text00",visible,1}; exr_font *bitmap_font=NULL;
    OK(exr_font_open(argv[2],&bitmap_font,&error)); options.font=bitmap_font;
    CHECK(exr_pdf_form_write(pdf,length,&c,1,&options,&output,&output_size,&error)==EXR_UNSUPPORTED && strstr(error.message,"outlines") && !output && !output_size); exr_font_free(bitmap_font); }
  { const char *hidden[]={"A\xe2\x80\x8bV"}; exr_pdf_form_change c={"person.text00",hidden,1}; options.font=font;
    OK(exr_pdf_form_write(pdf,length,&c,1,&options,&output,&output_size,&error)); exr_free(output); }
  { exr_pdf_form_options limits=exr_pdf_form_defaults(); limits.max_fields=30; CHECK(exr_pdf_form_read(pdf,length,&limits,&fields,&n,&error)==EXR_LIMIT && !fields && !n); limits=exr_pdf_form_defaults(); limits.max_widgets=1; CHECK(exr_pdf_form_read(pdf,length,&limits,&fields,&n,&error)==EXR_LIMIT && !fields && !n); limits=exr_pdf_form_defaults(); limits.max_text_bytes=16; CHECK(exr_pdf_form_read(pdf,length,&limits,&fields,&n,&error)==EXR_LIMIT && !fields && !n); }
  { int stop=1; options=exr_pdf_form_write_defaults(); options.control.cancelled=cancelled; options.control.context=&stop; output=(void *)1; output_size=99;
    CHECK(exr_pdf_form_write(pdf,length,changes,1,&options,&output,&output_size,&error)==EXR_CANCELLED && !output && !output_size);
    stop=0; options.control.progress=final_cancel; CHECK(exr_pdf_form_write(pdf,length,changes,1,&options,&output,&output_size,&error)==EXR_CANCELLED && !output && !output_size && !memcmp(pdf,original,length));
    stop=0; options.font=font; options.control.progress=shape_cancel; CHECK(exr_pdf_form_write(pdf,length,changes,1,&options,&output,&output_size,&error)==EXR_CANCELLED && error.code==EXR_CANCELLED && !output && !output_size && !memcmp(pdf,original,length));
  }
  deep_source(); CHECK(exr_pdf_form_read(pdf,length,NULL,&fields,&n,&error)==EXR_LIMIT && !fields && !n);
  exr_font_free(font); printf("AcroForm: %u checks; 36 fields, 39 widgets, 2 pages\n",checks); return 0;
}
