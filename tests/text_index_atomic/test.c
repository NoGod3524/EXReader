/* SPDX-License-Identifier: MIT */
#include "lab.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#include <process.h>
#elif defined(__unix__) || defined(__APPLE__)
#include <sys/wait.h>
#include <unistd.h>
#endif

static exr_error error;
static unsigned checks,round_no;
#define CHECK(x) do { checks++; if(!(x)) { fprintf(stderr,"round %u line %d: %s (%d %s)\n",round_no,__LINE__,#x,error.code,error.message); exit(1); } } while(0)
#define OK(x) CHECK((x)==EXR_OK)
#define LEN(a) (sizeof(a)/sizeof((a)[0]))
#define PART(id,s) {id,s,sizeof(s)-1}
#define INTEGRITY "INSERT INTO text_fts(text_fts,rank) VALUES('integrity-check',1)"
enum { N=5, K=4 };
static const saved_row initial[N]={
  {1,PART("","all OLD first 北京市")},{3,PART("b","all OLD second")},
  {5,PART("頁","all OLD before\0legacy")},{6,PART("d","")},{7,PART("keep","all keep banana")}
};
static const saved_row other[]={{2,PART("","all B one")},{4,PART("b","all B two")}};
static const exr_text_part edits[K]={
  PART("","all NEW 中文字 日本語 😀 banana \"字\""),{"b",NULL,0},
  PART("頁","all NEW 😀😀😀"),PART("d","all NEW x\0tail abcabc")
};
static const size_t slots[K]={0,1,2,3};
static const lab_snapshot baseline={"A",initial,N};
static char path[128];

static exr_text_index *open_index(const char *file) {
  exr_text_index *i=NULL;
  OK(exr_text_index_open(file,&i,&error)); return i;
}
static void sql(exr_text_index *i,const char *s) {
  int rc=sqlite3_exec(lab_db(i),s,NULL,NULL,NULL);
  if(rc!=SQLITE_OK) fprintf(stderr,"%s\n",sqlite3_errmsg(lab_db(i)));
  CHECK(rc==SQLITE_OK);
}
static int value(exr_text_index *i,const char *sql_text) {
  sqlite3_stmt *s=NULL;
  CHECK(sqlite3_prepare_v2(lab_db(i),sql_text,-1,&s,NULL)==SQLITE_OK);
  CHECK(sqlite3_step(s)==SQLITE_ROW);
  int result=sqlite3_column_int(s,0);
  CHECK(sqlite3_finalize(s)==SQLITE_OK); return result;
}
static void put(exr_text_index *i,const char *source,exr_text_part p) {
  OK(exr_text_index_put(i,source,p.id,p.text,p.size,NULL,&error));
}
static void seed(exr_text_index *i) {
  for(size_t j=0;j<N;j++) {
    put(i,"A",initial[j].value);
    if(j<LEN(other)) put(i,"B",other[j].value);
  }
}
static int hits(exr_text_index *i,const char *word) {
  exr_text_query *q=NULL; exr_text_hit h; int found,count=0;
  OK(exr_text_index_query(i,"A",word,strlen(word),NULL,&q,&error));
  for(;;) { OK(exr_text_query_next(q,&h,&found,&error)); if(!found) break; count++; }
  exr_text_query_free(q); return count;
}
/* Negative controls: two public commits can leave a mixed revision, and
   changing just the external content leaves stale postings despite KMP. */
