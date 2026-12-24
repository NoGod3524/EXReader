/* SPDX-License-Identifier: MIT */
/* White-box test target only. Compile the exact implementation once per
   executable, without linking exr_textindex or changing its visibility. */
#include "lab.h"
#include "../../src/text_index.c"

sqlite3 *lab_db(exr_text_index *index) { return index->db; }

static int by_rowid(const void *key,const void *entry) {
  sqlite3_int64 id=*(const sqlite3_int64 *)key,old=((const saved_row *)entry)->rowid;
  return (id>old)-(id<old);
}

/* Compare the entire source under the writer lock. Match each unique DB row
   to the ordered host proof rather than sorting potentially huge bodies in
   SQLite. Equal counts plus a match for every row also rule out omissions. */
static exr_status verify_base(exr_text_index *i,const lab_snapshot *base,const exr_control *control,exr_error *e) {
  sqlite3_stmt *s=NULL; size_t at=0;
  exr_status status=EXR_OK;
  for(size_t j=1;j<base->count;j++) if(base->rows[j-1].rowid>=base->rows[j].rowid)
    return exr_fail(e,EXR_ARGUMENT,"Expected unique base rows in insertion order");
  int code=sqlite3_prepare_v2(i->db,"SELECT id,part,body,has_zero FROM text_items WHERE source=?1",-1,&s,NULL);
  if(code==SQLITE_OK) code=sqlite3_bind_text(s,1,base->source,-1,SQLITE_STATIC);
  if(code!=SQLITE_OK) { status=db_error(i,code,e); goto done; }
  while((code=sqlite3_step(s))==SQLITE_ROW) {
    sqlite3_int64 id_value=sqlite3_column_int64(s,0);
    const saved_row *row=bsearch(&id_value,base->rows,base->count,sizeof(*row),by_rowid);
    if(!row || ++at>base->count) goto stale;
    if(sqlite3_column_type(s,1)!=SQLITE_TEXT || sqlite3_column_type(s,2)!=SQLITE_TEXT) goto stale;
    const exr_text_part *p=&row->value;
    status=exr_control_cancel(control,e);
    if(status==EXR_OK) status=name(p->id,1,e);
    if(status!=EXR_OK) goto done;
    if((!p->text && p->size) || p->size>=EXR_MAX_TEXT) {
      status=exr_fail(e,EXR_ARGUMENT,"Invalid base text"); goto done;
    }
    const void *id=sqlite3_column_text(s,1),*body=sqlite3_column_text(s,2);
    if(!id || !body) { status=db_error(i,sqlite3_errcode(i->db),e); goto done; }
    if((size_t)sqlite3_column_bytes(s,1)!=strlen(p->id) || memcmp(id,p->id,strlen(p->id)) ||
       (size_t)sqlite3_column_bytes(s,2)!=p->size || (p->size && memcmp(body,p->text,p->size)) ||
       sqlite3_column_int(s,3)!=(p->size && memchr(p->text,0,p->size)!=NULL)) goto stale;
  }
  if(code!=SQLITE_DONE) status=db_error(i,code,e);
  else if(at!=base->count) goto stale;
  goto done;
stale:
  status=exr_fail(e,EXR_DATABASE,"Index no longer matches the confirmed source");
done:
  sqlite3_finalize(s);
  return status;
}

static exr_status update_row(exr_text_index *i,const char *source,const exr_text_part *p,exr_error *e) {
  /* FTS5's delete token must see the old bytes. Never change the rowid. */
  exr_status status=clear_parts(i,source,p->id,0,e);
  if(status==EXR_OK) status=execute(i,
    "UPDATE text_items SET body=?3,has_zero=?4 WHERE source=?1 AND part=?2",source,p->id,p->text,p->size,e);
  if(status==EXR_OK && sqlite3_changes(i->db)!=1) status=exr_fail(e,EXR_DATABASE,"Index row not updated");
  if(status==EXR_OK) status=execute(i,
    "INSERT INTO text_fts(rowid,body) SELECT id,body FROM text_items WHERE source=?1 AND part=?2",source,p->id,NULL,0,e);
  return status;
}

exr_status lab_patch(exr_text_index *i,const char *source,const lab_snapshot *base,
                     const size_t *slots,size_t count,exr_text_part_fn provider,void *context,
                     const exr_control *control,exr_error *e) {
  unsigned char *seen=NULL; int transaction=0;
  if(!i || i->busy || i->query) return exr_fail(e,EXR_ARGUMENT,"Invalid or active text index");
  exr_status status=name(source,0,e);
  if(status!=EXR_OK) return status;
  if(!base && !count) return exr_fail(e,EXR_OK,"");
  if(!base || !base->rows || !base->count || !base->source || strcmp(source,base->source) ||
     (count && (!slots || !provider))) return exr_fail(e,EXR_ARGUMENT,"Missing or incompatible patch base");
  if(base->count>100000 || count>100000) return exr_fail(e,EXR_LIMIT,"Patch exceeds part limit");
  if(count>base->count) return exr_fail(e,EXR_ARGUMENT,"Patch exceeds base");
  i->busy=1;
  status=exr_control_cancel(control,e);
  if(status!=EXR_OK) goto done;
  if(count) {
    seen=calloc(base->count,1);
    if(!seen) { status=exr_fail(e,EXR_MEMORY,"Patch allocation failed"); goto done; }
  }
  sqlite3_progress_handler(i->db,1000,cancelled,(void *)control);
  int code=sqlite3_exec(i->db,"BEGIN IMMEDIATE",NULL,NULL,NULL);
  if(code!=SQLITE_OK) { status=db_error(i,code,e); goto done; }
  transaction=1;
  status=verify_base(i,base,control,e);
  if(status!=EXR_OK || !count) goto done;
  for(size_t at=0;at<=count;at++) {
    exr_text_part p={0}; exr_error local={0}; int found=0;
    status=exr_control_poll(control,EXR_STAGE_READ,at,0,e);
    if(status!=EXR_OK) goto done;
    status=provider(context,at,&p,&found,&local);
    if(status!=EXR_OK || local.code!=EXR_OK) {
      status=exr_fail(e,status!=EXR_OK ? status : local.code,"%.255s",local.message[0] ? local.message : "Index text provider failed");
      goto done;
    }
    if(found!=(at<count)) { status=exr_fail(e,EXR_ARGUMENT,"Patch length mismatch"); goto done; }
    if(!found) break;
    size_t slot=slots[at];
    if(slot>=base->count || seen[slot] || (!p.text && p.size)) { status=exr_fail(e,EXR_ARGUMENT,"Invalid patch entry"); goto done; }
    seen[slot]=1;
    if(p.size>=EXR_MAX_TEXT) { status=exr_fail(e,EXR_LIMIT,"Indexed part exceeds 64 MiB-1"); goto done; }
    status=name(p.id,1,e);
    if(status==EXR_OK) status=utf8(p.text,p.size,control,e);
    if(status!=EXR_OK) goto done;
    const exr_text_part *old=&base->rows[slot].value;
    if(strcmp(old->id,p.id)) { status=exr_fail(e,EXR_ARGUMENT,"Unknown or moved patch ID"); goto done; }
    if(old->size==p.size && (!p.size || !memcmp(old->text,p.text,p.size))) continue;
    status=update_row(i,source,&p,e);
    if(status!=EXR_OK) goto done;
  }
  status=exr_control_poll(control,EXR_STAGE_READ,count,count,e);
done:
  free(seen);
  return transaction_end(i,control,status,transaction,e);
}
