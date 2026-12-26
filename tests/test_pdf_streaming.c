/* SPDX-License-Identifier: MIT */
#include <exr/pdf.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static exr_error error;
#define CHECK(x) do { if(!(x)) { fprintf(stderr,"line %d: %s (%d: %s)\n",__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)

static unsigned char pdf[4*1024*1024];
static size_t length,offsets[8256],first_end,dummy_begin,dummy_end,first_stream;

static void emit(const char *fmt,...) {
  va_list ap;
  va_start(ap,fmt);
  int n=vsnprintf((char *)pdf+length,sizeof(pdf)-length,fmt,ap);
  va_end(ap);
  CHECK(n>0 && (size_t)n<sizeof(pdf)-length);
  length+=(size_t)n;
}
static void pad(size_t n) {
  CHECK(n<=sizeof(pdf)-length); memset(pdf+length,' ',n); length+=n;
}
static void patch(size_t at,size_t value) {
  char field[16];
  CHECK(snprintf(field,sizeof(field),"%010zu",value)==10);
  memcpy(pdf+at,field,10);
}
static void page(unsigned number,unsigned content,unsigned width) {
  offsets[number]=length;
  emit("%u 0 obj << /Type /Page /Parent 1 0 R /MediaBox [0 0 %u 48] /Resources <<>> /Contents %u 0 R >> endobj\n",
       number,width,content);
}
static void stream(unsigned number,const char *ops) {
  offsets[number]=length;
  emit("%u 0 obj << /Length %zu /Test (endobj \\(stream\\) >>) >>\nstream\r\n%s\nendstream\nendobj\n",number,strlen(ops),ops);
}
static void xref(unsigned from,unsigned to) {
  emit("xref\n%u %u\n",from,to-from);
  for(unsigned i=from;i<to;i++) {
    if(i) emit("%010zu 00000 n \n",offsets[i]);
    else emit("0000000000 65535 f \n");
  }
}
/* A first-page xref with a forward /Prev. Both conventional and linearized
   variants have the other page bodies several MiB away from the first. */
