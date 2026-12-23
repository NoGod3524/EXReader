/* SPDX-License-Identifier: MIT */
/* Windows-only integration test: loading and unloading the shared library
   must release idle fixed-page output pool storage. */
#ifndef _WIN32
int main(void) { return 0; }
#else
#define EXR_STATIC
#include "exreader.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>
#include <psapi.h>

static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s\n",__LINE__,#x); exit(1); } } while(0)

typedef exr_status (*open_memory_fn)(exr_format,const void*,size_t,const exr_fixed_open_options*,exr_fixed_document**,exr_error*);
typedef exr_status (*render_fn)(exr_fixed_document*,size_t,double,const exr_fixed_render_options*,exr_bitmap*,exr_error*);
typedef void (*bitmap_free_fn)(exr_bitmap*);
typedef void (*fixed_free_fn)(exr_fixed_document*);

static size_t make_pdf(char *out,size_t capacity) {
  static const char content[]="0 0 1 rg 0 0 600 800 re f\n";
  size_t length=0,offset[5]={0},xref;
#define APPEND(...) do { int n_=snprintf(out+length,capacity-length,__VA_ARGS__); \
  CHECK(n_>0 && (size_t)n_<capacity-length); length+=(size_t)n_; } while(0)
  APPEND("%%PDF-1.4\n");
  offset[1]=length; APPEND("1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
  offset[2]=length; APPEND("2 0 obj\n<< /Type /Pages /Count 1 /Kids [3 0 R] >>\nendobj\n");
  offset[3]=length; APPEND("3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R >>\nendobj\n");
  offset[4]=length; APPEND("4 0 obj\n<< /Length %zu >>\nstream\n%s\nendstream\nendobj\n",sizeof(content)-1,content);
  xref=length; APPEND("xref\n0 5\n0000000000 65535 f \n");
  for(unsigned i=1;i<=4;i++) APPEND("%010zu 00000 n \n",offset[i]);
  APPEND("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n%zu\n%%%%EOF\n",xref);
#undef APPEND
  return length;
}

typedef struct {
  open_memory_fn open;
  render_fn render;
  bitmap_free_fn bitmap_free;
  fixed_free_fn fixed_free;
  const char *pdf;
  size_t pdf_size;
  int ok;
} dll_worker;

static DWORD WINAPI dll_worker_main(LPVOID argument) {
  dll_worker *worker=argument;
  exr_fixed_document *document=NULL;
  exr_bitmap bitmap={0};
  exr_error error={0};
  int ok=worker->open(EXR_PDF,worker->pdf,worker->pdf_size,NULL,&document,&error)==EXR_OK &&
    worker->render(document,0,1.0,NULL,&bitmap,&error)==EXR_OK &&
    bitmap.pixels && bitmap.width==600 && bitmap.height==800 && bitmap.channels==4 &&
    bitmap.pixels[0]==0 && bitmap.pixels[1]==0 && bitmap.pixels[2]==255 && bitmap.pixels[3]==255;
  if(bitmap.pixels) worker->bitmap_free(&bitmap);
  if(document) worker->fixed_free(document);
  worker->ok=ok;
  return 0;
}

static int concurrent_cycle(const char *path,const char *pdf,size_t pdf_size) {
  int wide=(int)MultiByteToWideChar(CP_UTF8,0,path,-1,NULL,0);
  if(wide<=0) return 0;
  wchar_t *wpath=malloc((size_t)wide*sizeof(*wpath));
  if(!wpath) return 0;
  if(!MultiByteToWideChar(CP_UTF8,0,path,-1,wpath,wide)) { free(wpath); return 0; }
  HMODULE module=LoadLibraryW(wpath);
  free(wpath);
  if(!module) return 0;
  union { FARPROC proc; open_memory_fn fn; } open_proc;
  union { FARPROC proc; render_fn fn; } render_proc;
  union { FARPROC proc; bitmap_free_fn fn; } bitmap_proc;
  union { FARPROC proc; fixed_free_fn fn; } fixed_proc;
  open_proc.proc=GetProcAddress(module,"exr_fixed_open_memory");
  render_proc.proc=GetProcAddress(module,"exr_fixed_render");
  bitmap_proc.proc=GetProcAddress(module,"exr_bitmap_free");
  fixed_proc.proc=GetProcAddress(module,"exr_fixed_free");
  int ok=open_proc.fn && render_proc.fn && bitmap_proc.fn && fixed_proc.fn;
  dll_worker workers[4]={{open_proc.fn,render_proc.fn,bitmap_proc.fn,fixed_proc.fn,pdf,pdf_size,0},
    {open_proc.fn,render_proc.fn,bitmap_proc.fn,fixed_proc.fn,pdf,pdf_size,0},
    {open_proc.fn,render_proc.fn,bitmap_proc.fn,fixed_proc.fn,pdf,pdf_size,0},
    {open_proc.fn,render_proc.fn,bitmap_proc.fn,fixed_proc.fn,pdf,pdf_size,0}};
  HANDLE threads[4]={0};
  if(ok) for(unsigned i=0;i<4;i++) {
    threads[i]=CreateThread(NULL,0,dll_worker_main,&workers[i],0,NULL);
    if(!threads[i]) ok=0;
  }
  for(unsigned i=0;i<4;i++) if(threads[i]) {
    if(WaitForSingleObject(threads[i],30000)!=WAIT_OBJECT_0) ok=0;
    CloseHandle(threads[i]);
  }
  for(unsigned i=0;i<4;i++) if(!workers[i].ok) ok=0;
  if(!FreeLibrary(module)) ok=0;
  return ok;
}

