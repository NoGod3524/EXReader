/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static exr_error err;
#define CHECK(x) do { if(!(x)) { fprintf(stderr,"line %d: %s (%d, %s)\n",__LINE__,#x,err.code,err.message); exit(1); } } while(0)
static void words(void) {
  const exr_text_region regions[]={
    {0,2,{0,0,8,0,10,10,2,10},0}, /* fi */
    {2,3,{8,0,14,0,16,10,10,10},0},
    {3,4,{14,0,16,0,18,10,16,10},0},
    {4,5,{43,0,49,0,51,10,45,10},0},
    {5,6,{37,0,43,0,45,10,39,10},0},
    {6,9,{50,10,50,0,60,0,60,10},EXR_REGION_VERTICAL},
    {9,12,{50,0,50,-10,60,-10,60,0},EXR_REGION_VERTICAL}
  };
  exr_fixed_text *text=NULL;
  exr_text_region *out=NULL;
  size_t n=0;
  CHECK(!exr_fixed_text_create("fix yx\xe4\xb8\xad\xe6\x96\x87",12,regions,7,NULL,&text,&err));
  CHECK(!exr_fixed_text_words(text,&out,&n,&err) && n==3);
  exr_fixed_text_free(text);
  CHECK(out[0].start==0 && out[0].end==3 && out[0].quad[4]==16 && out[0].quad[6]==2);
  CHECK(out[1].start==4 && out[1].end==6 && out[1].quad[0]==37 && out[1].quad[2]==49);
  CHECK(out[2].start==6 && out[2].end==12 && out[2].quad[3]==-10);
  exr_free(out);
  CHECK(exr_fixed_text_words(NULL,&out,&n,&err)==EXR_ARGUMENT && !out && !n);
}
int main(int argc,char **argv) {
  unsigned char data[8192];
  FILE *file;
  size_t size,pixels=0,tiles=0;
  exr_fixed_document *doc=NULL;
  exr_bitmap tile={0};
  CHECK(argc==2 && (file=fopen(argv[1],"rb"))!=NULL);
  size=fread(data,1,sizeof(data)-1,file);
  CHECK(feof(file)); fclose(file); data[size]=0;
  char *crop=strstr((char *)data,"10 10 12 12");
  CHECK(crop); memcpy(crop,"00 00 06 06",11);
  CHECK(!exr_fixed_open_memory(EXR_PDF,data,size,NULL,&doc,&err));
  for(unsigned page=0;page<4;page++) for(unsigned scale=2;scale<=8;scale*=2) {
    exr_bitmap full={0};
    CHECK(!exr_fixed_render(doc,page,scale,NULL,&full,&err));
    for(unsigned y=0;y<full.height;y+=7) for(unsigned x=0;x<full.width;x+=11) {
      unsigned w=full.width-x<11 ? full.width-x : 11,h=full.height-y<7 ? full.height-y : 7;
      CHECK(!exr_fixed_render_tile(doc,page,scale,x,y,w,h,NULL,&tile,&err));
      CHECK(tile.width==w && tile.height==h);
      for(unsigned row=0;row<h;row++)
        CHECK(!memcmp(tile.pixels+row*tile.stride,full.pixels+(row+y)*full.stride+x*4,w*4));
      exr_bitmap_free(&tile); tiles++; pixels+=w*h;
    }
    exr_bitmap_free(&full);
  }
  CHECK(exr_fixed_render(doc,0,4096,NULL,&tile,&err)==EXR_LIMIT && !tile.pixels);
  CHECK(!exr_fixed_render_tile(doc,0,4096,100,100,11,7,NULL,&tile,&err));
  exr_bitmap_free(&tile);
  CHECK(exr_fixed_render_tile(doc,0,1,UINT32_MAX,1,8,8,NULL,&tile,&err)==EXR_ARGUMENT && !tile.pixels);
  CHECK(exr_fixed_render_tile(doc,0,1,0,0,UINT32_MAX,4,NULL,&tile,&err)==EXR_ARGUMENT && !tile.pixels);
  CHECK(exr_fixed_render_tile(doc,0,NAN,0,0,1,1,NULL,&tile,&err)==EXR_ARGUMENT && !tile.pixels);
  CHECK(exr_fixed_render_tile(doc,0,INFINITY,0,0,1,1,NULL,&tile,&err)==EXR_ARGUMENT && !tile.pixels);
  CHECK(exr_fixed_render_tile(doc,0,1,0,0,1,0,NULL,&tile,&err)==EXR_ARGUMENT && !tile.pixels);
  exr_fixed_free(doc); words();
  printf("%zu tiles, %zu RGBA pixels compared\n",tiles,pixels);
  return 0;
}
