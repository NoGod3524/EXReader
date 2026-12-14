/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static exr_error error;
#define CHECK(x) do { if(!(x)) { fprintf(stderr,"line %d: %s (%s)\n",__LINE__,#x,error.message); exit(1); } } while(0)
#include "pdf_reader_fixture.h"

static void begin(const char *catalog,const char *annots) {
  sample_begin();
  sample_offsets[1]=sample_length;
  sample_print("1 0 obj\n<< /Type /Catalog /Pages 2 0 R %s >>\nendobj\n",catalog);
  sample_object(2,"<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] /MediaBox [0 0 300 200] >>");
  sample_object(3,"<< /Type /Page /Parent 2 0 R >>");
  sample_offsets[4]=sample_length;
  sample_print("4 0 obj\n<< /Type /Page /Parent 2 0 R %s >>\nendobj\n",annots);
}
static exr_pdf_ocg_item *layers(size_t expected) {
  exr_pdf_ocg_item *items=NULL; size_t count=SIZE_MAX;
  CHECK(exr_pdf_ocg_read(sample_pdf,sample_length,&items,&count,&error)==EXR_OK);
  CHECK(count==expected && !!items==!!count);
  return items;
}
static exr_pdf_signature_info *signatures(size_t expected) {
  exr_pdf_signature_info *items=NULL; size_t count=SIZE_MAX;
  CHECK(exr_pdf_signatures_read(sample_pdf,sample_length,&items,&count,&error)==EXR_OK);
  CHECK(count==expected && !!items==!!count);
  return items;
}
static void limit(int ocg) {
  size_t n=123;
  if(ocg) {
    exr_pdf_ocg_item dummy,*out=&dummy;
    CHECK(exr_pdf_ocg_read(sample_pdf,sample_length,&out,&n,&error)==EXR_LIMIT);
    CHECK(!n && !out && error.code==EXR_LIMIT);
  } else {
    exr_pdf_signature_info dummy,*out=&dummy;
    CHECK(exr_pdf_signatures_read(sample_pdf,sample_length,&out,&n,&error)==EXR_LIMIT);
    CHECK(!n && !out && error.code==EXR_LIMIT);
  }
}
static void empty(void) {
  begin("",""); sample_end();
  layers(0); signatures(0);
  sample_tagged(tagged_ops,tagged_kids);
  layers(0); signatures(0);
  begin("/OCProperties << /OCGs [] >> /AcroForm << /Fields [] >>",""); sample_end();
  layers(0); signatures(0);
  exr_pdf_ocg_item o,*a=&o;
  exr_pdf_signature_info s,*b=&s;
  size_t count=1;
  CHECK(exr_pdf_ocg_read(NULL,sample_length,&a,&count,&error)==EXR_ARGUMENT && !a && !count);
  CHECK(exr_pdf_signatures_read(NULL,sample_length,&b,&count,NULL)==EXR_ARGUMENT && !b && !count);
  count=1;
  CHECK(exr_pdf_ocg_read(sample_pdf,sample_length,NULL,&count,NULL)==EXR_ARGUMENT && !count);
  count=1;
  CHECK(exr_pdf_signatures_read(sample_pdf,sample_length,NULL,&count,&error)==EXR_ARGUMENT && !count);
  a=&o; b=&s;
  CHECK(exr_pdf_ocg_read(sample_pdf,sample_length,&a,NULL,&error)==EXR_ARGUMENT && !a);
  CHECK(exr_pdf_signatures_read(sample_pdf,sample_length,&b,NULL,NULL)==EXR_ARGUMENT && !b);
  CHECK(exr_pdf_ocg_read(sample_pdf,0,&a,&count,NULL)==EXR_ARGUMENT && !a && !count);
  CHECK(exr_pdf_signatures_read(sample_pdf,0,&b,&count,NULL)==EXR_ARGUMENT && !b && !count);
  CHECK(exr_pdf_ocg_read("not a PDF",9,&a,&count,&error)==EXR_FORMAT && !a && !count);
  CHECK(exr_pdf_signatures_read("not a PDF",9,&b,&count,&error)==EXR_FORMAT && !b && !count);
  exr_pdf_ocg_free(NULL,SIZE_MAX); exr_pdf_signatures_free(NULL,SIZE_MAX);
}

