/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static exr_error error;
#define CHECK(x) do { if(!(x)) { fprintf(stderr,"line %d: %s (%s)\n",__LINE__,#x,error.message); exit(1); } } while(0)
int main(int argc,char **argv) {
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
