/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <miniz.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static exr_error error;static unsigned checks;
#define CHECK(x) do { checks++;if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message);exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
static void *read_file(const char *path,size_t *size) {
  FILE *f=fopen(path,"rb");long n;void *data;CHECK(f && !fseek(f,0,SEEK_END));n=ftell(f);CHECK(n>=0);rewind(f);
  *size=(size_t)n;data=malloc(*size ? *size : 1);CHECK(data && fread(data,1,*size,f)==*size && !fclose(f));return data;
}
static void write_file(const char *path,const void *data,size_t size) { FILE *f=fopen(path,"wb");CHECK(f && fwrite(data,1,size,f)==size && !fclose(f)); }
static void *finish(mz_zip_archive *zip,size_t *size) { void *out=NULL;CHECK(mz_zip_writer_finalize_heap_archive(zip,&out,size));CHECK(mz_zip_writer_end(zip));return out; }
static void begin(mz_zip_archive *zip) { memset(zip,0,sizeof(*zip));CHECK(mz_zip_writer_init_heap(zip,0,0)); }
static void put(mz_zip_archive *zip,const char *name,const void *data,size_t size) { CHECK(mz_zip_writer_add_mem(zip,name,data,size,MZ_NO_COMPRESSION)); }
static int cancelled(void *context) { (void)context;return 1; }
static int cancel_after(void *context) { return --*(unsigned *)context==0; }
static void pixels(exr_fixed_document *d,size_t page,const exr_bitmap *original) {
  exr_bitmap image={0};unsigned y,x,k;OK(exr_fixed_render(d,page,1,NULL,&image,&error));
  CHECK(image.width==original->width && image.height==original->height && image.channels==4);
  for(y=0;y<image.height;y++) for(x=0;x<image.width;x++) for(k=0;k<3;k++)
    CHECK(image.pixels[(size_t)y*image.stride+x*4+k]==original->pixels[(size_t)y*original->stride+x*4+k]);
  exr_bitmap_free(&image);
}
static void invalid(const char *name,const void *data,size_t size,exr_status expected) {
  mz_zip_archive zip;void *archive;size_t length;exr_fixed_document *d=(void *)1;
  begin(&zip);put(&zip,name,data,size);archive=finish(&zip,&length);
  CHECK(exr_fixed_open_memory(EXR_CBZ,archive,length,NULL,&d,&error)==expected && !d);mz_free(archive);
}
/* Leave exactly enough budget for the last SOF, then cut off its final byte. */
static void split_sof_budget(const unsigned char *page,size_t size,size_t sof_end,
                             const unsigned char *jpeg,size_t jpeg_size) {
  size_t packed_size,filler_size=1024*1024-sof_end;
  unsigned char *filler=calloc(1,filler_size+1);
  void *packed=tdefl_compress_mem_to_heap(page,size,&packed_size,TDEFL_DEFAULT_MAX_PROBES);
  mz_uint32 crc=(mz_uint32)mz_crc32(0,page,size);
  CHECK(packed && filler && filler_size>jpeg_size+4 && filler_size<65536);
  for(unsigned cut=0;cut<=1;cut++) {
    size_t skip=filler_size+cut-jpeg_size,length,count;
    mz_zip_archive zip;void *archive;exr_fixed_document *doc=NULL;
    memcpy(filler,"\xff\xd8\xff\xe1",4);
    filler[4]=(unsigned char)((skip-2)>>8);filler[5]=(unsigned char)(skip-2);
    memcpy(filler+2+skip,jpeg+2,jpeg_size-2);
    begin(&zip);put(&zip,"filler.jpg",filler,filler_size+cut);
    for(unsigned i=0;i<96;i++) {
      char name[24];snprintf(name,sizeof(name),"%u.jpg",i);
      CHECK(mz_zip_writer_add_mem_ex(&zip,name,packed,packed_size,NULL,0,MZ_ZIP_FLAG_COMPRESSED_DATA,size,crc));
    }
    archive=finish(&zip,&length);
    if(cut) {
      CHECK(exr_fixed_open_memory(EXR_CBZ,archive,length,NULL,&doc,&error)==EXR_LIMIT && !doc);
      CHECK(strstr(error.message,"96 MiB"));
    } else {
      OK(exr_fixed_open_memory(EXR_CBZ,archive,length,NULL,&doc,&error));
      exr_fixed_pages(doc,&count);CHECK(count==97);exr_fixed_free(doc);
    }
    mz_free(archive);
  }
  mz_free(packed);free(filler);
}
/* Keep one Store page and reuse the raw Deflate stream for the other copies. */
static void check_comic(const char *ext,const unsigned char *page,size_t size,unsigned n,
                        unsigned width,unsigned height,const char *limit) {
  mz_zip_archive zip;exr_fixed_document *doc=NULL;const exr_fixed_page *pages;
  size_t packed_size,length,count;void *archive,*packed;
  mz_uint32 crc=(mz_uint32)mz_crc32(0,page,size);
  packed=tdefl_compress_mem_to_heap(page,size,&packed_size,TDEFL_DEFAULT_MAX_PROBES);CHECK(packed);
  begin(&zip);
  for(unsigned i=0;i<n;i++) {
    char name[32];snprintf(name,sizeof(name),"%03u.%s",i,ext);
    if(!i) put(&zip,name,page,size);
    else CHECK(mz_zip_writer_add_mem_ex(&zip,name,packed,packed_size,NULL,0,MZ_ZIP_FLAG_COMPRESSED_DATA,size,crc));
  }
  mz_free(packed);archive=finish(&zip,&length);
  if(limit) {
    CHECK(exr_fixed_open_memory(EXR_CBZ,archive,length,NULL,&doc,&error)==EXR_LIMIT && !doc);
    CHECK(strstr(error.message,limit));
  } else {
    OK(exr_fixed_open_memory(EXR_CBZ,archive,length,NULL,&doc,&error));
    pages=exr_fixed_pages(doc,&count);CHECK(count==n);
    for(size_t i=0;i<count;i++)
      CHECK(pages[i].geometry.bounds[2]==width && pages[i].geometry.bounds[3]==height);
    if(n==120 && !strcmp(ext,"jpg")) {
      for(size_t i=0;i<2;i++) {
        unsigned polls=16;exr_bitmap bitmap={0};exr_fixed_render_options options={0};
        options.control.context=&polls;options.control.cancelled=cancel_after;
        CHECK(exr_fixed_render(doc,i,1,&options,&bitmap,&error)==EXR_CANCELLED && !bitmap.pixels);
        OK(exr_fixed_render(doc,i,1,NULL,&bitmap,&error));CHECK(bitmap.width==width && bitmap.height==height);
        exr_bitmap_free(&bitmap);
      }
    }
    exr_fixed_free(doc);
  }
  mz_free(archive);
}
static void header_budgets(const unsigned char *png,size_t png_size,const unsigned char *jpeg,size_t jpeg_size,
                           unsigned jpg_width,unsigned jpg_height) {
  enum { mib=1024*1024, segment=65536, bmp_size=54+800*480*3 };
  static const unsigned char bmp_header[54]={
    [0]='B',[1]='M',[2]=bmp_size&255,[3]=(bmp_size>>8)&255,[4]=bmp_size>>16,
    [10]=54,[14]=40,[18]=0x20,[19]=3,[22]=0xe0,[23]=1,[26]=1,[28]=24
  };
  unsigned char *bmp=calloc(1,bmp_size),*large_png=calloc(1,png_size+mib+12),*chunk;
  unsigned char *large_jpeg=calloc(1,jpeg_size+mib);
  const unsigned counts[]={96,97,120},before_sof[]={1,15,16};
  size_t sof=2,sof_end;uint32_t crc;
  CHECK(bmp && large_png && large_jpeg);
  memcpy(bmp,bmp_header,sizeof(bmp_header));
  for(size_t i=0;i<3;i++) check_comic("bmp",bmp,bmp_size,counts[i],800,480,NULL);
  bmp[0]=0;invalid("bad.bmp",bmp,bmp_size,EXR_FORMAT);
  free(bmp);

  /* Insert a private ancillary chunk just before IEND. */
  CHECK(png_size>12);memcpy(large_png,png,png_size-12);chunk=large_png+png_size-12;
  chunk[1]=0x10;memcpy(chunk+4,"teSt",4);
  crc=(uint32_t)mz_crc32(0,chunk+4,mib+4);
  for(unsigned k=0;k<4;k++) chunk[8+mib+k]=(unsigned char)(crc>>(24-8*k));
  memcpy(chunk+12+mib,png+png_size-12,12);
  for(size_t i=0;i<3;i++) check_comic("png",large_png,png_size+mib+12,counts[i],64,64,NULL);
  free(large_png);

  /* Move SOF across sixteen 64 KiB APP1 segments. The image stays the same. */
  while(sof+4<jpeg_size && jpeg[sof]==0xff && jpeg[sof+1]!=0xc0)
    sof+=2+256u*jpeg[sof+2]+jpeg[sof+3];
  CHECK(sof+4<jpeg_size && jpeg[sof]==0xff && jpeg[sof+1]==0xc0);
  sof_end=sof+2+256u*jpeg[sof+2]+jpeg[sof+3];CHECK(sof_end<jpeg_size);
  for(size_t j=0;j<3;j++) {
    size_t at=sof;unsigned before=before_sof[j];uint32_t random=7;
    memcpy(large_jpeg,jpeg,sof);
    for(unsigned i=0;i<=16;i++) {
      if(i==before) { memcpy(large_jpeg+at,jpeg+sof,sof_end-sof);at+=sof_end-sof; }
      if(i<16) {
        memcpy(large_jpeg+at,"\xff\xe1\xff\xfe" "Exif\0\0II\x2a\0\x08\0\0\0\0\0\0\0\0\0",24);
        /* Force several compressed input refills within the first APP1. */
        if(!i) for(size_t k=24;k<segment;k++) {
          random=random*1664525u+1013904223u;large_jpeg[at+k]=(unsigned char)(random>>24);
        }
        at+=segment;
      }
    }
    memcpy(large_jpeg+at,jpeg+sof_end,jpeg_size-sof_end);
    if(before==1) for(size_t i=0;i<3;i++)
      check_comic("jpg",large_jpeg,jpeg_size+mib,counts[i],jpg_width,jpg_height,NULL);
    if(before==15) {
      check_comic("jpg",large_jpeg,jpeg_size+mib,96,jpg_width,jpg_height,NULL);
      check_comic("jpg",large_jpeg,jpeg_size+mib,97,0,0,"96 MiB");
      split_sof_budget(large_jpeg,jpeg_size+mib,sof_end+15*segment,jpeg,jpeg_size);
    }
    if(before==16) check_comic("jpg",large_jpeg,jpeg_size+mib,1,0,0,"1 MiB");
  }
  free(large_jpeg);
}
int main(int argc,char **argv) {
  char path[4096],filename[4096],backup[4096];void *png,*jpeg,*archive;size_t png_size,jpeg_size,size,count,i;uint32_t random=7;
  unsigned char rgba[64*64*4];exr_bitmap original={64,64,64*4,rgba,4},jpg={0},image={0};
  mz_zip_archive zip;exr_fixed_document *d=NULL;const exr_fixed_page *pages;exr_fixed_text *text=NULL;exr_metadata_entry *meta=NULL;
  exr_fixed_open_options options={0};exr_library *library=NULL,*restored=NULL;int64_t id,duplicate,note_id;int created;exr_book *books=NULL;exr_fixed_note note={0},*notes=NULL;
  const char *info="<ComicInfo><Title>Comic &amp; \xe4\xb8\xad\xe6\x96\x87</Title><Writer>Writer</Writer><Summary>Example</Summary></ComicInfo>";
  CHECK(argc==3);
  snprintf(path,sizeof(path),"%s/comic.cbz",argv[1]);OK(exr_fixed_open(path,NULL,&d,&error));
  pages=exr_fixed_pages(d,&count);CHECK(count==4 && !strcmp(pages[0].id,"pages/1.PNG") && !strcmp(pages[2].id,"pages/10.png"));
  CHECK(!strcmp(exr_fixed_title(d),"SDK Comic"));OK(exr_fixed_render(d,0,1,NULL,&image,&error));CHECK(image.width==2 && image.height==2);
  CHECK(image.pixels[0]==255 && image.pixels[1]==0 && image.pixels[2]==0 && image.pixels[3]==255 && image.pixels[4]==0 && image.pixels[5]==255);
  exr_bitmap_free(&image);exr_fixed_free(d);d=NULL;
  for(i=0;i<sizeof(rgba);i++) { random=random*1664525u+1013904223u;rgba[i]=i%4==3 ? 255 : (unsigned char)(random>>24); }
  snprintf(path,sizeof(path),"%s/comic-test.png",argv[2]);OK(exr_bitmap_write_png(&original,path,&error));png=read_file(path,&png_size);CHECK(png_size>4096);
  snprintf(path,sizeof(path),"%s/pdf-images/baseline.jpg",argv[1]);jpeg=read_file(path,&jpeg_size);OK(exr_image_decode(jpeg,jpeg_size,&jpg,&error));
  header_budgets(png,png_size,jpeg,jpeg_size,jpg.width,jpg.height);
  begin(&zip);put(&zip,"Chapter/10.png",png,png_size);put(&zip,"Chapter/2.png",png,png_size);put(&zip,"Chapter/1.png",png,png_size);put(&zip,"Chapter/01.PNG",png,png_size);
  put(&zip,"cover.JPEG",jpeg,jpeg_size);put(&zip,"__MACOSX/._page.png","junk",4);put(&zip,"notes.txt","text",4);put(&zip,"ComicInfo.xml",info,strlen(info));archive=finish(&zip,&size);
  OK(exr_fixed_open_memory(EXR_CBZ,archive,size,NULL,&d,&error));CHECK(!strcmp(exr_fixed_title(d),"Comic & \xe4\xb8\xad\xe6\x96\x87"));
  pages=exr_fixed_pages(d,&count);CHECK(count==5 && !strcmp(pages[0].id,"Chapter/01.PNG") && !strcmp(pages[1].id,"Chapter/1.png") && !strcmp(pages[2].id,"Chapter/2.png") && !strcmp(pages[3].id,"Chapter/10.png"));
  CHECK(pages[0].geometry.y_down==1 && pages[0].geometry.bounds[2]==64 && pages[4].geometry.bounds[2]==jpg.width);
  pixels(d,0,&original);pixels(d,4,&jpg);
  OK(exr_fixed_render(d,1,.5,NULL,&image,&error));CHECK(image.width==32 && image.height==32);exr_bitmap_free(&image);
  OK(exr_fixed_load_text(d,0,NULL,&text,&error));CHECK(exr_fixed_text_string(text,&count) && !count);exr_fixed_text_free(text);
  OK(exr_fixed_load_metadata(d,NULL,&meta,&count,&error));CHECK(count==3 && !strcmp(meta[1].value,"Writer"));exr_metadata_free(meta,count);exr_fixed_free(d);d=NULL;
  snprintf(filename,sizeof(filename),"%s/comic-file.CbZ",argv[2]);write_file(filename,archive,size);
  OK(exr_fixed_open(filename,NULL,&d,&error));pixels(d,2,&original);exr_fixed_free(d);d=NULL;
  options.struct_size=sizeof(options);options.control.cancelled=cancelled;
  CHECK(exr_fixed_open_memory(EXR_CBZ,archive,size,&options,&d,&error)==EXR_CANCELLED && !d);
  CHECK(exr_fixed_open(filename,&options,&d,&error)==EXR_CANCELLED && !d);
  { exr_fixed_render_options render_options={0};render_options.control.cancelled=cancelled;
    OK(exr_fixed_open(filename,NULL,&d,&error));CHECK(exr_fixed_render(d,0,1,&render_options,&image,&error)==EXR_CANCELLED && !image.pixels);
    pixels(d,0,&original);exr_fixed_free(d);d=NULL;
  }
  snprintf(path,sizeof(path),"%s/comic-library.sqlite",argv[2]);snprintf(backup,sizeof(backup),"%s/comic-backup.sqlite",argv[2]);remove(path);remove(backup);OK(exr_library_open(path,&library,&error));
  OK(exr_library_import_unique(library,EXR_CBZ,archive,size,NULL,&id,&created,&error));CHECK(id>0 && created);
  OK(exr_library_import_unique(library,EXR_CBZ,archive,size,NULL,&duplicate,&created,&error));CHECK(duplicate==id && !created);
  OK(exr_library_books(library,NULL,&books,&count,&error));CHECK(count==1 && books[0].format==EXR_CBZ && !strcmp(books[0].author,"Writer"));
  books[0].position=3;books[0].favorite=1;OK(exr_library_update(library,books,&error));exr_books_free(books,count);
  note.book_id=id;note.page=2;note.text="Page bookmark";OK(exr_library_fixed_note(library,&note,NULL,&note_id,&error));
  OK(exr_library_fixed_notes(library,id,&notes,&count,&error));CHECK(count==1 && notes[0].page==2 && !strcmp(notes[0].anchor.page_id,"Chapter/2.png"));exr_fixed_notes_free(notes,count);
  { exr_anchor anchor={0};anchor.exact=anchor.prefix=anchor.suffix="";CHECK(exr_library_progress(library,id,&anchor,&error)==EXR_FORMAT); }
  OK(exr_library_fixed(library,id,NULL,&d,&error));pixels(d,3,&original);exr_fixed_free(d);d=NULL;
  OK(exr_library_backup(library,backup,&error));exr_library_close(library);OK(exr_library_open(backup,&restored,&error));
  OK(exr_library_books(restored,NULL,&books,&count,&error));CHECK(count==1 && books[0].position==3 && books[0].favorite);exr_books_free(books,count);exr_library_close(restored);
  invalid("empty.txt","",0,EXR_FORMAT);invalid("page.webp","bad",3,EXR_FORMAT);invalid("folder\\page.png",png,png_size,EXR_FORMAT);invalid("page.png","bad",3,EXR_FORMAT);
  invalid("page\xff.png",png,png_size,EXR_ENCODING);
  { /* Traversal segments must be rejected even alongside valid pages, never skipped as dotfiles. */
    const char *unsafe[]={"../evil.png","dir/../evil.png","./page.png","dir/./page.png"};
    for(i=0;i<sizeof(unsafe)/sizeof(*unsafe);i++) {
      void *bad;size_t n;begin(&zip);put(&zip,"page.png",png,png_size);put(&zip,unsafe[i],png,png_size);bad=finish(&zip,&n);
      CHECK(exr_fixed_open_memory(EXR_CBZ,bad,n,NULL,&d,&error)==EXR_FORMAT && !d && strstr(error.message,"Unsafe"));mz_free(bad);
    }
  }
  { unsigned char *extended=calloc(1,jpeg_size+8194);void *large;size_t n;CHECK(extended && jpeg_size>2);
    memcpy(extended,"\xff\xd8\xff\xe1\x20\x00",6);memcpy(extended+8196,(unsigned char *)jpeg+2,jpeg_size-2);
    size_t packed_size;void *packed=tdefl_compress_mem_to_heap(extended,jpeg_size+8194,&packed_size,TDEFL_DEFAULT_MAX_PROBES);
    mz_uint32 crc=(mz_uint32)mz_crc32(0,extended,jpeg_size+8194);CHECK(packed);
    begin(&zip);put(&zip,"1.jpg",extended,jpeg_size+8194);
    CHECK(mz_zip_writer_add_mem_ex(&zip,"2.jpg",packed,packed_size,NULL,0,MZ_ZIP_FLAG_COMPRESSED_DATA,jpeg_size+8194,crc));
    CHECK(mz_zip_writer_add_mem_ex(&zip,"3.jpg",packed,packed_size,NULL,0,MZ_ZIP_FLAG_COMPRESSED_DATA,jpeg_size+8194,crc^1));
    large=finish(&zip,&n);free(extended);mz_free(packed);
    OK(exr_fixed_open_memory(EXR_CBZ,large,n,NULL,&d,&error));pixels(d,0,&jpg);
    CHECK(exr_fixed_render(d,2,1,NULL,&image,&error)==EXR_FORMAT && !image.pixels && strstr(error.message,"CRC"));
    pixels(d,1,&jpg);exr_fixed_free(d);d=NULL;mz_free(large);
  }
  { const char *invalid_info[]={"<ComicInfo>","<!DOCTYPE ComicInfo [<!ENTITY e SYSTEM 'file:///never-read'>]><ComicInfo><Title>&e;</Title></ComicInfo>","<Wrong/>"};
    for(i=0;i<sizeof(invalid_info)/sizeof(*invalid_info);i++) { void *bad;size_t n;begin(&zip);put(&zip,"page.png",png,png_size);put(&zip,"ComicInfo.xml",invalid_info[i],strlen(invalid_info[i]));bad=finish(&zip,&n);
      CHECK(exr_fixed_open_memory(EXR_CBZ,bad,n,NULL,&d,&error)==EXR_FORMAT && !d);mz_free(bad);
    }
  }
  begin(&zip);put(&zip,"page.png",png,png_size);put(&zip,"page.png",png,png_size);{ void *bad;size_t n;bad=finish(&zip,&n);CHECK(exr_fixed_open_memory(EXR_CBZ,bad,n,NULL,&d,&error)==EXR_FORMAT && !d);mz_free(bad); }
  /* Header-only open succeeds; CRC and image data are validated when painted. */
  { unsigned char *bad=malloc(size);mz_zip_archive reader={0};mz_zip_archive_file_stat st;size_t offset;CHECK(bad);memcpy(bad,archive,size);
    CHECK(mz_zip_reader_init_mem(&reader,bad,size,0) && mz_zip_reader_file_stat(&reader,0,&st));
    offset=(size_t)st.m_local_header_ofs;offset+=30+bad[offset+26]+((size_t)bad[offset+27]<<8)+bad[offset+28]+((size_t)bad[offset+29]<<8);
    CHECK(st.m_uncomp_size>4096);bad[offset+(size_t)st.m_uncomp_size-1]^=1;mz_zip_reader_end(&reader);
    OK(exr_fixed_open_memory(EXR_CBZ,bad,size,NULL,&d,&error));free(bad);
    CHECK(exr_fixed_render(d,3,1,NULL,&image,&error)==EXR_FORMAT && !image.pixels);pixels(d,0,&original);exr_fixed_free(d);d=NULL;
  }
  mz_free(archive);free(png);free(jpeg);exr_bitmap_free(&jpg);printf("%u native CBZ checks passed\n",checks);return 0;
}
