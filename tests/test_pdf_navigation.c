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
/* Valid and malformed outlines share pages and the original navigation
   indices. The views use unrotated PDF coordinates including negative ones. */
static const struct {
  const char *entry;
  exr_pdf_destination view;
} destinations[]={
  {"/Dest 21 0 R",{.page=0,.mode=EXR_PDF_DEST_XYZ,.present=EXR_PDF_DEST_LEFT|EXR_PDF_DEST_ZOOM,.left=-128.25,.zoom=1.5}},
  {"/Dest /Old",{.page=1,.mode=EXR_PDF_DEST_XYZ,.present=EXR_PDF_DEST_TOP|EXR_PDF_DEST_ZOOM}},
  {"/A 16 0 R",{.page=1,.mode=EXR_PDF_DEST_FIT_R,.present=EXR_PDF_DEST_LEFT|EXR_PDF_DEST_BOTTOM|EXR_PDF_DEST_RIGHT|EXR_PDF_DEST_TOP,
    .left=-3,.bottom=-5,.right=200.25,.top=440.5}},
  {"/Dest [3 0 R /Fit]",{.page=0,.mode=EXR_PDF_DEST_FIT}},
  {"/Dest [4 0 R /FitH 420.25]",{.page=1,.mode=EXR_PDF_DEST_FIT_H,.present=EXR_PDF_DEST_TOP,.top=420.25}},
  {"/Dest [4 0 R /FitV 0]",{.page=1,.mode=EXR_PDF_DEST_FIT_V,.present=EXR_PDF_DEST_LEFT}},
  {"/Dest [3 0 R /FitB]",{.page=0,.mode=EXR_PDF_DEST_FIT_B}},
  {"/A << /S /GoTo /D [4 0 R /FitBH null] >>",{.page=1,.mode=EXR_PDF_DEST_FIT_BH}},
  {"/Dest [4 0 R /FitBV -2]",{.page=1,.mode=EXR_PDF_DEST_FIT_BV,.present=EXR_PDF_DEST_LEFT,.left=-2}},
  {"/Dest [3 0 R /XYZ 0 390.5]",{.page=0,.mode=EXR_PDF_DEST_XYZ,.present=EXR_PDF_DEST_LEFT|EXR_PDF_DEST_TOP,.top=390.5}},
  {"/Dest [4 0 R /XYZ null null null]",{.page=1,.mode=EXR_PDF_DEST_XYZ}},
  {"/Dest [4 0 R /FitR 1 null 2 3]",{.page=1}},
  {"/Dest [3 0 R /FitR 1 2 3]",{.page=0}},
  {"/Dest [3 0 R /XYZ (bad) 5 9]",{.page=0}},
  {"/Dest [3 0 R /XYZ null 2 -1]",{.page=0}},
  {"/Dest [4 0 R /Fit 8]",{.page=1}},
  {"/Dest [4 0 R /NotFit]",{.page=1}},
  {"/Dest [2 0 R /Fit]",{.page=SIZE_MAX}},
  {"/Dest [0 /XYZ 2 3 1]",{.page=SIZE_MAX}},
  {"/A << /S /URI /URI (https://example.org/) >>",{.page=SIZE_MAX}},
  {"/A << /S /GoToR /D [3 0 R /Fit] >>",{.page=SIZE_MAX}},
  {"/Dest (missing)",{.page=SIZE_MAX}},
  {"/Dest [3 0 R /FitV 127 0 R]",{.page=0}},
  {"/Dest [4 0 R /FitH null]",{.page=1,.mode=EXR_PDF_DEST_FIT_H}},
  {"/Dest [4 0 R /XYZ null 11.75 null]",{.page=1,.mode=EXR_PDF_DEST_XYZ,.present=EXR_PDF_DEST_TOP,.top=11.75}}
};
static void destination_sample(void) {
  size_t count=sizeof(destinations)/sizeof(*destinations);
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R /Dests 6 0 R /Names 7 0 R /StructTreeRoot 8 0 R >>");
  sample_object(2,"<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] /MediaBox [-150 -20 500 600] >>");
  sample_object(3,"<< /Type /Page /Parent 2 0 R /Rotate 90 >>");
  sample_object(4,"<< /Type /Page /Parent 2 0 R /CropBox [20 50 400 550] >>");
  sample_object(5,"<< /Type /Outlines /First 40 0 R >>");
  sample_object(6,"<< /Old 12 0 R >>");
  sample_object(7,"<< /Dests 10 0 R >>");
  sample_object(8,"<< /Type /StructTreeRoot /K [9 0 R] >>");
  sample_object(9,"<< /Type /StructElem /Pg 4 0 R /S /P /Alt (alternate) /K [12 "
    "<< /Type /MCR /Pg 3 0 R /MCID 13 >> << /Type /OBJR /Obj 5 0 R >>] >>");
  sample_object(10,"<< /Kids [11 0 R] >>");
  /* Loading this names leaf grows the underlying value arena. */
  sample_offsets[11]=sample_length;
  sample_print("11 0 obj\n<< /Padding [");
  for(unsigned i=0;i<4096;i++) sample_print("0 ");
  sample_print("] /Names [(A) [3 0 R /Fit] 14 0 R 15 0 R] >>\nendobj\n");
  sample_object(12,"<< /D 13 0 R >>");
  sample_object(13,"[4 0 R /XYZ null 0 0]");
  sample_object(14,"(viewport)");
  sample_object(15,"<< /D [4 0 R /FitR -3 -5 200.25 440.5] >>");
  sample_object(16,"<< /S /GoTo /D 14 0 R >>");
  sample_object(17,"/XYZ");
  sample_object(18,"-128.25");
  sample_object(19,"null");
  sample_object(20,"1.5");
  sample_object(21,"[3 0 R 17 0 R 18 0 R 19 0 R 20 0 R]");
  for(unsigned i=0;i<count;i++) {
    sample_offsets[40+i]=sample_length;
    sample_print("%u 0 obj\n<< /Title (Entry %u) /Parent %u 0 R %s ",40+i,i,i==1 ? 40u : 5u,destinations[i].entry);
    if(!i) sample_print("/First 41 0 R /Last 41 0 R /Next 42 0 R ");
    else if(i!=1 && i+1<count) sample_print("/Next %u 0 R ",41+i);
    sample_print(">>\nendobj\n");
  }
  sample_end();
}
static void check_destinations(const exr_pdf_navigation_snapshot *snapshot) {
  size_t outlines=sizeof(destinations)/sizeof(*destinations),count=0,n=0;
  const exr_pdf_navigation_item *items=exr_pdf_navigation_items(snapshot,&count);
  const exr_pdf_mcid_ref *refs=exr_pdf_navigation_mcids(snapshot,&n);
  CHECK(items && count==outlines+1 && items==exr_pdf_navigation_items(snapshot,NULL));
  CHECK(refs && n==2 && refs==exr_pdf_navigation_mcids(snapshot,NULL));
  for(size_t i=0;i<outlines;i++) {
    const exr_pdf_destination *want=&destinations[i].view;
    const exr_pdf_destination *got=exr_pdf_navigation_destination(snapshot,i);
    char label[40];snprintf(label,sizeof(label),"Entry %zu",i);
    CHECK(items[i].title && !strcmp(items[i].title,label));
    CHECK(!items[i].tagged && items[i].page==want->page && items[i].parent==(i==1 ? 0 : SIZE_MAX));
    if(!want->mode) { CHECK(!got); continue; }
    CHECK(got && got->page==want->page && got->mode==want->mode && got->present==want->present);
    CHECK(got->left==want->left && got->top==want->top && got->right==want->right &&
          got->bottom==want->bottom && got->zoom==want->zoom);
  }
  CHECK(items[outlines].tagged && !strcmp(items[outlines].role,"P"));
  CHECK(items[outlines].alt && !strcmp(items[outlines].alt,"alternate"));
  CHECK(refs[0].item==outlines && refs[0].page==1 && refs[0].mcid==12);
  CHECK(refs[1].item==outlines && refs[1].page==0 && refs[1].mcid==13);
  CHECK(!exr_pdf_navigation_destination(snapshot,outlines));
  CHECK(!exr_pdf_navigation_destination(snapshot,count));
  CHECK(!exr_pdf_navigation_destination(snapshot,SIZE_MAX));
}
static int cancel_navigation(void *context) { return ++*(unsigned *)context>=3; }
static void navigation_snapshots(void) {
  exr_pdf_navigation_snapshot *raw=NULL,*opened=NULL;
  exr_pdf_navigation_item *old=NULL;
  exr_pdf_mcid_ref *refs=NULL;
  exr_fixed_document *doc=NULL;
  size_t count,n;
  destination_sample();
  CHECK(!exr_pdf_navigation_snapshot_read(sample_pdf,sample_length,&raw,&error) && raw);
  CHECK(!exr_pdf_navigation_read_ex(sample_pdf,sample_length,&old,&count,&refs,&n,&error));
  CHECK(count==sizeof(destinations)/sizeof(*destinations)+1 && n==2);
  for(size_t i=0;i<count-1;i++) CHECK(old[i].page==destinations[i].view.page);
  CHECK(refs[0].item==count-1 && refs[1].item==count-1);
  exr_pdf_navigation_free(old,count);exr_free(refs);
  CHECK(!exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
  unsigned calls=0;
  exr_control control={cancel_navigation,NULL,&calls};
  opened=raw;
  CHECK(exr_pdf_document_navigation_snapshot(doc,&control,&opened,&error)==EXR_CANCELLED);
  CHECK(!opened && calls>=3);
  CHECK(!exr_pdf_document_navigation_snapshot(doc,NULL,&opened,&error) && opened);
  exr_fixed_free(doc);
  memset(sample_pdf,0,sample_length);
  check_destinations(raw);
  exr_pdf_navigation_snapshot_free(raw);
  check_destinations(opened);
  exr_pdf_navigation_snapshot_free(opened);
  exr_pdf_navigation_snapshot_free(NULL);
  CHECK(!exr_pdf_navigation_items(NULL,&count) && !count);
  CHECK(!exr_pdf_navigation_mcids(NULL,&n) && !n);
  CHECK(!exr_pdf_navigation_destination(NULL,0));
  CHECK(exr_pdf_document_navigation_snapshot(NULL,NULL,&raw,&error)==EXR_ARGUMENT && !raw);
  CHECK(exr_pdf_navigation_snapshot_read(NULL,0,&raw,&error)==EXR_ARGUMENT && !raw);
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R >>");
  sample_object(2,"<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 80 80] >>");
  sample_object(3,"<< /Type /Page /Parent 2 0 R >>");
  sample_end();
  CHECK(exr_pdf_navigation_snapshot_read(sample_pdf,sample_length,NULL,&error)==EXR_ARGUMENT);
  CHECK(!exr_pdf_navigation_snapshot_read(sample_pdf,sample_length,&raw,&error) && raw);
  CHECK(!exr_pdf_navigation_items(raw,&count) && !count);
  CHECK(!exr_pdf_navigation_mcids(raw,&n) && !n);
  CHECK(!exr_pdf_navigation_destination(raw,0));
  exr_pdf_navigation_snapshot_free(raw);
}
static void destination_limits(void) {
  exr_pdf_navigation_snapshot *snapshot=NULL;
  for(unsigned cycle=0;cycle<2;cycle++) {
    sample_begin();
    sample_object(1,"<< /Type /Catalog /Pages 2 0 R /Outlines << /First 4 0 R >> /Names << /Dests 5 0 R >> >>");
    sample_object(2,"<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 80 80] >>");
    sample_object(3,"<< /Type /Page /Parent 2 0 R >>");
    sample_object(4,"<< /Title (Start) /Dest [3 0 R /XYZ 0 80 1] /Next 6 0 R >>");
    if(cycle) sample_object(5,"<< /Kids [5 0 R] >>");
    else {
      /* Repeated misses share the same traversal budget. */
      sample_offsets[5]=sample_length;
      sample_print("5 0 obj\n<< /Names [");
      for(unsigned i=0;i<4096;i++) sample_print("(N%04u) null ",i);
      sample_print("] >>\nendobj\n");
    }
    for(unsigned i=6;i<=70;i++) {
      sample_offsets[i]=sample_length;
      sample_print("%u 0 obj\n<< /Dest (Z) ",i);
      if(i<70) sample_print("/Next %u 0 R",i+1);
      sample_print(" >>\nendobj\n");
    }
    sample_end();
    CHECK(exr_pdf_navigation_snapshot_read(sample_pdf,sample_length,&snapshot,&error)==EXR_LIMIT && !snapshot);
  }
}
static void reference_budget(void) {
  exr_pdf_navigation_snapshot *snapshot=NULL;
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
  CHECK(exr_pdf_navigation_snapshot_read(sample_pdf,sample_length,&snapshot,&error)==EXR_LIMIT && !snapshot);
  many[2*65536+1]=']'; many[2*65536+2]=0;
  sample_tagged("",many);
  CHECK(!exr_pdf_navigation_read_ex(sample_pdf,sample_length,&nav,&count,&refs,&n,&error));
  CHECK(n==65536 && count==2 && refs[n-1].mcid==5 && refs[n-1].item==1);
  CHECK(!exr_pdf_navigation_snapshot_read(sample_pdf,sample_length,&snapshot,&error));
  size_t snapshot_ref_count=0;
  const exr_pdf_mcid_ref *last=exr_pdf_navigation_mcids(snapshot,&snapshot_ref_count);
  CHECK(last && snapshot_ref_count==n && last[n-1].item==1 && last[n-1].mcid==5);
  CHECK(count==2);
  exr_pdf_navigation_snapshot_free(snapshot);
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
static void tag_begin(void) {
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R /Lang (en-US) /StructTreeRoot 5 0 R "
                  "/Outlines << /First << /Title (Index) >> >> >>");
  sample_object(2,"<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 100 100] "
                  "/Resources << /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica "
                  "/Encoding /WinAnsiEncoding >> >> >> >>");
  sample_object(3,"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>");
  sample_stream(4,"","/MyHeading << /MCID 7 >> BDC BT /F 10 Tf 5 70 Td (Title) Tj ET EMC");
}
static void tag_semantics(void) {
  tag_begin();
  sample_object(5,"<< /Type /StructTreeRoot /RoleMap 6 0 R /K [7 0 R << /S /Other >>] >>");
  sample_object(6,"<< /MyHeading /Heading /Heading 9 0 R /Aside /Custom /Cycle /Loop /Loop /Cycle /Bad 12 >>");
  sample_object(7,"<< /Type /StructElem /S /MyHeading /T (Section) /Alt (Caption) /ActualText 8 0 R "
                  "/Pg 3 0 R /K [7 << /S /Aside /Lang <FEFF007A0068002D0043004E> /Alt (Note) "
                  "/K << /S /Cycle /ActualText <FEFF7AE0D83DDE00> >> >> "
                  "<< /S /Bad /ActualText () /Alt (Ignored) /Lang () /K << /S /Span /Alt () >> >>] >>");
  sample_object(8,"(Heading one)");
  sample_object(9,"/H1");
  sample_end();
  exr_pdf_navigation_snapshot *s=NULL;
  exr_fixed_document *doc=NULL;
  exr_fixed_text *text=NULL;
  CHECK(!exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
  CHECK(!exr_pdf_document_navigation_snapshot(doc,NULL,&s,&error));
  CHECK(!exr_fixed_load_text(doc,0,NULL,&text,&error));
  exr_fixed_free(doc);
  memset(sample_pdf,0,sample_length);
  size_t count;
  const exr_pdf_navigation_item *items=exr_pdf_navigation_items(s,&count);
  CHECK(count==7 && !exr_pdf_navigation_tag(NULL,0) && !exr_pdf_navigation_tag(s,0) && !exr_pdf_navigation_tag(s,count));
  CHECK(!strcmp(items[1].role,"MyHeading") && !strcmp(items[1].title,"Section") && !strcmp(items[1].alt,"Caption"));
  const exr_pdf_tag_info *tag=exr_pdf_navigation_tag(s,1);
  CHECK(tag && !strcmp(tag->mapped_role,"H1") && !strcmp(tag->language,"en-US"));
  CHECK(!strcmp(tag->actual_text,"Heading one") && !strcmp(tag->replacement_text,"Heading one"));
  const exr_pdf_mcid_ref *ref=exr_pdf_navigation_mcids(s,&count);
  CHECK(count==1 && ref->item==1 && ref->mcid==7 && !ref->page && !ref->stream);
  const exr_pdf_mcid_range *range=exr_pdf_text_mcids(text,&count);
  CHECK(count==1 && range->mcid==7 && !range->start && range->end==5);
  CHECK(!strcmp(exr_fixed_text_string(text,NULL),"Title"));
  exr_fixed_text_free(text);
  tag=exr_pdf_navigation_tag(s,2);
  CHECK(!strcmp(tag->mapped_role,"Custom") && !tag->actual_text && !strcmp(tag->replacement_text,"Note"));
  tag=exr_pdf_navigation_tag(s,3);
  CHECK(!strcmp(tag->mapped_role,"Cycle") && !strcmp(tag->language,"zh-CN"));
  CHECK(!strcmp(tag->actual_text,"\xe7\xab\xa0\xf0\x9f\x98\x80"));
  tag=exr_pdf_navigation_tag(s,4);
  CHECK(!strcmp(tag->mapped_role,"Bad") && !strcmp(tag->actual_text,"") && !strcmp(tag->replacement_text,""));
  tag=exr_pdf_navigation_tag(s,5);
  CHECK(!strcmp(tag->language,"") && !tag->actual_text && !strcmp(tag->replacement_text,""));
  tag=exr_pdf_navigation_tag(s,6);
  CHECK(!strcmp(tag->mapped_role,"Other") && !strcmp(tag->language,"en-US") && !tag->replacement_text);
  exr_pdf_navigation_snapshot_free(s);
}
static int cancel_tag_walk(void *context) { return ++*(unsigned *)context>=8; }
static void tag_limits(void) {
  exr_pdf_navigation_snapshot *s=NULL;
  tag_begin();
  sample_object(5,"<< /RoleMap 6 0 R /K << /S /R0 >> >>");
  sample_offsets[6]=sample_length;
  sample_print("6 0 obj\n<< ");
  for(unsigned i=0;i<65;i++) sample_print("/R%u /R%u ",i,i+1);
  sample_print(">>\nendobj\n");
  sample_end();
  CHECK(exr_pdf_navigation_snapshot_read(sample_pdf,sample_length,&s,&error)==EXR_LIMIT && !s);
  for(int large=0;large<=1;large++) {
    tag_begin();
    sample_object(5,"<< /RoleMap << /MyHeading /H1 >> /K << /S /P /Lang (de) /K 6 0 R >> >>");
    sample_offsets[6]=sample_length;
    sample_print("6 0 obj\n[");
    for(unsigned i=0;i<128;i++) sample_print("<< /S /MyHeading /ActualText 7 0 R >> ");
    sample_print("]\nendobj\n");
    sample_offsets[7]=sample_length;
    sample_print("7 0 obj\n(%0*d)\nendobj\n",large ? 65536 : 1,1);
    sample_end();
    if(large) {
      CHECK(exr_pdf_navigation_snapshot_read(sample_pdf,sample_length,&s,&error)==EXR_LIMIT && !s);
    } else {
      exr_fixed_document *doc=NULL;
      unsigned calls=0;
      exr_control control={.cancelled=cancel_tag_walk,.context=&calls};
      CHECK(!exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error));
      CHECK(exr_pdf_document_navigation_snapshot(doc,&control,&s,&error)==EXR_CANCELLED && !s);
      CHECK(!exr_pdf_document_navigation_snapshot(doc,NULL,&s,&error));
      exr_fixed_free(doc);
      const exr_pdf_tag_info *tag=exr_pdf_navigation_tag(s,129);
      CHECK(tag && !strcmp(tag->language,"de") && !strcmp(tag->actual_text,"1") && !strcmp(tag->mapped_role,"H1"));
      exr_pdf_navigation_snapshot_free(s); s=NULL;
    }
  }
}
int main(int argc,char **argv) {
  tag_semantics(); tag_limits();
  labels(); marks(); mark_scopes(); reference_budget();
  navigation_snapshots(); destination_limits();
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