static int one_cycle(const char *path,const char *pdf,size_t pdf_size) {
  int wide=(int)MultiByteToWideChar(CP_UTF8,0,path, -1,NULL,0);
  if(wide<=0) return 0;
  wchar_t *wpath=malloc((size_t)wide*sizeof(*wpath));
  if(!wpath) return 0;
  if(!MultiByteToWideChar(CP_UTF8,0,path,-1,wpath,wide)) { free(wpath); return 0; }
  HMODULE module=LoadLibraryW(wpath);
  free(wpath);
  if(!module) return 0;
  union { FARPROC proc; open_memory_fn fn; } open_proc;
  union { FARPROC proc; render_fn fn; } render_proc;
  union { FARPROC proc; bitmap_free_fn fn; } bitmap_proc;
  union { FARPROC proc; fixed_free_fn fn; } fixed_proc;
  open_proc.proc=GetProcAddress(module,"exr_fixed_open_memory");
  render_proc.proc=GetProcAddress(module,"exr_fixed_render");
  bitmap_proc.proc=GetProcAddress(module,"exr_bitmap_free");
  fixed_proc.proc=GetProcAddress(module,"exr_fixed_free");
  int ok=open_proc.fn && render_proc.fn && bitmap_proc.fn && fixed_proc.fn;
  exr_fixed_document *document=NULL;
  exr_bitmap bitmap={0};
  exr_error error={0};
  if(ok && open_proc.fn(EXR_PDF,pdf,pdf_size,NULL,&document,&error)!=EXR_OK) ok=0;
  if(ok && render_proc.fn(document,0,1.0,NULL,&bitmap,&error)!=EXR_OK) ok=0;
  if(ok && (!bitmap.pixels || bitmap.width!=600 || bitmap.height!=800 || bitmap.channels!=4)) ok=0;
  if(ok) CHECK(bitmap.pixels[0]==0 && bitmap.pixels[1]==0 && bitmap.pixels[2]==255 && bitmap.pixels[3]==255);
  if(bitmap.pixels) bitmap_proc.fn(&bitmap);
  if(document) fixed_proc.fn(document);
  if(!FreeLibrary(module)) ok=0;
  return ok;
}

static SIZE_T committed_bytes(void) {
  PROCESS_MEMORY_COUNTERS counters;
  memset(&counters,0,sizeof(counters));
  counters.cb=(DWORD)sizeof(counters);
  CHECK(GetProcessMemoryInfo(GetCurrentProcess(),&counters,sizeof(counters)));
  return counters.PagefileUsage;
}

int main(int argc,char **argv) {
  CHECK(argc==2);
  char pdf[2048];
  size_t pdf_size=make_pdf(pdf,sizeof(pdf));
  CHECK(concurrent_cycle(argv[1],pdf,pdf_size));
  SIZE_T before=0,after=0;
  const int warmup=4,measured=20;
  for(int i=0;i<warmup+measured;i++) {
    CHECK(one_cycle(argv[1],pdf,pdf_size));
    if(i==warmup-1) before=committed_bytes();
  }
  after=committed_bytes();
  SIZE_T delta=after>before ? after-before : 0;
  printf("DLL unload pool cycles=%d commit_before=%zu after=%zu delta=%zu\n",
         measured,(size_t)before,(size_t)after,(size_t)delta);
  /* Without DllMain cleanup, each unload leaks the 600x800 RGBA idle page
     (~1.9 MiB), so 20 cycles would grow commit by roughly 38 MiB. */
  CHECK(delta < (SIZE_T)8*1024*1024);
  printf("%u DLL unload pool checks passed\n",checks);
  return 0;
}
#endif
