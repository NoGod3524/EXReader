/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include <miniz.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static exr_error err;
#define CHECK(x) do { if (!(x)) { fprintf(stderr,"line %d: %s (%d, %s)\n",__LINE__,#x,err.code,err.message); exit(1); } } while(0)
#include "pdf_reader_fixture.h"

static unsigned char data[8192];
static size_t size;
static void check_writers(const void *p,size_t n,int valid) {
  const exr_metadata_entry title={"http://purl.org/dc/terms/title","New title"};
  for(unsigned form=0;form<2;form++) {
    void *output=(void *)(uintptr_t)1; size_t length=123;
    exr_status status=form ? exr_pdf_form_write(p,n,NULL,0,NULL,&output,&length,&err) :
      exr_pdf_metadata_write(p,n,&title,1,NULL,&output,&length,&err);
    if(valid) {
      CHECK(status==EXR_OK && output && length>=n && !memcmp(p,output,n));
      exr_free(output);
    } else {
      CHECK((status==EXR_FORMAT || status==EXR_LIMIT) && err.code==status && !output && !length);
    }
  }
}
static void reject(const void *p,size_t n) {
  exr_fixed_document *doc=(exr_fixed_document *)(uintptr_t)1;
  exr_status status=exr_fixed_open_memory(EXR_PDF,p,n,NULL,&doc,&err);
  CHECK((status==EXR_FORMAT || status==EXR_LIMIT) && !doc && err.code==status && err.message[0]);
}
static void check_text(exr_fixed_document *doc,size_t page,const char *expected) {
  exr_fixed_text *text=NULL; size_t n;
  CHECK(exr_fixed_load_text(doc,page,NULL,&text,&err)==EXR_OK && text);
  const char *bytes=exr_fixed_text_string(text,&n);
  CHECK(bytes && n==strlen(expected) && !memcmp(bytes,expected,n));
  exr_fixed_text_free(text);
}
static void check_title(exr_fixed_document *doc,const char *title) {
  exr_metadata_entry *entries=NULL; size_t n;
  CHECK(exr_fixed_load_metadata(doc,NULL,&entries,&n,&err)==EXR_OK);
  CHECK(n==1 && !strcmp(entries[0].value,title));
  exr_metadata_free(entries,n);
}
static const char page_one[]="0 1 0 rg 0 0 40 40 re f BT /F 8 Tf 3 Tr 2 20 Td (Recovered) Tj ET";
static const char page_two[]="0 0 1 rg 0 0 40 40 re f BT /F 8 Tf 3 Tr 2 20 Td (Intact) Tj ET";
static void begin_pages(void) {
  sample_begin();
  sample_object(1,"<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [] >> >>");
  sample_object(2,"<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] /MediaBox [0 0 40 40] "
    "/Resources << /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >> >> >>");
  sample_object(3,"<< /Type /Page /Parent 2 0 R /Contents 5 0 R >>");
  sample_object(4,"<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>");
  sample_stream(6,"",page_two);
  sample_object(7,"<< /Title (First) >>");
}
static void payload(const void *bytes,size_t n,const char *dict) {
  sample_offsets[5]=sample_length;
  sample_print("5 0 obj\n<< %s >>\nstream\r\n",dict);
  CHECK(n<sizeof(sample_pdf)-sample_length);
  memcpy(sample_pdf+sample_length,bytes,n); sample_length+=n;
  sample_print("\r\nendstream\nendobj\n");
}
static size_t complete_pages(void) {
  size_t xref;
  begin_pages(); sample_stream(5,"",page_one);
  xref=sample_length; sample_end();
  return xref;
}
static void two_pages(const char *first,const char *title,int valid) {
  size_t count; exr_fixed_document *doc=NULL;
  CHECK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&err)==EXR_OK && doc);
  CHECK(exr_fixed_pages(doc,&count) && count==2);
  if(title) check_title(doc,title);
  for(size_t i=0;i<2;i++) {
    exr_bitmap bitmap={0};
    check_text(doc,i,i ? "Intact" : first);
    CHECK(exr_fixed_render(doc,i,1,NULL,&bitmap,&err)==EXR_OK && bitmap.width==40 && bitmap.height==40);
    CHECK(bitmap.channels==4 && bitmap.pixels[0]==0 && bitmap.pixels[1]==(i ? 0 : 255) &&
          bitmap.pixels[2]==(i ? 255 : 0) && bitmap.pixels[3]==255);
    exr_bitmap_free(&bitmap);
  }
  exr_fixed_free(doc);
  check_writers(sample_pdf,sample_length,valid);
}
static void reconstruction(void) {
  size_t xref=complete_pages(),update;
  two_pages("Recovered",NULL,1);
  sample_length=xref; /* No xref, trailer, startxref or EOF. */
  two_pages("Recovered",NULL,0);
  sample_print("trailer\n<< /Root 1 0 R /Size 8 /Info 7 0 R /ID [<01><02>] >>\n%%%%EOF\n");
  two_pages("Recovered","First",0);
  xref=complete_pages();
  sample_length=(size_t)(strstr(sample_pdf+xref,"startxref")-sample_pdf);
  two_pages("Recovered",NULL,0);
  sample_print("%%%%EOF\n");
  two_pages("Recovered",NULL,0);
  /* Truncation inside the first table is no worse than a missing table.
     A partial number must not be interpreted as an offset or object. */
  for(unsigned cut=0;cut<19;cut++) {
    xref=complete_pages();
    char *row=strstr(sample_pdf+xref,"0000000000 65535 f");
    CHECK(row);
    sample_length=(size_t)(row-sample_pdf)+20+cut;
    two_pages("Recovered",NULL,0);
  }
  xref=complete_pages();sample_length=xref;
  sample_print("xref\n0 8\n0000000000 65535 f \n00000garbage");
  reject(sample_pdf,sample_length);
  xref=complete_pages();sample_length=xref;
  sample_print("xref\n0 8\n0000000000 65535 f \n0000000000 00001 f \n0");
  reject(sample_pdf,sample_length);

  /* Corrupt the catalog, page-tree and lazy content offsets independently. */
  for(size_t i=1;i<=6;i++) {
    xref=complete_pages();
    char *row=strstr(sample_pdf+xref,"0000000000 65535 f");
    CHECK(row && row+20*i+10<sample_pdf+sample_length);
    memcpy(row+20*i,i==1 ? "9999999999" : "0000000009",10);
    two_pages("Recovered",NULL,0);
  }
  xref=complete_pages();
  memcpy(sample_pdf+xref+10,"broken row",10);
  two_pages("Recovered",NULL,0);
  xref=complete_pages();
  sample_length=(size_t)(strstr(sample_pdf+xref,"startxref")-sample_pdf);
  sample_print("startxref\n99999999\n%%%%EOF\n");
  two_pages("Recovered",NULL,0);

  /* Recover the newest complete object despite a broken Prev link, then
     ignore both the new content and the unfinished replacement in a cut. */
  complete_pages(); update=sample_length;
  sample_print("5 0 obj\n<< /Length %zu >>\nstream\n%s\nendstream\nendobj\n",
    sizeof(page_one)-1,page_one);
  memcpy(strstr(sample_pdf+update,"Recovered"),"Updated!!",9);
  xref=sample_length;
  sample_print("xref\n5 1\n%010zu 00000 n \ntrailer\n<< /Size 8 /Info 7 0 R /Prev 999999 >>\nstartxref\n%zu\n%%%%EOF\n",update,xref);
  two_pages("Updated!!","First",0);
  sample_length=xref;
  sample_print("1 0 obj\n<< /Type /Catalog /Pages 99 0 R >>\nendob");
  two_pages("Recovered",NULL,0);
  sample_length=update;
  sample_print("5 0 obj\n<< /Length 100 >>\nstream\nBT (cut");
  two_pages("Recovered",NULL,0);
  sample_length=update;
  sample_print("xref\n0 3\n0000000000 65535 f \n00");
  two_pages("Recovered",NULL,0);
  sample_length=update;
  sample_print("xref\n5 1\n%010zu 00000 n \ntrailer\n<< /Size 8 /Prev %zu >>\nstartxref\n%zu\n%%%%EOF\n",
    sample_offsets[5],update,update);
  reject(sample_pdf,sample_length); check_writers(sample_pdf,sample_length,0);
}
static void object_selection(void) {
  char *p;
  begin_pages(); sample_stream(5,"",page_one);
  p=strstr(sample_pdf,"5 0 R"); CHECK(p); p[2]='2';
  sample_print("5 2 obj\n<< /Length %zu >>\nstream\n%s\nendstream\nendobj\n",sizeof(page_one)-1,page_one);
  sample_print("5 1 obj\nnull\nendobj\n");
  sample_object(8,"(nested (text) \\(escaped\\) 1 0 obj << /Type /Catalog /Pages 99 0 R >> endobj "
                  "trailer << /Encrypt 99 0 R >>)");
  sample_print("%% 5 9 obj null endobj trailer << /Encrypt 9 0 R >>\n");
  sample_stream(9,"","endstream\nendobj\n1 0 obj\n<< /Type /Catalog /Pages 99 0 R >>\nendobj\n"
    "trailer << /Root 99 0 R /Encrypt 88 0 R >>\nstartxref\n1\n%%EOF\n");
  two_pages("Recovered",NULL,0);
  /* A real second catalog is selected in the absence of trailer data. */
  p=strstr(sample_pdf,"/Pages 2 0 R"); CHECK(p); p[7]='0';
  sample_object(10,"<< /Ty#70e /Cat#61log /Pages 2 0 R >>");
  two_pages("Recovered",NULL,0);
  /* A surviving XRef dictionary wins over a later catalog, even when the
     cross-reference stream has an unusable row layout. */
  sample_object(11,"<< /Type /Catalog /Pages 99 0 R >>");
  size_t xref=sample_length;
  sample_stream(12,"/Type /XRef /Size 13 /Root 10 0 R /Info 7 0 R /W [9 9 9]","broken");
  sample_print("startxref\n%zu\n%%%%EOF\n",xref);
  two_pages("Recovered","First",0);
  /* Marker substrings and a standalone endstream without endobj are data. */
  begin_pages(); sample_stream(5,"",page_one);
  sample_print("8 0 obj\n<< >>\nstream\nendstream-suffix\nendstream\n1 0 obj\n"
               "<< /Type /Catalog /Pages 99 0 R >>\nendobj\nendstream\nendobj\n");
  two_pages("Recovered",NULL,0);
}
static void stream_lengths(void) {
  const char *bad[]={"/Length 1","/Length 999999","","/Length -1","/Length 8 0 R"};
  for(size_t i=0;i<sizeof(bad)/sizeof(*bad);i++) {
    begin_pages(); payload(page_one,sizeof(page_one)-1,bad[i]);
    if(i==4) sample_object(8,"9");
    size_t end=sample_length;
    sample_end(); two_pages("Recovered",NULL,0);
    sample_length=end; two_pages("Recovered",NULL,0);
  }
  begin_pages(); payload(page_one,sizeof(page_one)-1,"/Length 8 0 R");
  sample_object(8,"8 0 R"); sample_end();
  reject(sample_pdf,sample_length); check_writers(sample_pdf,sample_length,0);
}
static void flate_case(const unsigned char *bytes,size_t n,int valid,int usable) {
  char dict[96];
  snprintf(dict,sizeof(dict),"/Length %zu /Filter /FlateDecode",n);
  begin_pages(); payload(bytes,n,dict); sample_end();
  if(usable) two_pages("Recovered",NULL,valid);
  else {
    exr_fixed_document *doc=NULL; exr_bitmap b={0}; exr_fixed_text *text=NULL;
    CHECK(exr_fixed_open_memory(EXR_PDF,sample_pdf,sample_length,NULL,&doc,&err)==EXR_OK);
    CHECK(exr_fixed_load_text(doc,0,NULL,&text,&err)==EXR_FORMAT && !text);
    CHECK(exr_fixed_render(doc,0,1,NULL,&b,&err)==EXR_FORMAT && !b.pixels);
    check_text(doc,1,"Intact"); exr_fixed_free(doc);
    check_writers(sample_pdf,sample_length,0);
  }
}
static void flate_tails(void) {
  unsigned char bytes[10000],plain[9000]; mz_ulong n=sizeof(bytes)-1;
  CHECK(mz_compress2(bytes,&n,(const unsigned char *)page_one,sizeof(page_one)-1,6)==MZ_OK && n>8);
  flate_case(bytes,n,1,1);
  for(size_t i=1;i<=4;i++) flate_case(bytes,n-i,0,1);
  flate_case(bytes,2,0,0); /* Header only, no output. */
  bytes[n-1]^=1; flate_case(bytes,n,0,0); /* Explicit Adler-32 mismatch. */
  bytes[n-1]^=1; bytes[n]='X'; flate_case(bytes,n+1,0,0);
  bytes[0]=0; flate_case(bytes,n,0,0);
  /* Truncate a stored block after two output-buffer growths. All operators
     have already been emitted and only padding and the checksum are lost. */
  memset(plain,' ',sizeof(plain)); memcpy(plain+8200,page_one,sizeof(page_one)-1); n=sizeof(bytes);
  CHECK(mz_compress2(bytes,&n,plain,sizeof(plain),0)==MZ_OK && n>sizeof(plain));
  flate_case(bytes,n-9,0,1);
}
static size_t find_bytes(const unsigned char *p,size_t n,const char *needle) {
  size_t k=strlen(needle);
  for(size_t i=0;k<=n && i<=n-k;i++) if(!memcmp(p+i,needle,k)) return i;
  CHECK(0); return 0;
}
static void fixture(const char *path,const char *name) {
  char file[4096]; FILE *f;
  const char *base=strstr(path,"pdf-page-view.pdf"); CHECK(base);
  CHECK((size_t)(base-path)+strlen(name)<sizeof(file));
  memcpy(file,path,(size_t)(base-path)); strcpy(file+(base-path),name);
  f=fopen(file,"rb"); CHECK(f);
  size=fread(data,1,sizeof(data)-1,f); CHECK(feof(f) && !ferror(f)); fclose(f); data[size]=0;
}
static void object_streams(const char *path) {
  exr_fixed_document *doc=NULL; size_t count;
  fixture(path,"pdf-object-stream.pdf");
  size_t at=find_bytes(data,size,"/W [1 4 2]"); data[at+4]='9';
  CHECK(exr_fixed_open_memory(EXR_PDF,data,size,NULL,&doc,&err)==EXR_OK && doc);
  CHECK(exr_fixed_pages(doc,&count) && count==1);
  exr_fixed_free(doc); check_writers(data,size,0);
  size=find_bytes(data,size,"12 0 obj");
  CHECK(exr_fixed_open_memory(EXR_PDF,data,size,NULL,&doc,&err)==EXR_OK && doc);
  CHECK(exr_fixed_pages(doc,&count) && count==1);
  exr_fixed_free(doc); check_writers(data,size,0);
}
static void encrypted(const char *path) {
  const char *names[]={"pdf-crypto/r4-incremental.pdf","pdf-crypto/r4-objects.pdf"};
  for(size_t i=0;i<2;i++) {
    exr_fixed_open_options options={0}; exr_pdf_security_info security={0}; exr_fixed_document *doc=NULL;
    size_t at;
    fixture(path,names[i]);
    if(i) size=find_bytes(data,size,"startxref");
    else { at=find_bytes(data,size,"/Prev 1628"); memcpy(data+at+6,"9999",4); }
    check_writers(data,size,0);
    if(!exr_pdf_crypto_available()) {
      CHECK(exr_fixed_open_memory(EXR_PDF,data,size,NULL,&doc,&err)==EXR_UNSUPPORTED && !doc);
      continue;
    }
    CHECK(exr_fixed_open_memory(EXR_PDF,data,size,NULL,&doc,&err)==EXR_PASSWORD && !doc);
    options.struct_size=sizeof(options); options.pdf_password="wrong"; options.pdf_password_size=5;
    CHECK(exr_fixed_open_memory(EXR_PDF,data,size,&options,&doc,&err)==EXR_PASSWORD && !doc);
    security.struct_size=sizeof(security); options.pdf_security=&security;
    options.pdf_password="reader"; options.pdf_password_size=6;
    CHECK(exr_fixed_open_memory(EXR_PDF,data,size,&options,&doc,&err)==EXR_OK && doc);
    CHECK(security.encrypted && security.revision==4);
    check_text(doc,0,"Secret text"); check_title(doc,"Private title");
    exr_fixed_free(doc);
  }
  fixture(path,"pdf-crypto/r4.pdf");
  reject(data,find_bytes(data,size,"xref\n"));
  reject(data,find_bytes(data,size,"xref\n")+36);
}
static int cancel_scan(void *context) { return ++*(unsigned *)context>=5; }
static void extremes(void) {
  const char *garbage[]={
    "%PDF-1.7\n% 1 0 obj << /Type /Catalog >> endobj\n%%EOF\n",
    "%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendob",
    "%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n"
    "2 0 obj\n<< /Type /Pages /Count 1 /Kids [2 0 R] >>\nendobj\n",
    "%PDF-1.7\n999999999999999999999999999999 0 obj\nnull\nendobj\n",
    "%PDF-1.7\n1048576 0 obj\nnull\nendobj\n",
    "%PDF-1.7\n1 65536 obj\nnull\nendobj\n",
    "%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n"
    "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n"
    "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1 1] >>\nendobj\n"
    "trailer\n<< /Root 1 0 R /Size 999999999 >>\n"
  };
  for(size_t i=0;i<sizeof(garbage)/sizeof(*garbage);i++) reject(garbage[i],strlen(garbage[i]));
  reject("X",(size_t)128*1024*1024+1);
  begin_pages(); sample_stream(5,"",page_one);
  sample_print("8 0 obj\n<< /Length 1 >>\nstream\nendstream-prefix\nendobj\n");
  reject(sample_pdf,sample_length);
  /* Reusing one number cannot evade the physical-object limit. */
  const char record[]="1 0 obj null endobj\n"; size_t count=262145,n=9+count*(sizeof(record)-1);
  char *many=malloc(n); CHECK(many); memcpy(many,"%PDF-1.7\n",9);
  for(size_t i=0;i<count;i++) memcpy(many+9+i*(sizeof(record)-1),record,sizeof(record)-1);
  exr_fixed_open_options options={0}; exr_fixed_document *doc=NULL; unsigned calls=0;
  options.struct_size=sizeof(options); options.control.cancelled=cancel_scan; options.control.context=&calls;
  CHECK(exr_fixed_open_memory(EXR_PDF,many,n,&options,&doc,&err)==EXR_CANCELLED && !doc && calls==5);
  CHECK(exr_fixed_open_memory(EXR_PDF,many,n,NULL,&doc,&err)==EXR_LIMIT && !doc);
  free(many);
}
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
  CHECK(argc==2);
  reconstruction(); object_selection(); stream_lengths(); flate_tails();
  object_streams(argv[1]); encrypted(argv[1]); extremes();
  CHECK((file=fopen(argv[1],"rb"))!=NULL);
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
  /* Preserve rejection before the free marker and inside a torn trailer.
     Between them the seven pages are complete, so every row prefix must
     open and render. Check every byte in that window. */
  size_t first_free=find_bytes(data,size,"0000000000 65535 f")+strlen("0000000000 65535 f");
  size_t trailer=find_bytes(data,size,"trailer\n");
  for(i=1;i<end-5;i+=11) if(i<first_free || i>trailer) check_open(data,i,0);
  for(i=first_free;i<=trailer;i++) check_open(data,i,1);
  offset=end-5;
  CHECK(offset<end && !memcmp(data+offset,"1071",4));
  memcpy(copy,data,size);
  memcpy(copy+offset,"1070",4);
  check_open(copy,size,1);
  memcpy(copy+offset,"1073",4);
  check_open(copy,size,1);
  memcpy(copy+offset,"0001",4);
  check_open(copy,size,0);
  {
    char path[4096];
    CHECK(strlen(argv[1])+8<sizeof(path));
    strcpy(path,argv[1]);
    char *base=strstr(path,"pdf-page-view.pdf"); CHECK(base);
    strcpy(base,"pdf-jbig2-mmr.pdf");
    file=fopen(path,"rb"); CHECK(file);
    size=fread(data,1,sizeof(data)-1,file); CHECK(feof(file)); fclose(file); data[size]=0;
    unsigned char *filter=(unsigned char *)strstr((char *)data,"/JBIG2Decode");
    CHECK(filter);
    unsigned char *body=(unsigned char *)strstr((char *)filter,"stream\n");
    CHECK(body && size-(size_t)(body-data)>82); body+=7;
    for(unsigned mode=0;mode<4;mode++) {
      exr_fixed_document *doc=NULL;
      exr_bitmap b={0};
      memcpy(copy,data,size);
      size_t at=(size_t)(body-data);
      if(mode==1) copy[at+7]=0xff; /* segment length */
      if(mode==2) copy[at+34]=0; /* unsupported symbol dictionary */
      if(mode==3) copy[at+41]=0xff; /* inconsistent region width */
      CHECK(!exr_fixed_open_memory(EXR_PDF,copy,size,NULL,&doc,&err));
      exr_status status=exr_fixed_render(doc,0,1,NULL,&b,&err);
      if(mode) CHECK(status!=EXR_OK && !b.pixels);
      else {
        CHECK(status==EXR_OK && b.width==160 && b.height==100);
        size_t black=0;
        for(size_t y=36;y<68;y++) for(size_t x=16;x<144;x++) if(b.pixels[b.stride*y+4*x]<128) black++;
        CHECK(black && black<4096);
      }
      exr_bitmap_free(&b); exr_fixed_free(doc);
    }
  }
  puts("Reader framing recovery and strict rejection checks passed.");
  return 0;
}
