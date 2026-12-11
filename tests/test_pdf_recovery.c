/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static exr_error err;
#define CHECK(x) do { if (!(x)) { fprintf(stderr,"line %d: %s (%d, %s)\n",__LINE__,#x,err.code,err.message); exit(1); } } while(0)

static unsigned char data[8192];
static size_t size;
static void check_open(const unsigned char *p,size_t n,int accept) {
  exr_fixed_document *doc=NULL;
  exr_status status=exr_fixed_open_memory(EXR_PDF,p,n,NULL,&doc,&err);
  if(accept) {
    size_t count=0;
    exr_bitmap bitmap={0};
    CHECK(status==EXR_OK && doc);
    CHECK(exr_fixed_pages(doc,&count) && count==7);
    CHECK(exr_fixed_render(doc,0,3,NULL,&bitmap,&err)==EXR_OK && bitmap.width==24 && bitmap.height==12);
    exr_bitmap_free(&bitmap);
  } else CHECK(status!=EXR_OK && !doc);
  exr_fixed_free(doc);
}
int main(int argc,char **argv) {
  unsigned char copy[sizeof(data)+1025];
  size_t i,end,offset;
  FILE *file;
  CHECK(argc==2 && (file=fopen(argv[1],"rb"))!=NULL);
  size=fread(data,1,sizeof(data),file);
  CHECK(size<sizeof(data) && size>16 && !ferror(file));
  fclose(file);
  /* The last fixture page intentionally has a disjoint crop. Keep the
     original byte positions while making all seven pages readable. */
  { char *crop=strstr((char *)data,"10 10 12 12"); CHECK(crop); memcpy(crop,"00 00 06 06",11); }
  check_open(data,size,1);
  end=size-6;
  CHECK(!memcmp(data+end,"%%EOF\n",6));
  CHECK(end>6 && end<size);
  for(i=0;i<5;i++) check_open(data,end+i,1);
  memcpy(copy,data,end);
  memcpy(copy+end,"BAD!!",5);
  check_open(copy,end+5,0);
  memset(copy,'x',1025);
  memcpy(copy+1025,data,size);
  check_open(copy,size+1025,0);
  check_open(copy+2,size+1023,1);
  check_open(copy+1020,size+5,1);
  for(i=1;i<end-5;i+=11) check_open(data,i,0);
  offset=end-5;
  CHECK(offset<end && !memcmp(data+offset,"1071",4));
  memcpy(copy,data,size);
  memcpy(copy+offset,"1070",4);
  check_open(copy,size,1);
  memcpy(copy+offset,"1073",4);
  check_open(copy,size,1);
  memcpy(copy+offset,"0001",4);
  check_open(copy,size,0);
  puts("Reader framing recovery and strict rejection checks passed.");
  return 0;
}