static void hierarchy(void) {
  begin("/OCProperties 5 0 R","");
  sample_object(5,"<< /OCGs 6 0 R /D 7 0 R >>");
  sample_object(6,"[10 0 R 11 0 R 12 0 R 13 0 R 14 0 R 10 0 R << /Type /OCG /Name (Direct) >>]");
  sample_object(7,"<< /BaseState /OFF /ON [10 0 R 11 0 R 12 0 R] /OFF 8 0 R /Locked [11 0 R 13 0 R] "
                  "/Order [11 0 R 9 0 R [(Other) 13 0 R] 10 0 R] >>");
  sample_object(8,"[12 0 R]");
  sample_object(9,"[(Details) 10 0 R [12 0 R]]");
  sample_object(10,"<< /Type /OCG /Name <FEFF56FE5C42> /Intent [15 0 R /View] >>");
  sample_object(11,"<< /Type /OCG /Name (Plan) /Intent /Vi#65w >>");
  sample_object(12,"<< /Type /OCG /Name 16 0 R >>");
  sample_object(13,"<< /Type /OCG /Name (Caf\\351) /Intent [] >>");
  sample_object(14,"<< /Type /OCG >>");
  sample_object(15,"/Design");
  sample_object(16,"<EFBBBF4D61726B73>");
  sample_end();
  exr_pdf_ocg_item *a=layers(6);
  memset(sample_pdf,0,sample_length); /* Owned independently of the input. */
  CHECK(a[0].object_number==11 && a[0].parent==SIZE_MAX && a[0].visible && a[0].locked);
  CHECK(!strcmp(a[0].name,"Plan") && !strcmp(a[0].intent,"View"));
  CHECK(a[1].object_number==10 && !a[1].parent && a[1].visible && !a[1].locked);
  CHECK(!strcmp(a[1].name,"\xe5\x9b\xbe\xe5\xb1\x82") && !strcmp(a[1].intent,"Design"));
  CHECK(a[2].object_number==12 && a[2].parent==1 && !a[2].visible && !a[2].locked);
  CHECK(!strcmp(a[2].name,"Marks") && !a[2].intent);
  CHECK(a[3].object_number==13 && a[3].parent==SIZE_MAX && !a[3].visible && a[3].locked);
  CHECK(!strcmp(a[3].name,"Caf\xc3\xa9") && !a[3].intent);
  CHECK(a[4].object_number==14 && a[4].parent==SIZE_MAX && !a[4].visible && !a[4].name && !a[4].intent);
  CHECK(!a[5].object_number && a[5].parent==SIZE_MAX && !strcmp(a[5].name,"Direct"));
  exr_pdf_ocg_free(a,6);
  const char *configs[]={"","/D << /BaseState /ON /OFF [6 0 R] >>","/D << /BaseState /Unchanged >>"};
  for(unsigned i=0;i<3;i++) {
    char props[160];
    snprintf(props,sizeof(props),"/OCProperties << /OCGs [7 0 R 6 0 R] %s >>",configs[i]);
    begin(props,"");
    sample_object(6,"<< /Type /OCG /Name (First) >>");
    sample_object(7,"<< /Type /OCG /Name (Last) >>");
    sample_end();
    a=layers(2);
    CHECK(a[0].object_number==7 && a[1].object_number==6 && a[0].visible && a[1].visible==(i!=1));
    CHECK(!a[0].locked && !a[1].locked && !a[0].intent && a[1].parent==SIZE_MAX);
    exr_pdf_ocg_free(a,2);
  }
}
static void cycles_and_depth(void) {
  const char *oc="/OCProperties << /OCGs [5 0 R] /D << /Order 6 0 R >> >>";
  const char *form="/AcroForm << /Fields [6 0 R] >>";
  const char *cycles[]={"[5 0 R 6 0 R]","[7 0 R]","[5 0 R [5 0 R]]","6 0 R"};
  for(size_t i=0;i<sizeof(cycles)/sizeof(*cycles);i++) {
    begin(oc,"");
    sample_object(5,"<< /Type /OCG /Name (Layer) >>");
    sample_object(6,cycles[i]); sample_object(7,"[(Cycle) 6 0 R]");
    sample_end(); limit(1);
  }
  begin(form,"");
  sample_object(6,"<< /FT /Sig /Kids [8 0 R 7 0 R] >>");
  sample_object(7,"<< /Kids [6 0 R] >>");
  sample_object(8,"<< /T (Before cycle) /V << /Name (Signer) >> >>");
  sample_end(); limit(0);
  for(unsigned n=64;n<=65;n++) {
    begin(oc,"");
    sample_object(5,"<< /Type /OCG >>");
    for(unsigned i=6;i<n+6;i++) {
      char child[32]; snprintf(child,sizeof(child),"[%u 0 R]",i==n+5 ? 5 : i+1);
      sample_object(i,child);
    }
    sample_end();
    if(n==64) exr_pdf_ocg_free(layers(1),1);
    else limit(1);
    /* Overlapping pairs in a two-level /Order can form a much longer
       chain once references are folded into one item per OCG. */
    begin("/OCProperties << /OCGs 5 0 R /D << /Order 71 0 R >> >>","");
    sample_offsets[5]=sample_length; sample_print("5 0 obj\n[");
    for(unsigned i=6;i<n+6;i++) sample_print("%u 0 R ",i);
    sample_print("]\nendobj\n");
    for(unsigned i=6;i<n+6;i++) sample_object(i,"<< /Type /OCG >>");
    sample_offsets[71]=sample_length; sample_print("71 0 obj\n[");
    for(unsigned i=6;i<n+5;i++) sample_print("%u 0 R [%u 0 R] ",i,i+1);
    sample_print("]\nendobj\n"); sample_end();
    if(n==64) {
      exr_pdf_ocg_item *a=layers(n);
      CHECK(a[0].parent==SIZE_MAX && a[n-1].parent==n-2);
      exr_pdf_ocg_free(a,n);
    } else limit(1);
    begin(form,"");
    for(unsigned i=6;i<n+5;i++) {
      char child[80];
      snprintf(child,sizeof(child),"<< %s /Kids [%u 0 R] >>",i==6 ? "/FT /Sig /T (Root)" : "",i+1);
      sample_object(i,child);
    }
    sample_object(n+5,"<< /T (Leaf) >>"); sample_end();
    if(n==64) {
      exr_pdf_signature_info *a=signatures(1);
      CHECK(!strcmp(a->field_name,"Root.Leaf"));
      exr_pdf_signatures_free(a,1);
    } else limit(0);
  }
}
static void budgets(void) {
  begin("/OCProperties << /OCGs [] /D << /Order 5 0 R >> >>","");
  sample_offsets[5]=sample_length; sample_print("5 0 obj\n[");
  for(unsigned j=0;j<4097;j++) sample_print("[(label)] ");
  sample_print("]\nendobj\n"); sample_end(); limit(1);
  for(unsigned ocg=0;ocg<=1;ocg++) {
    const char *catalog=ocg ? "/OCProperties << /OCGs 5 0 R >>" : "/AcroForm << /Fields 5 0 R >>";
    for(unsigned n=4096;n<=4097;n++) {
      begin(catalog,"");
      sample_offsets[5]=sample_length; sample_print("5 0 obj\n[");
      for(unsigned j=0;j<n;j++) sample_print("<< %s >> ",ocg ? "/Type /OCG" : "/FT /Sig");
      sample_print("]\nendobj\n"); sample_end();
      if(n>4096) limit(ocg);
      else if(ocg) exr_pdf_ocg_free(layers(n),n);
      else exr_pdf_signatures_free(signatures(n),n);
    }
    /* 128 strings of 65535 bytes plus terminators are exactly 8 MiB.
       Reusing a single indirect string still charges each owned copy. */
    for(unsigned n=128;n<=129;n++) {
      begin(catalog,"");
      sample_offsets[5]=sample_length; sample_print("5 0 obj\n[");
      for(unsigned j=0;j<n;j++) sample_print("<< %s 6 0 R >> ",ocg ? "/Type /OCG /Name" : "/FT /Sig /T");
      sample_print("]\nendobj\n");
      sample_offsets[6]=sample_length; sample_print("6 0 obj\n(%065535d)\nendobj\n",0);
      sample_end();
      if(n>128) limit(ocg);
      else if(ocg) exr_pdf_ocg_free(layers(n),n);
      else exr_pdf_signatures_free(signatures(n),n);
    }
  }
}