static void controls(void) {
  exr_text_index *i=open_index(":memory:");
  put(i,"A",(exr_text_part)PART("a","old")); put(i,"A",(exr_text_part)PART("b","old"));
  put(i,"A",(exr_text_part)PART("a","new"));
  CHECK(exr_text_index_put(i,"A","b","\xff",1,NULL,&error)==EXR_ENCODING);
  CHECK(hits(i,"old")==1 && hits(i,"new")==1);
  sql(i,INTEGRITY);
  sql(i,"UPDATE text_items SET body='fresh' WHERE part='b'");
  CHECK(!hits(i,"fresh") && hits(i,"fr")==1);
  CHECK(value(i,"SELECT count(*) FROM text_fts WHERE text_fts MATCH 'old'")==1);
  CHECK((sqlite3_exec(lab_db(i),INTEGRITY,NULL,NULL,NULL)&255)==SQLITE_CORRUPT);
  exr_text_index_close(i);
}
static exr_status full(void *ctx,size_t at,exr_text_part *p,int *found,exr_error *e) {
  const saved_row *rows=ctx; (void)e;
  *found=rows && at<N; if(*found) *p=rows[at].value;
  return EXR_OK;
}
static void check_rows(exr_text_index *i,const saved_row *rows) {
  sqlite3_stmt *s=NULL; size_t a=0,b=0;
  CHECK(sqlite3_prepare_v2(lab_db(i),"SELECT id,source,part,body,has_zero FROM text_items ORDER BY id",-1,&s,NULL)==SQLITE_OK);
  for(size_t j=1;j<=N+LEN(other);j++) {
    int is_b=j==2 || j==4;
    const saved_row *r=is_b ? &other[b++] : &rows[a++];
    const exr_text_part *p=&r->value;
    CHECK(sqlite3_step(s)==SQLITE_ROW && sqlite3_column_int64(s,0)==r->rowid);
    CHECK(!strcmp((const char *)sqlite3_column_text(s,1),is_b ? "B" : "A"));
    CHECK(!strcmp((const char *)sqlite3_column_text(s,2),p->id));
    const void *body=sqlite3_column_text(s,3);
    CHECK(body && (size_t)sqlite3_column_bytes(s,3)==p->size && (!p->size || !memcmp(body,p->text,p->size)));
    CHECK(sqlite3_column_int(s,4)==(p->size && memchr(p->text,0,p->size)!=NULL));
  }
  CHECK(sqlite3_step(s)==SQLITE_DONE && sqlite3_finalize(s)==SQLITE_OK);
  sql(i,INTEGRITY);
}
/* Independent, byte-at-a-time, overlapping oracle. Never sort query results.
   The rebuilt reference has both B rows first, unlike the patched file. */
static void oracle(exr_text_index *i,const saved_row *rows,const char *source,int rebuilt) {
  static const struct { const char *s; size_t n; } terms[]={
#define WORD(s) {s,sizeof(s)-1}
    WORD("OLD"),WORD("NEW"),WORD("all"),WORD("keep"),WORD("北京市"),WORD("中文"),
    WORD("日本語"),WORD("😀"),WORD("😀😀😀"),WORD("ana"),WORD("a"),WORD("字"),
    WORD("\"字\""),WORD("\0"),WORD("x\0t"),WORD("tail"),WORD("legacy"),WORD("abc")
#undef WORD
  };
  for(size_t t=0;t<LEN(terms);t++) {
    exr_text_query *q=NULL; exr_text_hit hit; int found; size_t a=0,b=0,n=terms[t].n;
    OK(exr_text_index_query(i,source,terms[t].s,n,NULL,&q,&error));
    for(size_t j=1;j<=N+LEN(other);j++) {
      int is_b=rebuilt ? j<=LEN(other) : j==2 || j==4;
      const exr_text_part *p=is_b ? &other[b++].value : &rows[a++].value;
      if(source && is_b) continue;
      for(size_t at=0;at+n<=p->size;at++) {
        if(memcmp((const char *)p->text+at,terms[t].s,n)) continue;
        OK(exr_text_query_next(q,&hit,&found,&error));
        CHECK(found && !strcmp(hit.source,is_b ? "B" : "A") && !strcmp(hit.part,p->id));
        CHECK(hit.start==at && hit.end==at+n && hit.text_size==p->size && !memcmp(hit.text,p->text,p->size));
      }
    }
    OK(exr_text_query_next(q,&hit,&found,&error)); CHECK(!found);
    exr_text_query_free(q);
  }
}
static void compare(exr_text_index *i,exr_text_index *ref,saved_row *rows) {
  check_rows(i,rows);
  OK(exr_text_index_replace(ref,"A",full,rows,NULL,&error)); sql(ref,INTEGRITY);
  oracle(i,rows,"A",0); oracle(ref,rows,"A",1);
  oracle(i,rows,NULL,0); oracle(ref,rows,NULL,1);
}

