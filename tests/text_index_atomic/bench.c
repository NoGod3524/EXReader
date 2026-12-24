/* SPDX-License-Identifier: MIT */
/* One independent process per observation. The Python runner supplies a fresh
   copy of a closed, checkpointed seed and the two versions of the same EPUB. */
#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif
#include "lab.h"
#include <exr/layout.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#ifdef _WIN32
#include <windows.h>
#include <psapi.h>
#else
#include <time.h>
#endif

static exr_error err;
#define CHECK(c) do { if(!(c)) { fprintf(stderr,"%d: %s (%d %s)\n",__LINE__,#c,err.code,err.message); exit(1); } } while(0)
#define OK(call) CHECK((call)==EXR_OK)
#define MARK "EXRdelta"
enum { WIDTH=1024 };
static double now(void) {
#ifdef _WIN32
  LARGE_INTEGER ticks,freq;
  QueryPerformanceCounter(&ticks); QueryPerformanceFrequency(&freq);
  return 1000.0*ticks.QuadPart/freq.QuadPart;
#else
  struct timespec ts;
  CHECK(!clock_gettime(CLOCK_MONOTONIC,&ts));
  return 1000.0*ts.tv_sec+ts.tv_nsec*1e-6;
#endif
}
static long long io_bytes(void) {
#ifdef _WIN32
  IO_COUNTERS io;
  CHECK(GetProcessIoCounters(GetCurrentProcess(),&io));
  return (long long)io.WriteTransferCount;
#else
  return -1;
#endif
}
static long long peak_rss(void) {
#ifdef _WIN32
  PROCESS_MEMORY_COUNTERS m;
  CHECK(GetProcessMemoryInfo(GetCurrentProcess(),&m,sizeof(m)));
  return (long long)m.PeakWorkingSetSize;
#else
  return -1;
#endif
}
static long long wal(const char *db) {
  char name[4096]; struct stat st;
  CHECK(strlen(db)+5<sizeof(name)); snprintf(name,sizeof(name),"%s-wal",db);
  return stat(name,&st)==0 ? (long long)st.st_size : 0;
}
static void *copy(const void *s,size_t n) {
  CHECK(n<64u*1024*1024 && (s || !n));
  char *p=malloc(n+1); CHECK(p);
  if(n) memcpy(p,s,n);
  p[n]=0; return p;
}
typedef struct {
  size_t n,k,*spine,*slots,calls,bytes,new_bytes,touched_bytes;
  saved_row *old;
  char **edited;
  exr_publication *original,*revision;
  exr_document *current;
  int sparse;
  double extract;
} host;

/* The seed is a new, empty source. Verify rowids 1..N when it is created.
   Regenerating the old bytes here models a host that kept the confirmed input.
   Report the cost separately so it cannot disappear in a cold-start estimate. */
