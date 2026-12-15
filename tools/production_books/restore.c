/* SPDX-License-Identifier: MIT */
/* Probe a visible CJK glyph near the middle of each substantial chapter. */
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static exr_error error;
#define CHECK(c) do { if (!(c)) { fprintf(stderr,"line %d: %s %s\n",__LINE__,#c,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)

static size_t locate(exr_document *doc, exr_font *font, size_t *offset, int enlarged, int override) {
  exr_layout_config cfg=exr_layout_config_defaults();
  cfg.page=(exr_layout_options){720,1040,36,enlarged?36:24,enlarged?1.8f:1.3f,10};
  /* The publisher stylesheet fixes the body size. Exercise a reader override. */
  if(override)cfg.user_css=enlarged?"html,body,p{font-size:36px!important;line-height:1.8!important}":
                        "html,body,p{font-size:24px!important;line-height:1.3!important}";
  exr_pager *pager=NULL;
  OK(exr_pager_create(doc,font,&cfg,&pager,&error));
  size_t found=0;
  for(size_t n=1;!found;n++){
    exr_layout *page=NULL;
    OK(exr_pager_next(pager,&page,&error));
    if(!page)break;
    size_t count=0;
    const exr_glyph *g=exr_layout_glyphs(page,&count);
    for(size_t i=0;i<count;i++){
      if((g[i].flags&EXR_GLYPH_HIDDEN)||!g[i].glyph)continue;
      if(enlarged ? (g[i].start==*offset) :
         (g[i].start>=*offset && g[i].codepoint>=0x4e00 && g[i].codepoint<=0x9fff)){
        *offset=g[i].start;
        found=n;
        break;
      }
    }
    exr_layout_free(page);
  }
  exr_pager_free(pager);
  return found;
}

static int example_main(int argc,char **argv){
  if(argc!=3 && (argc!=4 || strcmp(argv[3],"--defaults")))return 2;
  int override=argc==3;
  exr_font *font=NULL;
  exr_publication *pub=NULL;
  OK(exr_font_open(argv[2],&font,&error));
  OK(exr_publication_open(argv[1],&pub,&error));
  size_t parts=0,eligible=0,moved=0;
  exr_publication_parts(pub,&parts);
  for(size_t part=0;part<parts;part++){
    exr_document *doc=NULL;
    OK(exr_publication_load(pub,part,&doc,&error));
    size_t size=0;
    const char *text=exr_document_text(doc,&size);
    size_t pos=size/2,first=size>=512?locate(doc,font,&pos,0,override):0;
    if(first){
      CHECK(pos+3<=size && (unsigned char)text[pos]>=0xe0 && (unsigned char)text[pos]<0xf0);
      char query[4]={0};
      memcpy(query,text+pos,3);
      size_t start=0,end=0;
      OK(exr_document_find(doc,query,size/2,&start,&end,&error));
      CHECK(start==pos && end==pos+3);
      exr_anchor anchor={0};
      OK(exr_anchor_create(doc,start,end,&anchor,&error));
      exr_document_free(doc);
      doc=NULL;
      OK(exr_publication_load(pub,part,&doc,&error));
      exr_anchor_match match={0};
      OK(exr_anchor_resolve(doc,&anchor,&match,&error));
      exr_anchor_free(&anchor);
      CHECK(match.state==EXR_ANCHOR_FOUND && match.start==pos && match.end==end);
      size_t second=locate(doc,font,&match.start,1,override);
      CHECK(second);
      moved+=first!=second;
      eligible++;
      printf("{\"part\":%zu,\"offset\":%zu,\"before\":%zu,\"after\":%zu}\n",part,pos,first,second);
    }
    exr_document_free(doc);
  }
  exr_publication_free(pub);
  exr_font_free(font);
  printf("{\"parts\":%zu,\"verified\":%zu,\"moved\":%zu}\n",parts,eligible,moved);
  return eligible && (!override || moved) ? 0 : 1;
}
#include "../../examples/entry.h"
