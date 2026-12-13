/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static exr_error error;
#define CHECK(x) do { if(!(x)) { fprintf(stderr,"line %d: %s (status %d: %s)\n",__LINE__,#x,error.code,error.message);exit(1); } } while(0)
#include "pdf_reader_fixture.h"

static int contains(const void *data,size_t n,const char *needle) {
  size_t len=strlen(needle);
  for(size_t i=0;i+len<=n;i++) if(!memcmp((const char *)data+i,needle,len)) return 1;
  return 0;
}
static int cancelled(void *context) { (void)context;return 1; }
static void calculator(const char *op,const char *order,const char *source,const char *trailing,const char *extra) {
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>");
  sample_object(2,"<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
  sample_object(3,"<< /Type /Page /MediaBox [0 0 400 100] /Parent 2 0 R /Annots [5 0 R 6 0 R 7 0 R 8 0 R] >>");
  char buf[1024];
  snprintf(buf,sizeof(buf),"<< /Fields [5 0 R 6 0 R 7 0 R 8 0 R] /CO [%s] %s >>",order,extra);
  sample_object(4,buf);
  sample_object(5,"<< /T (quantity) /FT /Tx /V (3) /Subtype /Widget /Rect [5 5 90 35] /AA << "
                  "/V << /S /JavaScript /JS (AFRange_Validate\\(true,0,true,100\\);) >> >> >>");
  sample_object(6,"<< /T (cost) /FT /Tx /V (2.5) /Subtype /Widget /Rect [105 5 190 35] >>");
  sample_object(7,"<< /T (total) /FT /Tx /Ff 1 /V (0) /Subtype /Widget /Rect [205 5 290 35] "
                  "/AA << /C << /S /JavaScript /JS 9 0 R >> >> >>");
  sample_object(8,"<< /T (invoice) /FT /Tx /V (0) /Subtype /Widget /Rect [305 5 390 35] "
                  "/AA << /C << /S /JavaScript /JS (AFSimple_Calculate\\('SUM',['total','cost']\\);) >> >> >>");
  snprintf(buf,sizeof(buf)," AFSimple_Calculate(\"%s\", new Array(\"%s\", \"cost\"));\n%s",op,source,trailing);
  sample_stream(9,"",buf);
  sample_end();
}
static void calculated(const char *first,const char *second,const char *expected,const char *next,exr_status result) {
  void *out=(void *)1; size_t n=1;
  exr_pdf_form_change edits[]={{"quantity",&first,1},{"cost",&second,1}};
  CHECK(exr_pdf_form_write_calculated(sample_pdf,sample_length,edits,2,NULL,&out,&n,&error)==result);
  if(result) { CHECK(!out && !n); return; }
  CHECK(n>sample_length && !memcmp(out,sample_pdf,sample_length));
  const char *revision=(const char *)out+sample_length;
  CHECK(contains(revision,n-sample_length,"/AP << /N "));
  if(!strcmp(expected,"10")) CHECK(contains(revision,n-sample_length,"<3130> Tj ET"));
  exr_pdf_form_field *fields=NULL;size_t count=0;
  CHECK(exr_pdf_form_read(out,n,NULL,&fields,&count,&error)==EXR_OK && count==4);
  CHECK(fields[0].value_count==1 && !strcmp(fields[0].values[0],first));
  CHECK(fields[1].value_count==1 && !strcmp(fields[1].values[0],second));
  CHECK(fields[2].value_count==1 && !strcmp(fields[2].values[0],expected));
  CHECK(fields[3].value_count==1 && !strcmp(fields[3].values[0],next));
  CHECK(fields[2].flags==1 && (fields[2].issues&EXR_PDF_FORM_ACTIONS));
  exr_pdf_form_free(fields,count);
  exr_free(out);
}
static void calculations(void) {
  const char *order="7 0 R 8 0 R";
  const char *ops[]={"SUM","AVG","PRD","MIN","MAX"};
  const char *results[]={"6.5","3.25","10","2.5","4"};
  const char *invoice[]={"9","5.75","12.5","5","6.5"};
  for(unsigned i=0;i<5;i++) {
    calculator(ops[i],order,"quantity","","");
    calculated("4","2.5",results[i],invoice[i],EXR_OK);
  }
  calculator("SUM",order,"quantity","","");
  calculated("0.1","0.2","0.3","0.5",EXR_OK);
  calculated("0","-0.0000005","0","0",EXR_OK);
  calculated("100","2","102","104",EXR_OK);
  calculated("101","1",NULL,NULL,EXR_ARGUMENT);
  calculated("-1","1",NULL,NULL,EXR_ARGUMENT);
  calculated("1","no number",NULL,NULL,EXR_ARGUMENT);
  const char *v="5";
  exr_pdf_form_change change={"quantity",&v,1};
  void *out=(void *)1; size_t n=1;
  CHECK(exr_pdf_form_write_ex(sample_pdf,sample_length,&change,1,NULL,&out,&n,&error)==EXR_UNSUPPORTED && !out && !n);
  exr_pdf_form_write_options options=exr_pdf_form_write_defaults();
  options.control.cancelled=cancelled;
  CHECK(exr_pdf_form_write_calculated(sample_pdf,sample_length,&change,1,&options,&out,&n,&error)==EXR_CANCELLED && !out && !n);
  change.name="invoice";
  CHECK(exr_pdf_form_write_calculated(sample_pdf,sample_length,&change,1,NULL,&out,&n,&error)==EXR_ARGUMENT && !out && !n);
  change.name="total";
  CHECK(exr_pdf_form_write_calculated(sample_pdf,sample_length,&change,1,NULL,&out,&n,&error)==EXR_ARGUMENT && !out && !n);
  const char *bad[]={"","7 0 R","8 0 R 7 0 R","7 0 R 7 0 R","5 0 R 8 0 R"};
  for(size_t i=0;i<sizeof(bad)/sizeof(*bad);i++) {
    calculator("PRD",bad[i],"quantity","","");
    calculated("4","2",NULL,NULL,EXR_FORMAT);
  }
  calculator("SUM",order,"total","","");
  calculated("4","2",NULL,NULL,EXR_FORMAT);
  calculator("SUM",order,"missing","","");
  calculated("4","2",NULL,NULL,EXR_FORMAT);
  calculator("SUM",order,"quantity","event.value=7;","");
  calculated("4","2",NULL,NULL,EXR_UNSUPPORTED);
  calculator("DIV",order,"quantity","","");
  calculated("4","2",NULL,NULL,EXR_UNSUPPORTED);
  calculator("SUM",order,"quantity","","/SigFlags 3");
  calculated("4","2",NULL,NULL,EXR_UNSUPPORTED);
}

#define START "<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data>"
#define END "</xfa:data></xfa:datasets>"
#define RECORD "<order><item><amount>4&amp;6</amount></item><item><amount currency='USD' /></item>" \
  "<heading xfa:dataNode='dataGroup'/><a.b>Note</a.b><flag>yes<!--keep--></flag></order>"
static void datasets(const char *xml,int array,const char *extra) {
  sample_begin();
  char buf[512];
  snprintf(buf,sizeof(buf),"<< /Type /Catalog /Pages 2 0 R /AcroForm %s %s >>",
           array ? "4 0 R" : "<< /XFA 5 0 R >>",extra);
  sample_object(1,buf);
  sample_object(2,"<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
  sample_object(3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 140 50] /Annots [8 0 R] >>");
  if(array) {
    snprintf(buf,sizeof(buf),"<< /Fields [%s] /XFA [(template) 6 0 R (datasets) 5 0 R %s] >>",
             array>=3 ? "7 0 R" : "",array==2 ? "(datasets) 5 0 R" : "");
    sample_object(4,buf);
  }
  sample_stream(5,"/Type /EmbeddedFile /Extension (preserve)",xml);
  sample_stream(6,"","<template/>");
  if(array>=3) {
    sample_object(7,"<< /T (order[0]) /Kids [8 0 R] >>");
    snprintf(buf,sizeof(buf),"<< /Parent 7 0 R /T (amount[0]) /FT /Tx /Subtype /Widget "
             "/Rect [10 10 130 40] /V (%s) /Ff %d >>",array==4 ? "old" : "12",array==5);
    sample_object(8,buf);
  } else sample_object(8,"<< /Subtype /Text /Rect [0 0 1 1] >>");
  sample_end();
}
static void xfa_refused(const char *name,exr_status expected) {
  void *out=(void *)1; size_t size=8;
  const char *value="new";
  exr_pdf_form_change change={name,&value,1};
  CHECK(exr_pdf_xfa_write(sample_pdf,sample_length,&change,1,NULL,&out,&size,&error)==expected);
  CHECK(!out && !size);
}
static void xfa_bad(const char *source,int array,exr_status expected) {
  exr_metadata_entry *items=(void *)1;size_t count=1;
  datasets(source,array,"");
  CHECK(exr_pdf_xfa_read(sample_pdf,sample_length,NULL,&items,&count,&error)==expected);
  CHECK(!items && !count);
}
static void xfa(void) {
  const char *first="order[0].item[0].amount[0]",*second="order[0].item[1].amount[0]";
  const char *value="42 & <ok> \r\n\xE4\xB8\xAD",*empty="";
  exr_pdf_form_change edits[]={{second,&value,1},{first,&empty,1}};
  const char *doc[]={"<xdp:xdp xmlns:xdp='http://ns.adobe.com/xdp/'><template keep='yes'/>"
                     START RECORD END "</xdp:xdp>",START RECORD END};
  for(int i=0;i<2;i++) {
    datasets(doc[i],i,"");
    exr_metadata_entry *items=NULL;size_t count=0;
    CHECK(exr_pdf_xfa_read(sample_pdf,sample_length,NULL,&items,&count,&error)==EXR_OK && count==4);
    CHECK(!strcmp(items[0].key,first) && !strcmp(items[0].value,"4&6"));
    CHECK(!strcmp(items[1].key,second) && !*items[1].value);
    CHECK(!strcmp(items[2].key,"order[0].a\\.b[0]"));
    CHECK(!strcmp(items[3].value,"yes"));
    exr_metadata_free(items,count);
    void *out=NULL; size_t n=0;
    CHECK(exr_pdf_xfa_write(sample_pdf,sample_length,edits,2,NULL,&out,&n,&error)==EXR_OK);
    CHECK(n>sample_length && !memcmp(out,sample_pdf,sample_length));
    const char *added=(const char *)out+sample_length;
    CHECK(contains(added,n-sample_length,"<amount currency='USD' >42 &amp; &lt;ok&gt;"));
    CHECK(contains(added,n-sample_length,"<flag>yes<!--keep--></flag>"));
    CHECK(contains(added,n-sample_length,i ? "6 0 R" : "<template keep='yes'/>"));
    CHECK(contains(added,n-sample_length,"/Extension"));
    CHECK(exr_pdf_xfa_read(out,n,NULL,&items,&count,&error)==EXR_OK && count==4);
    CHECK(!*items[0].value && !strcmp(items[1].value,value));
    exr_metadata_free(items,count);
    exr_free(out);
    xfa_refused("order[0].item[2].amount[0]",EXR_ARGUMENT);
    xfa_refused("order[0].flag[0]",EXR_UNSUPPORTED);
    exr_control control={.cancelled=cancelled};
    CHECK(exr_pdf_xfa_read(sample_pdf,sample_length,&control,&items,&count,NULL)==EXR_CANCELLED && !items && !count);
    exr_pdf_form_change duplicate[]={edits[0],edits[0]};
    CHECK(exr_pdf_xfa_write(sample_pdf,sample_length,duplicate,2,NULL,&out,&n,NULL)==EXR_ARGUMENT && !out && !n);
  }
  /* A read only needs the datasets stream. Copying this revision would
     also carry a broken Flate stream, which the writer must still reject. */
  for(int present=0;present<2;present++) {
    sample_begin();
    sample_object(1,present ? "<< /Type /Catalog /Pages 2 0 R /AcroForm << /XFA 4 0 R >> >>" :
                             "<< /Type /Catalog /Pages 2 0 R >>");
    sample_object(2,"<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
    sample_object(3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 8 8] /Contents 5 0 R >>");
    sample_stream(4,"",START RECORD END);
    sample_stream(5,"/Filter /FlateDecode","unrelated bytes");
    sample_end();
    exr_metadata_entry *snapshot=NULL;size_t fields=0;
    CHECK(exr_pdf_xfa_read(sample_pdf,sample_length,NULL,&snapshot,&fields,&error)==EXR_OK);
    CHECK(present ? fields==4 && !strcmp(snapshot[0].key,first) : !fields && !snapshot);
    exr_metadata_free(snapshot,fields);
    if(present) xfa_refused(first,EXR_FORMAT);
  }
  xfa_bad("<!DOCTYPE a>" START RECORD END,1,EXR_FORMAT);
  xfa_bad(START "<a></b>" END,1,EXR_FORMAT);
  xfa_bad(START RECORD END,2,EXR_FORMAT);
  char deep[1024]=START;
  for(int i=0;i<64;i++) strcat(deep,"<g>");
  for(int i=0;i<64;i++) strcat(deep,"</g>");
  strcat(deep,END);
  xfa_bad(deep,1,EXR_LIMIT);
  datasets(START RECORD END,1,"/Perms << /DocMDP 9 0 R >>");
  xfa_refused(first,EXR_FORMAT);

  const char *hybrid=START "<order><amount>12</amount></order>" END;
  const char *name="order[0].amount[0]",*price="17";
  datasets(hybrid,3,"");
  exr_pdf_form_change edit={name,&price,1};
  void *out=NULL;size_t size=0,count=0;
  CHECK(exr_pdf_form_write_ex(sample_pdf,sample_length,&edit,1,NULL,&out,&size,&error)==EXR_UNSUPPORTED);
  CHECK(exr_pdf_xfa_write(sample_pdf,sample_length,&edit,1,NULL,&out,&size,&error)==EXR_OK);
  exr_pdf_form_field *fields=NULL;
  CHECK(exr_pdf_form_read(out,size,NULL,&fields,&count,&error)==EXR_OK && count==1);
  CHECK(fields[0].value_count==1 && !strcmp(fields[0].values[0],price));
  CHECK(contains(out,size,"<3137> Tj ET"));
  exr_pdf_form_free(fields,count);
  exr_metadata_entry *items=NULL;
  CHECK(exr_pdf_xfa_read(out,size,NULL,&items,&count,&error)==EXR_OK && count==1);
  CHECK(!strcmp(items->key,name) && !strcmp(items->value,price));
  exr_metadata_free(items,count);
  exr_free(out);
  datasets(hybrid,4,"");
  xfa_refused(name,EXR_UNSUPPORTED);
  datasets(hybrid,5,"");
  xfa_refused(name,EXR_ARGUMENT);
}
int main(void) {
  calculations();
  xfa();
  puts("AcroForm calculations, range checks, XFA and synchronized hybrid updates passed");
  return 0;
}