static void fixture(int linearized) {
  size_t l=0,h=0,e=0,t=0,prev=0,first=0,table,main_offset;
  length=0;
  emit("%%PDF-1.7\n%% binary\n");
  offsets[6]=length;
  if(linearized) {
    emit("6 0 obj\n<< /Linearized 1.0 /L "); l=length;
    emit("0000000000 /H ["); h=length;
    emit("0000000000 0000000054] /O 8 /E "); e=length;
    emit("0000000000 /N 3 %s/T ",linearized==2 ? "/P 1 " : ""); t=length;
    emit("0000000000 >>\nendobj\n");
    /* The 512-byte probe ends inside this comment. */
    emit("%%");
    memset(pdf+length,'x',416); length+=416;
    emit("\n");
    first=length;
    xref(6,11);
    emit("trailer\n<< /Size 11 /Root 7 0 R /Prev "); prev=length;
    emit("0000000000 >>\nstartxref\n0\n%%%%EOF\n");
  } else emit("6 0 obj << /Key (/Linearized 1) >> endobj\n");
  offsets[7]=length;
  emit("7 0 obj << /Type /Catalog /Pages 1 0 R >> endobj\n");
  stream(10,"hint");
  page(8,9,64);
  pad(1536-length);
  first_stream=length;
  stream(9,"1 0 0 rg 2 3 18 19 re f");
  pad(2048-length);
  first_end=length;
  page(2,3,72);
  offsets[3]=length;
  emit("3 0 obj << /Length 3145728 >>\nstream\n");
  dummy_begin=length;
  pad(3145728);
  dummy_end=length;
  emit("\nendstream\nendobj\n");
  pad(2048);
  page(4,5,80);
  pad(1024);
  stream(5,"0 0 1 rg 4 5 22 13 re f");
  pad(2048);
  offsets[1]=length;
  emit("1 0 obj << /Type /Pages /Count 3 /Kids [%s 4 0 R] >> endobj\n",
       linearized==2 ? "2 0 R 8 0 R" : "8 0 R 2 0 R");
  table=length;
  xref(0,linearized ? 6 : 11);
  main_offset=table+strlen("xref\n0 6\n");
  emit("trailer\n<< /Size %u /Root 7 0 R >>\nstartxref\n%zu\n%%%%EOF\n",linearized ? 6u : 11u,linearized ? first : table);
  if(linearized) {
    patch(l,length); patch(h,offsets[10]); patch(e,first_end); patch(t,main_offset); patch(prev,table);
    for(size_t i=6;i<=10;i++) patch(first+strlen("xref\n6 5\n")+(i-6)*20,offsets[i]);
  }
}
typedef struct {
  const unsigned char *data;
  size_t size,bytes,calls,max_read,highest,first_reads,short_limit,fail_at;
  int failure,guard;
  void *buffers[16];
  size_t buffer_count;
} source_log;
static exr_status read_bytes(void *context,uint64_t offset,void *buffer,size_t n,size_t *got) {
  source_log *log=context;
  CHECK(buffer && got && n && offset<=log->size && n<=log->size-offset);
  log->calls++;
  if(n>log->max_read) log->max_read=n;
  if(log->failure && offset>=log->fail_at) {
    if(log->failure==1) return EXR_IO;
    if(log->failure==2) { *got=0; return EXR_OK; }
    if(log->failure==3) { *got=n+1; return EXR_OK; }
    return EXR_CANCELLED;
  }
  if(log->guard) CHECK(offset+n<=dummy_begin+512 || offset+512>=dummy_end);
  if(log->short_limit && n>log->short_limit) n=log->short_limit;
  else if(!log->short_limit) {
    size_t k=0;
    while(k<log->buffer_count && log->buffers[k]!=buffer) k++;
    if(k==log->buffer_count && k<16) log->buffers[log->buffer_count++]=buffer;
  }
  if(offset<=first_stream && offset+n>first_stream) log->first_reads++;
  memcpy(buffer,log->data+(size_t)offset,n);
  if(log->highest<offset+n) log->highest=(size_t)offset+n;
  log->bytes+=n; *got=n;
  return EXR_OK;
}
static void compare(exr_fixed_document *a,exr_fixed_document *b,size_t page) {
  exr_bitmap x={0},y={0};
  OK(exr_fixed_render(a,page,2,NULL,&x,&error));
  OK(exr_fixed_render(b,page,2,NULL,&y,&error));
  CHECK(x.width==y.width && x.height==y.height && x.stride==y.stride && x.channels==y.channels);
  CHECK(!memcmp(x.pixels,y.pixels,(size_t)x.height*x.stride));
  exr_bitmap_free(&x); exr_bitmap_free(&y);
}
static void demand(int linearized,size_t budget) {
  fixture(linearized);
  source_log log={.data=pdf,.size=length,.guard=1};
  exr_byte_source src={read_bytes,&log,length,512,budget};
  exr_fixed_document *a=NULL,*b=NULL;
  exr_pdf_linearized_info info;
  const exr_fixed_page *entry;
  size_t n,bytes;
  OK(exr_pdf_inspect_linearized(pdf,512,&info,&error));
  CHECK(info.linearized==linearized);
  if(linearized) {
    CHECK(info.file_length==length && info.hint_offset==offsets[10] && info.hint_length==54);
    CHECK(info.first_page_object==8 && info.first_page_end==first_end && info.page_count==3);
    CHECK(info.first_page_index==0 && !memcmp(pdf+info.main_xref,"0000000000 65535 f",18));
  }
  OK(exr_fixed_open_memory(EXR_PDF,pdf,length,NULL,&a,&error));
  OK(exr_fixed_open_source(EXR_PDF,&src,NULL,&b,&error));
  CHECK(exr_fixed_page_count(b)==3 && !log.first_reads);
  OK(exr_fixed_page_at(b,0,NULL,&entry,&error));
  CHECK(entry->geometry.bounds[2]==64);
  compare(a,b,0);
  CHECK(log.first_reads==1 && log.max_read==512 && log.bytes<length/100);
  if(linearized) CHECK(log.highest<=first_end);
  bytes=log.bytes;
  compare(a,b,0);
  CHECK(log.bytes==bytes);
  OK(exr_fixed_page_at(b,2,NULL,&entry,&error));
  CHECK(entry->geometry.bounds[2]==80);
  compare(a,b,2);
  compare(a,b,0);
  CHECK(log.first_reads==(budget==512 ? 2u : 1u));
  CHECK(log.buffer_count<=budget/512);
  entry=exr_fixed_pages(b,&n);
  CHECK(entry && n==3 && entry[1].geometry.bounds[2]==72);
  CHECK(log.bytes<length/100);
  printf("%s, cache %zu: %zu bytes through page 0, %zu/%zu bytes after page 2 and directory\n",
         linearized ? "linearized" : "ordinary",budget,bytes,log.bytes,length);
  exr_fixed_free(a); exr_fixed_free(b);
}
static void first_page_hint(void) {
  /* /P can designate a page other than zero. A stale /L, on the other
     hand, must force a normal trailer lookup even for the designated page. */
  for(int stale=0;stale<=1;stale++) {
    fixture(stale ? 1 : 2);
    if(stale) {
      char *field=strstr((char *)pdf,"/L ");
      CHECK(field);
      patch((size_t)(field-(char *)pdf)+3,length+1);
    }
    source_log log={.data=pdf,.size=length,.guard=1};
    exr_byte_source src={read_bytes,&log,length,512,8192};
    exr_fixed_document *a=NULL,*b=NULL;
    OK(exr_fixed_open_memory(EXR_PDF,pdf,length,NULL,&a,&error));
    OK(exr_fixed_open_source(EXR_PDF,&src,NULL,&b,&error));
    compare(a,b,stale ? 0 : 1);
    CHECK(stale ? log.highest==length : log.highest<=first_end);
    compare(a,b,2);
    CHECK(log.bytes<length/100);
    exr_fixed_free(a); exr_fixed_free(b);
  }
}
static void page_trees(void) {
  /* Every root has as many Kids as pages, but only the first is flat. The
     others balance an empty subtree against one with two leaves. */
  static const struct { const char *kids; unsigned count,parent; double widths[3]; } cases[]={
    {"4 0 R 5 0 R",2,1,{64,72}},
    {"2 0 R 3 0 R",2,3,{64,72}},
    {"3 0 R 2 0 R",2,3,{64,72}},
    {"2 0 R 9 0 R 3 0 R",3,3,{56,64,72}}
  };
  for(size_t i=0;i<sizeof(cases)/sizeof(*cases);i++) {
    size_t table;
    length=0;
    emit("%%PDF-1.7\n%% binary\n");
    offsets[1]=length;
    emit("1 0 obj << /Type /Pages /Count %u /Kids [%s] >> endobj\n",cases[i].count,cases[i].kids);
    offsets[2]=length;
    emit("2 0 obj << /Type /Pages /Parent 1 0 R /Count 0 /Kids [] >> endobj\n");
    offsets[3]=length;
    emit("3 0 obj << /Type /Pages /Parent 1 0 R /Count 2 /Kids [4 0 R 5 0 R] >> endobj\n");
    for(unsigned n=4;n<=5;n++) {
      offsets[n]=length;
      emit("%u 0 obj << /Type /Page /Parent %u 0 R /MediaBox [0 0 %u 48] /Resources <<>> /Contents %u 0 R >> endobj\n",
           n,cases[i].parent,n==4 ? 64u : 72u,n+2);
    }
    offsets[8]=length;
    emit("8 0 obj << /Type /Catalog /Pages 1 0 R >> endobj\n");
    page(9,10,56);
    /* Page object 4 has its contents alone in one 512-byte chunk. */
    pad(1536-length);
    first_stream=length;
    stream(6,"1 0 0 rg 2 3 18 19 re f");
    pad(2048-length);
    stream(7,"0 0 1 rg 4 5 22 13 re f");
    stream(10,"0 1 0 rg 6 7 14 15 re f");
    table=length;
    xref(0,11);
    emit("trailer\n<< /Size 11 /Root 8 0 R >>\nstartxref\n%zu\n%%%%EOF\n",table);
    /* Select each page in a fresh reader, with no directory warmed up. */
    for(size_t p=0;p<cases[i].count;p++) {
      source_log log={.data=pdf,.size=length};
      exr_byte_source src={read_bytes,&log,length,512,8192};
      exr_fixed_document *a=NULL,*b=NULL;
      const exr_fixed_page *entry;
      OK(exr_fixed_open_memory(EXR_PDF,pdf,length,NULL,&a,&error));
      OK(exr_fixed_open_source(EXR_PDF,&src,NULL,&b,&error));
      CHECK(exr_fixed_page_count(a)==cases[i].count && exr_fixed_page_count(b)==cases[i].count);
      OK(exr_fixed_page_at(b,p,NULL,&entry,&error));
      CHECK(entry->geometry.bounds[2]==cases[i].widths[p]);
      compare(a,b,p);
      CHECK(log.first_reads==(cases[i].widths[p]==64 ? 1u : 0u));
      exr_fixed_free(a); exr_fixed_free(b);
    }
  }
}
static void framed(void) {
  /* A transport preamble leaves the xref and indirect offsets relative
     to the PDF header. The tail is deliberately cut inside the EOF marker. */
  const char preamble[]="preamble\n";
  size_t n=sizeof(preamble)-1;
  fixture(0);
  memmove(pdf+n,pdf,length);
  memcpy(pdf,preamble,n);
  length+=n-3;
  source_log log={.data=pdf,.size=length,.guard=1};
  exr_byte_source src={read_bytes,&log,length,127,381};
  exr_fixed_document *a=NULL,*b=NULL;
  OK(exr_fixed_open_memory(EXR_PDF,pdf,length,NULL,&a,&error));
  OK(exr_fixed_open_source(EXR_PDF,&src,NULL,&b,&error));
  compare(a,b,0); compare(a,b,2);
  CHECK(log.bytes<length/100 && log.max_read<=127);
  exr_fixed_free(a); exr_fixed_free(b);
}
static void recency(void) {
  /* After warming the object directory, each page consumes exactly one
     stream chunk. Access A B A C must evict B even though A arrived first. */
  const char empty[]="3 0 obj << /Length 1 >>\nstream\n \nendstream\nendobj\n";
  fixture(0);
  memcpy(pdf+offsets[3],empty,sizeof(empty)-1);
  source_log log={.data=pdf,.size=length,.guard=1};
  exr_byte_source src={read_bytes,&log,length,512,1024};
  exr_fixed_document *d=NULL;
  const size_t order[]={0,1,2,0,1,0,2,0,1};
  OK(exr_fixed_open_source(EXR_PDF,&src,NULL,&d,&error));
  for(size_t i=0;i<sizeof(order)/sizeof(order[0]);i++) {
    exr_bitmap b={0};
    size_t calls=log.calls;
    OK(exr_fixed_render(d,order[i],1,NULL,&b,&error));
    exr_bitmap_free(&b);
    if(i>=5) CHECK(log.calls-calls==(i==5 || i==7 ? 0u : 1u));
  }
  CHECK(log.buffer_count==2);
  exr_fixed_free(d);
}

