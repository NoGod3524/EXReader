/* SPDX-License-Identifier: MIT. Minimal in-memory PDF writer for unit tests. */
#ifndef TEST_PDF_SAMPLE_H
#define TEST_PDF_SAMPLE_H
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
#endif
