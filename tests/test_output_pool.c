/* SPDX-License-Identifier: MIT */
#include "exreader.h"
#include "../src/base_internal.h"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static unsigned checks;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"line %d: %s\n",__LINE__,#x); exit(1); } } while(0)

typedef struct { void (*fn)(void *); void *arg; } thread_call;
#ifdef _WIN32
#include <windows.h>
static DWORD WINAPI thread_main(LPVOID argument) {
  thread_call *call=argument; call->fn(call->arg); return 0;
}
static int run_thread(void (*fn)(void *),void *arg) {
  thread_call call={fn,arg}; HANDLE thread=CreateThread(NULL,0,thread_main,&call,0,NULL);
  if(!thread) return 0;
  DWORD waited=WaitForSingleObject(thread,30000); CloseHandle(thread);
  return waited==WAIT_OBJECT_0;
}
#else
#include <pthread.h>
static void *thread_main(void *argument) {
  thread_call *call=argument; call->fn(call->arg); return NULL;
}
static int run_thread(void (*fn)(void *),void *arg) {
  pthread_t thread; thread_call call={fn,arg};
  if(pthread_create(&thread,NULL,thread_main,&call)) return 0;
  return pthread_join(thread,NULL)==0;
}
#endif

static void release_buffer(void *pixels) {
  if(!exr_output_bitmap_release(pixels)) free(pixels);
}

static void basic_contract(void) {
  exr_output_bitmap_shutdown();
  CHECK(exr_output_bitmap_alloc(0)==NULL);
  CHECK(exr_output_bitmap_release(NULL)==0);
  CHECK(exr_output_bitmap_idle_bytes()==0);
  size_t sizes[4]={257,4096,65537,1048576};
  void *buffers[4];
  for(unsigned i=0;i<4;i++) {
    buffers[i]=exr_output_bitmap_alloc(sizes[i]);
    CHECK(buffers[i]);
    memset(buffers[i],(int)(0x40+i),sizes[i]);
  }
  for(unsigned i=0;i<4;i++) {
    int pooled=exr_output_bitmap_release(buffers[i]);
#ifdef _WIN32
    CHECK(pooled==1);
#else
    CHECK(pooled==0);
    free(buffers[i]);
#endif
  }
#ifdef _WIN32
  CHECK(exr_output_bitmap_idle_bytes()>0 && exr_output_bitmap_idle_bytes()<=16u*1024*1024);
  void *reused=exr_output_bitmap_alloc(65537);
  CHECK(reused);
  memset(reused,0x7e,65537);
  CHECK(exr_output_bitmap_release(reused)==1);
#endif
  exr_output_bitmap_shutdown();
  CHECK(exr_output_bitmap_idle_bytes()==0);
}

#ifdef _WIN32
static void windows_capacity_and_idle_cap(void) {
  exr_output_bitmap_shutdown();
  /* Eight active slots are tracked; the ninth allocation must fall back to
     CRT storage and release must leave it to the caller. */
  void *held[8];
  for(unsigned i=0;i<8;i++) {
    held[i]=exr_output_bitmap_alloc(4096);
    CHECK(held[i]);
    memset(held[i],0x20+i,4096);
  }
  void *extra=exr_output_bitmap_alloc(4096);
  CHECK(extra);
  memset(extra,0xee,4096);
  CHECK(exr_output_bitmap_release(extra)==0);
  free(extra);
  for(unsigned i=0;i<8;i++) {
    const unsigned char *p=held[i];
    CHECK(p[0]==0x20+i && p[4095]==0x20+i);
    CHECK(exr_output_bitmap_release(held[i])==1);
  }
  exr_output_bitmap_shutdown();
  CHECK(exr_output_bitmap_idle_bytes()==0);

  /* A page larger than the idle budget is returned to the OS immediately. */
  size_t large=20u*1024*1024;
  void *page=exr_output_bitmap_alloc(large);
  CHECK(page);
  ((unsigned char *)page)[0]=0x5a;
  ((unsigned char *)page)[large-1]=0xa5;
  CHECK(exr_output_bitmap_release(page)==1);
  CHECK(exr_output_bitmap_idle_bytes()==0);

  /* Multiple idle pages are bounded by both the slot count and byte cap. */
  size_t eight=8u*1024*1024;
  void *pages[3];
  for(unsigned i=0;i<3;i++) {
    pages[i]=exr_output_bitmap_alloc(eight);
    CHECK(pages[i]);
    memset(pages[i],0x60+i,eight);
  }
  for(unsigned i=0;i<3;i++) CHECK(exr_output_bitmap_release(pages[i])==1);
  CHECK(exr_output_bitmap_idle_bytes()>0 && exr_output_bitmap_idle_bytes()<=16u*1024*1024);
  exr_output_bitmap_shutdown();
  CHECK(exr_output_bitmap_idle_bytes()==0);
}
#endif

typedef struct { exr_bitmap *bitmap; } free_call;
static void release_on_other_thread(void *argument) {
  free_call *call=argument; exr_bitmap_free(call->bitmap);
}
static void cross_thread_release(void) {
  exr_output_bitmap_shutdown();
  size_t size=1024u*1024u;
  void *pixels=exr_output_bitmap_alloc(size);
  CHECK(pixels);
  memset(pixels,0xa5,size);
  exr_bitmap bitmap={512,512,2048,pixels,4};
  free_call call={&bitmap};
  CHECK(run_thread(release_on_other_thread,&call));
  CHECK(bitmap.pixels==NULL && bitmap.width==0 && bitmap.height==0);
#ifdef _WIN32
  CHECK(exr_output_bitmap_idle_bytes()==size);
  void *again=exr_output_bitmap_alloc(size);
  CHECK(again==pixels);
  CHECK(exr_output_bitmap_release(again)==1);
#endif
  exr_output_bitmap_shutdown();
}

typedef struct { unsigned id; int ok; } worker;
static void stress_worker(void *argument) {
  worker *w=argument;
  static const size_t sizes[4]={2048,4096,8192,32768};
  w->ok=1;
  for(unsigned round=0;round<300;round++) {
    void *buffers[4]={0};
    for(unsigned k=0;k<4;k++) {
      buffers[k]=exr_output_bitmap_alloc(sizes[k]);
      if(!buffers[k]) { w->ok=0; goto release; }
      memset(buffers[k],(int)((w->id*37u+round*7u+k+1u)&255u),sizes[k]);
    }
    for(unsigned k=0;k<4;k++) {
      const unsigned char *p=buffers[k];
      unsigned char want=(unsigned char)((w->id*37u+round*7u+k+1u)&255u);
      if(p[0]!=want || p[sizes[k]/2]!=want || p[sizes[k]-1]!=want) { w->ok=0; goto release; }
    }
release:
    for(unsigned k=0;k<4;k++) if(buffers[k]) release_buffer(buffers[k]);
    if(!w->ok) return;
  }
}
static void multithreaded_stress(void) {
  exr_output_bitmap_shutdown();
  worker workers[4]={{0,0},{1,0},{2,0},{3,0}};
  for(unsigned i=0;i<4;i++) CHECK(run_thread(stress_worker,&workers[i]));
  for(unsigned i=0;i<4;i++) CHECK(workers[i].ok);
  exr_output_bitmap_shutdown();
  CHECK(exr_output_bitmap_idle_bytes()==0);
}

int main(void) {
  basic_contract();
#ifdef _WIN32
  windows_capacity_and_idle_cap();
#endif
  cross_thread_release();
  multithreaded_stress();
  printf("%u output bitmap pool checks passed\n",checks);
  return 0;
}
