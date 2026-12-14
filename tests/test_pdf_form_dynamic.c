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
static void invoice(const char *script,const char *extra) {
  static const char data[]=START "<order>"
    "<row><qty>2</qty><price>1.50</price><line>0</line></row>"
    "<row><qty>3</qty><price>4.50</price><line>0</line></row>"
    "<sum>0</sum><note>test</note><paid>N</paid></order>" END;
  char template_xml[4096];
  snprintf(template_xml,sizeof(template_xml),
    "<template xmlns='http://www.xfa.org/schema/xfa-template/3.3/'>"
    "<subform name='order' layout='tb' w='3in'><pageSet><pageArea name='sheet'>"
    "<contentArea w='3in' h='48pt'/><field name='heading' x='4pt' y='1pt' w='12pt' h='2pt'>"
    "<bind match='none'/><event activity='ready' ref='$layout'><script contentType='application/x-javascript'>"
    "this.rawValue = xfa.layout.page(this);</script></event></field></pageArea></pageSet>"
    "<subform name='row' layout='row' h='24pt'><occur min='1' max='-1'/>"
    "<field name='qty' w='36pt' h='24pt'><ui><numericEdit/></ui><validate nullTest='error'/>"
    "<caption><value><text>Quantity</text></value></caption></field>"
    "<field name='price' w='1in' h='24pt'><ui><numericEdit/></ui></field>"
    "<field name='line' w='108pt' h='24pt'><ui><numericEdit/></ui>"
    "<calculate><script contentType='application/x-javascript'>this.rawValue = qty.rawValue * price.rawValue;"
    "</script></calculate></field></subform>"
    "<field name='sum' w='216pt' h='24pt'><ui><numericEdit/></ui><calculate><script>%s</script></calculate></field>"
    "<field name='memo' w='216pt' h='24pt'><bind match='dataRef' ref='$record.note'/>"
    "<ui><textEdit multiLine='1'/></ui><value><text maxChars='4'/></value></field>"
    "<field name='paid' w='24pt' h='24pt'><ui><checkButton/></ui><items><text>Y</text><text>N</text></items></field>"
    "%s</subform></template>",script,extra);
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R /NeedsRendering true /AcroForm 4 0 R >>");
  sample_object(2,"<< /Type /Pages /Count 1 /Kids [3 0 R] >>");
  sample_object(3,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 216 48] >>");
  sample_object(4,"<< /Fields [] /XFA [(template) 5 0 R (datasets) 6 0 R] >>");
  sample_stream(5,"",template_xml);
  sample_stream(6,"",data);
  sample_end();
}
static void rejected(const char *path,const char *value,exr_status expected) {
  void *out=(void *)1;
  size_t n=1;
  exr_pdf_form_change change={path,&value,1};
  CHECK(exr_pdf_xfa_write_calculated(sample_pdf,sample_length,&change,1,NULL,&out,&n,&error)==expected);
  CHECK(!n && !out);
}
static void layout(void) {
  const char *qty="order[0].row[1].qty[0]",*paid="order[0].paid[0]",*note="order[0].note[0]";
  invoice("Sum(row[*].line)","<field name='internal' presence='hidden'><bind match='none'/></field>");
  exr_pdf_xfa_field *f=NULL;
  size_t n=0;
  CHECK(exr_pdf_xfa_layout_read(sample_pdf,sample_length,NULL,&f,&n,&error)==EXR_OK);
  CHECK(n==13 && !strcmp(f[0].caption,"Quantity") && f[0].flags&EXR_PDF_XFA_REQUIRED);
  CHECK(f[0].kind==EXR_PDF_XFA_NUMERIC && !strcmp(f[3].path,qty));
  CHECK(f[3].bounds[1]==24 && f[5].bounds[0]==108 && !strcmp(f[5].value,"13.5"));
  CHECK(f[6].page==1 && f[6].bounds[1]==0 && !strcmp(f[6].value,"16.5"));
  CHECK(f[6].calculation==EXR_PDF_XFA_COMPUTED && (f[6].flags&EXR_PDF_XFA_READ_ONLY));
  CHECK(f[7].max_length==4 && (f[7].flags&EXR_PDF_XFA_MULTILINE) && !strcmp(f[7].path,note));
  CHECK(f[8].page==2 && !strcmp(f[8].on_value,"Y") && !strcmp(f[8].off_value,"N"));
  CHECK(!f[9].path && (f[9].flags&EXR_PDF_XFA_HIDDEN));
  CHECK(f[12].page==2 && !strcmp(f[12].template_path,"order[0].#pageSet[0].sheet[2].heading[0]"));
  CHECK(!strcmp(f[10].value,"1") && !strcmp(f[12].value,"3"));
  exr_pdf_xfa_layout_free(f,n);
  exr_fixed_document *doc=NULL;
  CHECK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error)==EXR_OK);
  const char *six="6";
  exr_pdf_form_change preview[]={{qty,&six,1},{"order[0].memo[0]",&six,1}};
  CHECK(exr_pdf_document_xfa_preview(doc,preview,2,NULL,&f,&n,&error)==EXR_OK);
  CHECK(!strcmp(f[6].value,"30") && !strcmp(f[7].value,"6"));
  exr_pdf_xfa_layout_free(f,n);
  CHECK(exr_pdf_document_xfa_layout(doc,NULL,&f,&n,&error)==EXR_OK);
  CHECK(!strcmp(f[6].value,"16.5") && !strcmp(f[7].value,"test"));
  exr_pdf_xfa_layout_free(f,n);
  preview[1]=preview[0];
  CHECK(exr_pdf_document_xfa_preview(doc,preview,2,NULL,&f,&n,&error)==EXR_ARGUMENT && !f && !n);
  exr_fixed_free(doc);
  rejected(qty,"",EXR_ARGUMENT);rejected(qty,"x",EXR_ARGUMENT);
  rejected(note,"12345",EXR_ARGUMENT);rejected(paid,"X",EXR_ARGUMENT);
  rejected("order[0].sum[0]","0",EXR_ARGUMENT);
  rejected("absent[0]","test",EXR_ARGUMENT);
  const char *four="4",*yes="Y";
  exr_pdf_form_change updates[]={{qty,&four,1},{paid,&yes,1}};
  void *out=NULL;size_t size=0;
  CHECK(exr_pdf_xfa_write_calculated(sample_pdf,sample_length,updates,2,NULL,&out,&size,&error)==EXR_OK);
  CHECK(size>sample_length && !memcmp(sample_pdf,out,sample_length));
  exr_metadata_entry *v=NULL;
  CHECK(exr_pdf_xfa_read(out,size,NULL,&v,&n,&error)==EXR_OK && n==9);
  CHECK(!strcmp(v[2].value,"3") && !strcmp(v[5].value,"18") && !strcmp(v[6].value,"21") && !strcmp(v[8].value,"Y"));
  exr_metadata_free(v,n);exr_free(out);
  exr_control control={0};control.cancelled=cancelled;
  CHECK(exr_pdf_xfa_layout_read(sample_pdf,sample_length,&control,&f,&n,&error)==EXR_CANCELLED && !f && !n);
  const char *invalid[]={"sum + 1","Missing + 1","1 / 0","Unknown(2)","1; unexpected()"};
  exr_pdf_xfa_calculation states[]={EXR_PDF_XFA_UNRESOLVED,EXR_PDF_XFA_UNRESOLVED,EXR_PDF_XFA_INVALID,
    EXR_PDF_XFA_UNSUPPORTED,EXR_PDF_XFA_UNSUPPORTED};
  for(unsigned i=0;i<5;i++) {
    invoice(invalid[i],"");
    CHECK(exr_pdf_xfa_layout_read(sample_pdf,sample_length,NULL,&f,&n,&error)==EXR_OK);
    CHECK(f[6].calculation==states[i] && !strcmp(f[6].value,"0"));
    exr_pdf_xfa_layout_free(f,n);
    rejected(qty,"5",EXR_UNSUPPORTED);
  }
  /* A missing node selects the other input. */
  invoice("Max(row[*].line)+Min(row[*].line)",
    "<field name='alias'><bind match='dataRef' ref='$record.note'/>"
    "<calculate><script contentType='application/x-javascript'>"
    "var a=this.parent.dataNode.nodes.namedItem('unset');"
    "var b=this.parent.dataNode.nodes.namedItem('paid');"
    "var output; if(a!=null){output=a.value;}else{output=b.value;}"
    "</script></calculate></field>");
  CHECK(exr_pdf_xfa_layout_read(sample_pdf,sample_length,NULL,&f,&n,&error)==EXR_OK);
  CHECK(!strcmp(f[6].value,"16.5") && f[9].calculation==EXR_PDF_XFA_COMPUTED && !strcmp(f[9].value,"N"));
  exr_pdf_xfa_layout_free(f,n);
  invoice("Abs(-2)+Round(1.25,1)",
    "<field name='alias'><bind match='dataRef' ref='$record.note'/>"
    "<calculate><script contentType='application/x-javascript'>"
    "var a=this.parent.dataNode.nodes.namedItem('left');"
    "var b=this.parent.dataNode.nodes.namedItem('right');"
    "var result; if(a!=null){result=a.value;}else{result=b.value;}"
    "</script></calculate></field>");
  CHECK(exr_pdf_xfa_layout_read(sample_pdf,sample_length,NULL,&f,&n,&error)==EXR_OK);
  CHECK(!strcmp(f[6].value,"3.3") && f[9].calculation==EXR_PDF_XFA_UNRESOLVED && !strcmp(f[9].value,"test"));
  exr_pdf_xfa_layout_free(f,n);
  rejected(qty,"6",EXR_UNSUPPORTED);
  invoice("Sum(row[*].line)",
    "<field name='ordinal'><calculate><script contentType='application/x-javascript'>"
    "// number the current record\nthis.parent.instanceManager.count; this.parent.index+1;"
    "</script></calculate></field>");
  CHECK(exr_pdf_xfa_layout_read(sample_pdf,sample_length,NULL,&f,&n,&error)==EXR_OK);
  CHECK(f[9].calculation==EXR_PDF_XFA_COMPUTED && !strcmp(f[9].value,"1"));
  exr_pdf_xfa_layout_free(f,n);
}
int main(void) {
  calculations();
  xfa();
  layout();
  puts("AcroForm calculations, range checks, XFA and synchronized hybrid updates passed");
  return 0;
}