static exr_status sparse_read(void *context,uint64_t offset,void *buffer,size_t n,size_t *got) {
  const size_t tail=INT32_MAX-255;
  unsigned *calls=context;
  CHECK(offset==0 || offset==INT32_MAX-4095);
  CHECK(n==(offset ? 4095u : 4096u));
  memset(buffer,' ',n);
  if(!offset) memcpy(buffer,pdf,length);
  else {
    int used=snprintf((char *)buffer+(tail-(size_t)offset),255,
      "xref\n0 4\n0000000000 65535 f \n%010zu 00000 n \n%010zu 00000 n \n%010zu 00000 n \n"
      "trailer << /Size 4 /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",offsets[1],offsets[2],offsets[3],tail);
    CHECK(used>0 && used<255);
  }
  (*calls)++; *got=n;
  return EXR_OK;
}
static void large_offsets(void) {
  /* An almost 2 GiB file with no backing allocation in the gap. */
  unsigned calls=0;
  exr_byte_source src={sparse_read,&calls,INT32_MAX,4096,8192};
  exr_fixed_document *d=NULL; exr_bitmap b={0};
  length=0; emit("%%PDF-1.7\n");
  offsets[1]=length; emit("1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n");
  offsets[2]=length; emit("2 0 obj << /Type /Pages /Count 1 /Kids [3 0 R] >> endobj\n");
  offsets[3]=length; emit("3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 8 8] >> endobj\n");
  OK(exr_fixed_open_source(EXR_PDF,&src,NULL,&d,&error));
  OK(exr_fixed_render(d,0,1,NULL,&b,&error));
  CHECK(calls==2 && b.width==8 && b.height==8);
  exr_bitmap_free(&b); exr_fixed_free(d);
}
static int cancelled(void *ptr) { return ++*(unsigned *)ptr>=4; }
/* 8000 pages, each identified by its width. The nested layout has 80 groups of
   100 pages, each after an empty subtree. The second half of a group is in an
   inner subtree, and Rotate is inherited from the nearest one. All pages share
   a 2 MiB content stream which page selection must never read. */