enum { NORMAL, FAIL_STATUS, FAIL_LOCAL, BAD_FOUND, INTERRUPT };
typedef struct {
  exr_text_index *writer,*observer;
  exr_text_part parts[N];
  size_t count,calls;
  int mode;
  char id[32],body[128];
} feed;
static feed input(void) {
  feed f={0}; f.count=K;
  memcpy(f.parts,edits,sizeof(edits)); return f;
}
static exr_status provide(void *ctx,size_t at,exr_text_part *out,int *found,exr_error *e) {
  feed *f=ctx; f->calls++;
  memset(f->body,0xdd,sizeof(f->body)); memset(f->id,0xdd,sizeof(f->id));
  if(f->observer) {
    exr_text_query *q=NULL; exr_error local;
    CHECK(!sqlite3_get_autocommit(lab_db(f->writer)));
    CHECK(hits(f->observer,"OLD")==3 && hits(f->observer,"NEW")==0);
    CHECK(exr_text_index_query(f->writer,NULL,"old",3,NULL,&q,&local)==EXR_ARGUMENT && !q);
    CHECK(exr_text_index_remove(f->writer,"A",NULL,NULL,&local)==EXR_ARGUMENT);
    CHECK(lab_patch(f->writer,"A",NULL,NULL,0,NULL,NULL,NULL,&local)==EXR_ARGUMENT);
  }
  if(at==1) {
    if(f->mode==FAIL_STATUS) return EXR_IO;
    if(f->mode==FAIL_LOCAL) { e->code=EXR_FORMAT; strcpy(e->message,"chapter failed"); return EXR_OK; }
    if(f->mode==BAD_FOUND) { *found=2; return EXR_OK; }
    if(f->mode==INTERRUPT) {
      CHECK(!sqlite3_get_autocommit(lab_db(f->writer)));
      CHECK(value(f->writer,"SELECT count(*) FROM text_items WHERE id=1 AND body LIKE '%NEW%'")==1);
      CHECK(sqlite3_db_cacheflush(lab_db(f->writer))==SQLITE_OK);
      _Exit(73);
    }
  }
  *found=at<f->count;
  if(!*found) return EXR_OK;
  *out=f->parts[at];
  if(out->id && strlen(out->id)<sizeof(f->id)) { strcpy(f->id,out->id); out->id=f->id; }
  if(out->text && out->size<=sizeof(f->body)) { memcpy(f->body,out->text,out->size); out->text=f->body; }
  return EXR_OK;
}
static exr_status apply(exr_text_index *i,feed *f,const exr_control *control) {
  f->writer=i;
  return lab_patch(i,"A",&baseline,slots,K,provide,f,control,&error);
}
static void intact(exr_text_index *i) {
  sqlite3 *db=lab_db(i);
  CHECK(sqlite3_get_autocommit(db));
  for(sqlite3_stmt *s=sqlite3_next_stmt(db,NULL);s;s=sqlite3_next_stmt(db,s)) CHECK(!sqlite3_stmt_busy(s));
  sql(i,"WITH RECURSIVE t(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM t WHERE x<3000) SELECT sum(x) FROM t");
  CHECK(hits(i,"OLD")==3 && !hits(i,"NEW")); check_rows(i,initial);
  OK(exr_text_index_remove(i,"absent",NULL,NULL,&error));
  exr_text_index *r=open_index(path); check_rows(r,initial); exr_text_index_close(r);
}
static void rejected(exr_text_index *i,feed f,exr_status expected) {
  CHECK(apply(i,&f,NULL)==expected && error.code==expected);
  if(f.mode==FAIL_LOCAL) CHECK(!strcmp(error.message,"chapter failed"));
  intact(i);
}
static void invalid(exr_text_index *i) {
  char long_id[4098]; memset(long_id,'z',sizeof(long_id)-1); long_id[4097]=0;
  const struct { exr_text_part part; exr_status result; } cases[]={
    {PART("missing","new"),EXR_ARGUMENT},{PART("","repeated"),EXR_ARGUMENT},
    {PART("頁","wrong slot"),EXR_ARGUMENT},{PART(NULL,"new"),EXR_ARGUMENT},
    {PART(long_id,"x"),EXR_LIMIT},{PART("\xff","x"),EXR_ENCODING},
    {PART("b","\xff"),EXR_ENCODING},{{"b",NULL,3},EXR_ARGUMENT},{{"b","x",64u*1024*1024},EXR_LIMIT}
  };
  for(size_t j=0;j<LEN(cases);j++) {
    feed f=input(); f.parts[1]=cases[j].part;
    rejected(i,f,cases[j].result);
  }
  feed f=input(); f.mode=FAIL_STATUS; rejected(i,f,EXR_IO);
  f.mode=FAIL_LOCAL; rejected(i,f,EXR_FORMAT);
  f.mode=BAD_FOUND; rejected(i,f,EXR_ARGUMENT);
  f=input(); f.count=K-1; rejected(i,f,EXR_ARGUMENT);
  f.count=K+1; rejected(i,f,EXR_ARGUMENT);
  size_t bad[K]={0,0,2,3}; f=input(); f.parts[1]=edits[0];
  CHECK(lab_patch(i,"A",&baseline,bad,K,provide,&f,NULL,&error)==EXR_ARGUMENT);
  intact(i); bad[1]=N;
  CHECK(lab_patch(i,"A",&baseline,bad,K,provide,&f,NULL,&error)==EXR_ARGUMENT);
  intact(i);
  CHECK(lab_patch(NULL,"A",&baseline,slots,K,provide,&f,NULL,&error)==EXR_ARGUMENT);
  CHECK(lab_patch(i,"",&baseline,slots,K,provide,&f,NULL,&error)==EXR_ARGUMENT);
  CHECK(lab_patch(i,"B",&baseline,slots,K,provide,&f,NULL,&error)==EXR_ARGUMENT);
  CHECK(lab_patch(i,"A",NULL,slots,K,provide,&f,NULL,&error)==EXR_ARGUMENT);
  CHECK(lab_patch(i,"A",&baseline,NULL,K,provide,&f,NULL,&error)==EXR_ARGUMENT);
  CHECK(lab_patch(i,"A",&baseline,slots,K,NULL,&f,NULL,&error)==EXR_ARGUMENT);
  CHECK(lab_patch(i,"A",&baseline,slots,100001,provide,&f,NULL,&error)==EXR_LIMIT);
  f=input();
  OK(lab_patch(i,"A",NULL,NULL,0,provide,&f,NULL,&error));
  OK(lab_patch(i,"A",&baseline,NULL,0,NULL,NULL,NULL,&error));
  CHECK(!f.calls); intact(i);
}
typedef struct { int point,stop,calls; } interruption;
static int cancelled(void *ctx) {
  interruption *s=ctx; s->calls++; return s->stop;
}
static void progress(void *ctx,exr_stage stage,uint64_t completed,uint64_t total) {
  interruption *s=ctx; CHECK(stage==EXR_STAGE_READ);
  if(s->point==K ? total==K && completed==K : !total && completed==(uint64_t)s->point) s->stop=1;
}
static void updated(void *ctx,int op,const char *db,const char *table,sqlite3_int64 rowid) {
  (void)db;
  if(op==SQLITE_UPDATE && rowid==3 && !strcmp(table,"text_items")) ((interruption *)ctx)->stop=1;
}
static void failures(exr_text_index *i) {
  const int points[]={0,1,K};
  interruption s={0};
  exr_control ctl={cancelled,progress,&s};
  for(size_t j=0;j<LEN(points);j++) {
    feed f=input();
    s=(interruption){points[j],0,0};
    CHECK(apply(i,&f,&ctl)==EXR_CANCELLED && error.code==EXR_CANCELLED);
    CHECK(f.calls==(size_t)(points[j]==K ? K+1 : points[j]));
    int calls=s.calls;
    intact(i); CHECK(calls==s.calls);
  }
  /* Interrupt a running SQLite VM after the second update, before control
     returns to the provider. A leaked progress handler would break intact(). */
  sql(i,"CREATE TRIGGER spin AFTER UPDATE ON text_items WHEN new.id=3 BEGIN "
        "SELECT sum(x) FROM (WITH RECURSIVE t(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM t WHERE x<3000) SELECT x FROM t); END");
  s=(interruption){-1,0,0};
  sqlite3_update_hook(lab_db(i),updated,&s);
  feed f=input(); CHECK(apply(i,&f,&ctl)==EXR_CANCELLED && s.stop && f.calls==2);
  CHECK(!strcmp(error.message,sqlite3_errstr(SQLITE_INTERRUPT)));
  sqlite3_update_hook(lab_db(i),NULL,NULL);
  int calls=s.calls; intact(i); CHECK(calls==s.calls); sql(i,"DROP TRIGGER spin");
  sql(i,"CREATE TRIGGER fail_write BEFORE UPDATE ON text_items WHEN old.id=3 BEGIN SELECT RAISE(ABORT,'second write'); END");
  f=input(); CHECK(apply(i,&f,NULL)==EXR_DATABASE && f.calls==2 && strstr(error.message,"second write"));
  intact(i); sql(i,"DROP TRIGGER fail_write");
  sql(i,"CREATE TRIGGER skip_write BEFORE UPDATE ON text_items WHEN old.id=3 BEGIN SELECT RAISE(IGNORE); END");
  rejected(i,input(),EXR_DATABASE); sql(i,"DROP TRIGGER skip_write");
  sql(i,"CREATE TABLE deferred(ref INTEGER REFERENCES text_items(id) DEFERRABLE INITIALLY DEFERRED);"
        "CREATE TRIGGER on_commit AFTER UPDATE ON text_items BEGIN INSERT INTO deferred VALUES(99999); END");
  f=input(); CHECK(apply(i,&f,NULL)==EXR_DATABASE && f.calls==K+1 && strstr(error.message,"FOREIGN KEY"));
  CHECK(!value(i,"SELECT count(*) FROM deferred")); intact(i);
  sql(i,"DROP TRIGGER on_commit; DROP TABLE deferred");
  exr_text_index *peer=open_index(path);
  sql(peer,"BEGIN IMMEDIATE");
  f=input(); CHECK(apply(i,&f,NULL)==EXR_DATABASE && !f.calls);
  sql(peer,"ROLLBACK"); intact(i);
  /* Competing commit to the unlisted fifth part. It must survive. */
  put(peer,"A",(exr_text_part)PART("keep","all competing"));
  f=input(); CHECK(apply(i,&f,NULL)==EXR_DATABASE && !f.calls);
  CHECK(hits(i,"competing")==1 && hits(i,"OLD")==3 && !hits(i,"NEW"));
  put(peer,"A",initial[4].value);
  exr_text_index_close(peer); intact(i);
}

