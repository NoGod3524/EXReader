/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static exr_error error;
#define CHECK(x) do { if(!(x)) { fprintf(stderr,"line %d: %s (%s)\n",__LINE__,#x,error.message); exit(1); } } while(0)
#include "pdf_reader_fixture.h"

static void check_labels(const char *tree,const char *const *expected,int deep) {
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R /PageLabels 20 0 R >>");
  sample_offsets[2]=sample_length;
  sample_print("2 0 obj\n<< /Type /Pages /Count 17 /MediaBox [0 0 80 80] /Kids [");
  for(unsigned i=3;i<20;i++) sample_print("%u 0 R ",i);
  sample_print("] >>\nendobj\n");
  for(unsigned i=3;i<20;i++) sample_object(i,"<< /Type /Page /Parent 2 0 R >>");
  sample_object(20,tree);
  sample_object(21,"<< /Limits [0 5] /Nums [0 << /S /r >> 3 25 0 R 5 << /S /D /P (A-) >>] >>");
  sample_object(22,"<< /Limits [7 16] /Kids [23 0 R 24 0 R] >>");
  sample_object(23,"<< /Limits [7 10] /Nums [7 << /S /A /St 26 >> 10 << /S /a /St 52 >>] >>");
  sample_object(24,"<< /Limits [12 16] /Nums [12 << /P <FEFF7AE0> >> 14 << /S /D /St 27 /P (App. ) >> 16 <<>>] >>");
  sample_object(25,"<< /Type /PageLabel /S 26 0 R /St 27 0 R /P 28 0 R >>");
  sample_object(26,"/R"); sample_object(27,"944"); sample_object(28,"(Vol. )");
  if(deep) {
    for(unsigned i=30;i<65;i++) {
      char buf[64]; snprintf(buf,sizeof(buf),"<< /Kids [%u 0 R] >>",i+1);
      sample_object(i,buf);
    }
    sample_object(65,"<< /Nums [0 << /S /D >>] >>");
  }
  sample_end();
  exr_fixed_document *doc=NULL;
  size_t n;
  CHECK(!exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
  const exr_fixed_page *pages=exr_fixed_pages(doc,&n);
  CHECK(n==17 && pages && !strcmp(pages[0].id,"page-1") && !strcmp(pages[16].id,"page-17"));
  for(size_t i=0;i<n;i++) CHECK(pages[i].label && !strcmp(pages[i].label,expected ? expected[i] : ""));
  /* Optional bad metadata must not poison the next lazy operation. */
  exr_fixed_text *text=NULL;
  CHECK(!exr_fixed_load_text(doc,1,NULL,&text,&error));
  exr_fixed_text_free(text); exr_fixed_free(doc);
}
static void reference_budget(void) {
  exr_pdf_navigation_item *nav=NULL;
  exr_pdf_mcid_ref *refs=NULL;
  size_t n,count;
  /* The number of content references has its own budget, independent of
     the much smaller structure-element limit. */
  static char many[2*65537+3];
  many[0]='[';
  for(size_t i=0;i<65537;i++) { many[2*i+1]='5'; many[2*i+2]=' '; }
  many[2*65537+1]=']';
  sample_tagged("",many);
  CHECK(exr_pdf_navigation_read_ex(sample_pdf,sample_length,&nav,&count,&refs,&n,&error)==EXR_LIMIT);
  CHECK(!nav && !count && !refs && !n);
  many[2*65536+1]=']'; many[2*65536+2]=0;
  sample_tagged("",many);
  CHECK(!exr_pdf_navigation_read_ex(sample_pdf,sample_length,&nav,&count,&refs,&n,&error));
  CHECK(n==65536 && count==2 && refs[n-1].mcid==5 && refs[n-1].item==1);
  exr_free(refs); exr_pdf_navigation_free(nav,count);
}
static void labels(void) {
  const char *const expected[]={"i","ii","iii","Vol. CMXLIV","Vol. CMXLV","A-1","A-2",
    "Z","AA","BB","zz","aaa","\xe7\xab\xa0","\xe7\xab\xa0","App. 27","App. 28",""};
  check_labels("<< /Kids [21 0 R 22 0 R] >>",expected,0);
  const char *const invalid[]={
    "<< /Kids [20 0 R] >>","<< /Kids [21 0 R 20 0 R] >>","<< /Nums [] >>",
    "<< /Nums [0 << /S /D >> 2] >>","<< /Nums [1 << /S /D >>] >>",
    "<< /Nums [0 << /S /R >> 0 << /S /D >>] >>","<< /Nums [0 << /S /D >> 17 <<>>] >>",
    "<< /Nums [0 << /S /A /St 0 >>] >>","<< /Nums [0 << /S /r /St -1 >>] >>",
    "<< /Nums [0 << /S /a /St 2147483647 >>] >>","<< /Nums [0 << /S /R /St 2147483647 >>] >>",
    "<< /Nums [0 << /S /No >>] >>","<< /Nums [0 << /S /D /P <FEFFD800> >>] >>",
    "<< /Nums [0 << /S /D >>] /Limits [0 4] >>","<< /Kids [21 0 R] /Nums [0 << /S /D >>] >>",
    "<< /Nums [0 << /S /D >> 2 << /St 1.5 >>] >>","<< /Nums [0 << /P 42 >>] >>"
  };
  for(size_t i=0;i<sizeof(invalid)/sizeof(*invalid);i++) check_labels(invalid[i],NULL,0);
  check_labels("<< /Kids [30 0 R] >>",NULL,1);
}
static void mark_scopes(void) {
  exr_pdf_navigation_item *nav=NULL;
  exr_pdf_mcid_ref *refs=NULL;
  exr_fixed_document *doc=NULL;
  exr_fixed_text *text=NULL;
  size_t count,n;
  /* An invalid tag still opens a scope. Its EMC must not close the parent.
     A repeated Form has its own stream ID and fresh offsets each time. */
  sample_tagged("EMC /P <</MCID 1>> BDC q BT /F 10 Tf (a) Tj 42 <</MCID 2>> BDC (b) Tj EMC "
    "/P /Missing BDC (c) Tj EMC ET Q /Fm Do /Fm Do EMC "
    "/P <</MCID 4294967295>> BDC BT /F 10 Tf (d) Tj ET EMC",
    "[<< /Type /MCR /Pg null /MCID 1 >> << /Type /MCR /MCID 0 /Stm 11 0 R >> "
    "<< /Type /StructElem /S /Span /Pg null /K << /Type /MCR /Stm null /MCID 4294967295 >> >> 4294967296]");
  CHECK(!exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
  CHECK(!exr_fixed_load_text(doc,0,NULL,&text,&error));
  CHECK(!strcmp(exr_fixed_text_string(text,NULL),"abczzd"));
  const exr_pdf_mcid_range *r=exr_pdf_text_mcids(text,&count);
  CHECK(count==4 && r[0].mcid==1 && !r[0].stream && !r[0].start && r[0].end==5);
  CHECK(r[1].stream==11 && !r[1].mcid && r[1].start==3 && r[1].end==4);
  CHECK(r[2].stream==11 && !r[2].mcid && r[2].start==4 && r[2].end==5);
  CHECK(!r[3].stream && r[3].mcid==UINT32_MAX && r[3].start==5 && r[3].end==6);
  exr_fixed_text_free(text); exr_fixed_free(doc);
  CHECK(!exr_pdf_navigation_read_ex(sample_pdf,sample_length,&nav,&count,&refs,&n,&error));
  CHECK(count==3 && nav[2].page==0 && n==3);
  CHECK(refs[0].item==1 && !refs[0].page && !refs[0].stream && refs[0].mcid==1);
  CHECK(refs[1].item==1 && !refs[1].page && refs[1].stream==11 && !refs[1].mcid);
  CHECK(refs[2].item==2 && !refs[2].page && !refs[2].stream && refs[2].mcid==UINT32_MAX);
  exr_pdf_navigation_free(nav,count); exr_free(refs);
}
static void marks(void) {
  exr_pdf_navigation_item *nav=NULL;
  exr_pdf_mcid_ref *refs=NULL;
  size_t count,n;
  sample_tagged(tagged_ops,tagged_kids);
  CHECK(!exr_pdf_navigation_read_ex(sample_pdf,sample_length,&nav,&count,&refs,&n,&error));
  CHECK(count==3 && !nav[0].tagged && nav[1].tagged && nav[2].parent==1 && nav[2].page==0);
  CHECK(!strcmp(nav[2].role,"Span") && n==5);
  CHECK(refs[0].item==1 && refs[0].mcid==0 && !refs[0].stream && refs[0].page==0);
  CHECK(refs[1].item==2 && refs[1].mcid==7 && refs[1].page==0);
  CHECK(refs[2].item==1 && refs[2].mcid==7 && refs[2].page==1);
  CHECK(refs[3].item==1 && refs[3].mcid==0 && refs[3].stream==11 && refs[3].page==0);
  CHECK(refs[4].item==1 && refs[4].mcid==5 && refs[4].page==0);
  exr_pdf_navigation_free(nav,count); exr_free(refs);
  CHECK(exr_pdf_navigation_read_ex(sample_pdf,sample_length,&nav,&count,&refs,NULL,&error)==EXR_ARGUMENT);
  CHECK(!refs && !nav && !count);
  exr_fixed_document *doc=NULL;
  exr_fixed_text *text=NULL,*second=NULL;
  CHECK(!exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
  CHECK(!exr_fixed_load_text(doc,0,NULL,&text,&error));
  CHECK(!exr_fixed_load_text(doc,1,NULL,&second,&error));
  exr_fixed_free(doc);
  const char *s=exr_fixed_text_string(text,&n);
  CHECK(n==12 && !strcmp(s,"X\xc3\xa9" "bccdz\nqrs"));
  const exr_pdf_mcid_range *r=exr_pdf_text_mcids(text,&count);
  CHECK(r && count==5 && r==exr_pdf_text_mcids(text,NULL));
  CHECK(r[0].start==1 && r[0].end==8 && r[0].mcid==0 && !r[0].stream);
  CHECK(r[1].start==4 && r[1].end==6 && r[1].mcid==7 && !r[1].stream);
  CHECK(r[2].start==7 && r[2].end==8 && r[2].mcid==0 && r[2].stream==11);
  CHECK(r[3].start==10 && r[3].end==11 && r[3].mcid==5);
  CHECK(r[4].start==11 && r[4].end==12 && r[4].mcid==5);
  const exr_text_region *glyphs=exr_fixed_text_regions(text,&count);
  exr_fixed_text *plain=NULL;
  CHECK(!exr_fixed_text_create(s,n,glyphs,count,NULL,&plain,&error));
  CHECK(!exr_pdf_text_mcids(plain,&count) && !count);
  CHECK(exr_fixed_text_memory_size(text)==exr_fixed_text_memory_size(plain)+5*sizeof(*r));
  exr_fixed_text_free(plain); exr_fixed_text_free(text);
  r=exr_pdf_text_mcids(second,&count);
  CHECK(count==1 && r[0].start==0 && r[0].end==8 && r[0].mcid==7 && !r[0].stream);
  exr_fixed_text_free(second);
  CHECK(!exr_pdf_text_mcids(NULL,&count) && !count);
  sample_tagged("/P << /MCID -1 >> BDC BT /F 10 Tf (abc) Tj ET EMC /P <</MCID 1>> BDC BT /F 10 Tf (d) Tj ET",
    "[-1 << /Type /MCR /MCID (bad) >> 1.2]");
  CHECK(!exr_pdf_navigation_read_ex(sample_pdf,sample_length,&nav,&count,&refs,&n,&error) && !n && !refs);
  exr_pdf_navigation_free(nav,count);
  CHECK(!exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
  CHECK(!exr_fixed_load_text(doc,0,NULL,&text,&error) && !strcmp(exr_fixed_text_string(text,NULL),"abcd"));
  CHECK(!exr_pdf_text_mcids(text,&n) && !n);
  exr_fixed_text_free(text); exr_fixed_free(doc);
  char deep[1024]={0};
  for(unsigned i=0;i<65;i++) strcat(deep,"/P BMC ");
  sample_tagged(deep,"[0 9 0 R]");
  CHECK(exr_pdf_navigation_read_ex(sample_pdf,sample_length,&nav,&count,&refs,&n,&error)==EXR_LIMIT);
  CHECK(!refs && !n && !nav && !count);
  CHECK(!exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
  CHECK(exr_fixed_load_text(doc,0,NULL,&text,&error)==EXR_LIMIT && !text);
  CHECK(!exr_fixed_load_text(doc,1,NULL,&text,&error));
  exr_fixed_text_free(text); exr_fixed_free(doc);
}
int main(int argc,char **argv) {
  labels(); marks(); mark_scopes(); reference_budget();
  char data[8192]; size_t size,count;
  exr_fixed_document *doc=NULL;
  exr_page_annotation *a=NULL;
  exr_pdf_navigation_item *nav=NULL;
  FILE *file;
  CHECK(argc==2 && (file=fopen(argv[1],"rb"))!=NULL);
  size=fread(data,1,sizeof(data)-1,file); CHECK(feof(file)); fclose(file);
  data[size]=0;
  CHECK(!exr_fixed_open_memory(EXR_PDF,data,size,NULL,&doc,&error));
  CHECK(!exr_fixed_load_annotations(doc,0,NULL,&a,&count,&error) && count==4);
  exr_fixed_free(doc);
  CHECK(a[0].property_count==1 && !strcmp(a[0].properties[0].key,EXR_PDF_LINK_URI));
  CHECK(!strcmp(a[0].properties[0].value,"https://example.org/"));
  CHECK(a[1].property_count==0);
  for(size_t i=2;i<4;i++) {
    CHECK(a[i].property_count==1 && !strcmp(a[i].properties[0].key,EXR_PDF_LINK_PAGE));
    CHECK(!strcmp(a[i].properties[0].value,"0"));
  }
  exr_page_annotations_free(a,count);
  CHECK(!exr_pdf_navigation_read(data,size,&nav,&count,&error) && count==2);
  CHECK(!nav[0].tagged && !strcmp(nav[0].title,"Home") && nav[0].page==0 && nav[0].parent==SIZE_MAX);
  CHECK(nav[1].tagged && !strcmp(nav[1].role,"Figure") && !strcmp(nav[1].alt,"Red and blue rectangles") && nav[1].page==0);
  exr_pdf_navigation_free(nav,count);
  char *cycle=strstr(data,"/P 11 0 R /S");
  CHECK(cycle); memcpy(cycle,"/K 12 0 R",9);
  char *mcid=strstr(cycle,"/K 0 >>"); CHECK(mcid); mcid[1]='X';
  CHECK(exr_pdf_navigation_read(data,size,&nav,&count,&error)==EXR_LIMIT && !count && !nav);
  puts("Navigation, URI policy and recursive structure checks passed.");
  return 0;
}
