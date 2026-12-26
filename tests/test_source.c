/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <miniz.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static exr_error error;
static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) {fprintf(stderr,"line %d: %s (%d: %s)\n", \
 __LINE__,#x,(int)error.code,error.message);exit(1);} } while(0)
#define OK(x) CHECK((x)==EXR_OK)
typedef struct {
  const unsigned char *bytes; size_t size, reads, total, chunk, released;
  int fail, oversized;
} memory_source;
static size_t read_at(void *context,uint64_t at,void *buffer,size_t size) {
  memory_source *s=context; size_t count=size;
  s->reads++;
  if(s->fail) return 0;
  CHECK(at<=s->size && size<=s->size-(size_t)at);
  if(s->chunk && count>s->chunk) count=s->chunk;
  memcpy(buffer,s->bytes+(size_t)at,count); s->total+=count;
  return s->oversized ? size+1 : count;
}
static void release(void *context) { ((memory_source *)context)->released++; }
static exr_source source(memory_source *memory) {
  return (exr_source){memory->size,read_at,release,memory,{0}};
}
static void *padded_book(const char *directory,size_t *size) {
  char path[4096]; mz_zip_archive input={0},output={0}; mz_zip_archive_file_stat stat;
  mz_uint i; void *book,*padding=calloc(1,8*1024*1024);
  CHECK(padding); CHECK(snprintf(path,sizeof(path),"%s/font-book.epub",directory)>0);
  CHECK(mz_zip_reader_init_file(&input,path,0)); CHECK(mz_zip_writer_init_heap(&output,0,0));
  for(i=0;i<mz_zip_reader_get_num_files(&input);i++) {
    size_t length; void *data;
    CHECK(mz_zip_reader_file_stat(&input,i,&stat));
    data=mz_zip_reader_extract_to_heap(&input,i,&length,0); CHECK(data);
    CHECK(mz_zip_writer_add_mem(&output,stat.m_filename,data,length,0)); mz_free(data);
  }
  CHECK(mz_zip_writer_add_mem(&output,"Unused/padding.bin",padding,8*1024*1024,0)); free(padding);
  CHECK(mz_zip_writer_finalize_heap_archive(&output,&book,size));
  mz_zip_writer_end(&output); mz_zip_reader_end(&input); return book;
}
static void lifetime(memory_source *memory,const char *directory) {
  exr_source input=source(memory); exr_publication *pub=NULL; exr_document *doc=NULL;
  exr_font *font=NULL; exr_layout *layout=NULL; exr_bitmap bitmap={0}; char path[4096];
  const exr_part *parts; const exr_resource *resources; void *bytes=NULL; size_t count,i,n;
  OK(exr_publication_open_source(&input,&pub,&error));
  CHECK(memory->reads>0 && memory->total<memory->size/4 && !memory->released);
  memset(&input,0,sizeof(input)); /* The descriptor is copied, its context is retained. */
  parts=exr_publication_parts(pub,&count); CHECK(count==2 && parts[0].path);
  OK(exr_publication_load(pub,0,&doc,&error)); CHECK(!strcmp(exr_document_text(doc,NULL),"A\nA\nA\nA"));
  exr_publication_free(pub); CHECK(!memory->released);
  resources=exr_document_resources(doc,&count);
  for(i=0;i<count;i++) if(!strcmp(resources[i].path,"OPS/Fonts/regular.ttf")) break;
  CHECK(i<count); OK(exr_document_resource(doc,i,&bytes,&n,&error)); CHECK(bytes && n>100); exr_free(bytes);
  CHECK(snprintf(path,sizeof(path),"%s/fonts/primary.ttf",directory)>0);
  OK(exr_font_open(path,&font,&error)); OK(exr_layout_create(doc,font,NULL,&layout,&error));
  CHECK(exr_font_count(exr_layout_font(layout))==4 && memory->total<memory->size/2);
  exr_document_free(doc); CHECK(memory->released==1);
  exr_font_free(font); OK(exr_render_page(layout,NULL,0,&bitmap,&error));
  exr_bitmap_free(&bitmap); exr_layout_free(layout); CHECK(memory->released==1);
}
static void failures(memory_source *memory) {
  exr_source input=source(memory); exr_publication *pub=(exr_publication *)(uintptr_t)1;
  exr_document *doc=(exr_document *)(uintptr_t)1;
  memory->released=0; memory->reads=memory->total=0; memory->fail=1;
  CHECK(exr_publication_open_source(&input,&pub,&error)==EXR_IO && !pub && !memory->released);
  memory->fail=0; memory->oversized=1;
  CHECK(exr_publication_open_source(&input,&pub,&error)==EXR_IO && !pub && !memory->released);
  memory->oversized=0; input.size=(uint64_t)128*1024*1024+1;
  memory->reads=0;
  CHECK(exr_publication_open_source(&input,&pub,&error)==EXR_LIMIT && !pub && !memory->reads);
  input=source(memory); input.read_at=NULL;
  CHECK(exr_publication_open_source(&input,&pub,&error)==EXR_ARGUMENT && !pub);
  CHECK(exr_publication_open_source(NULL,&pub,&error)==EXR_ARGUMENT && !pub);
  input=source(memory);
  CHECK(exr_publication_open_source(&input,NULL,&error)==EXR_ARGUMENT && !memory->released);
  memory->chunk=31; OK(exr_publication_open_source(&input,&pub,&error)); CHECK(memory->reads>100);
  memory->fail=1;
  CHECK(exr_publication_load(pub,0,&doc,&error)==EXR_IO && !doc && !memory->released);
  memory->fail=0; OK(exr_publication_load(pub,0,&doc,&error)); exr_document_free(doc);
  exr_publication_free(pub); CHECK(memory->released==1);
  {
    const char broken[]="not a ZIP"; memory_source bad={0};
    bad.bytes=(const unsigned char *)broken; bad.size=sizeof(broken)-1; input=source(&bad);
    CHECK(exr_publication_open_source(&input,&pub,&error)==EXR_FORMAT && !pub && !bad.released);
  }
}
#define CSS "p{color:red}"
#define PNG "synthetic image bytes"
static void *manifest_book(const char *items,size_t *size) {
  static const char *members[][2]={
    {"mimetype","application/epub+zip"},
    {"META-INF/container.xml","<container><rootfiles><rootfile full-path=\"OPS/book.opf\"/></rootfiles></container>"},
    {"OPS/main.xhtml","<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><link rel=\"stylesheet\" href=\"style.css\"/></head><body><p>Alias</p></body></html>"},
    {"OPS/extra.xhtml","<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><p>Extra</p></body></html>"},
    {"OPS/style.css",CSS},{"OPS/image.png",PNG}};
  mz_zip_archive z={0}; void *book=NULL; char opf[2048]; size_t i; int n;
  n=snprintf(opf,sizeof(opf),"<package><manifest><item id=\"main\" href=\"main.xhtml\" media-type=\"application/xhtml+xml\"/>"
    "%s</manifest><spine><itemref idref=\"main\"/></spine></package>",items);
  CHECK(n>0 && (size_t)n<sizeof(opf)); CHECK(mz_zip_writer_init_heap(&z,0,0));
  for(i=0;i<sizeof(members)/sizeof(*members);i++)
    CHECK(mz_zip_writer_add_mem(&z,members[i][0],members[i][1],strlen(members[i][1]),0));
  CHECK(mz_zip_writer_add_mem(&z,"OPS/book.opf",opf,(size_t)n,0));
  CHECK(mz_zip_writer_finalize_heap_archive(&z,&book,size)); CHECK(mz_zip_writer_end(&z)); return book;
}
static void manifest_aliases(void) {
  const char *plain="<item id=\"css-a\" href=\"style.css\" media-type=\"text/css\"/>"
    "<item id=\"image-a\" href=\"image.png\" media-type=\"image/png\"/>";
  /* Different spellings of one path are still the same file. */
  const char *aliased="<item id=\"css-a\" href=\"style.css\" media-type=\"text/css\"/>"
    "<item id=\"css-b\" href=\"style.css\" media-type=\"text/css\"/>"
    "<item id=\"image-a\" href=\"./image.png\" media-type=\"image/png\"/>"
    "<item id=\"image-b\" href=\"%69mage.png\" media-type=\"image/png\" properties=\"cover-image\"/>";
  const struct { const char *id,*path,*data; } expected[]={{"main","OPS/main.xhtml",NULL},
    {"css-a","OPS/style.css",CSS},{"css-b","OPS/style.css",CSS},
    {"image-a","OPS/image.png",PNG},{"image-b","OPS/image.png",PNG}};
  memory_source memory={0}; exr_source input; exr_publication *pub=NULL; exr_document *doc=NULL,*copy=NULL;
  const exr_resource *resources; void *book,*bytes=NULL; size_t count,i,n,css=0,image=0,resource,node;
  book=manifest_book(plain,&n); OK(exr_epub_validate_memory(book,n,&error)); mz_free(book);
  book=manifest_book(aliased,&memory.size); memory.bytes=book; input=source(&memory);
  CHECK(exr_epub_validate_memory(book,memory.size,&error)==EXR_FORMAT);
  CHECK(strstr(error.message,"Duplicate EPUB manifest resource"));
  OK(exr_publication_open_source(&input,&pub,&error));
  exr_publication_parts(pub,&count); CHECK(count==1);
  OK(exr_publication_load(pub,0,&doc,&error)); CHECK(!strcmp(exr_document_text(doc,NULL),"Alias"));
  resources=exr_document_resources(doc,&count); CHECK(count==sizeof(expected)/sizeof(*expected));
  for(i=0;i<count;i++) {
    CHECK(!strcmp(resources[i].id,expected[i].id) && !strcmp(resources[i].path,expected[i].path));
    if(!expected[i].data) continue;
    OK(exr_document_resource(doc,i,&bytes,&n,&error));
    CHECK(n==strlen(expected[i].data) && !memcmp(bytes,expected[i].data,n)); exr_free(bytes); bytes=NULL;
  }
  OK(exr_document_resolve(doc,0,"style.css",&resource,&node,&error)); CHECK(resource==1);
  /* Structured export writes each aliased file and manifest path once. */
  OK(exr_document_export_epub(doc,NULL,&bytes,&n,&error));
  OK(exr_document_open_memory(EXR_EPUB,bytes,n,&copy,&error)); exr_free(bytes);
  resources=exr_document_resources(copy,&count);
  for(i=0;i<count;i++) {
    if(!strcmp(resources[i].path,"OPS/style.css")) css++;
    if(!strcmp(resources[i].path,"OPS/image.png")) { image++; CHECK(!strcmp(resources[i].properties,"cover-image")); }
  }
  CHECK(css==1 && image==1);
  exr_document_free(copy); exr_document_free(doc); exr_publication_free(pub);
  CHECK(memory.released==1); mz_free(book);
}
static void manifest_conflicts(void) {
  static const char duplicate[]="Duplicate EPUB manifest resource";
  static const struct { const char *items,*message; } cases[]={
    /* Duplicate IDs, for different files, one file, and after a valid alias. */
    {"<item id=\"a\" href=\"style.css\" media-type=\"text/css\"/><item id=\"a\" href=\"image.png\" media-type=\"image/png\"/>",duplicate},
    {"<item id=\"a\" href=\"style.css\" media-type=\"text/css\"/><item id=\"a\" href=\"style.css\" media-type=\"text/css\"/>",duplicate},
    {"<item id=\"a\" href=\"style.css\" media-type=\"text/css\"/><item id=\"b\" href=\"style.css\" media-type=\"text/css\"/>"
     "<item id=\"b\" href=\"image.png\" media-type=\"image/png\"/>",duplicate},
    /* Conflicting or missing media types. */
    {"<item id=\"a\" href=\"style.css\" media-type=\"text/plain\"/><item id=\"b\" href=\"style.css\" media-type=\"text/css\"/>",duplicate},
    {"<item id=\"a\" href=\"image.png\" media-type=\"image/png\"/><item id=\"b\" href=\"image.png\" media-type=\"image/jpeg\"/>",duplicate},
    {"<item id=\"a\" href=\"style.css\" media-type=\"text/css\"/><item id=\"b\" href=\"style.css\"/>",duplicate},
    /* Spine and auxiliary XHTML must stay unambiguous. */
    {"<item id=\"a\" href=\"main.xhtml\" media-type=\"application/xhtml+xml\"/>",duplicate},
    {"<item id=\"a\" href=\"main.xhtml\" media-type=\"image/png\"/>",duplicate},
    {"<item id=\"a\" href=\"extra.xhtml\" media-type=\"application/xhtml+xml\"/><item id=\"b\" href=\"extra.xhtml\" media-type=\"application/xhtml+xml\"/>",duplicate},
    {"<item id=\"a\" href=\"style.css\" media-type=\"text/css\"/><item id=\"b\" href=\"../../style.css\" media-type=\"text/css\"/>",
     "Invalid EPUB manifest resource"}};
  size_t i;
  for(i=0;i<sizeof(cases)/sizeof(*cases);i++) {
    memory_source memory={0}; exr_source input; exr_publication *pub=NULL;
    void *book=manifest_book(cases[i].items,&memory.size); memory.bytes=book; input=source(&memory);
    CHECK(exr_publication_open_source(&input,&pub,&error)==EXR_FORMAT && !pub && !memory.released);
    CHECK(!strcmp(error.message,cases[i].message)); mz_free(book);
  }
}
static void check_illustrations(exr_document *doc,exr_font *font) {
  exr_layout *layout=NULL;
  const exr_box *boxes;
  const exr_resource *resources;
  const exr_page *pages;
  size_t i,count,resource,node,images=0;
  const char *text=exr_document_text(doc,NULL),*chapter=strstr(text,"real chapter");
  exr_layout_options options={600,800,0,18,1.5f,5};
  resources=exr_document_resources(doc,&count);
  CHECK(count==3 && !strcmp(resources[0].id,"main") && !strcmp(resources[1].id,"cover"));
  CHECK(!strcmp(resources[2].path,"images/plate 1.BmP") && !strcmp(resources[2].media_type,"image/bmp"));
  CHECK(!resources[2].id[0] && !resources[2].properties[0]);
  OK(exr_document_resolve(doc,0,"../images/plate%201.BmP#here",&resource,&node,&error));
  CHECK(resource==2 && node==SIZE_MAX);
  OK(exr_layout_create(doc,font,&options,&layout,&error));
  boxes=exr_layout_boxes(layout,&count);
  for(i=0;i<count;i++) if(boxes[i].kind==EXR_BOX_IMAGE) {
    if(images<3) {
      CHECK(boxes[i].resource==(images==2 ? 1u : 2u) && !(boxes[i].flags&1));
      CHECK(boxes[i].width==3 && boxes[i].height==2 && boxes[i].page==0);
    } else {
      CHECK(boxes[i].resource==SIZE_MAX && (boxes[i].flags&1));
      if(images==3 || images==4) CHECK(boxes[i].width==160 && boxes[i].height==80);
      if(images==5) CHECK(boxes[i].width==60 && boxes[i].height==30);
      if(images==6) CHECK(boxes[i].width==200 && boxes[i].height==100);
    }
    images++;
  }
  CHECK(images==8);
  /* Linked chapter labels, including nested inline markup, stay on the
     contents page. A named anchor without href still starts a chapter. */
  pages=exr_layout_pages(layout,&count);
  CHECK(chapter && count==2 && pages[0].line_count>=3 && pages[1].line_count==1);
  CHECK(exr_layout_page_at(layout,(size_t)(chapter-text))==1);
  exr_layout_free(layout);
}
static void illustrated_contents(const char *directory) {
  static const char *members[][2]={
    {"mimetype","application/epub+zip"},
    {"META-INF/container.xml","<container><rootfiles><rootfile full-path='OPS/book.opf'/></rootfiles></container>"},
    {"OPS/book.opf","<package><manifest><item id='main' href='main.xhtml' media-type='application/xhtml+xml'/>"
      "<item id='cover' href='cover.bmp' media-type='image/bmp'/></manifest><spine><itemref idref='main'/></spine></package>"},
    {"OPS/main.xhtml","<html xmlns:xlink='http://www.w3.org/1999/xlink'><body>"
      "<div><img src='../images/plate%201.BmP'/></div><div><image xlink:href='../images/./plate%201.BmP'/></div>"
      "<image href='cover.bmp'/><img src='missing.jpg' width='1600'/><img src='https://example.org/remote.png' height='800'/>"
      "<img src='../../unsafe.bmp' width='60'/><img src='wrongcase.bmp' width='200' height='100'/><img src='style.css'/>"
      "<p><a href='#a'>&#x7b2c;1&#x7ae0; one</a></p><p><a href='#b'><b>&#x7b2c;2&#x7ae0; two</b></a></p>"
      "<p><a href='#c'>&#x7b2c;3&#x7ae0; three</a></p><p><a id='a'>&#x7b2c;1&#x7ae0; real chapter</a></p>"
      "</body></html>"},
    {"OPS/style.css","body {}"}};
  static const char *images[]={"OPS/cover.bmp","images/plate 1.BmP","unsafe.bmp","OPS/WrongCase.bmp","OPS/unused.bmp"};
  /* 3 x 2, 24-bit black BMP with padded rows. */
  static const unsigned char bmp[78]={'B','M',78,0,0,0,0,0,0,0,54,0,0,0,40,0,0,0,3,0,0,0,2,0,0,0,1,0,24};
  memory_source memory={0};
  mz_zip_archive z={0};
  exr_publication *pub=NULL;
  exr_document *doc=NULL;
  exr_font *font=NULL;
  exr_source input;
  char path[4096];
  size_t i,count;
  void *data=NULL;
  CHECK(mz_zip_writer_init_heap(&z,0,0));
  for(i=0;i<sizeof(members)/sizeof(*members);i++)
    CHECK(mz_zip_writer_add_mem(&z,members[i][0],members[i][1],strlen(members[i][1]),0));
  for(i=0;i<sizeof(images)/sizeof(*images);i++)
    CHECK(mz_zip_writer_add_mem(&z,images[i],bmp,sizeof(bmp),0));
  CHECK(mz_zip_writer_finalize_heap_archive(&z,&data,&memory.size)); CHECK(mz_zip_writer_end(&z));
  CHECK(snprintf(path,sizeof(path),"%s/fonts/primary.ttf",directory)>0);
  OK(exr_font_open(path,&font,&error));
  OK(exr_document_open_memory(EXR_EPUB,data,memory.size,&doc,&error));
  check_illustrations(doc,font); exr_document_free(doc); doc=NULL;
  memory.bytes=data;input=source(&memory);
  OK(exr_publication_open_source(&input,&pub,&error));
  exr_publication_parts(pub,&count); CHECK(count==1);
  OK(exr_publication_load(pub,0,&doc,&error)); exr_publication_free(pub);
  CHECK(!memory.released); check_illustrations(doc,font);
  exr_document_free(doc); CHECK(memory.released==1);
  exr_font_free(font);mz_free(data);
}
int main(int argc,char **argv) {
  memory_source memory={0}; void *bytes; CHECK(argc==2);
  bytes=padded_book(argv[1],&memory.size); CHECK(memory.size>8*1024*1024); memory.bytes=bytes;
  lifetime(&memory,argv[1]); failures(&memory); mz_free(bytes);
  manifest_aliases(); manifest_conflicts();
  illustrated_contents(argv[1]);
  printf("Seekable sources: %u checks passed\n",checks); return 0;
}
