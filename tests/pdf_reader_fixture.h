/* SPDX-License-Identifier: MIT. Generated, uncompressed PDFs for reader tests. */
#ifndef TEST_PDF_READER_FIXTURE_H
#define TEST_PDF_READER_FIXTURE_H
#include <stdarg.h>
#include <stdio.h>
#include <string.h>

static char sample_pdf[524288];
static size_t sample_length,sample_offsets[128];
static void sample_print(const char *format,...) {
  va_list args;
  va_start(args,format);
  int n=vsnprintf(sample_pdf+sample_length,sizeof(sample_pdf)-sample_length,format,args);
  va_end(args);
  CHECK(n>=0 && (size_t)n<sizeof(sample_pdf)-sample_length);
  sample_length+=(size_t)n;
}
static void sample_begin(void) {
  sample_length=0;
  memset(sample_offsets,0,sizeof(sample_offsets));
  sample_print("%%PDF-1.7\n");
}
static void sample_object(unsigned id,const char *value) {
  CHECK(id && id<128 && !sample_offsets[id]);
  sample_offsets[id]=sample_length;
  sample_print("%u 0 obj\n%s\nendobj\n",id,value);
}
static void sample_stream(unsigned id,const char *dict,const char *ops) {
  CHECK(id && id<128 && !sample_offsets[id]);
  sample_offsets[id]=sample_length;
  sample_print("%u 0 obj\n<< %s /Length %zu >>\nstream\n%s\nendstream\nendobj\n",id,dict,strlen(ops),ops);
}
static void sample_end(void) {
  size_t size=128,xref=sample_length;
  while(size && !sample_offsets[size-1]) size--;
  sample_print("xref\n0 %zu\n0000000000 65535 f \n",size);
  for(size_t i=1;i<size;i++) {
    if(sample_offsets[i]) sample_print("%010zu 00000 n \n",sample_offsets[i]);
    else sample_print("0000000000 00000 f \n");
  }
  sample_print("trailer\n<< /Size %zu /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",size,xref);
}
static const char tagged_ops[]=
  "BT /F 12 Tf 10 160 Td (X) Tj /P <</MCID 0>> BDC (\\351) Tj /Span BMC (b) Tj EMC "
  "/Span /Property BDC [(c) 0 (c)] TJ EMC (d) Tj ET /Fm Do EMC "
  "BT /F 12 Tf 10 130 Td (q) Tj /P <</MCID 5>> BDC (r) Tj EMC "
  "/P <</MCID 3>> BDC EMC /P <</MCID 5>> BDC (s) Tj EMC ET";
static const char tagged_kids[]=
  "[0 16 0 R << /Type /MCR /Pg 4 0 R /MCID 7 >> << /Type /OBJR /Obj 17 0 R >> "
  "<< /Type /MCR /MCID 0 /Stm 11 0 R >> 5]";
static void sample_tagged(const char *ops,const char *kids) {
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 8 0 R /PageLabels 13 0 R "
                  "/Outlines 6 0 R /AcroForm << /Fields [17 0 R 18 0 R] >> >>");
  sample_object(2,"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 280 200] "
                  "/Resources << /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica "
                  "/Encoding /WinAnsiEncoding >> >> /Properties << /Property 10 0 R >> /XObject << /Fm 11 0 R >> >> >>");
  sample_object(3,"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Annots [17 0 R 18 0 R] >>");
  sample_object(4,"<< /Type /Page /Parent 2 0 R /Contents 12 0 R >>");
  sample_stream(5,"",ops);
  sample_object(6,"<< /Type /Outlines /First 7 0 R /Last 7 0 R /Count 1 >>");
  sample_object(7,"<< /Title (Index) /Parent 6 0 R /Dest [3 0 R /Fit] >>");
  sample_object(8,"<< /Type /StructTreeRoot /K [9 0 R] >>");
  sample_offsets[9]=sample_length;
  sample_print("9 0 obj\n<< /Type /StructElem /P 8 0 R /S /P /Pg 3 0 R /K %s >>\nendobj\n",kids);
  sample_object(10,"<< /MCID 19 0 R >>");
  sample_stream(11,"/Type /XObject /Subtype /Form /BBox [0 0 40 40]",
    "EMC /Span << /MCID 0 >> BDC BT /F 10 Tf 5 5 Td (z) Tj ET EMC");
  sample_stream(12,"","/P /Property BDC BT /F 10 Tf (page two) Tj ET EMC");
  sample_object(13,"<< /Kids [14 0 R 15 0 R] >>");
  sample_object(14,"<< /Limits [0 0] /Nums [0 << /S /r >>] >>");
  sample_object(15,"<< /Limits [1 1] /Nums [1 << /P (A-) /S /D >>] >>");
  sample_object(16,"<< /Type /StructElem /S /Span /P 9 0 R /K [19 0 R] >>");
  sample_object(17,"<< /Type /Annot /Subtype /Widget /Rect [10 10 50 70] /FT /Tx /Ff 4096 /T (notes) >>");
  sample_object(18,"<< /Type /Annot /Subtype /Widget /Rect [80 10 200 30] /FT /Ch /Ff 393216 "
                   "/T (city) /Opt [[(A) (Alpha)] (B)] /V (A) /I [0] >>");
  sample_object(19,"7");
  sample_end();
}
#endif