static void structural(void) {
  exr_text_index *i=open_index(":memory:"); seed(i);
  feed f=input();
  saved_row proof[N]; memcpy(proof,initial,sizeof(proof));
  lab_snapshot bad={"A",proof,N};
  proof[1].rowid=proof[0].rowid;
  CHECK(lab_patch(i,"A",&bad,slots,K,provide,&f,NULL,&error)==EXR_ARGUMENT);
  proof[1]=initial[1];
  proof[2].value=(exr_text_part)PART("頁","all OLD before\0legacY");
  CHECK(lab_patch(i,"A",&bad,slots,K,provide,&f,NULL,&error)==EXR_DATABASE);
  proof[2]=initial[2]; proof[4].rowid++;
  CHECK(lab_patch(i,"A",&bad,slots,K,provide,&f,NULL,&error)==EXR_DATABASE);
  sql(i,"UPDATE text_items SET has_zero=0 WHERE id=5");
  CHECK(apply(i,&f,NULL)==EXR_DATABASE && !f.calls);
  sql(i,"UPDATE text_items SET has_zero=1 WHERE id=5");
  sql(i,"UPDATE text_items SET body=CAST(body AS BLOB) WHERE id=7");
  CHECK(apply(i,&f,NULL)==EXR_DATABASE && !f.calls);
  sql(i,"UPDATE text_items SET body=CAST(body AS TEXT) WHERE id=7");
  check_rows(i,initial);
  put(i,"A",(exr_text_part)PART("extra","inserted"));
  CHECK(apply(i,&f,NULL)==EXR_DATABASE && !f.calls && hits(i,"inserted")==1);
  OK(exr_text_index_remove(i,"A","extra",NULL,&error));
  OK(exr_text_index_remove(i,"A","keep",NULL,&error));
  CHECK(apply(i,&f,NULL)==EXR_DATABASE && !f.calls && hits(i,"OLD")==3);
  /* The host has a complete reordered input. Only the full API is used. */
  saved_row reordered[N]; memcpy(reordered,initial,sizeof(initial));
  reordered[0]=initial[1]; reordered[1]=initial[0];
  OK(exr_text_index_replace(i,"A",full,reordered,NULL,&error));
  CHECK(apply(i,&f,NULL)==EXR_DATABASE && !f.calls);
  oracle(i,reordered,NULL,1);
  OK(exr_text_index_replace(i,"A",full,NULL,NULL,&error));
  CHECK(value(i,"SELECT count(*) FROM text_items")==2 && hits(i,"OLD")==0);
  CHECK(apply(i,&f,NULL)==EXR_DATABASE && !f.calls);
  sql(i,INTEGRITY); exr_text_index_close(i);
}
static int count_commit(void *ctx) { (*(int *)ctx)++; return 0; }
static void readers(exr_text_index *i,saved_row *rows) {
  exr_text_index *reader=open_index(path),*observer=open_index(path);
  exr_text_query *q=NULL; exr_text_hit hit; int found;
  feed f=input();
  OK(exr_text_index_query(i,"A","OLD",3,NULL,&q,&error));
  CHECK(apply(i,&f,NULL)==EXR_ARGUMENT && !f.calls);
  OK(exr_text_query_next(q,&hit,&found,&error)); CHECK(found);
  while(found) OK(exr_text_query_next(q,&hit,&found,&error));
  CHECK(apply(i,&f,NULL)==EXR_ARGUMENT && !f.calls);
  exr_text_query_free(q);
  OK(exr_text_index_query(reader,"A","OLD",3,NULL,&q,&error));
  OK(exr_text_query_next(q,&hit,&found,&error)); CHECK(found && !strcmp(hit.part,""));
  f.observer=observer;
  int commits=0;
  sqlite3_commit_hook(lab_db(i),count_commit,&commits);
  OK(apply(i,&f,NULL)); CHECK(f.calls==K+1);
  CHECK(sqlite3_commit_hook(lab_db(i),NULL,NULL)==&commits && commits==1);
  CHECK(hits(observer,"NEW")==3 && !hits(observer,"OLD"));
  for(size_t j=1;j<3;j++) {
    OK(exr_text_query_next(q,&hit,&found,&error)); CHECK(found && !strcmp(hit.part,initial[j].value.id));
  }
  OK(exr_text_query_next(q,&hit,&found,&error)); CHECK(!found); exr_text_query_free(q);
  CHECK(hits(reader,"NEW")==3 && !hits(reader,"OLD"));
  exr_text_index_close(reader); exr_text_index_close(observer);
  for(size_t j=0;j<K;j++) rows[j].value=edits[j];
  f=input(); CHECK(apply(i,&f,NULL)==EXR_DATABASE && !f.calls);
  lab_snapshot current={"A",rows,N};
  sqlite3_int64 writes=sqlite3_total_changes64(lab_db(i));
  OK(lab_patch(i,"A",&current,slots,K,provide,&f,NULL,&error));
  CHECK(f.calls==K+1 && writes==sqlite3_total_changes64(lab_db(i)));
}
static unsigned random_state=0x5eed1234u;
static unsigned draw(void) { random_state=1664525u*random_state+1013904223u; return random_state; }
static void differential(exr_text_index *i,exr_text_index *ref,saved_row *rows) {
  static const exr_text_part pool[]={
    PART("","ababa banana banana"),PART("","北京市 OLD 😀"),PART("","all 中文字 abc"),
    PART("","x\0tail NEW"),PART("","日本語 \"字\""),PART("","😀😀😀😀"),PART("",""),
    PART("","all keep legacy"),PART("","all\0\0abc"),PART("","all B one")
  };
  for(round_no=1;round_no<=64;round_no++) {
    size_t order[N]={0,1,2,3,4};
    lab_snapshot base={"A",rows,N};
    feed f=input(); f.count=1+(draw()>>8)%3;
    for(size_t j=0;j<f.count;j++) {
      size_t pick=j+(draw()>>8)%(N-j),slot=order[pick];
      order[pick]=order[j]; order[j]=slot;
      f.parts[j]=pool[(draw()>>8)%LEN(pool)]; f.parts[j].id=rows[slot].value.id;
    }
    OK(lab_patch(i,"A",&base,order,f.count,provide,&f,NULL,&error));
    CHECK(f.calls==f.count+1);
    for(size_t j=0;j<f.count;j++) rows[order[j]].value=f.parts[j];
    compare(i,ref,rows);
  }
}
static void crash(const char *exe) {
#ifdef _WIN32
  CHECK(_spawnl(_P_WAIT,exe,"atomic-test","--interrupt",path,(char *)NULL)==73);
#elif defined(__unix__) || defined(__APPLE__)
  pid_t pid=fork(); CHECK(pid>=0);
  if(!pid) { execl(exe,exe,"--interrupt",path,(char *)NULL); _Exit(74); }
  int status; CHECK(waitpid(pid,&status,0)==pid && WIFEXITED(status) && WEXITSTATUS(status)==73);
#else
  (void)exe; puts("SKIP child interrupt: no supported spawn API"); return;
#endif
  exr_text_index *i=open_index(path);
  intact(i); exr_text_index_close(i);
  puts("Interrupted writer recovered the complete old source");
}
int main(int argc,char **argv) {
  CHECK(exr_text_index_available());
  if(argc==3 && !strcmp(argv[1],"--interrupt")) {
    exr_text_index *i=open_index(argv[2]);
    feed f=input(); f.mode=INTERRUPT;
    apply(i,&f,NULL); return 75;
  }
  CHECK(argc==1);
#ifdef _WIN32
  int pid=_getpid();
#elif defined(__unix__) || defined(__APPLE__)
  int pid=(int)getpid();
#else
  int pid=0;
#endif
  snprintf(path,sizeof(path),"text-index-atomic-%d.sqlite",pid);
  controls(); structural();
  FILE *created=fopen(path,"wbx"); CHECK(created && !fclose(created));
  exr_text_index *i=open_index(path);
  CHECK(value(i,"SELECT journal_mode='wal' FROM pragma_journal_mode")==1);
  CHECK(value(i,"PRAGMA synchronous")>0 && value(i,"PRAGMA user_version")==1);
  CHECK(value(i,"PRAGMA foreign_keys")==1 && value(i,"PRAGMA trusted_schema")==0);
  CHECK(value(i,"PRAGMA busy_timeout")==3000);
  seed(i); intact(i); invalid(i); failures(i);
  exr_text_index_close(i); crash(argv[0]);
  i=open_index(path);
  saved_row rows[N]; memcpy(rows,initial,sizeof(rows));
  readers(i,rows); exr_text_index_close(i);
  i=open_index(path);
  exr_text_index *ref=open_index(":memory:"); seed(ref);
  compare(i,ref,rows); differential(i,ref,rows);
  exr_text_index_close(i); exr_text_index_close(ref);
  CHECK(!remove(path));
  printf("SQLite %s, WAL, 64 differential rounds (0x5eed1234), %u checks passed\n",sqlite3_libversion(),checks);
  return 0;
}
