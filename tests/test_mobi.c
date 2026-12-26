/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static exr_error error; static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
static void fixture(const char *dir,const char *name,const char *text,exr_status expected) {
  char path[4096]; exr_document *doc=(exr_document *)(uintptr_t)1; exr_status status;
  snprintf(path,sizeof(path),"%s/%s",dir,name); status=exr_document_open(path,&doc,&error);
  if(status!=expected) fprintf(stderr,"fixture %s\n",name);
  CHECK(status==expected);
  if(expected==EXR_OK) { CHECK(doc && !strcmp(exr_document_text(doc,NULL),text)); exr_document_free(doc); }
  else { CHECK(!doc && error.code==expected && error.message[0]); }
}
static void put_be32(unsigned char *p,uint32_t value) {
  p[0]=(unsigned char)(value>>24); p[1]=(unsigned char)(value>>16);
  p[2]=(unsigned char)(value>>8); p[3]=(unsigned char)value;
}
static void legacy_presentation(const char *dir,unsigned version) {
  static const char html[]=
    "<html><body><p width='28' height='1em'>First</p>"
    "<p align='right' width='2EM' style='text-align:left;text-indent:3px'>Second</p>"
    "<div align=' CENTER '><p width='0'>Third</p></div>"
    "<p width='1em;color:red' align='center;display:none' height='-4em'>Fourth</p>"
    "<p style='text-indent:1em'>Fifth</p><center>Sixth</center>"
    "<img width='32' height='16'/></body></html>";
  /* A two-record PalmDB with an uncompressed, UTF-8 Mobipocket body. */
  unsigned char data[338+sizeof(html)-1]={0},*header=data+94;
  exr_publication *book=NULL; exr_document *doc=NULL;
  exr_font *font=NULL; exr_layout *layout=NULL;
  exr_layout_config config=exr_layout_config_defaults();
  const exr_node *nodes,*image=NULL;
  const exr_line *lines;
  char path[4096]; size_t i,count;
  memcpy(data+60,"BOOKMOBI",8); data[77]=2;
  put_be32(data+78,94); put_be32(data+86,338);
  header[1]=1; header[9]=1; header[10]=16;
  put_be32(header+4,(uint32_t)(sizeof(html)-1));
  memcpy(header+16,"MOBI",4); put_be32(header+20,228); put_be32(header+28,65001);
  put_be32(header+36,version); put_be32(header+104,version); put_be32(header+108,2);
  memcpy(data+338,html,sizeof(html)-1);
  OK(exr_publication_open_memory(EXR_MOBI,data,sizeof(data),&book,&error));
  OK(exr_publication_load(book,0,&doc,&error));
  nodes=exr_document_nodes(doc,&count);
  for(i=0;i<count;i++) if(nodes[i].kind==EXR_NODE_IMAGE) image=&nodes[i];
  CHECK(image && !exr_node_attribute(image,"style"));
  CHECK(!strcmp(exr_node_attribute(image,"width"),"32") && !strcmp(exr_node_attribute(image,"height"),"16"));

  snprintf(path,sizeof(path),"%s/fonts/primary.ttf",dir);
  OK(exr_font_open(path,&font,&error));
  config.page=(exr_layout_options){400,600,0,20,1.5f,0};
  OK(exr_layout_create_ex(doc,font,&config,&layout,&error));
  lines=exr_layout_lines(layout,&count);
  CHECK(count==6 && lines[0].x==28 && lines[0].y>=19);
  CHECK(lines[1].x==3); /* Explicit CSS overrides both width and align. */
  CHECK(lines[2].x>0 && lines[2].x*2+lines[2].width==400);
  CHECK(lines[3].x==0 && lines[4].x==20);
  CHECK(lines[5].x>0 && lines[5].x*2+lines[5].width==400);
  exr_layout_free(layout); layout=NULL;
  config.user_css="p{text-align:left;text-indent:1px}";
  OK(exr_layout_create_ex(doc,font,&config,&layout,&error));
  lines=exr_layout_lines(layout,&count);
  CHECK(count==6 && lines[0].x==1 && lines[1].x==1 && lines[2].x==1);
  exr_layout_free(layout); exr_font_free(font);
  exr_document_free(doc); exr_publication_free(book);
}
int main(int argc,char **argv) {
  const char *valid[]={"mobi-huff.mobi","mobi-huff-trailers.mobi","mobi-huff-split.mobi","mobi-huff-many-trailers.mobi","mobi-raw-trailers.mobi","mobi-palmdoc-trailers.mobi"};
  const char *bad[]={"mobi-huff-cycle.mobi","mobi-huff-zero-length.mobi","mobi-huff-bad-offset.mobi","mobi-huff-truncated-phrase.mobi","mobi-huff-missing-dict.mobi","mobi-huff-bad-code.mobi","mobi-huff-bad-prefix.mobi","mobi-palmdoc-cross-record.mobi","mobi-palmdoc-truncated.mobi","mobi-bad-directory.mobi","mobi-bad-trailer.mobi"};
  size_t i; CHECK(argc==2);
  legacy_presentation(argv[1],6);
  legacy_presentation(argv[1],7);
  for(i=0;i<sizeof(valid)/sizeof(*valid);i++) fixture(argv[1],valid[i],"HUFF native reading.",EXR_OK);
  fixture(argv[1],"mobi-huff-cp1252.mobi","Café",EXR_OK);
  fixture(argv[1],"mobi-huff-recursive.mobi","Recursive",EXR_OK);
  fixture(argv[1],"mobi-huff-long-code.mobi","X",EXR_OK);
  fixture(argv[1],"mobi-huff-short-code.mobi","X",EXR_OK);
  fixture(argv[1],"mobi-huff-depth-64.mobi","X",EXR_OK);
  fixture(argv[1],"mobi-huff-depth-65.mobi",NULL,EXR_LIMIT);
  fixture(argv[1],"mobi-huff-expansion.mobi",NULL,EXR_LIMIT);
  fixture(argv[1],"mobi-palmdoc-overlap.mobi","AAAAAAAAAAA",EXR_OK);
  for(i=0;i<sizeof(bad)/sizeof(*bad);i++) fixture(argv[1],bad[i],NULL,EXR_FORMAT);
  printf("%u MOBI codec checks passed\n",checks); return 0;
}
