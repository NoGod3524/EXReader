/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static exr_error err;
#define CHECK(x) do { if(!(x)) { fprintf(stderr,"line %d: %s (%d, %s)\n",__LINE__,#x,err.code,err.message); exit(1); } } while(0)
static exr_text_region box(size_t word,double x,double y,double w) {
  return (exr_text_region){2*word,2*word+1,{x,y,x+w,y,x+w,y+10,x,y+10},0};
}
static void reading_case(const exr_text_region *regions,size_t n,unsigned flags,const exr_reading_item *expected) {
  const char *source="A B C D E F G H I J K L";
  exr_fixed_text *text=NULL;
  exr_reading_item *order=NULL;
  exr_text_region *words=NULL;
  size_t count=0;
  CHECK(!exr_fixed_text_create(source,strlen(source),regions,n,NULL,&text,&err));
  CHECK(!exr_fixed_text_reading_order(text,flags,&order,&count,&err) && count==n);
  CHECK(!memcmp(exr_fixed_text_regions(text,NULL),regions,n*sizeof(*regions)));
  CHECK(!exr_fixed_text_words(text,&words,&count,&err) && count==n);
  exr_fixed_text_free(text);
  for(size_t i=0;i<n;i++) {
    CHECK(order[i].word==expected[i].word);
    CHECK(order[i].line==expected[i].line);
    CHECK(order[i].column==expected[i].column);
    CHECK(words[i].start==2*i && words[i].end==2*i+1);
  }
  exr_free(order); exr_free(words);
}
static void directions(const char *source,const unsigned char *widths,size_t n,unsigned flags,const size_t *expected) {
  exr_text_region regions[12];
  exr_fixed_text *text=NULL;
  exr_reading_item *order=NULL;
  size_t count=0,at=0;
  for(size_t i=0;i<n;i++) {
    regions[i]=box(i,10+14*(double)i,20,11);
    regions[i].start=at;regions[i].end=at+widths[i];at=regions[i].end+1;
  }
  CHECK(at==strlen(source)+1);
  CHECK(!exr_fixed_text_create(source,strlen(source),regions,n,NULL,&text,&err));
  CHECK(!exr_fixed_text_reading_order(text,flags,&order,&count,&err) && count==n);
  for(size_t i=0;i<n;i++) CHECK(order[i].word==expected[i] && order[i].line==0);
  CHECK(!strcmp(source,exr_fixed_text_string(text,NULL)));
  exr_free(order);exr_fixed_text_free(text);
}
static void reading_order(void) {
  exr_text_region two[]={
    box(0,155,50,65),box(1,10,108,220),box(2,10,50,80),box(3,115,8,10),
    box(4,155,70,35),box(5,10,70,35),box(6,50,69,40),box(7,195,70,25)
  };
  const exr_reading_item left[]={{1,0,SIZE_MAX},{5,1,0},{6,1,0},{2,2,0},
    {4,3,1},{7,3,1},{0,4,1},{3,5,SIZE_MAX}};
  const exr_reading_item right[]={{1,0,SIZE_MAX},{7,1,0},{4,1,0},{0,2,0},
    {6,3,1},{5,3,1},{2,4,1},{3,5,SIZE_MAX}};
  reading_case(two,8,0,left);
  reading_case(two,8,EXR_READING_RTL,right);
  /* Two aligned page decorations must not create a third column. */
  two[1]=box(1,115,90,10); two[3]=box(3,115,30,10);
  reading_case(two,8,0,left);
  reading_case(two,8,EXR_READING_RTL,right);
  for(size_t i=0;i<8;i++) for(size_t k=1;k<8;k+=2) two[i].quad[k]=120-two[i].quad[k];
  reading_case(two,8,EXR_READING_Y_DOWN,left);
  /* Staggered baselines and a spanning section heading between two bands. */
  const exr_text_region three[]={
    box(0,210,90,45),box(1,10,92,50),box(2,110,89,45),
    box(3,210,68,48),box(4,10,70,40),box(5,110,67,46),
    box(6,10,48,250),box(7,210,25,44),box(8,10,25,44),box(9,110,25,44)
  };
  const exr_reading_item columns[]={{1,0,0},{4,1,0},{2,2,1},{5,3,1},{0,4,2},{3,5,2},
    {6,6,SIZE_MAX},{8,7,0},{9,8,1},{7,9,2}};
  reading_case(three,10,0,columns);
  const exr_text_region four[]={
    box(0,10,80,38),box(1,70,80,38),box(2,130,80,38),box(3,190,80,38),
    box(4,10,60,38),box(5,70,60,38),box(6,130,60,38),box(7,190,60,38)
  };
  const exr_reading_item newspaper[]={{0,0,0},{4,1,0},{1,2,1},{5,3,1},{2,4,2},{6,5,2},{3,6,3},{7,7,3}};
  reading_case(four,8,0,newspaper);
  const exr_text_region sections[]={
    box(0,10,120,95),box(1,150,120,95),box(2,10,100,95),box(3,150,100,95),
    box(4,10,80,235),box(5,10,60,55),box(6,100,60,55),box(7,190,60,55),
    box(8,10,40,55),box(9,100,40,55),box(10,190,40,55)
  };
  const exr_reading_item bodies[]={{0,0,0},{2,1,0},{1,2,1},{3,3,1},{4,4,SIZE_MAX},
    {5,5,0},{8,6,0},{6,7,1},{9,8,1},{7,9,2},{10,10,2}};
  reading_case(sections,11,0,bodies);
  directions("A \xd7\x91 - \xd7\x90 B",(unsigned char[]){1,2,1,2,1},5,EXR_READING_BIDI,
             (size_t[]){0,3,2,1,4});
  directions("A 12 34 \xd7\x91 \xd7\x90 B",(unsigned char[]){1,2,2,2,2,1},6,EXR_READING_BIDI,
             (size_t[]){0,4,3,1,2,5});
  directions("\xd8\xaa A B \xd8\xa8 \xd8\xa7",(unsigned char[]){2,1,1,2,2},5,EXR_READING_BIDI,
             (size_t[]){4,3,1,2,0});
  directions("\xd8\xaa A B \xd8\xa8 \xd8\xa7",(unsigned char[]){2,1,1,2,2},5,0,
             (size_t[]){0,1,2,3,4});
  directions("A B \xd7\x90",(unsigned char[]){1,1,2},3,EXR_READING_BIDI|EXR_READING_RTL,
             (size_t[]){2,0,1});
  /* Ragged line ends need not align on the requested reading side. */
  const exr_text_region ragged[]={box(0,10,100,75),box(1,170,100,50),box(2,10,80,30),box(3,170,80,88)};
  const exr_reading_item forward[]={{0,0,0},{2,1,0},{1,2,1},{3,3,1}};
  const exr_reading_item reverse[]={{1,0,0},{3,1,0},{0,2,1},{2,3,1}};
  reading_case(ragged,4,0,forward);
  reading_case(ragged,4,EXR_READING_RTL,reverse);
  exr_text_region vertical[]={box(0,50,12,10),box(1,30,40,10),box(2,50,40,10),box(3,30,12,10)};
  const exr_reading_item down[]={{2,0,0},{0,0,0},{1,1,1},{3,1,1}};
  reading_case(vertical,4,EXR_READING_VERTICAL|EXR_READING_RTL,down);
  for(size_t i=0;i<4;i++) vertical[i].flags=EXR_REGION_VERTICAL;
  reading_case(vertical,4,EXR_READING_RTL,down);
  const exr_text_region single[]={box(0,100,30,10),box(1,10,30,10),box(2,10,30,10),box(3,10,15,100)};
  const exr_reading_item normal[]={{1,0,0},{2,0,0},{0,0,0},{3,1,0}};
  reading_case(single,4,0,normal);
  exr_fixed_text *text=NULL;
  exr_reading_item *order=(exr_reading_item *)1;
  size_t n=2;
  CHECK(!exr_fixed_text_create(NULL,0,NULL,0,NULL,&text,&err));
  CHECK(!exr_fixed_text_reading_order(text,0,&order,&n,&err) && !order && !n);
  CHECK(exr_fixed_text_reading_order(text,16,&order,&n,&err)==EXR_ARGUMENT && !order && !n);
  CHECK(exr_fixed_text_reading_order(NULL,0,&order,&n,&err)==EXR_ARGUMENT && !order && !n);
  exr_fixed_text_free(text);
}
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
  reading_order();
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