static void widgets(void) {
  begin("/AcroForm 5 0 R","/Annots 15 0 R");
  sample_object(5,"<< /Fields [6 0 R 10 0 R 11 0 R 12 0 R 13 0 R 14 0 R] >>");
  sample_object(6,"<< /FT /Sig /T (Office) /Kids [7 0 R 8 0 R 9 0 R] >>");
  sample_object(7,"<< /Parent 6 0 R /T (Pending) /Subtype /Widget /P 3 0 R /Rect [-1.25 4 23.5 8] >>");
  sample_object(8,"<< /Parent 6 0 R /T (Empty) /V null >>");
  sample_object(9,"<< /Parent 6 0 R /FT /Tx /T (Text) /V (skip) >>");
  sample_object(10,"<< /FT /Sig /T (Hidden) /Subtype /Widget /F 2 /Rect [1 2 3 4] >>");
  sample_object(11,"<< /FT /Sig /T (Zero) /Subtype /Widget /Rect [0 0 0 0] /P 3 0 R >>");
  sample_object(12,"<< /FT /Sig /T (Orphan) /Subtype /Widget /Rect [1 2 3 4] >>");
  sample_object(13,"<< /FT /Sig /T (Blank) /V << /Type /Sig >> >>");
  sample_object(14,"<< /FT /Sig /V << /Contents <0001> /ByteRange [0 10 30 5] >> /Kids [16 0 R] >>");
  sample_object(15,"[10 0 R 16 0 R]");
  sample_object(16,"<< /Parent 14 0 R /Subtype /Widget /T (Child) /Rect [4 5 6 7] >>");
  sample_end();
  exr_pdf_signature_info *a=signatures(7);
  CHECK(!strcmp(a[0].field_name,"Office.Pending") && a[0].page==0 && !a[0].has_value);
  CHECK(a[0].bounds[0]==-1.25 && a[0].bounds[1]==4 && a[0].bounds[2]==23.5 && a[0].bounds[3]==8);
  CHECK(!a[0].contents_size && !a[0].covers_document && !a[0].filter && !a[0].signing_time);
  CHECK(!strcmp(a[1].field_name,"Office.Empty") && a[1].page==SIZE_MAX && !a[1].has_value);
  for(unsigned i=0;i<4;i++) CHECK(!a[1].bounds[i] && !a[1].byte_range[i]);
  CHECK(a[2].page==SIZE_MAX && a[2].bounds[3]==4);
  CHECK(a[3].page==SIZE_MAX && a[4].page==SIZE_MAX && a[4].bounds[0]==1);
  CHECK(a[5].has_value && !a[5].covers_document && !a[5].contents_size && !a[5].byte_range[1]);
  CHECK(a[6].page==1 && !strcmp(a[6].field_name,"Child") && a[6].has_value && a[6].contents_size==2);
  CHECK(!a[6].covers_document && a[6].byte_range[2]==30);
  exr_pdf_signatures_free(a,7);
}