static void prepare(host *h,const char *book,const char *events,unsigned seed) {
  size_t i,count=h->n;
  const exr_part *parts=NULL;
  if(book) {
    OK(exr_publication_open(book,&h->original,&err));
    parts=exr_publication_parts(h->original,&count);
    CHECK(parts);
  }
  CHECK(count && count<=100000);
  h->spine=calloc(count,sizeof(*h->spine)); CHECK(h->spine);
  h->n=0;
  for(i=0;i<count;i++) if(!parts || parts[i].in_reading_order) h->spine[h->n++]=i;
  CHECK(h->n && h->k<=h->n);
  h->old=calloc(h->n,sizeof(*h->old)); h->edited=calloc(h->n,sizeof(*h->edited));
  h->slots=calloc(h->n,sizeof(*h->slots)); CHECK(h->old && h->edited && h->slots);
  for(i=0;i<h->n;i++) {
    char id[48],body[WIDTH]; const char *text=body; size_t size=WIDTH;
    exr_document *d=NULL;
    snprintf(id,sizeof(id),"part-%zu",h->spine[i]);
    if(book) {
      OK(exr_publication_load(h->original,h->spine[i],&d,&err));
      text=exr_document_text(d,&size);
    } else {
      /* Reproducible English-like words with per-row variation. */
      static const char words[]="index document reading chapter display library text page example number ";
      size_t at=0;
      while(at<WIDTH) {
        size_t len=sizeof(words)-1<WIDTH-at ? sizeof(words)-1 : WIDTH-at;
        memcpy(body+at,words,len); seed=1664525u*seed+1013904223u;
        if(len>9) { body[at+6]=(char)('a'+seed%26); body[at+8]=(char)('0'+seed%10); }
        at+=len;
      }
      memcpy(body,"EXRprior",8);
    }
    h->old[i].rowid=(sqlite3_int64)i+1;
    h->old[i].value.id=copy(id,strlen(id));
    h->old[i].value.text=copy(text,size);
    h->old[i].value.size=size;
    h->bytes+=size; exr_document_free(d);
  }
  for(i=0;i<h->k;i++) {
    size_t slot=(size_t)(((2*(uint64_t)i+1)*h->n)/(2*h->k));
    if(book) {
      char *end;
      slot=strtoul(events,&end,10);
      CHECK(end!=events && slot<h->n && (!i || h->slots[i-1]<slot));
      CHECK(*end==(i+1<h->k ? ',' : '\0'));
      events=*end ? end+1 : end;
    }
    h->slots[i]=slot;
    if(!book) {
      h->edited[slot]=copy(h->old[slot].value.text,WIDTH);
      memcpy(h->edited[slot],MARK,sizeof(MARK)-1);
    }
  }
  CHECK(!events || !*events);
}
static void open_revision(host *h,const char *path) {
  size_t m,n,i; const exr_part *old,*next;
  OK(exr_publication_open(path,&h->revision,&err));
  old=exr_publication_parts(h->original,&m); next=exr_publication_parts(h->revision,&n);
  CHECK(next && m==n);
  for(i=0;i<m;i++) {
    CHECK(old[i].in_reading_order==next[i].in_reading_order);
    CHECK(old[i].path && next[i].path && !strcmp(old[i].path,next[i].path));
    CHECK((!old[i].id && !next[i].id) || (old[i].id && next[i].id && !strcmp(old[i].id,next[i].id)));
  }
}
static exr_status provide(void *ctx,size_t at,exr_text_part *out,int *found,exr_error *e) {
  host *h=ctx; size_t slot;
  h->calls++;
  *found=at<(h->sparse ? h->k : h->n);
  if(h->current) {
    double start=now();
    exr_document_free(h->current); h->current=NULL;
    h->extract+=now()-start;
  }
  if(!*found) return EXR_OK;
  slot=h->sparse ? h->slots[at] : at;
  *out=h->old[slot].value;
  if(h->revision) {
    double start=now();
    exr_status s=exr_publication_load(h->revision,h->spine[slot],&h->current,e);
    if(s!=EXR_OK) return s;
    out->text=exr_document_text(h->current,&out->size);
    h->extract+=now()-start;
  } else if(h->edited[slot]) out->text=h->edited[slot];
  return EXR_OK;
}
static void release(host *h) {
  for(size_t i=0;i<h->n;i++) {
    free((void *)h->old[i].value.id); free((void *)h->old[i].value.text); free(h->edited[i]);
  }
  free(h->old); free(h->spine); free(h->slots); free(h->edited);
  exr_document_free(h->current); exr_publication_free(h->revision); exr_publication_free(h->original);
}