enum { PAGES=8000,GROUP=100,PAGE_OBJECT=4,GROUP_OBJECT=PAGE_OBJECT+PAGES };
static void kids(unsigned first,unsigned count) {
  for(unsigned i=0;i<count;i++) emit("%u 0 R ",first+i);
}
static void directory(int nested) {
  size_t table;
  length=0;
  emit("%%PDF-1.7\n%% binary\n");
  offsets[1]=length;
  emit("1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n");
  offsets[2]=length;
  emit("2 0 obj << /Type /Pages /Count %u /Kids [",(unsigned)PAGES);
  if(!nested) kids(PAGE_OBJECT,PAGES);
  else for(unsigned g=0;g<PAGES/GROUP;g++) emit("%u 0 R %u 0 R ",GROUP_OBJECT+3*g+2,GROUP_OBJECT+3*g);
  emit("] >> endobj\n");
  offsets[3]=length;
  emit("3 0 obj << /Length 2097152 >>\nstream\n");
  dummy_begin=length; pad(2097152); dummy_end=length;
  emit("\nendstream\nendobj\n");
  for(unsigned i=0;i<PAGES;i++) {
    unsigned group=GROUP_OBJECT+3*(i/GROUP),parent=nested ? group+(i%GROUP>=GROUP/2) : 2;
    if(nested && !(i%GROUP)) {
      offsets[group]=length;
      emit("%u 0 obj << /Type /Pages /Parent 2 0 R /Count %u /Rotate 90 /Kids [",group,(unsigned)GROUP);
      kids(PAGE_OBJECT+i,GROUP/2);
      emit("%u 0 R] >> endobj\n",group+1);
      offsets[group+1]=length;
      emit("%u 0 obj << /Type /Pages /Parent %u 0 R /Count %u /Rotate 180 /Kids [",group+1,group,(unsigned)GROUP/2);
      kids(PAGE_OBJECT+i+GROUP/2,GROUP/2);
      emit("] >> endobj\n");
      offsets[group+2]=length;
      emit("%u 0 obj << /Type /Pages /Parent 2 0 R /Count 0 /Kids [] >> endobj\n",group+2);
    }
    offsets[PAGE_OBJECT+i]=length;
    emit("%u 0 obj << /Type /Page /Parent %u 0 R /MediaBox [0 0 %u 48] /Contents 3 0 R >> endobj\n",
         PAGE_OBJECT+i,parent,100+i);
  }
  unsigned end=GROUP_OBJECT+(nested ? 3*(PAGES/GROUP) : 0);
  table=length;
  xref(0,end);
  emit("trailer\n<< /Size %u /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",end,table);
}
static void check_page(exr_fixed_document *d,int nested,size_t p) {
  const exr_fixed_page *entry=NULL;
  OK(exr_fixed_page_at(d,p,NULL,&entry,&error));
  CHECK(entry->geometry.bounds[2]==(double)(100+p));
  CHECK(entry->geometry.rotation==(!nested ? 0u : p%GROUP<GROUP/2 ? 90u : 180u));
}
static void directories(void) {
  for(int nested=0;nested<=1;nested++) {
    directory(nested);
    for(int order=0;order<3;order++) {
      source_log log={.data=pdf,.size=length,.guard=1};
      exr_byte_source src={read_bytes,&log,length,512,8192};
      exr_fixed_document *d=NULL;
      size_t bytes;
      OK(exr_fixed_open_source(EXR_PDF,&src,NULL,&d,&error));
      CHECK(exr_fixed_page_count(d)==PAGES);
      check_page(d,nested,0);
      /* Only the xref and the start of the tree so far. The next page
         dictionary is adjacent. */
      bytes=log.bytes;
      CHECK(bytes<length/4);
      check_page(d,nested,1);
      CHECK(log.bytes-bytes<=1024);
      /* Ascending, descending and scattered (4801 is coprime to 8000). */
      for(size_t i=0;i<PAGES;i++)
        check_page(d,nested,order==0 ? i : order==1 ? PAGES-1-i : (i*4801+17)%PAGES);
      if(!order) CHECK(log.bytes<length/2);
      exr_fixed_free(d);
    }
  }
}
static void interrupted_directory(void) {
  /* A failed selection drops its reader in the middle of the tree. The next
     one must not reuse a position or object ID from before the failure. */
  directory(1);
  source_log log={.data=pdf,.size=length,.guard=1};
  exr_byte_source src={read_bytes,&log,length,512,8192};
  exr_fixed_document *d=NULL;
  const exr_fixed_page *entry=NULL;
  unsigned polls=0;
  exr_control control={cancelled,NULL,&polls};
  OK(exr_fixed_open_source(EXR_PDF,&src,NULL,&d,&error));
  check_page(d,1,10);
  CHECK(exr_fixed_page_at(d,7000,&control,&entry,&error)==EXR_CANCELLED && !entry);
  check_page(d,1,7000); check_page(d,1,11); check_page(d,1,99);
  log.failure=1;
  CHECK(exr_fixed_page_at(d,3060,NULL,&entry,&error)==EXR_IO && !entry);
  log.failure=0;
  check_page(d,1,3060); check_page(d,1,3059); check_page(d,1,12); check_page(d,1,PAGES-1);
  exr_fixed_free(d);
}
static void repeated_page(void) {
  /* Selections share one record of the nodes they passed: a page listed
     twice stays an error when each copy is reached by a separate call. */
  fixture(0);
  char *kid=strstr((char *)pdf+offsets[1],"2 0 R");
  CHECK(kid);
  *kid='8';
  source_log log={.data=pdf,.size=length,.guard=1};
  exr_byte_source src={read_bytes,&log,length,512,8192};
  exr_fixed_document *d=NULL;
  const exr_fixed_page *entry=NULL;
  exr_bitmap bitmap={0};
  OK(exr_fixed_open_source(EXR_PDF,&src,NULL,&d,&error));
  for(size_t p=1;p<3;p++) {
    CHECK(exr_fixed_page_at(d,p,NULL,&entry,&error)==EXR_FORMAT && !entry);
    OK(exr_fixed_render(d,0,1,NULL,&bitmap,&error));
    exr_bitmap_free(&bitmap);
  }
  exr_fixed_free(d);
}
static void failures(void) {
  fixture(0);
  source_log log={.data=pdf,.size=length,.guard=1};
  exr_byte_source src={read_bytes,&log,length,512,1024},bad=src;
  exr_fixed_document *d=NULL;
  exr_bitmap bitmap={0};
  exr_fixed_open_options opt={.struct_size=sizeof(opt)};
  exr_fixed_render_options render={.background=0xffffffffu};
  unsigned polls=0;
  CHECK(exr_fixed_open_source(EXR_PDF,NULL,NULL,&d,&error)==EXR_ARGUMENT && !d);
  CHECK(exr_fixed_open_source(EXR_PDF,&src,NULL,NULL,&error)==EXR_ARGUMENT);
  CHECK(exr_fixed_open_source(EXR_CBZ,&src,NULL,&d,&error)==EXR_UNSUPPORTED);
  bad.size=0; CHECK(exr_fixed_open_source(EXR_PDF,&bad,NULL,&d,&error)==EXR_ARGUMENT);
  bad.size=UINT64_MAX; CHECK(exr_fixed_open_source(EXR_PDF,&bad,NULL,&d,&error)==EXR_LIMIT);
  bad=src; bad.chunk_size=SIZE_MAX; CHECK(exr_fixed_open_source(EXR_PDF,&bad,NULL,&d,&error)==EXR_LIMIT);
  bad=src; bad.cache_budget=SIZE_MAX; CHECK(exr_fixed_open_source(EXR_PDF,&bad,NULL,&d,&error)==EXR_LIMIT);
  bad=src; bad.cache_budget=511; CHECK(exr_fixed_open_source(EXR_PDF,&bad,NULL,&d,&error)==EXR_ARGUMENT);
  bad=src; bad.read=NULL; CHECK(exr_fixed_open_source(EXR_PDF,&bad,NULL,&d,&error)==EXR_ARGUMENT);
  CHECK(!log.calls && !d);
  for(int kind=1;kind<=4;kind++) {
    log.failure=kind;
    CHECK(exr_fixed_open_source(EXR_PDF,&src,NULL,&d,&error)==(kind==4 ? EXR_CANCELLED : EXR_IO) && !d);
  }
  log.fail_at=dummy_end; log.failure=1;
  CHECK(exr_fixed_open_source(EXR_PDF,&src,NULL,&d,&error)==EXR_IO && !d);
  log.failure=0; log.short_limit=19;
  opt.control=(exr_control){cancelled,NULL,&polls};
  CHECK(exr_fixed_open_source(EXR_PDF,&src,&opt,&d,&error)==EXR_CANCELLED && !d);
  OK(exr_fixed_open_source(EXR_PDF,&src,NULL,&d,&error));
  const exr_fixed_page *entry=NULL;
  size_t calls=log.calls;
  CHECK(exr_fixed_page_count(NULL)==0 && exr_fixed_page_count(d)==3);
  OK(exr_fixed_page_at(d,0,NULL,&entry,&error));
  CHECK(entry && exr_fixed_page_at(d,3,NULL,&entry,&error)==EXR_ARGUMENT && !entry);
  CHECK(exr_fixed_page_at(d,1,NULL,NULL,&error)==EXR_ARGUMENT);
  polls=3;
  CHECK(exr_fixed_page_at(d,2,&opt.control,&entry,&error)==EXR_CANCELLED && !entry);
  CHECK(log.calls==calls);
  log.fail_at=first_stream; log.failure=1;
  CHECK(exr_fixed_render(d,0,1,NULL,&bitmap,&error)==EXR_IO && !bitmap.pixels);
  log.failure=0;
  OK(exr_fixed_render(d,0,1,NULL,&bitmap,&error)); exr_bitmap_free(&bitmap);
  polls=0; render.control=opt.control;
  CHECK(exr_fixed_render_tile(d,2,1,0,0,32,32,&render,&bitmap,&error)==EXR_CANCELLED && !bitmap.pixels);
  OK(exr_fixed_render_tile(d,2,1,0,0,32,32,NULL,&bitmap,&error));
  exr_bitmap_free(&bitmap); exr_fixed_free(d);
}
static void prefixes(void) {
  const char *good="%PDF-1.6\n% comment\n42 0 obj << /#4Cinearized 1 /H [321 50 920 9] /O 4 /E 570 /P 1 /N 2 /L 1000 /T 990 >>";
  const char *bad[]={
    "no header","%PDF-1.7\n1 0 obj << /Linearized 1 /L 999 >>",
    "%PDF-1.7\n1 0 obj << /Linearized 1 /L 999 /H [980 21] /O 3 /E 51 /N 3 /T 855 >>",
    "%PDF-1.7\n1 0 obj << /Linearized 1 /L 999 /H [21 50 1] /O 3 /E 51 /N 3 /T 855 >>",
    "%PDF-1.7\n1 0 obj << /Linearized 1 /L 999 /H [21 50] /O 3 /E 51 /N 3 /T 999 >>",
    "%PDF-1.7\n1 0 obj << /Linearized 1 /L 18446744073709551616 >>",
    "%PDF-1.7\n1 0 obj << /Linearized 1 /L 999 /H [21 50] /O 3 /E 51 /N -1 /T 855 >>"
  };
  exr_pdf_linearized_info info;
  CHECK(exr_pdf_inspect_linearized(NULL,0,&info,&error)==EXR_ARGUMENT && !info.linearized);
  CHECK(exr_pdf_inspect_linearized(good,strlen(good),NULL,&error)==EXR_ARGUMENT);
  OK(exr_pdf_inspect_linearized(good,strlen(good),&info,&error));
  CHECK(info.linearized && info.first_page_index==1 && info.hint_offset==321 && info.main_xref==990);
  for(size_t i=0;i<sizeof(bad)/sizeof(*bad);i++)
    CHECK(exr_pdf_inspect_linearized(bad[i],strlen(bad[i]),&info,&error)!=EXR_OK && !info.linearized && !info.file_length);
}
static void real_file(const char *dir,const char *name,size_t unit,const char *password) {
  char path[4096];
  FILE *file;
  exr_fixed_document *a=NULL,*b=NULL;
  exr_fixed_open_options options={.struct_size=sizeof(options)};
  exr_pdf_security_info security={.struct_size=sizeof(security)};
  snprintf(path,sizeof(path),"%s/%s",dir,name);
  file=fopen(path,"rb");
  CHECK(file);
  length=fread(pdf,1,sizeof(pdf),file); CHECK(length && feof(file)); fclose(file);
  source_log log={.data=pdf,.size=length};
  exr_byte_source source={read_bytes,&log,length,unit,unit*2};
  options.pdf_password=password; options.pdf_password_size=password ? strlen(password) : 0;
  options.pdf_security=&security;
  OK(exr_fixed_open_memory(EXR_PDF,pdf,length,&options,&a,&error));
  if(password) CHECK(exr_fixed_open_source(EXR_PDF,&source,NULL,&b,&error)==EXR_PASSWORD && !b);
  OK(exr_fixed_open_source(EXR_PDF,&source,&options,&b,&error));
  CHECK(security.encrypted==!!password && exr_fixed_page_count(a)==exr_fixed_page_count(b));
  CHECK(log.max_read<=unit);
  compare(a,b,0);
  if(password) {
    exr_fixed_text *text=NULL; size_t n=0;
    CHECK(exr_fixed_load_text(b,1,NULL,&text,&error)==EXR_FORMAT && !text);
    OK(exr_fixed_load_text(b,0,NULL,&text,&error));
    const char *data=exr_fixed_text_string(text,&n);
    CHECK(n==11 && !memcmp(data,"Secret text",11));
    exr_fixed_text_free(text);
    compare(a,b,0);
  }
  exr_fixed_free(a); exr_fixed_free(b);
}
int main(int argc,char **argv) {
  prefixes();
  demand(0,8192); demand(1,8192);
  demand(0,512); demand(1,512);
  failures(); recency(); large_offsets(); framed(); first_page_hint(); page_trees();
  directories(); interrupted_directory(); repeated_page();
  if(argc==2) {
    real_file(argv[1],"pdf-reader-links.pdf",1,NULL);
    real_file(argv[1],"pdf-reader-links.pdf",13,NULL);
    real_file(argv[1],"pdf-ppt/deck.pdf",769,NULL);
    if(exr_pdf_crypto_available()) real_file(argv[1],"pdf-crypto/r4-objects.pdf",31,"reader");
  }
  puts("PDF streaming passed");
  return 0;
}