/* Patch only fixed-width integers, leaving every object and xref in place. */
static size_t range_pos,gap_start,gap_end,decoy,previous_xref;
static void range_text(const char *value) {
  size_t n=strlen(value);
  CHECK(n<=43 && sample_pdf[range_pos+43]==']');
  memset(sample_pdf+range_pos,' ',43);
  memcpy(sample_pdf+range_pos,value,n);
}
static void range(size_t off1,size_t len1,size_t off2,size_t len2) {
  char buf[80];
  snprintf(buf,sizeof(buf),"%010zu %010zu %010zu %010zu",off1,len1,off2,len2);
  range_text(buf);
}
static void signed_pdf(const char *token) {
  begin("/AcroForm 5 0 R","/Annots [10 0 R 11 0 R]");
  sample_object(5,"<< /Fields [<< /FT /Tx /T (Notes) >> 6 0 R] >>");
  sample_object(6,"<< /T (Team) /FT /Sig /Kids [7 0 R 8 0 R] >>");
  sample_object(7,"<< /Parent 6 0 R /T (Unsigned) >>");
  sample_object(8,"<< /Parent 6 0 R /T <FEFF7B7E540D> /V 9 0 R /Kids [10 0 R 11 0 R] >>");
  sample_offsets[9]=sample_length;
  sample_print("9 0 obj\n<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached "
               "/Name <FEFF674E> /Reason 12 0 R /Location (New York) /M (D:20261212123000-05'00') "
               "/ByteRange [");
  range_pos=sample_length;
  sample_print("%43s] /Contents ","");
  decoy=sample_length;
  sample_print("%s /Cont#65nts %% comment before value\n",token);
  gap_start=sample_length;
  sample_print("%s",token);
  gap_end=sample_length;
  sample_print(" >>\nendobj\n");
  sample_object(10,"<< /Parent 8 0 R /Subtype /Widget /F 32 /Rect [1 2 3 4] >>");
  sample_object(11,"<< /Parent 8 0 R /Subtype /Widget /Rect [20 10 98.25 13 0 R] >>");
  sample_object(12,"(Review\\040complete)");
  sample_object(13,"40");
  previous_xref=sample_length;
  sample_end();
  range(0,gap_start,gap_end,sample_length-gap_end);
}
static void covered(const char *token,size_t bytes) {
  signed_pdf(token);
  size_t length=sample_length;
  exr_pdf_signature_info *a=signatures(2);
  exr_pdf_signature_check result,zero={0};
  CHECK(exr_pdf_signature_verify(sample_pdf,sample_length,0,&result,NULL)==EXR_OK);
  CHECK(result.state==EXR_PDF_SIG_UNSIGNED && !result.has_certificate);
  CHECK(exr_pdf_signature_verify(sample_pdf,sample_length,0,NULL,NULL)==EXR_ARGUMENT);
  memset(&result,0xff,sizeof(result));
  CHECK(exr_pdf_signature_verify(sample_pdf,sample_length,2,&result,NULL)==EXR_ARGUMENT);
  CHECK(!memcmp(&result,&zero,sizeof(result)));
  CHECK(exr_pdf_signature_verify(NULL,0,0,&result,NULL)!=EXR_OK);
  CHECK(!a[0].has_value && !strcmp(a[0].field_name,"Team.Unsigned"));
  CHECK(a[1].has_value && a[1].covers_document && a[1].contents_size==bytes);
  CHECK(!a[1].byte_range[0] && a[1].byte_range[1]==gap_start && a[1].byte_range[2]==gap_end);
  CHECK(a[1].byte_range[3]==length-gap_end && !memcmp(sample_pdf+gap_start,token,strlen(token)));
  CHECK(a[1].page==1 && a[1].bounds[0]==20 && a[1].bounds[1]==10 && a[1].bounds[2]==98.25 && a[1].bounds[3]==40);
  /* Append a real xref revision which retains the original signature. */
  size_t offset=sample_length;
  sample_object(14,"<< /Producer (Revision two) >>");
  size_t xref=sample_length;
  sample_print("xref\n14 1\n%010zu 00000 n \ntrailer\n<< /Size 15 /Root 1 0 R /Prev %zu /Info 14 0 R >>\n"
               "startxref\n%zu\n%%%%EOF\n",offset,previous_xref,xref);
  exr_pdf_signature_info *b=signatures(2);
  CHECK(b[1].has_value && !b[1].covers_document && b[1].contents_size==bytes);
  CHECK(b[1].byte_range[3]==length-gap_end);
  exr_pdf_signatures_free(b,2);
  memset(sample_pdf,0,sample_length);
  CHECK(!strcmp(a[1].field_name,"Team.\xe7\xad\xbe\xe5\x90\x8d"));
  CHECK(!strcmp(a[1].filter,"Adobe.PPKLite") && !strcmp(a[1].sub_filter,"adbe.pkcs7.detached"));
  CHECK(!strcmp(a[1].signer_name,"\xe6\x9d\x8e") && !strcmp(a[1].reason,"Review complete"));
  CHECK(!strcmp(a[1].location,"New York") && !strcmp(a[1].signing_time,"D:20261212123000-05'00'"));
  exr_pdf_signatures_free(a,2);
}
static void view_state(void) {
  begin("/OCProperties << /OCGs [5 0 R 6 0 R 7 0 R 8 0 R] /D << /BaseState /OFF "
        "/ON [5 0 R 8 0 R] /Locked [8 0 R] /RBGroups [9 0 R [7 0 R 8 0 R]] >> >>",
        "/Annots [10 0 R 11 0 R]");
  for(unsigned i=5;i<=8;i++) sample_object(i,"<< /Type /OCG /Name (Map) >>");
  sample_object(9,"[5 0 R 6 0 R 7 0 R]");
  sample_object(10,"<< /Subtype /Link /Rect [0 0 16 16] /NM (A) /OC 5 0 R >>");
  sample_object(11,"<< /Subtype /Link /Rect [16 0 32 16] /NM (B) /OC 12 0 R >>");
  sample_object(12,"<< /Type /OCMD /VE [/And 6 0 R [/Not 5 0 R]] /P /AllOn /OCGs 5 0 R >>");
  sample_end();
  exr_fixed_document *doc=NULL;
  CHECK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&error)==EXR_OK);
  int current=-1;
  size_t n=0;
  exr_page_annotation *a=NULL;
  CHECK(exr_pdf_get_layer_visibility(doc,5,NULL,NULL)==EXR_ARGUMENT);
  CHECK(exr_pdf_get_layer_visibility(doc,90,&current,NULL)==EXR_ARGUMENT && !current);
  CHECK(exr_pdf_get_layer_visibility(doc,5,&current,&error)==EXR_OK && current);
  CHECK(exr_fixed_load_annotations(doc,1,NULL,&a,&n,&error)==EXR_OK && n==1 && !strcmp(a[0].id,"A"));
  CHECK(exr_pdf_set_layer_visibility(doc,6,1,&error)==EXR_OK);
  CHECK(!strcmp(a[0].id,"A"));exr_page_annotations_free(a,n);
  CHECK(exr_pdf_get_layer_visibility(doc,5,&current,&error)==EXR_OK && !current);
  CHECK(exr_fixed_load_annotations(doc,1,NULL,&a,&n,&error)==EXR_OK && n==1 && !strcmp(a[0].id,"B"));
  exr_page_annotations_free(a,n);
  CHECK(exr_pdf_set_layer_visibility(doc,7,1,NULL)==EXR_ARGUMENT);
  CHECK(exr_pdf_get_layer_visibility(doc,6,&current,&error)==EXR_OK && current);
  CHECK(exr_pdf_get_layer_visibility(doc,7,&current,&error)==EXR_OK && !current);
  CHECK(exr_pdf_get_layer_visibility(doc,8,&current,&error)==EXR_OK && current);
  CHECK(exr_pdf_set_layer_visibility(doc,6,0,&error)==EXR_OK);
  CHECK(exr_fixed_load_annotations(doc,1,NULL,&a,&n,&error)==EXR_OK && !n && !a);
  CHECK(exr_pdf_set_layer_visibility(doc,5,-1,&error)==EXR_OK);
  CHECK(exr_pdf_get_layer_visibility(doc,5,&current,&error)==EXR_OK && current);
  exr_fixed_free(doc);
}
static void uncovered(void) {
  exr_pdf_signature_info *a=signatures(2);
  CHECK(a[1].has_value && !a[1].covers_document);
  exr_pdf_signature_check check;
  CHECK(exr_pdf_signature_verify(sample_pdf,sample_length,1,&check,&error)==EXR_OK);
  CHECK(check.state==EXR_PDF_SIG_BAD_COVERAGE && !check.has_certificate);
  exr_pdf_signatures_free(a,2);
}
static void indirect_values(void) {
  /* An inline /V inherited by a merged field/annotation. The range, its
     first integer and the binary string are all indirect values. */
  begin("/AcroForm << /Fields [<< /FT /Sig /T (Main) /V << /Filter /Adobe.PPKLite "
        "/SubFilter /ETSI.CAdES.detached /Contents 7 0 R /ByteRange 5 0 R >> /Kids 6 0 R >>] >>","");
  sample_offsets[5]=sample_length;
  sample_print("5 0 obj\n[8 0 R ");
  size_t pos=sample_length;
  sample_print("%32s]\nendobj\n","");
  sample_object(6,"[<< /T (Approval) /Subtype /Widget /P 3 0 R /Rect [3 4 5 6] >> "
                  "<< /T (Copy) >> << /T (Other) /V << /Contents (other) /ByteRange 5 0 R >> >>]");
  sample_offsets[7]=sample_length;
  sample_print("7 0 obj\n");
  size_t start=sample_length;
  sample_print("(ab(cd)ef)");
  size_t end=sample_length;
  sample_print("\nendobj\n");
  sample_object(8,"0");
  sample_end();
  for(int inner=0;inner<2;inner++) {
    char buf[48];
    size_t a=inner ? start+3 : start,b=inner ? end-3 : end;
    CHECK(snprintf(buf,sizeof(buf),"%010zu %010zu %010zu",a,b,sample_length-b)==32);
    memcpy(sample_pdf+pos,buf,32);
    exr_pdf_signature_info *out=NULL; size_t count=0;
    CHECK(exr_pdf_signatures_read(sample_pdf,sample_length,&out,&count,NULL)==EXR_OK);
    CHECK(count==3 && out && out->has_value && out->covers_document==!inner);
    CHECK(!strcmp(out->field_name,"Main.Approval") && !strcmp(out->sub_filter,"ETSI.CAdES.detached"));
    CHECK(!out->page && out->contents_size==8 && out->byte_range[1]==a && out->byte_range[2]==b);
    CHECK(!strcmp(out[1].field_name,"Main.Copy") && out[1].covers_document==!inner && out[1].page==SIZE_MAX);
    CHECK(!strcmp(out[2].field_name,"Main.Other") && !out[2].covers_document && out[2].contents_size==5);
    exr_pdf_signatures_free(out,count);
  }
}
static void ranges(void) {
  covered("<41 00 FF F>",4);
  covered("(A\\(\\)\\101\\\r\n(x))",7);
  signed_pdf("<00aa>");
  size_t end=gap_end,n=sample_length-end;
  range(1,gap_start-1,end,n); uncovered();
  range(0,end+1,end,n); uncovered();
  range(0,end,end,n); uncovered();
  range(0,gap_start,end,n+1); uncovered();
  range(0,gap_start,end,n-1); uncovered();
  range(0,gap_start,sample_length+1,0); uncovered();
  range(0,gap_start-1,end,n); uncovered();
  range(0,gap_start,end+1,n-1); uncovered();
  range(0,decoy,end,n); uncovered();
  /* The other token has identical bytes, even the same dictionary key. */
  range(0,decoy,decoy+6,sample_length-decoy-6); uncovered();
  range_text("0 1 9223372036854775807 99");
  exr_pdf_signature_info *a=signatures(2);
  CHECK(a[1].byte_range[2]==INT64_MAX && !a[1].covers_document);
  exr_pdf_signatures_free(a,2);
  const char *bad[]={"0 -1 55 56","0 1.5 2 3","0 1 2","0 1 2 3 4","/X 1 2 3",""};
  for(size_t i=0;i<sizeof(bad)/sizeof(*bad);i++) {
    range_text(bad[i]);
    a=signatures(2);
    CHECK(a[1].has_value && !a[1].covers_document);
    for(unsigned k=0;k<4;k++) CHECK(!a[1].byte_range[k]);
    exr_pdf_signatures_free(a,2);
  }
  signed_pdf("<>"); uncovered();
}