static int changed(const exr_text_part *p,const exr_text_part *q) {
  return p->size!=q->size || (p->size && memcmp(p->text,q->text,p->size)!=0);
}
static void verify(exr_text_index *index,host *h) {
  sqlite3 *db=lab_db(index);
  sqlite3_stmt *s=NULL;
  h->sparse=0;
  CHECK(sqlite3_prepare_v2(db,"SELECT id,source,part,body,has_zero FROM text_items ORDER BY id",-1,&s,NULL)==SQLITE_OK);
  size_t dirty=0;
  for(size_t i=0;i<h->n;i++) {
    exr_text_part p; int found;
    OK(provide(h,i,&p,&found,&err)); CHECK(found);
    CHECK(sqlite3_step(s)==SQLITE_ROW && sqlite3_column_int64(s,0)==h->old[i].rowid);
    CHECK(!strcmp((const char *)sqlite3_column_text(s,1),"book"));
    CHECK(!strcmp((const char *)sqlite3_column_text(s,2),p.id));
    const void *body=sqlite3_column_text(s,3);
    CHECK(body && (size_t)sqlite3_column_bytes(s,3)==p.size && (!p.size || !memcmp(body,p.text,p.size)));
    CHECK(sqlite3_column_int(s,4)==(p.size && memchr(p.text,0,p.size)!=NULL));
    h->new_bytes+=p.size;
    if(changed(&p,&h->old[i].value)) {
      CHECK(dirty<h->k && h->slots[dirty]==i); dirty++;
      h->touched_bytes+=p.size;
    }
  }
  CHECK(dirty==h->k && sqlite3_step(s)==SQLITE_DONE);
  CHECK(sqlite3_finalize(s)==SQLITE_OK);
  CHECK(sqlite3_exec(db,"INSERT INTO text_fts(text_fts,rank) VALUES('integrity-check',1)",NULL,NULL,NULL)==SQLITE_OK);
}
static void settings(sqlite3 *db,int *sync,int *page) {
  sqlite3_stmt *s=NULL;
  CHECK(sqlite3_prepare_v2(db,"SELECT journal_mode,synchronous,page_size FROM pragma_journal_mode,pragma_synchronous,pragma_page_size",-1,&s,NULL)==SQLITE_OK);
  CHECK(sqlite3_step(s)==SQLITE_ROW && !strcmp((const char *)sqlite3_column_text(s,0),"wal"));
  *sync=sqlite3_column_int(s,1); *page=sqlite3_column_int(s,2);
  CHECK(sqlite3_finalize(s)==SQLITE_OK && *sync>0);
}
typedef struct { size_t count; exr_text_part *part; } queue;
static exr_status queued_part(void *ctx,size_t at,exr_text_part *p,int *found,exr_error *e) {
  queue *q=ctx; (void)e;
  *found=at<q->count;
  if(*found) *p=q->part[at];
  return EXR_OK;
}
static size_t number(const char *s) {
  char *end;
  unsigned long x=strtoul(s,&end,10);
  CHECK(*s && !*end && *s!='-' && x<=1000000000UL);
  return (size_t)x;
}
int main(int argc,char **argv) {
  host h={0}; exr_text_index *idx=NULL; exr_text_query *query=NULL;
  exr_text_hit hit; int found,writes,high,sync,page;
  CHECK(argc==6 || argc==9);
  const char *method=argv[1],*path=argv[2];
  int seed=!strcmp(method,"seed");
  h.n=number(argv[3]); h.k=number(argv[4]);
  CHECK(!seed || !h.k);
  struct stat st;
  CHECK(seed ? stat(path,&st)!=0 : stat(path,&st)==0);
  double start=now();
  prepare(&h,argc==9 ? argv[6] : NULL,argc==9 ? argv[8] : NULL,(unsigned)number(argv[5]));
  double retain=now()-start;
  CHECK(h.n==number(argv[3]) && exr_text_index_available());
  start=now();
  OK(exr_text_index_open(path,&idx,&err));
  double index_open=now()-start;
  sqlite3 *db=lab_db(idx);
  settings(db,&sync,&page);
  CHECK(sqlite3_db_status(db,SQLITE_DBSTATUS_CACHE_WRITE,&writes,&high,1)==SQLITE_OK);
  sqlite3_memory_highwater(1);
  long long before=wal(path),io=io_bytes();
  start=now();
  if(!seed && argc==9) open_revision(&h,argv[7]);
  double opened=now(),discover=0,write_start=opened,prior_extract=0;
  size_t queued=0;
  if(seed || !strcmp(method,"replace")) {
    OK(exr_text_index_replace(idx,"book",provide,&h,NULL,&err));
  } else if(!strcmp(method,"put")) {
    h.sparse=1;
    for(size_t i=0;i<h.k;i++) {
      exr_text_part p;
      OK(provide(&h,i,&p,&found,&err)); CHECK(found);
      OK(exr_text_index_put(idx,"book",p.id,p.text,p.size,NULL,&err));
    }
  } else if(!strcmp(method,"batch") || !strcmp(method,"scan")) {
    lab_snapshot base={"book",h.old,h.n};
    if(!strcmp(method,"batch")) {
      h.sparse=1;
      OK(lab_patch(idx,"book",h.k ? &base : NULL,h.slots,h.k,provide,&h,NULL,&err));
    } else {
      /* No mutation list: read the entire new revision. Copy only differences
         while the borrowed text is valid. Do not consult the oracle slots. */
      queue q={0,calloc(h.n,sizeof(*q.part))};
      size_t *slots=calloc(h.n,sizeof(*slots));
      CHECK(q.part && slots);
      for(size_t i=0;;i++) {
        exr_text_part p;
        OK(provide(&h,i,&p,&found,&err));
        if(!found) { CHECK(i==h.n); break; }
        CHECK(i<h.n && !strcmp(p.id,h.old[i].value.id));
        if(changed(&p,&h.old[i].value)) {
          slots[q.count]=i;
          q.part[q.count++]=(exr_text_part){h.old[i].value.id,copy(p.text,p.size),p.size};
          queued+=p.size;
        }
      }
      prior_extract=h.extract; write_start=now(); discover=write_start-opened;
      OK(lab_patch(idx,"book",&base,slots,q.count,queued_part,&q,NULL,&err));
      for(size_t i=0;i<q.count;i++) free((void *)q.part[i].text);
      free(slots); free(q.part);
    }
  } else { CHECK(0); }
  if(h.current) {
    double t=now();
    exr_document_free(h.current); h.current=NULL;
    h.extract+=now()-t;
  }
  double finish=now();
  OK(exr_text_index_query(idx,"book",MARK,sizeof(MARK)-1,NULL,&query,&err));
  OK(exr_text_query_next(query,&hit,&found,&err));
  double first=now()-finish;
  long long written=io_bytes()-io;
  long long rss=peak_rss(),growth=wal(path)-before;
  sqlite3_int64 peak=sqlite3_memory_highwater(0);
  CHECK(sqlite3_db_status(db,SQLITE_DBSTATUS_CACHE_WRITE,&writes,&high,0)==SQLITE_OK);
  /* No observation is emitted until we check the complete new source, including
     omissions from the event manifest, row order and external-content FTS. */
  for(size_t i=0;i<h.k;i++) {
    CHECK(found && !strcmp(hit.part,h.old[h.slots[i]].value.id));
    CHECK(hit.end-hit.start==sizeof(MARK)-1 && !memcmp(hit.text+hit.start,MARK,sizeof(MARK)-1));
    OK(exr_text_query_next(query,&hit,&found,&err));
  }
  CHECK(!found); exr_text_query_free(query);
  double extract=h.extract;
  size_t calls=h.calls;
  verify(idx,&h);
  exr_text_index_close(idx);
  printf("{\"n\":%zu,\"k\":%zu,\"bytes\":%zu,\"calls\":%zu,\"queued\":%zu,"
         "\"new_bytes\":%zu,\"touched_bytes\":%zu,"
         "\"retain_ms\":%.6f,\"index_open_ms\":%.6f,\"open_ms\":%.6f,\"discover_ms\":%.6f,\"extract_ms\":%.6f,"
         "\"write_ms\":%.6f,\"total_ms\":%.6f,\"first_ms\":%.6f,"
         "\"wal_bytes\":%lld,\"io_bytes\":%lld,\"cache_writes\":%d,\"sqlite_peak\":%lld,"
         "\"peak_rss\":%lld,\"sqlite\":\"%s\",\"sync\":%d,\"page_size\":%d}\n",
         h.n,h.k,h.bytes,calls,queued,h.new_bytes,h.touched_bytes,retain,index_open,opened-start,discover,extract,
         finish-write_start-(extract-prior_extract),finish-start,first,
         growth,io<0 ? -1 : written,writes,(long long)peak,rss,sqlite3_libversion(),sync,page);
  release(&h);
  return 0;
}