/* The generated public vectors are ASCII PDFs. Running the same native
   verifier as a subprocess also covers instrumented and static builds. */
static void verify_fixture(size_t index) {
  exr_pdf_signature_check check;
  sample_length=fread(sample_pdf,1,sizeof(sample_pdf),stdin);
  CHECK(sample_length && sample_length<sizeof(sample_pdf) && !ferror(stdin));
  CHECK(exr_pdf_signature_verify(sample_pdf,sample_length,index,&check,&error)==EXR_OK);
  printf("%d %u %u %d %d ",(int)check.state,check.digest_bits,check.rsa_bits,check.has_certificate,check.pss);
  for(size_t i=0;i<sizeof(check.certificate_sha256);i++) printf("%02x",(unsigned)check.certificate_sha256[i]);
  putchar('\n');
}
static size_t decode(const char *in,unsigned char *out,size_t capacity) {
  size_t n=strlen(in);
  CHECK(n%2==0 && n/2<=capacity);
  for(size_t i=0;i<n/2;i++) {
    unsigned byte;
    CHECK(sscanf(in+2*i,"%2x",&byte)==1);
    out[i]=(unsigned char)byte;
  }
  return n/2;
}
static void report_fixture(const char *anchors,const char *lists,const char *utc) {
  unsigned char roots[4096],crls[4096];
  exr_pdf_trust_options policy={.struct_size=sizeof(policy),.anchors=roots,.crls=crls};
  exr_pdf_signature_report report,zero={0};
  policy.anchors_size=decode(anchors,roots,sizeof(roots));
  policy.crls_size=decode(lists,crls,sizeof(crls));
  CHECK(strlen(utc)<sizeof(policy.time_utc));
  memcpy(policy.time_utc,utc,strlen(utc));
  sample_length=fread(sample_pdf,1,sizeof(sample_pdf),stdin);
  CHECK(sample_length && sample_length<sizeof(sample_pdf) && !ferror(stdin));
  exr_status rc=exr_pdf_signature_verify_ex(sample_pdf,sample_length,0,*utc ? &policy : NULL,&report,&error);
  if(rc!=EXR_OK) {
    CHECK(rc==EXR_ARGUMENT && !memcmp(&report,&zero,sizeof(zero)));
    puts("argument");return;
  }
  printf("%d %u %u %u %d %u %d %s\n",(int)report.integrity.state,report.integrity.digest_bits,
         report.ec_bits,report.imprint_bits,(int)report.chain,report.chain_length,(int)report.revocation,
         *report.timestamp_utc ? report.timestamp_utc : "-");
}
int main(int argc,char **argv) {
  if(argc==5 && !strcmp(argv[1],"--report")) {
    report_fixture(argv[2],argv[3],argv[4]);return 0;
  }
  if(argc==3 && !strcmp(argv[1],"--verify")) {
    verify_fixture((size_t)strtoul(argv[2],NULL,10));return 0;
  }
  CHECK(argc==1);
  empty(); hierarchy(); cycles_and_depth(); budgets(); view_state();
  widgets(); ranges(); indirect_values();
  puts("PDF layer hierarchy, signature fields and structural ByteRange checks passed.");
  return 0;
}
