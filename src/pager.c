/* SPDX-License-Identifier: MIT */
#include "flow_internal.h"
#include "opentype_internal.h"
#include "ruby_internal.h"
#include "reflow_internal.h"
/* Recover plain-text chapter/paragraph lines embedded in XHTML text nodes.
   Iterate raw lines once, mapping to the existing normalized projection. No
   document nodes or source offsets are rewritten, including bounded readers. */
typedef struct {
  size_t raw, projected, start, end;
  int pending, previous_special, ready, indented;
  exr_block_kind kind;
} source_structure;
static int source_white(unsigned char c) { return c==' ' || c=='\t' || c=='\r' || c=='\n'; }
static exr_block_kind source_line(const char *text,size_t a,size_t b,int *indented) {
  size_t i=a,n=0; uint32_t cp; int digits=0,rule=1;
  *indented=b-a>=6 && !memcmp(text+a,"\xe3\x80\x80\xe3\x80\x80",6);
  while(i<b) {
    if(!exr_next(text,b,&i,&cp)) return EXR_BLOCK_BODY;
    if(cp!='_' && cp!='-' && cp!=0x2014 && cp!=0x2015 && cp!=' ' && cp!='\t') rule=0;
    if(cp!=' ' && cp!='\t') n++;
  }
  if(rule && n>=3) return EXR_BLOCK_ORNAMENT;
  i=a;
  if(!exr_next(text,b,&i,&cp) || cp!=0x7b2c || n>120) return EXR_BLOCK_BODY;
  while(i<b && exr_next(text,b,&i,&cp)) {
    if((cp>='0' && cp<='9') || cp==0x3007 || cp==0x96f6 || cp==0x4e00 || cp==0x4e8c ||
       cp==0x4e09 || cp==0x56db || cp==0x4e94 || cp==0x516d || cp==0x4e03 || cp==0x516b ||
       cp==0x4e5d || cp==0x5341 || cp==0x767e || cp==0x5343) { digits++;continue; }
    return digits && (cp==0x56de || cp==0x7ae0 || cp==0x8282) ? EXR_BLOCK_TITLE : EXR_BLOCK_BODY;
  }
  return EXR_BLOCK_BODY;
}
/* A destination label such as "Chapter 1" can look like a chapter start.
   Keep links inline, even when emphasis or spans wrap their text. A named
   anchor without an href can still mark a real chapter heading. */
static int source_link(const exr_document *doc,const exr_node *node) {
  size_t parent=node->parent;
  while(parent!=SIZE_MAX) {
    exr_node container=exr_doc_node(doc,parent);
    if(container.kind==EXR_NODE_LINK && exr_node_attribute(&container,"href")) return 1;
    parent=container.parent;
  }
  return 0;
}
static void source_next(const exr_document *doc,const exr_node *node,source_structure *s) {
  const char *raw=node->text; size_t length=raw ? strlen(raw) : 0;
  s->ready=0;
  while(s->raw<length) {
    size_t a=s->raw,b=a,i,begin=SIZE_MAX; int indented,emit;
    exr_block_kind kind;
    while(b<length && raw[b]!='\n') b++;
    while(a<b && source_white((unsigned char)raw[a])) a++;
    kind=source_line(raw,a,b,&indented);
    if(kind==EXR_BLOCK_TITLE && source_link(doc,node)) kind=EXR_BLOCK_BODY;
    emit=kind!=EXR_BLOCK_BODY || indented || s->previous_special;
    i=s->raw;
    while(i<b) {
      size_t at=i;uint32_t cp;
      if(!exr_next(raw,b,&i,&cp)) break;
      if(exr_projection_space(cp)) { s->pending=1;continue; }
      /* Pending projected whitespace can straddle inline nodes. Read its actual
         projected byte rather than guessing the preceding node's last scalar. */
      if(s->pending && s->projected<node->end && exr_doc_byte(doc,s->projected)==' ') s->projected++;
      s->pending=0;
      if(begin==SIZE_MAX) begin=s->projected;
      s->projected+=i-at;
    }
    s->raw=b<length ? b+1 : b;s->pending=1;
    if(begin!=SIZE_MAX) s->previous_special=kind!=EXR_BLOCK_BODY;
    if(emit && begin!=SIZE_MAX) {
      s->start=begin;s->end=s->projected;s->kind=kind;s->indented=indented;s->ready=1;return;
    }
  }
}

typedef struct {
  size_t node, child, position;
  source_structure source;
  int phase, entered, sized_inline;
  int old_intrinsic;
  int float_long;
  float float_fixed,block_consumed;
  float bfc_min,bfc_max;
  int bfc_sized;
  float x, width, old_x, old_width, outer_x, outer_width;
  float pt, pb, first_y, parent_inset;
  float parent_inline_end, inline_end, min_inline;
  const exr_style *old_paragraph;
  exr_table_cursor *table;
  exr_pager *context;
  exr_layout *fragment;
} frame;
typedef struct {
  size_t node;
  exr_pager *context;
  float width,outer_width,x,containing_width,inset,margin[4];
  float fixed_page;
} float_stream;
typedef struct {
  size_t index, bytes;
  exr_layout *layout;
} cached_page;
typedef struct {
  flow f;
  exr_float_state floats;
  exr_line_buffer line;
  float_stream *streams;
  size_t stream_count;
  frame *frames;
  size_t depth, chapter, position, emitted, work_glyphs, shape_work;
  size_t bidi_first, bytes,auto_stable_end;
  int bidi_active;
} checkpoint;
struct exr_pager {
  void *edit_state;
  exr_edit_page_fn edit_page;
  void (*edit_free)(void *);
  void *owned_view;
  void (*view_release)(void *);
  void *owned_chapter;
  void (*chapter_release)(void *);
  exr_chapter_stats (*chapter_statistics)(const void *);
  flow f;
  exr_float_state floats;
  float_stream *streams;
  size_t stream_count,stream_capacity;
  exr_layout_config config;
  exr_layout_options physical_page;
  exr_writing_mode writing_mode;
  exr_style *styles;
  size_t style_count;
  exr_layout *assets;
  exr_hyphenator *hyphenator;
  exr_line_buffer line; /* Raw source, provisional carry and finalized pending line. */
  exr_inline_bidi bidi;
  frame frames[258];
  size_t depth, chapter, position, emitted;
  int finished, failed, busy;
  int borrowed; /* Speculative cursor borrows root assets without changing traversal. */
  int local; /* 1: orthogonal context, 2: unpaginated unit, 3: paginated BFC. */
  size_t local_root, resume_bidi_first;
  int resume_bidi;
  size_t auto_stable_end;
  int mode; /* Owned sequential output or borrowed cached output. */
  cached_page cache[64]; /* Most recently used first. */
  size_t cache_count, cache_bytes, cache_capacity, cache_budget;
  checkpoint *checkpoints[64]; /* Most recently recorded first. */
  size_t checkpoint_count, checkpoint_bytes, checkpoint_capacity, checkpoint_budget, interval;
  size_t generated_pages, restored_checkpoints;
  uint64_t cache_requests, cache_hits, cache_misses;
  exr_layout_options fixed_target; /* Requested page of a pre-paginated part. */
  exr_fixed_viewport fixed; /* fixed=0 for reflow pagers. */
};
static exr_status advance(exr_pager *p);
static exr_status seal(exr_pager *p,int partial);
static exr_pager *context_clone(const exr_pager *source);
static size_t context_memory_size(const exr_pager *p);
static size_t float_cursors(const exr_pager *p);
static exr_status next_page(exr_pager *p, exr_layout **out, exr_error *e);
static void streams_free(float_stream *items,size_t count) {
  size_t i; if(!items) return; for(i=0;i<count;i++) exr_pager_free(items[i].context); free(items);
}
static void clear_frame(frame *f) {
  exr_table_free(f->table);
  exr_pager_free(f->context);
  exr_layout_free(f->fragment);
  f->table = NULL; f->context = NULL; f->fragment = NULL;
}
static void checkpoint_free(checkpoint *c) {
  size_t i;
  if (!c) return;
  if (c->frames)
    for (i = 0; i < c->depth; i++) clear_frame(&c->frames[i]);
  free(c->frames);
  streams_free(c->streams,c->stream_count);
  exr_inline_buffer_clear(&c->line);
  free(c);
}
static checkpoint *checkpoint_clone(const checkpoint *source) {
  checkpoint *copy = malloc(sizeof(*copy));
  exr_layout *destinations[3];
  const exr_layout *sources[3] = {&source->line.run, &source->line.raw, &source->line.line};
  size_t i;
  if (!copy) return NULL;
  *copy = *source;
  if(source->f.floats) copy->floats=*source->f.floats;
  copy->f.floats=&copy->floats;
  copy->frames = NULL;
  copy->streams=NULL;
  if(copy->line.auto_bases) copy->line.auto_bases->refs++;
  if(copy->line.plan) copy->line.plan->refs++;
  if(copy->line.plan_pending) copy->line.plan_pending->refs++;
  if(copy->line.plan_prefix) copy->line.plan_prefix->refs++;
  if(copy->line.plan_suffix) copy->line.plan_suffix->refs++;
  copy->line.plan_view=NULL;
  copy->line.display=NULL;copy->line.word=NULL;copy->line.edits=NULL;copy->line.edit_capacity=source->line.edit_count;
  copy->line.run.glyphs = copy->line.raw.glyphs = copy->line.line.glyphs = NULL;
  if(source->line.display) { copy->line.display=exr_display_state_clone(source->line.display);if(!copy->line.display) goto bad; }
  destinations[0] = &copy->line.run; destinations[1] = &copy->line.raw;
  destinations[2] = &copy->line.line;
  if(source->line.word) {
    copy->line.word=malloc(sizeof(*copy->line.word)); if(!copy->line.word) goto bad;
    *copy->line.word=*source->line.word;copy->line.word->edits=NULL;copy->line.word->edit_capacity=source->line.word->edit_count;
    if(source->line.word->edit_count) {
      size_t bytes=source->line.word->edit_count*sizeof(*source->line.word->edits);
      copy->line.word->edits=malloc(bytes);if(!copy->line.word->edits) goto bad;
      memcpy(copy->line.word->edits,source->line.word->edits,bytes);
    }
  }
  if(source->line.edit_count) {
    size_t bytes=source->line.edit_count*sizeof(*source->line.edits);
    copy->line.edits=malloc(bytes);if(!copy->line.edits) goto bad;
    memcpy(copy->line.edits,source->line.edits,bytes);
  }
  for (i = 0; i < 3; i++) {
    size_t count = sources[i]->glyph_count;
    destinations[i]->glyph_cap = count;
    if (!count) continue;
    destinations[i]->glyphs = malloc(count*sizeof(exr_glyph));
    if (!destinations[i]->glyphs) goto bad;
    memcpy(destinations[i]->glyphs, sources[i]->glyphs, count*sizeof(exr_glyph));
  }
  if (copy->depth) {
    copy->frames = calloc(copy->depth, sizeof(*copy->frames));
    if (!copy->frames) goto bad;
    for (i = 0; i < copy->depth; i++) {
      copy->frames[i] = source->frames[i]; copy->frames[i].table = NULL;
      copy->frames[i].context = NULL; copy->frames[i].fragment = NULL;
      if (source->frames[i].table) {
        copy->frames[i].table = exr_table_clone(source->frames[i].table);
        if (!copy->frames[i].table) goto bad;
      }
      if (source->frames[i].context) {
        copy->frames[i].context = context_clone(source->frames[i].context);
        if (!copy->frames[i].context) goto bad;
      }
      copy->frames[i].fragment = source->frames[i].fragment;
      exr_layout_ref(copy->frames[i].fragment);
    }
  }
  if(source->stream_count) {
    copy->streams=calloc(source->stream_count,sizeof(*copy->streams));
    if(!copy->streams) { copy->stream_count=0; goto bad; }
    for(i=0;i<source->stream_count;i++) {
      copy->streams[i]=source->streams[i]; copy->streams[i].context=NULL;
      copy->streams[i].context=context_clone(source->streams[i].context);
      if(!copy->streams[i].context) goto bad;
    }
  }
  return copy;
bad:
  checkpoint_free(copy); return NULL;
}
static exr_pager *context_clone(const exr_pager *source) {
  checkpoint state = {0}, *saved;
  exr_pager *copy;
  size_t i;
  if (!source) return NULL;
  state.f = source->f; state.line = source->line;
  state.frames = (frame *)source->frames; state.depth = source->depth;
  state.streams=source->streams; state.stream_count=source->stream_count;
  saved = checkpoint_clone(&state);
  if (!saved) return NULL;
  copy = calloc(1, sizeof(*copy));
  if (!copy) { checkpoint_free(saved); return NULL; }
  copy->f = saved->f; copy->line = saved->line; memset(&saved->line, 0, sizeof(saved->line));
  copy->floats=saved->floats; copy->f.floats=&copy->floats;
  copy->streams=saved->streams; copy->stream_count=copy->stream_capacity=saved->stream_count;
  saved->streams=NULL; saved->stream_count=0;
  copy->config = source->config; copy->config.user_css = NULL;
  copy->physical_page = source->physical_page; copy->writing_mode = source->writing_mode;
  copy->styles = source->styles; copy->assets = source->assets;
  copy->local = source->local; copy->local_root = source->local_root;copy->borrowed=1;
  copy->depth = source->depth; copy->chapter = source->chapter;
  copy->position = source->position; copy->emitted = source->emitted;
  copy->finished = source->finished;copy->auto_stable_end=source->auto_stable_end;
  copy->f.layout = NULL; copy->f.error = NULL;
  copy->f.config = &copy->config; copy->f.bidi = &copy->bidi;
  copy->f.auto_bases=copy->line.auto_bases;copy->f.auto_probe=NULL;copy->f.plan_probe=NULL;
  copy->f.plan_cursor=copy;
  copy->resume_bidi=source->resume_bidi;
  if(!source->resume_bidi) { copy->bidi=source->bidi;if(copy->bidi.refs) (*copy->bidi.refs)++; }
  copy->resume_bidi_first = source->resume_bidi ? source->resume_bidi_first : source->bidi.first_node;
  for (i = 0; i < copy->depth; i++) {
    copy->frames[i] = saved->frames[i];
    saved->frames[i].table = NULL; saved->frames[i].context = NULL; saved->frames[i].fragment = NULL;
  }
  checkpoint_free(saved);
  return copy;
}
static size_t context_memory_size(const exr_pager *p) {
  size_t total = sizeof(*p), i;
  const exr_layout *queues[3];
  if (!p) return 0;
  total+=exr_inline_extra_size(&p->line,0);
  total+=exr_bidi_memory_size(p->bidi.analysis)+p->bidi.count*sizeof(*p->bidi.offsets)+(p->bidi.refs ? sizeof(*p->bidi.refs) : 0);
  if(p->config.user_css) total+=strlen(p->config.user_css)+1;
  total+=p->stream_capacity*sizeof(*p->streams);
  for(i=0;i<p->stream_count;i++) {
    size_t bytes=context_memory_size(p->streams[i].context);
    if(bytes>SIZE_MAX-total) return SIZE_MAX;
    total+=bytes;
  }
  queues[0] = &p->line.run; queues[1] = &p->line.raw; queues[2] = &p->line.line;
  for (i = 0; i < 3; i++) {
    if (queues[i]->glyph_cap > (SIZE_MAX-total)/sizeof(exr_glyph)) return SIZE_MAX;
    total += queues[i]->glyph_cap*sizeof(exr_glyph);
  }
  for (i = 0; i < p->depth; i++) {
    size_t bytes = exr_table_memory_size(p->frames[i].table);
    if (bytes > SIZE_MAX-total) return SIZE_MAX;
    total += bytes;
    bytes = context_memory_size(p->frames[i].context);
    if (bytes > SIZE_MAX-total) return SIZE_MAX;
    total += bytes;
    if (p->frames[i].fragment) {
      bytes = exr_layout_memory_size(p->frames[i].fragment);
      if (bytes > SIZE_MAX-total) return SIZE_MAX;
      total += bytes;
    }
  }
  return total;
}
static void evict_checkpoint(exr_pager *p) {
  checkpoint *c = p->checkpoints[--p->checkpoint_count];
  p->checkpoint_bytes -= c->bytes;
  checkpoint_free(c);
}
static void save_checkpoint(exr_pager *p) {
  checkpoint state = {0}, *copy;
  size_t i, bytes = sizeof(state) + p->depth*sizeof(frame);
  const exr_layout *queues[3] = {&p->line.run, &p->line.raw, &p->line.line};
  bytes+=exr_inline_extra_size(&p->line,1);
  if (p->mode != 2 || !p->checkpoint_capacity || p->finished || p->emitted % p->interval) return;
  bytes+=p->stream_count*sizeof(*p->streams);
  for(i=0;i<p->stream_count;i++) {
    size_t part=context_memory_size(p->streams[i].context);
    if(part>SIZE_MAX-bytes) return;
    bytes+=part;
  }
  for (i = 0; i < p->checkpoint_count; i++)
    if (p->checkpoints[i]->emitted == p->emitted) return;
  for (i = 0; i < 3; i++) {
    if (queues[i]->glyph_count > (SIZE_MAX - bytes)/sizeof(exr_glyph)) return;
    bytes += queues[i]->glyph_count*sizeof(exr_glyph);
  }
  for (i = 0; i < p->depth; i++) {
    size_t part = exr_table_memory_size(p->frames[i].table);
    if (part > SIZE_MAX - bytes) return;
    bytes += part;
    part = context_memory_size(p->frames[i].context);
    if (part > SIZE_MAX - bytes) return;
    bytes += part;
    if (p->frames[i].fragment) {
      part = exr_layout_memory_size(p->frames[i].fragment);
      if (part > SIZE_MAX - bytes) return;
      bytes += part;
    }
  }
  if (bytes > p->checkpoint_budget) return;
  state.f = p->f;
  state.streams=p->streams; state.stream_count=p->stream_count;
  state.f.layout = NULL; state.f.error = NULL;
  state.line = p->line; state.frames = p->frames; state.depth = p->depth;
  state.chapter = p->chapter; state.position = p->position; state.emitted = p->emitted;
  state.work_glyphs = p->assets->work_glyphs; state.shape_work = p->assets->shape_work;
  state.auto_stable_end=p->auto_stable_end;
  state.bidi_first = p->bidi.first_node; state.bidi_active = p->line.text.started;
  state.bytes = bytes;
  copy = checkpoint_clone(&state);
  if (!copy) return; /* Optional acceleration must not fail an otherwise valid page. */
  while (p->checkpoint_count && (p->checkpoint_count >= p->checkpoint_capacity ||
         bytes > p->checkpoint_budget - p->checkpoint_bytes)) evict_checkpoint(p);
  memmove(p->checkpoints + 1, p->checkpoints, p->checkpoint_count*sizeof(*p->checkpoints));
  p->checkpoints[0] = copy;
  p->checkpoint_count++; p->checkpoint_bytes += bytes;
}
static void reset_cursor(exr_pager *p);
static exr_status restore_checkpoint(exr_pager *p, const checkpoint *source, exr_error *e) {
  checkpoint *copy = checkpoint_clone(source);
  exr_status status = EXR_OK;
  size_t i;
  if (!copy) return exr_fail(e, EXR_MEMORY, "Cannot restore pagination checkpoint");
  reset_cursor(p);
  p->f = copy->f;
  p->floats=copy->floats; p->f.floats=&p->floats;
  p->streams=copy->streams; p->stream_count=p->stream_capacity=copy->stream_count;
  copy->streams=NULL; copy->stream_count=0;
  p->f.bidi = &p->bidi; p->f.display_bidi=NULL; p->f.error = e;
  p->line = copy->line; memset(&copy->line, 0, sizeof(copy->line));
  p->f.auto_bases=p->line.auto_bases;p->f.auto_probe=NULL;p->f.plan_probe=NULL;p->f.plan_cursor=p;
  p->depth = copy->depth;
  for (i = 0; i < copy->depth; i++) {
    p->frames[i] = copy->frames[i];
    copy->frames[i].table = NULL; copy->frames[i].context = NULL; copy->frames[i].fragment = NULL;
  }
  p->chapter = copy->chapter; p->position = copy->position; p->emitted = copy->emitted;p->auto_stable_end=copy->auto_stable_end;
  p->assets->work_glyphs = copy->work_glyphs; p->assets->shape_work = copy->shape_work;
  if (copy->bidi_active)
    status = p->f.doc->view ? p->f.doc->view->prepare(p->f.doc->view->context,
      copy->bidi_first,&p->config.control,e) : EXR_OK;
  if (copy->bidi_active && status==EXR_OK)
    status = exr_inline_prepare(&p->f, copy->bidi_first, &p->bidi);
  p->f.error = NULL;
  checkpoint_free(copy);
  if (status == EXR_OK) {
    if (p->restored_checkpoints < SIZE_MAX) p->restored_checkpoints++;
  } else p->failed = 1;
  return status;
}
static float used(exr_length l, float width) {
  return l.value < 0 ? 0 : l.percent ? l.value * width : l.value;
}
static exr_status failure(exr_pager *p, exr_status status, const char *message) {
  return exr_fail(p->f.error, status, "%s", message);
}
static exr_status finish_run(exr_pager *p) {
  exr_status status = exr_inline_finish(&p->f, &p->line);
  if(status==EXR_OK && (p->f.auto_probe || p->f.plan_probe)) return EXR_BIDI_RESOLVED;
  if (status == EXR_OK) {
    /* The first line can still be buffered after its text node ends. Keep its
       source indent through inline siblings and retries on the next page. */
    p->f.source_indented=0;
    exr_inline_clear(&p->bidi);p->auto_stable_end=0;
  }
  return status;
}
static exr_status probe_current_page(exr_pager *trial,const exr_pager *parent) {
  exr_layout *page=calloc(1,sizeof(*page));exr_status status;
  if(!page) return exr_fail(parent->f.error,EXR_MEMORY,"Paragraph trial page allocation failed");
  page->options=parent->f.layout->options;page->font=parent->f.font;exr_font_ref(page->font);
  if(parent->f.layout->page_count) {
    page->pages=calloc(1,sizeof(*page->pages));
    if(!page->pages) { exr_layout_free(page);return exr_fail(parent->f.error,EXR_MEMORY,"Paragraph trial page record allocation failed"); }
    page->page_count=page->page_cap=1;page->pages[0].start=page->pages[0].end=parent->position;
  }
  trial->f.layout=page;trial->f.error=parent->f.error;
  status=advance(trial);
  if(status==EXR_PAUSE && page->page_count) status=seal(trial,1);
  trial->f.layout=NULL;trial->f.error=NULL;exr_layout_free(page);
  return status;
}
/* Replay a risky inline paragraph until selected source/display text and line
   boundaries are unchanged under the complete actual display bidi analysis.
   Trial pages never escape the cursor; actual replay validates every line. */
static exr_status resolve_plan(void *cursor) {
  exr_pager *p=cursor;
  exr_display_plan *plan=NULL;exr_status status=EXR_OK;unsigned attempt;
  if(p->f.plan_probe || p->f.auto_probe || p->line.plan ||
     p->f.intrinsic==2 || !p->bidi.plan_risky) return EXR_OK;
  for(attempt=0;attempt<8;attempt++) {
    exr_plan_builder builder={0};exr_display_plan *next=NULL;exr_pager *trial=context_clone(p);int matched;
    if(!trial) { status=failure(p,EXR_MEMORY,"Paragraph trial cursor allocation failed");break; }
    trial->line.plan=plan;if(plan) plan->refs++;
    trial->line.plan_valid=1;trial->line.line_ready=0;
    trial->line.plan_at=plan ? plan->first : 0;
    builder.text.control=&p->config.control;trial->f.plan_probe=&builder;
    status=exr_plan_seed(&builder,p->f.doc,p->line.plan_prefix,p->f.paragraph->direction,p->line.plan_base,p->f.error);
    if(status==EXR_OK) {
      size_t work=builder.text.count;
      if(work>64*1024*1024-p->assets->shape_work) status=failure(p,EXR_LIMIT,"Paragraph prefix work limit exceeded");
      else p->assets->shape_work+=work;
    }
    if(status==EXR_OK) status=probe_current_page(trial,p);
    while(status==EXR_OK && !trial->finished) {
      exr_layout *page=NULL;status=next_page(trial,&page,p->f.error);exr_layout_free(page);
    }
    exr_pager_free(trial);
    { int closed=status!=EXR_BIDI_CUT;
      if(status==EXR_BIDI_RESOLVED || status==EXR_BIDI_CUT) status=EXR_OK;
      matched=!builder.unmatched;
      if(status==EXR_OK) status=exr_plan_finish(&builder,p->f.paragraph->direction,&next,p->f.error);
      if(next) next->closed=closed;
    }
    exr_plan_builder_clear(&builder);
    if(status!=EXR_OK) { exr_plan_free(next);break; }
    if(plan && matched && exr_plan_equal(plan,next)) {
      exr_plan_free(next);p->line.plan=plan;p->line.plan_valid=1;p->line.plan_at=plan->first;p->line.line_ready=0;
      if(exr_inline_extra_size(&p->line,0)+(p->line.run.glyph_cap+p->line.raw.glyph_cap+p->line.line.glyph_cap)*sizeof(exr_glyph)>16*1024*1024) { p->line.plan=NULL;status=failure(p,EXR_LIMIT,"Paragraph plan exceeds line budget");break; }
      return EXR_OK;
    }
    exr_plan_free(plan);plan=next;
  }
  exr_plan_free(plan);
  return status!=EXR_OK ? status : failure(p,EXR_LIMIT,"Discretionary paragraph plan does not converge");
}
/* Resolve the displayed P2 direction before publishing leading neutral lines.
   The trial cursor stops at the first strong scalar outside isolates. Its pages
   are discarded; immutable source-range overrides survive page checkpoints. */
static exr_status resolve_auto(exr_pager *p,size_t node,size_t start) {
  exr_bidi_override *base;exr_status status=EXR_OK;unsigned attempt,expected;
  size_t first=p->bidi.first_node,end;int stable=0;
  if(p->f.auto_probe || p->f.plan_probe || p->line.plan || p->line.plan_base!=EXR_DIRECTION_AUTO || p->f.paragraph->direction!=EXR_DIRECTION_AUTO ||
     start<p->auto_stable_end || p->f.intrinsic==2 || !exr_hyphenator_replacements(p->f.hyphenator) ||
     exr_bidi_override_at(p->line.auto_bases,start)!=EXR_DIRECTION_AUTO) return EXR_OK;
  if(exr_inline_extra_size(&p->line,0)>16*1024*1024-sizeof(*base))
    return failure(p,EXR_LIMIT,"Paragraph direction state exceeds line budget");
  status=exr_inline_auto_stable(&p->f,&p->line,node,start,&stable);if(status!=EXR_OK) return status;
  if(stable) { p->auto_stable_end=SIZE_MAX;return EXR_OK; }
  end=exr_inline_paragraph_end(&p->f,node,start);
  base=calloc(1,sizeof(*base));if(!base) return failure(p,EXR_MEMORY,"Paragraph direction allocation failed");
  base->refs=1;base->start=start;base->end=end;base->depth=1+(p->line.auto_bases ? p->line.auto_bases->depth : 0);
  base->previous=p->line.auto_bases;if(base->previous) base->previous->refs++;
  expected=exr_inline_base(&p->bidi,start)&1;
  for(attempt=0;attempt<2;attempt++) {
    exr_pager *trial=context_clone(p);exr_bidi_probe probe={0};
    if(!trial) { status=failure(p,EXR_MEMORY,"Paragraph direction cursor allocation failed");break; }
    base->direction=expected ? EXR_DIRECTION_RTL : EXR_DIRECTION_LTR;
    exr_bidi_override_free(trial->line.auto_bases);trial->line.auto_bases=base;base->refs++;
    trial->f.auto_bases=base;probe.start=start;probe.end=end;trial->f.auto_probe=&probe;
    trial->resume_bidi=1;trial->resume_bidi_first=first;
    status=probe_current_page(trial,p);
    while(status==EXR_OK && !trial->finished) {
      exr_layout *page=NULL;status=next_page(trial,&page,p->f.error);exr_layout_free(page);
    }
    exr_pager_free(trial);
    if(status==EXR_BIDI_RESOLVED) status=EXR_OK;
    if(status!=EXR_OK) break;
    if((probe.strong==2)==expected) {
      exr_bidi_override_free(p->line.auto_bases);p->line.auto_bases=base;p->f.auto_bases=base;
      return exr_inline_prepare(&p->f,first,&p->bidi);
    }
    expected=probe.strong==2;
  }
  exr_bidi_override_free(base);
  if(status==EXR_OK) status=failure(p,EXR_LIMIT,"Discretionary paragraph direction does not converge");
  return status;
}
static exr_status scalar(exr_pager *p, frame *current) {
  const exr_node *n = (const exr_node[]){exr_doc_node(p->f.doc,current->node)};
  const exr_style *s = exr_doc_style(p->f.doc,p->styles,current->node);
  exr_glyph g = {0};
  exr_status status;
  uint32_t cp;
  size_t start = current->position;
  if (!p->line.text.started && !p->bidi.prepared) {
    status = exr_inline_prepare(&p->f, current->node, &p->bidi);
    if (status != EXR_OK)
      return status;
  }
  status=resolve_plan(p);if(status!=EXR_OK) return status;
  status=resolve_auto(p,current->node,start);if(status!=EXR_OK) return status;
  if (!exr_doc_next(p->f.doc, n->end, &current->position, &cp))
    return failure(p, EXR_ENCODING, "Invalid document text");
  if(exr_bidi_paragraph_end(cp)) p->auto_stable_end=0;
  if (++p->assets->work_glyphs > EXR_MAX_ITEMS)
    return failure(p, EXR_LIMIT, "Text work limit exceeded");
  if (!(p->assets->work_glyphs & 255)) {
    status = exr_control_poll(&p->config.control, EXR_STAGE_LAYOUT, current->position,
                                p->f.doc->size, p->f.error);
    if (status != EXR_OK) return status;
  }
  g.start = start;
  g.end = current->position;
  g.node = current->node;
  g.codepoint = cp;
  g.size = s->font_size;
  g.color = s->color;
  g.flags = s->flags | (exr_text_hidden(cp) ? EXR_GLYPH_HIDDEN : 0);
  g.bidi_level = exr_inline_level(&p->bidi, start);
  if (g.bidi_level == UINT_MAX)
    g.flags |= EXR_GLYPH_HIDDEN;
  g.line_height = s->leading_relative ? s->leading * s->font_size : s->leading;
  p->position = current->position;
  return exr_inline_feed(&p->f, &p->line, g);
}
static exr_status push(exr_pager *p, size_t index, float x, float width) {
  frame *f;
  if (p->depth == sizeof(p->frames) / sizeof(*p->frames))
    return failure(p, EXR_LIMIT, "Layout tree depth exceeded");
  f = &p->frames[p->depth++];
  memset(f, 0, sizeof(*f));
  f->node = index;
  f->x = x;
  f->width = width;
  return EXR_OK;
}
static exr_status context_create(flow *parent, size_t node, float width, float height,
                                  exr_writing_mode mode, int local, exr_pager **out) {
  exr_pager *p;
  exr_status status;
  *out = NULL;
  if(local!=1 && parent->unit_depth>=8)
    return exr_fail(parent->error,EXR_LIMIT,"Flow unit nesting limit exceeded");
  if (parent->context_depth >= 8)
    return exr_fail(parent->error, EXR_LIMIT, "Writing-mode context nesting limit exceeded");
  if (!isfinite(width) || !isfinite(height) || width < 1 || height < 1)
    return exr_fail(parent->error, EXR_LIMIT, "Invalid flow context extent %.3f x %.3f",(double)width,(double)height);
  p = calloc(1, sizeof(*p));
  if (!p) return exr_fail(parent->error, EXR_MEMORY, "Writing-mode context allocation failed");
  p->config = *parent->config; p->config.user_css = NULL;
  p->config.page.width = width; p->config.page.height = height; p->config.page.margin = 0;
  p->physical_page = p->config.page;
  if (mode != EXR_WRITING_HORIZONTAL_TB) {
    p->physical_page.width = height; p->physical_page.height = width;
  }
  p->local = local; p->local_root = node; p->writing_mode = mode;
  p->styles = (exr_style *)parent->styles; p->assets = parent->assets;
  p->f = *parent;p->f.display_bidi=NULL;p->f.auto_bases=NULL;p->f.auto_probe=NULL;p->f.plan_probe=NULL;p->f.plan_cursor=p;p->f.plan_resolve=resolve_plan;
  p->f.floats=&p->floats;
  p->f.unit_node=node; p->f.unit_reference=parent->width;
  p->f.unit_assigned=local!=1 && !parent->intrinsic;
  p->f.unit_block_reference=parent->unit_assigned && parent->unit_block_reference>0 ? parent->unit_block_reference : exr_flow_room(parent);
  p->f.fragment_probe=0;
  if(parent->border_override && mode!=parent->writing_mode) {
    exr_style physical={0},logical; size_t j;
    size_t map[4]={0,1,2,3};
    if(parent->writing_mode!=EXR_WRITING_HORIZONTAL_TB) {
      map[0]=parent->writing_mode==EXR_WRITING_VERTICAL_RL ? 1 : 3;
      map[1]=2; map[2]=parent->writing_mode==EXR_WRITING_VERTICAL_RL ? 3 : 1; map[3]=0;
    }
    for(j=0;j<4;j++) physical.padding[map[j]].value=parent->border_insets[j];
    logical=exr_flow_style(&physical,mode);
    for(j=0;j<4;j++) p->f.border_insets[j]=logical.padding[j].value;
  }
  p->f.layout = NULL; p->f.config = &p->config; p->f.bidi = &p->bidi;
  p->f.origin_x = p->f.used_inline = p->f.x = p->f.y = p->f.bottom_inset = p->f.inline_end_inset = 0;
  p->f.width = width; p->f.pending = 0; p->f.first_line = 1;
  p->floats.count=0; /* Table cells, floats and orthogonal contexts establish a BFC. */
  p->f.force_break = 0; p->f.paginate = p->f.page_limit = local != 2;
  p->f.context_depth += local == 1;
  p->f.unit_depth += local != 1;
  p->f.writing_mode = mode;
  if(local==1) p->f.intrinsic=0; /* Orthogonal subcontexts measure through their physical fragment. */
  status = push(p, node, 0, width);
  if (status != EXR_OK) { exr_pager_free(p); return status; }
  *out = p; return EXR_OK;
}
static int orthogonal_tree(const flow *f,size_t node) {
  size_t child;
  if((*exr_doc_style(f->doc,f->styles,node)).display==EXR_CSS_NONE) return 0;
  if(((*exr_doc_style(f->doc,f->styles,node)).writing_mode==EXR_WRITING_HORIZONTAL_TB)!=(f->writing_mode==EXR_WRITING_HORIZONTAL_TB)) return 1;
  for(child=exr_doc_node(f->doc,node).first_child;child!=SIZE_MAX;child=exr_doc_node(f->doc,child).next_sibling)
    if(orthogonal_tree(f,child)) return 1;
  return 0;
}
static void block_extent(exr_pager *p,float height) {
  p->config.page.height=height;
  if(p->writing_mode==EXR_WRITING_HORIZONTAL_TB) p->physical_page.height=height;
  else p->physical_page.width=height;
}
/* Probe a bounded fragment without advancing the committed source cursor. A
   geometry-only failure can defer it; cancellation and resource errors cannot. */
exr_status exr_flow_fragment(flow *parent,const exr_pager *source,size_t node,float width,
                                  float budget,float bottom,float fixed,exr_pager **out,exr_layout **part) {
  unsigned retry; exr_error error={0}; float extent=budget;
  *out=NULL; *part=NULL;
  for(retry=0;retry<2;retry++) {
    exr_pager *p=NULL; exr_status status;
    if(extent<1) return EXR_FRAGMENT_SMALL;
    if(source) { p=context_clone(source); status=p ? EXR_OK : EXR_MEMORY; }
    else status=context_create(parent,node,width,fixed>0 ? fixed : extent,parent->writing_mode,3,&p);
    if(status!=EXR_OK) return exr_fail(parent->error,status,"Cannot prepare BFC fragment cursor");
    if(source && !fixed) block_extent(p,extent);
    p->config.control=parent->config->control; p->f.fragment_probe=1;
    status=next_page(p,part,&error);
    p->f.fragment_probe=0;
    if(status!=EXR_OK) {
      exr_pager_free(p);
      if(status==EXR_FRAGMENT_SMALL) return status;
      return exr_fail(parent->error,status==EXR_PAUSE ? EXR_FORMAT : status,"%s",error.message[0] ? error.message : "BFC fragment made no progress");
    }
    if(!*part || (*part)->flow_block+(p->finished ? bottom : 0)<=budget+.01f) { *out=p; return EXR_OK; }
    if(!fixed && p->finished && (*part)->flow_block<=budget+.01f && bottom>0) {
      exr_layout_free(*part); *part=NULL; exr_pager_free(p); extent=budget-bottom; continue;
    }
    exr_layout_free(*part); *part=NULL; exr_pager_free(p); return EXR_FRAGMENT_SMALL;
  }
  return EXR_FRAGMENT_SMALL;
}
exr_pager *exr_flow_cursor_clone(const exr_pager *p) { return context_clone(p); }
size_t exr_flow_cursor_size(const exr_pager *p) { return context_memory_size(p); }
size_t exr_flow_cursor_position(const exr_pager *p) { return p ? p->position : 0; }
int exr_flow_cursor_finished(const exr_pager *p) { return p && p->finished; }
size_t exr_flow_cursor_floats(const exr_pager *p) { return p ? float_cursors(p) : 0; }
static exr_status float_copy(flow *f,const exr_layout *part,size_t node,float x,float y,float height) {
  int baseline=f->layout->has_baseline; float first=f->layout->first_baseline;
  exr_status status=exr_flow_copy(f,part,node,x,y,height,0);
  f->layout->has_baseline=baseline; f->layout->first_baseline=first;
  return status;
}
static int continuing(const exr_pager *p,unsigned sides) {
  size_t i; for(i=0;i<p->stream_count;i++) if((unsigned)(*exr_doc_style(p->f.doc,p->styles,p->streams[i].node)).float_side&sides) return 1;
  return 0;
}
static exr_status wait_floats(exr_pager *p,unsigned sides) {
  float pending; exr_status status;
  if(!continuing(p,sides)) return EXR_OK;
  status=exr_inline_pending(&p->f,&p->line,&pending); if(status!=EXR_OK) return status;
  if(pending>0) { status=exr_inline_break(&p->f,&p->line); if(status!=EXR_OK) return status; }
  exr_flow_clear(&p->f,sides); return EXR_PAUSE;
}
/* Count committed and pending cursors together, including nested BFCs. Stop as
   soon as the tree exceeds its cap, before allocating another owning queue. */
static size_t float_cursors(const exr_pager *p) {
  size_t total=p->local==3 && (*exr_doc_style(p->f.doc,p->styles,p->local_root)).float_side,i;
  for(i=0;i<p->stream_count && total<=EXR_MAX_FLOATS;i++) total+=float_cursors(p->streams[i].context);
  for(i=0;i<p->depth && total<=EXR_MAX_FLOATS;i++) {
    if(p->frames[i].context) total+=float_cursors(p->frames[i].context);
    if(p->frames[i].table) total+=exr_table_float_cursors(p->frames[i].table);
  }
  return total;
}
static exr_status stream_add(exr_pager *p,frame *v,const float margin[4]) {
  float_stream *stream;
  if(p->stream_count==EXR_MAX_FLOATS || float_cursors(p)>EXR_MAX_FLOATS)
    return failure(p,EXR_LIMIT,"More than 128 floating cursors in a pager tree");
  if(p->stream_count==p->stream_capacity) {
    size_t capacity=p->stream_capacity ? p->stream_capacity*2 : 4; void *grown;
    if(capacity>EXR_MAX_FLOATS) capacity=EXR_MAX_FLOATS;
    grown=realloc(p->streams,capacity*sizeof(*p->streams)); if(!grown) return failure(p,EXR_MEMORY,"Float continuation allocation failed");
    p->streams=grown; p->stream_capacity=capacity;
  }
  stream=&p->streams[p->stream_count++]; *stream=(float_stream){0};
  stream->node=v->node; stream->context=v->context; v->context=NULL;
  stream->width=v->width; stream->outer_width=v->outer_width;
  stream->x=p->f.x; stream->containing_width=p->f.width; stream->inset=p->f.bottom_inset;
  memcpy(stream->margin,margin,sizeof(stream->margin)); stream->margin[0]=0; stream->fixed_page=v->float_fixed;
  return EXR_OK;
}
static exr_status resume_floats(exr_pager *p) {
  size_t i=0; flow *f=&p->f;
  float old_x=f->x,old_width=f->width,old_inset=f->bottom_inset; exr_status status=EXR_OK;
  while(i<p->stream_count) {
    float_stream *s=&p->streams[i]; float x,y,room,next,height; exr_pager *cursor=NULL; exr_layout *part=NULL;
    f->x=s->x; f->width=s->containing_width; f->bottom_inset=s->inset;
    status=exr_flow_float_slot(f,s->outer_width,1,0,s->context->position,&x,&y);
    if(status==EXR_PAUSE) { status=EXR_OK; break; }
    if(status!=EXR_OK) break;
    status=exr_flow_fragment(&p->f,s->context,s->node,s->width,exr_flow_bottom(f)-y,s->margin[2],s->fixed_page,&cursor,&part);
    if(status==EXR_FRAGMENT_SMALL) {
      status=y>exr_flow_top(f)+.001f ? EXR_OK : failure(p,f->fragment_probe ? EXR_FRAGMENT_SMALL : EXR_LIMIT,"Float continuation cannot fit its first unbreakable item");
      break;
    }
    if(status!=EXR_OK) break;
    height=part ? part->flow_block+(cursor->finished ? s->margin[2] : 0) : 0;
    if(part) {
      exr_flow_area(f,y,height,&x,&room,&next);
      if((*exr_doc_style(p->f.doc,p->styles,s->node)).float_side==2) x+=fmaxf(0,room-s->outer_width);
      status=float_copy(f,part,s->node,x+s->margin[3],y,part->flow_block);
      if(status==EXR_OK && height>0) status=exr_flow_float_add(f,(exr_float){x,y,s->outer_width,height,(unsigned)(*exr_doc_style(p->f.doc,p->styles,s->node)).float_side});
      exr_layout_free(part);
    }
    if(status!=EXR_OK) { exr_pager_free(cursor); break; }
    exr_pager_free(s->context); s->context=cursor;
    if(cursor->finished) {
      exr_pager_free(cursor); memmove(s,s+1,(p->stream_count-i-1)*sizeof(*s)); p->stream_count--;
    } else i++;
  }
  f->x=old_x; f->width=old_width; f->bottom_inset=old_inset;
  return status;
}
/* A block's own background and independent borders. A uniform border stays in the
   compact exr_box fields; independent sides append one border-layer box each. */
static exr_status decorate(flow *f, size_t node, const exr_style *s, float x, float y,
                           float width, float height, exr_box_kind kind) {
  exr_style logical;
  exr_box *box;
  if (!(s->background & 255) && !exr_border_any(s) && s->display != EXR_CSS_CELL)
    return EXR_OK;
  box = exr_flow_box(f, node, 0, x, y, width, height, kind);
  if (!box)
    return EXR_MEMORY;
  if (s->display == EXR_CSS_CELL || (s->display == EXR_CSS_TABLE && s->border_collapse) ||
      (f->border_override && node == f->border_node) || exr_border_uniform(s))
    return EXR_OK;
  logical = exr_flow_style(s, f->writing_mode);
  return exr_flow_borders(f, node, &logical, x, y, width, height);
}
static exr_status floating(exr_pager *p,frame *v) {
  flow *f=&p->f; const exr_style *s=exr_doc_style(p->f.doc,p->styles,v->node);
  exr_style box=exr_flow_style(s,f->writing_mode);
  float margins[4],height,pending,x,y,room,next; size_t i,tries,offset;
  exr_status status;
  for(i=0;i<4;i++) margins[i]=used(box.margin[i],f->width);
  if(s->clear_side) { status=wait_floats(p,(unsigned)s->clear_side); if(status!=EXR_OK) return status; }
  if(!s->float_side) { status=finish_run(p); if(status!=EXR_OK) return status; }
  if(!s->float_side && s->before && f->layout->page_count && f->y>exr_flow_top(f)) f->force_break=1;
  if(s->float_side && (box.width.value<0 || v->float_long)) clear_frame(v);
  for(tries=0;tries<256;tries++) {
    status=exr_inline_pending(f,&p->line,&pending); if(status!=EXR_OK) return status;
    offset=exr_doc_node(f->doc,v->node).start;
    if(p->line.ready && p->line.run.glyphs[0].start<offset) offset=p->line.run.glyphs[0].start;
    if(!v->fragment) {
      float extent,available=f->width-margins[1]-margins[3];
      float insets=used(box.padding[1],f->width)+used(box.padding[3],f->width);
      if(!(s->display==EXR_CSS_TABLE && s->border_collapse))
        insets+=exr_border_extent(&box,1)+exr_border_extent(&box,3);
      if(available<1) return failure(p,EXR_LIMIT,"Float margins leave no inline extent");
      if(box.width.value>=0) extent=used(box.width,f->width)+insets;
      else {
        status=exr_flow_intrinsic(f,v->node,available,2,&extent); if(status!=EXR_OK) return status;
        if(s->float_side) {
          float minimum,probe_x,probe_y,probe_width,probe_next;
          status=exr_flow_intrinsic(f,v->node,available,1,&minimum); if(status!=EXR_OK) return status;
          if(box.max_width.value>=0) minimum=fminf(minimum,used(box.max_width,f->width)+insets);
          status=exr_flow_float_slot(f,fminf(available,minimum)+margins[1]+margins[3],1,(unsigned)s->clear_side,offset,&probe_x,&probe_y);
          if(status!=EXR_OK) return status;
          exr_flow_area(f,probe_y,1,&probe_x,&probe_width,&probe_next);
          extent=fmaxf(minimum,fminf(extent,probe_width-margins[1]-margins[3]));
        }
      }
      if(box.max_width.value>=0) extent=fminf(extent,used(box.max_width,f->width)+insets);
      v->width=fmaxf(1,fminf(extent,available));
      if(s->float_side && f->paginate && exr_doc_node(f->doc,v->node).kind!=EXR_NODE_IMAGE) {
        v->float_fixed=0;
        if(orthogonal_tree(f,v->node)) {
          v->float_fixed=exr_flow_room(f)-margins[0]-margins[2];
          if(v->float_fixed<1) return failure(p,EXR_LIMIT,"Floating margins leave no orthogonal viewport");
        }
        status=exr_flow_fragment(&p->f,NULL,v->node,v->width,exr_flow_room(f),0,v->float_fixed,&v->context,&v->fragment);
        if(status==EXR_FRAGMENT_SMALL) return failure(p,EXR_LIMIT,"Floating content contains an item larger than a page");
        if(status!=EXR_OK) return status;
        height=v->fragment ? v->fragment->flow_block : 0;
        v->float_long=!v->context->finished || height+margins[0]+margins[2]>exr_flow_room(f)+.01f;
      } else {
        status=exr_flow_unit(f,v->node,v->width,&v->fragment,&height); if(status!=EXR_OK) return status;
      }
      if(!v->fragment) {
        /* A styled empty root normally creates a page, even with zero height. */
        return failure(p,EXR_FORMAT,"Floating unit has no fragment");
      }
      v->outer_width=fmaxf(v->width,v->fragment->flow_inline)+margins[1]+margins[3];
      v->first_y=fmaxf(height,v->fragment->flow_block)+margins[0]+margins[2];
      if(v->outer_width>f->width+.01f || !isfinite(v->first_y)) return failure(p,EXR_LIMIT,"Floating content exceeds its containing inline extent");
    }
    if(s->float_side) status=exr_flow_float_slot(f,v->outer_width,v->float_long ? 1 : v->first_y,(unsigned)s->clear_side,offset,&x,&y);
    else {
      if(s->clear_side) exr_flow_clear(f,(unsigned)s->clear_side);
      status=exr_flow_line_slot(f,v->first_y,v->outer_width,offset,&x,&room); y=f->y;
    }
    if(status!=EXR_OK) return status;
    if(v->float_long) {
      float budget=exr_flow_bottom(f)-y-margins[0];
      /* Reuse the initial bounded probe when it is already this exact page. */
      if(!v->context || fabsf(budget-exr_flow_room(f))>.001f || v->context->finished) {
        clear_frame(v);
        status=exr_flow_fragment(&p->f,NULL,v->node,v->width,budget,margins[2],v->float_fixed,&v->context,&v->fragment);
      }
      if(status==EXR_FRAGMENT_SMALL) {
        if(y>exr_flow_top(f)+.001f) return EXR_PAUSE;
        return failure(p,EXR_LIMIT,"Floating margins or unbreakable content exceed page height");
      }
      if(status!=EXR_OK) return status;
      if(!v->fragment) return failure(p,EXR_FORMAT,"Floating fragment made no progress");
      v->first_y=margins[0]+v->fragment->flow_block+(v->context->finished ? margins[2] : 0);
    }
    exr_flow_area(f,y,v->first_y,&x,&room,&next);
    if(pending>0 && y==f->y && pending+(f->first_line ? exr_flow_indent(f) : 0)>room-v->outer_width+.001f) {
      status=exr_inline_break(f,&p->line); if(status!=EXR_OK) return status;
      if(s->float_side && (box.width.value<0 || v->float_long)) clear_frame(v);
      continue;
    }
    if(s->float_side==2 || (!s->float_side && (s->align==2 || (box.margin[3].value<0 && box.margin[1].value>=0)))) x+=fmaxf(0,room-v->outer_width);
    else if(!s->float_side && (s->align==1 || (box.margin[3].value<0 && box.margin[1].value<0))) x+=fmaxf(0,room-v->outer_width)/2;
    status=float_copy(f,v->fragment,v->node,x+margins[3],y+margins[0],v->fragment->flow_block);
    if(status!=EXR_OK) return status;
    if(s->float_side && v->first_y>0) {
      status=exr_flow_float_add(f,(exr_float){x,y,v->outer_width,v->first_y,(unsigned)s->float_side});
      if(status!=EXR_OK) return status;
    }
    if(v->context && !v->context->finished) { status=stream_add(p,v,margins); if(status!=EXR_OK) return status; }
    if(!s->float_side) { f->y=y+v->first_y; f->first_line=1; if(s->after) f->force_break=1; }
    exr_inline_rescan(&p->line);
    if(exr_doc_node(f->doc,v->node).end>p->position) p->position=exr_doc_node(f->doc,v->node).end;
    clear_frame(v); p->depth--; return EXR_OK;
  }
  return failure(p,EXR_LIMIT,"Float anchor fitting retry limit exceeded");
}
/* A nonfloating table establishes a BFC. Measure its width once, then retain
   columns while each page fragment searches for one nonoverlapping rectangle. */
static exr_status table_beside(exr_pager *p,frame *v) {
  flow *f=&p->f; const exr_style *s=exr_doc_style(p->f.doc,p->styles,v->node);
  exr_style box=exr_flow_style(s,f->writing_mode);
  float margin[4],available,min_outer,preferred,x,y,room,next; size_t i,tries;
  exr_status status=finish_run(p);
  if(status!=EXR_OK) return status;
  if(s->clear_side) {
    status=wait_floats(p,(unsigned)s->clear_side); if(status!=EXR_OK) return status;
    exr_flow_clear(f,(unsigned)s->clear_side);
  }
  for(i=0;i<4;i++) margin[i]=used(box.margin[i],f->width);
  if(v->context) margin[0]=0;
  available=f->width-margin[1]-margin[3];
  if(available<1) return failure(p,EXR_LIMIT,"Table margins leave no inline extent");
  if(!v->bfc_sized) {
    float insets=s->border_collapse ? 0 : used(box.padding[1],f->width)+used(box.padding[3],f->width)+
      exr_border_extent(&box,1)+exr_border_extent(&box,3);
    if(s->before && f->layout->page_count && f->y>exr_flow_top(f)) f->force_break=1;
    if(box.width.value>=0) v->bfc_min=v->bfc_max=used(box.width,f->width)+insets;
    else {
      status=exr_flow_intrinsic(f,v->node,available,1,&v->bfc_min); if(status!=EXR_OK) return status;
      status=exr_flow_intrinsic(f,v->node,available,2,&v->bfc_max); if(status!=EXR_OK) return status;
    }
    if(box.max_width.value>=0) {
      float maximum=used(box.max_width,f->width)+insets;
      v->bfc_min=fminf(v->bfc_min,maximum); v->bfc_max=fminf(v->bfc_max,maximum);
    }
    v->bfc_min=fmaxf(1,fminf(v->bfc_min,available));
    v->bfc_max=fmaxf(v->bfc_min,fminf(v->bfc_max,available));
    if(orthogonal_tree(f,v->node)) {
      v->float_fixed=exr_flow_room(f)-margin[0]-margin[2];
      if(v->float_fixed<1) return failure(p,EXR_LIMIT,"Table margins leave no orthogonal viewport");
    }
    v->bfc_sized=1;
  }
  min_outer=(v->context ? v->width : v->bfc_min)+margin[1]+margin[3];
  preferred=v->bfc_max;
  /* The line slot also works for ordinary flow: unlike float placement, later
     float tops do not force this preceding table rectangle downward. */
  status=exr_flow_line_slot(f,1,min_outer,exr_doc_node(f->doc,v->node).start,&x,&room);
  if(status!=EXR_OK) return status;
  y=f->y;
  for(tries=0;tries<256;tries++) {
    exr_pager *cursor=NULL; exr_layout *part=NULL; float width,height,budget;
    int finished;
    exr_flow_area(f,y,1,&x,&room,&next);
    width=v->context ? v->width : fmaxf(v->bfc_min,fminf(preferred,room-margin[1]-margin[3]));
    if(room+.001f<width+margin[1]+margin[3] && isfinite(next)) { y=next; preferred=v->bfc_max; continue; }
    budget=exr_flow_bottom(f)-y-margin[0];
    if(f->paginate && budget<1) return EXR_PAUSE;
    if(f->paginate) {
      { flow probe=*f;
        probe.defer_tall_rows|=!v->context && box.width.value<0 && f->floats->count && width+.001f<v->bfc_max;
        status=exr_flow_fragment(&probe,v->context,v->node,width,budget,margin[2],v->float_fixed,&cursor,&part);
      }
      if(status==EXR_FRAGMENT_SMALL) {
        if(y>exr_flow_top(f)+.001f || (!v->context && f->floats->count && width+.001f<v->bfc_max)) return EXR_PAUSE;
        return failure(p,f->fragment_probe ? EXR_FRAGMENT_SMALL : EXR_LIMIT,"Table fragment contains an item larger than a page");
      }
      finished=cursor && cursor->finished;
    } else {
      float measured;
      status=exr_flow_unit(f,v->node,width,&part,&measured); finished=1;
    }
    if(status!=EXR_OK) return status;
    if(!part) { exr_pager_free(cursor); clear_frame(v); p->depth--; return EXR_OK; }
    height=margin[0]+part->flow_block+(finished ? margin[2] : 0);
    exr_flow_area(f,y,height,&x,&room,&next);
    if(room+.001f<width+margin[1]+margin[3] && isfinite(next)) {
      exr_layout_free(part); exr_pager_free(cursor);
      /* Retry a narrower auto table before committing any columns. */
      if(!v->context && box.width.value<0 && room>=min_outer-.001f) {
        preferred=fmaxf(v->bfc_min,fminf(preferred,room-margin[1]-margin[3]));
      } else { y=next; preferred=v->bfc_max; }
      continue;
    }
    if(room+.001f<width+margin[1]+margin[3]) {
      exr_layout_free(part); exr_pager_free(cursor);
      return failure(p,EXR_LIMIT,"Table fragment exceeds its containing inline extent");
    }
    if(box.margin[3].value<0) x+=fmaxf(0,room-width-margin[1]-margin[3])/(box.margin[1].value<0 ? 2 : 1);
    status=exr_flow_page(f,height,exr_doc_node(f->doc,v->node).start);
    if(status==EXR_OK) status=exr_flow_copy(f,part,v->node,x+margin[3],y+margin[0],part->flow_block,0);
    exr_layout_free(part);
    if(status!=EXR_OK) { exr_pager_free(cursor); return status; }
    f->y=y+height; f->first_line=1;
    exr_pager_free(v->context); v->context=cursor; v->width=width;
    if(cursor && cursor->position>p->position) p->position=cursor->position;
    if(!finished) return EXR_PAUSE;
    if(exr_doc_node(f->doc,v->node).end>p->position) p->position=exr_doc_node(f->doc,v->node).end;
    clear_frame(v); p->depth--; if(s->after) f->force_break=1;
    return EXR_OK;
  }
  return failure(p,EXR_LIMIT,"Table BFC fitting retry limit exceeded");
}
/* CSS position:absolute on a fixed-layout page. The containing block is the
   page (native viewport) or, inside an absolutely positioned box, that box.
   Auto insets keep the static position. The box leaves the normal flow. */
static exr_status absolute(exr_pager *p,frame *v) {
  flow *f=&p->f; const exr_style *s=exr_doc_style(f->doc,p->styles,v->node);
  const exr_node *n=(const exr_node[]){exr_doc_node(f->doc,v->node)};
  float cw=p->config.page.width,ch=p->config.page.height,in[4],margin[4],insets,width,available,x,y,height;
  exr_pager *unit=NULL; exr_layout *part=NULL; exr_status status; int side;
  for(side=0;side<4;side++) {
    in[side]=s->inset_percent[side] ? s->inset[side]*((side&1) ? cw : ch) : s->inset[side];
    margin[side]=used(s->margin[side],cw);
  }
  status=finish_run(p); if(status!=EXR_OK) return status;
  status=exr_flow_page(f,0,n->start); if(status!=EXR_OK) return status;
  insets=used(s->padding[1],cw)+used(s->padding[3],cw)+exr_border_extent(s,1)+exr_border_extent(s,3);
  x=(s->inset_set&8) ? in[3]+margin[3] : v->x+margin[3];
  available=((s->inset_set&2) ? cw-in[1]-margin[1] : cw)-x;
  if(s->width.value>=0) width=used(s->width,cw)+(n->kind==EXR_NODE_IMAGE ? 0 : insets);
  else if((s->inset_set&10)==10 || n->kind==EXR_NODE_IMAGE) width=available;
  else {
    status=exr_flow_intrinsic(f,v->node,fmaxf(1,available),2,&width); if(status!=EXR_OK) return status;
    width=fminf(width,available);
  }
  if(s->max_width.value>=0 && n->kind!=EXR_NODE_IMAGE) width=fminf(width,used(s->max_width,cw)+insets);
  width=fmaxf(1,width);
  status=context_create(f,v->node,width,ch,f->writing_mode,2,&unit);
  if(status!=EXR_OK) return status;
  status=next_page(unit,&part,f->error);
  if(status==EXR_OK && part) {
    float outer=fmaxf(width,part->flow_inline);
    if(n->kind==EXR_NODE_IMAGE) {
      size_t i; outer=0;
      for(i=0;i<part->box_count;i++) outer=fmaxf(outer,part->boxes[i].x+part->boxes[i].width);
    }
    float declared=-1; size_t first=f->layout->box_count,i;
    if(s->height.value>=0 && n->kind!=EXR_NODE_IMAGE)
      declared=used(s->height,ch)+used(s->padding[0],cw)+used(s->padding[2],cw)+exr_border_extent(s,0)+exr_border_extent(s,2);
    height=fmaxf(fmaxf(unit->f.y,part->flow_block),declared);
    if(!(s->inset_set&8) && (s->inset_set&2)) x=cw-in[1]-margin[1]-outer;
    y=(s->inset_set&1) ? in[0]+margin[0] : (s->inset_set&4) ? ch-in[2]-margin[2]-height : f->y+margin[0];
    status=float_copy(f,part,v->node,x,y,height);
    /* The box's own background spans its declared CSS extent, not only content. */
    for(i=first;status==EXR_OK && i<f->layout->box_count;i++) {
      exr_box *b=&f->layout->boxes[i];
      if(b->node!=v->node || b->kind!=EXR_BOX_BLOCK || (b->flags&EXR_BOX_BORDER)) continue;
      if(declared>b->height) b->height=declared;
      if(s->width.value>=0 && n->kind!=EXR_NODE_IMAGE && width>b->width) b->width=width;
    }
  }
  exr_layout_free(part); exr_pager_free(unit);
  if(status!=EXR_OK) return status;
  exr_inline_rescan(&p->line);
  if(n->end>p->position) p->position=n->end;
  p->depth--; return EXR_OK;
}
static exr_status advance(exr_pager *p) {
  flow *f = &p->f;
  exr_status status = exr_control_poll(&p->config.control, EXR_STAGE_LAYOUT, p->position,
                                       p->f.doc->size, p->f.error);
  if (status != EXR_OK) return status;
  if(f->doc->view && p->depth) {
    status=f->doc->view->prepare(f->doc->view->context,p->frames[p->depth-1].node,
                                &p->config.control,p->f.error);
    if(status!=EXR_OK) return status;
  }
  if (p->resume_bidi) {
    status = exr_inline_prepare(f, p->resume_bidi_first, &p->bidi);
    if (status != EXR_OK) return status;
    p->resume_bidi = 0;
  }
  status = exr_inline_drain(f, &p->line);
  if (status != EXR_OK)
    return status;
  while (!p->finished) {
    frame *v;
    const exr_node *n;
    const exr_style *s;
    if (!(p->assets->work_glyphs & 255)) {
      status = exr_control_poll(&p->config.control, EXR_STAGE_LAYOUT, p->position,
                                  p->f.doc->size, p->f.error);
      if (status != EXR_OK) return status;
    }
    if (!p->depth) {
      status=wait_floats(p,3); if(status!=EXR_OK) return status;
      if (p->local) {
        status = finish_run(p);
        if (status != EXR_OK) return status;
        exr_flow_clear(f,3);
        p->finished = 1; p->position = exr_doc_node(f->doc,p->local_root).end;
        return EXR_OK;
      }
      exr_flow_clear(f,3);
      while (p->chapter < f->doc->chapter_count &&
             (!f->doc->chapters[p->chapter].in_spine || !f->doc->chapters[p->chapter].linear))
        p->chapter++;
      if (p->chapter == f->doc->chapter_count) {
        status = finish_run(p);
        if (status != EXR_OK)
          return status;
        p->finished = 1;
        p->position = f->doc->size;
        return EXR_OK;
      }
      status=finish_run(p);if(status!=EXR_OK) return status;
      f->chapter_index++;f->chapter_pending=1;
      if(f->layout->line_count || f->layout->box_count) f->force_break=1;
      status = push(p, f->doc->chapters[p->chapter++].root,
                       p->config.page.margin, p->config.page.width - 2 * p->config.page.margin);
      if (status != EXR_OK)
        return status;
    }
    v = &p->frames[p->depth - 1];
    if(f->doc->view) {
      if(!v->phase && (exr_doc_style(f->doc,p->styles,v->node)->display==EXR_CSS_NONE ||
         exr_doc_node(f->doc,v->node).start==SIZE_MAX)) { p->depth--;continue; }
      status=f->doc->view->prepare(f->doc->view->context,v->node,&p->config.control,f->error);
      if(status!=EXR_OK) return status;
    }
    n = (const exr_node[]){exr_doc_node(f->doc,v->node)};
    s = exr_doc_style(p->f.doc,p->styles,v->node);
    switch (v->phase) {
    case 0:
      if (s->display == EXR_CSS_NONE || n->start == SIZE_MAX) {
        p->depth--;
        break;
      }
      if(f->fixed_layout && s->position && n->kind!=EXR_NODE_TEXT && n->kind!=EXR_NODE_BREAK &&
         f->writing_mode==EXR_WRITING_HORIZONTAL_TB && !(p->local && v->node==p->local_root)) {
        if(f->intrinsic) { p->depth--; break; } /* Out of flow: no intrinsic contribution. */
        status=absolute(p,v); if(status!=EXR_OK) return status;
        break;
      }
      if(s->float_side && !f->intrinsic && n->kind!=EXR_NODE_TEXT && n->kind!=EXR_NODE_BREAK &&
          !(p->local && v->node==p->local_root)) {
        v->phase=50; break;
      }
      if(n->kind==EXR_NODE_IMAGE && f->floats->count && !f->intrinsic && !(p->local && v->node==p->local_root)) { v->phase=50; break; }
      if(s->display==EXR_CSS_TABLE && f->floats->count && !f->intrinsic && s->writing_mode==f->writing_mode &&
          !(p->local && v->node==p->local_root)) { v->phase=60; break; }
      if (s->display != EXR_CSS_INLINE && n->kind != EXR_NODE_TEXT && n->kind != EXR_NODE_BREAK &&
          s->writing_mode != f->writing_mode) {
        int perpendicular = (s->writing_mode == EXR_WRITING_HORIZONTAL_TB) !=
                            (f->writing_mode == EXR_WRITING_HORIZONTAL_TB);
        status = finish_run(p);
        if (status != EXR_OK) return status;
        if (s->before && f->layout->page_count && f->y > exr_flow_top(f)) f->force_break = 1;
        status = context_create(f, v->node, perpendicular ? exr_flow_room(f) : f->width,
                                   perpendicular ? f->width : exr_flow_room(f),
                                   s->writing_mode, 1, &v->context);
        if (status != EXR_OK) return status;
        v->phase = 30;
        break;
      }
      if (exr_ruby_node(f->doc,v->node)) {
        v->position=0; v->phase=40;
      } else if (n->kind == EXR_NODE_TEXT) {
        v->position = n->start;
        v->source.projected=n->start;
        v->source.pending=1;
        if(s->block_kind!=EXR_BLOCK_TITLE) source_next(f->doc,n,&v->source);
        v->phase = 10;
      } else if (n->kind == EXR_NODE_BREAK)
        v->phase = 11;
      else if (s->display == EXR_CSS_INLINE && n->kind != EXR_NODE_IMAGE && !s->float_side) {
        v->child = n->first_child;
        v->phase = 20;
      } else
        v->phase = 1;
      break;
    case 1:
      status = finish_run(p);
      if (status != EXR_OK)
        return status;
      if(s->block_kind==EXR_BLOCK_TITLE &&
         (n->parent==SIZE_MAX || exr_doc_style(f->doc,p->styles,n->parent)->block_kind!=EXR_BLOCK_TITLE)) {
        if(!f->chapter_pending) f->chapter_index++;
        f->chapter_pending=1;
        if(f->layout->line_count || f->layout->box_count) f->force_break=1;
      }
      f->source_kind=EXR_BLOCK_BODY;
      if(s->clear_side && !(p->local && v->node==p->local_root && s->float_side)) {
        status=wait_floats(p,(unsigned)s->clear_side); if(status!=EXR_OK) return status;
        exr_flow_clear(f,(unsigned)s->clear_side);
      }
      if (s->before && f->layout->page_count && f->y > exr_flow_top(f))
        f->force_break = 1;
      {
        exr_style box = exr_flow_style(s, f->writing_mode);
        const exr_style *b = &box;
        int cell_root=p->local!=1 && p->local && v->node==p->local_root;
        size_t side;
        for(side=0;side<4;side++) {
          if(p->local && v->node==p->local_root && (p->local!=1 || s->display==EXR_CSS_CELL || s->float_side)) box.margin[side]=(exr_length){0,0};
          if(s->display==EXR_CSS_TABLE && s->border_collapse) box.padding[side]=(exr_length){0,0};
          if(cell_root && (s->float_side || n->kind==EXR_NODE_IMAGE || s->display==EXR_CSS_TABLE)) box.padding[side]=(exr_length){used(box.padding[side],f->unit_reference),0};
        }
        float insets[4];
        int collapse_table = s->display == EXR_CSS_TABLE && s->border_collapse;
        const float *resolved=f->border_override && v->node==f->border_node ? f->border_insets : NULL;
        for(side=0;side<4;side++)
          insets[side] = resolved ? resolved[side] :
                         collapse_table ? 0 : exr_border_extent(b, (int)side);
        float ml = used(b->margin[3], v->width), mr = used(b->margin[1], v->width);
        float pl = used(b->padding[3], v->width) + insets[3];
        float pr = used(b->padding[1], v->width) + insets[1];
        float content = v->width - ml - mr - pl - pr;
        v->old_intrinsic=f->intrinsic;
        /* A table cell's width already contributed to column allocation. Its
           percentage is relative to the table, not a second percentage here. */
        if (b->width.value >= 0 && n->kind != EXR_NODE_IMAGE &&
            !cell_root && (!f->intrinsic || !b->width.percent)) {
          content = fminf(content, used(b->width, v->width));
          /* A fixed-width descendant is a definite constraint even while
             measuring an ancestor's intrinsic width. */
          f->intrinsic=0;
        }
        if (b->max_width.value >= 0 && n->kind != EXR_NODE_IMAGE && !cell_root && (!f->intrinsic || !b->max_width.percent))
          content = fminf(content, used(b->max_width, v->width));
        if (content < 1 || !isfinite(content))
          return failure(p, EXR_ARGUMENT, "CSS leaves no content width");
        v->old_x = f->x;
        v->old_width = f->width;
        v->old_paragraph = f->paragraph;
        v->outer_width = content + pl + pr;
        v->outer_x = v->x + ml;
        if (b->margin[3].value < 0)
          v->outer_x += fmaxf(0, v->width - v->outer_width - mr) /
                        (b->margin[1].value < 0 ? 2 : 1);
        v->x = v->outer_x + pl;
        v->width = content;
        v->pt = used(b->padding[0], f->width) + insets[0];
        v->pb = used(b->padding[2], f->width) + insets[2];
        v->parent_inset = f->bottom_inset;
        v->parent_inline_end = f->inline_end_inset;
        v->inline_end = pr + mr;
        v->min_inline = v->outer_x + v->outer_width + mr + v->parent_inline_end;
        v->sized_inline = (b->width.value >= 0 && n->kind != EXR_NODE_IMAGE) ||
                          (s->background & 255) || exr_border_any(s) ||
                          s->display == EXR_CSS_CELL;
        if(v->old_intrinsic) f->intrinsic_extent=fmax(f->intrinsic_extent,
          f->x+ml+pl+pr+mr+(f->intrinsic ? 0 : content)+f->inline_end_inset);
        f->y += used(b->margin[0], f->width);
      }
      v->phase = 2;
      break;
    case 2:
      status = exr_flow_page(f, v->pt + v->pb, n->start);
      if (status != EXR_OK)
        return status;
      v->first_y = f->y;
      if (f->paginate) f->bottom_inset += v->pb;
      f->inline_end_inset += v->inline_end;
      if (v->sized_inline) f->used_inline = fmaxf(f->used_inline, v->min_inline);
      f->y += v->pt;
      f->x = v->x;
      f->width = v->width;
      f->paragraph = s;
      f->first_line = 1;
      v->entered = 1;
      v->child = n->first_child;
      v->phase = 3;
      break;
    case 3:
      if (n->kind == EXR_NODE_IMAGE) {
        status = exr_flow_image(f, v->node, f->x, f->width);
        if (status != EXR_OK)
          return status;
        v->phase = 5;
      } else if (s->display == EXR_CSS_TABLE) {
        int done;
        if (!v->table) {
          float x,width;
          status = exr_table_create(f, v->node, f->x, f->width, &v->table);
          if (status != EXR_OK)
            return status;
          exr_table_geometry(v->table,&x,&width);
          v->outer_x+=x-f->x; v->x=x;
          v->outer_width-=f->width-width; v->width=width;
          f->x=x; f->width=width;
        }
        status = exr_table_step(f, v->table, &done);
        if (exr_table_position(v->table) > p->position)
          p->position = exr_table_position(v->table);
        if (status != EXR_OK)
          return status;
        if (done) {
          exr_table_free(v->table);
          v->table = NULL;
          v->phase = 5;
        }
      } else
        v->phase = 4;
      break;
    case 4:
    case 20:
      if (v->child == SIZE_MAX) {
        if (v->phase == 20)
          p->depth--;
        else
          v->phase = 5;
      } else {
        size_t child = v->child;
        v->child = exr_doc_node(f->doc,child).next_sibling;
        status = push(p, child, f->x, f->width);
        if (status != EXR_OK)
          return status;
      }
      break;
    case 5:
      status = finish_run(p);
      if (status != EXR_OK)
        return status;
      if(p->local && v->node==p->local_root) {
        status=wait_floats(p,3); if(status!=EXR_OK) return status;
        exr_flow_clear(f,3);
        if(s->float_side) {
          exr_style logical=exr_flow_style(s,f->writing_mode);
          float basis=p->local==3 ? f->unit_block_reference : exr_flow_room(f);
          float remaining=v->pt+v->pb+used(logical.height,basis)-v->block_consumed;
          if(p->local==3 && logical.height.value>=0) {
            status=exr_flow_page(f,0,n->start); if(status!=EXR_OK) return status;
          }
          if(logical.height.value>=0 && p->local==3 && v->first_y+remaining>exr_flow_bottom(f)+v->pb+.01f) {
            status=exr_flow_page(f,0,n->start); if(status!=EXR_OK) return status;
            f->y=exr_flow_bottom(f); return EXR_PAUSE;
          }
          if(logical.height.value>=0) f->y=fmaxf(f->y,v->first_y+remaining-v->pb);
        }
      }
      if (f->paginate) {
        f->y = fminf(f->y, exr_flow_bottom(f));
        f->bottom_inset -= v->pb;
      }
      f->y += v->pb;
      {
        exr_status dstatus = decorate(f, v->node, s, v->outer_x, v->first_y, v->outer_width,
                                      f->y - v->first_y,
                                      s->display == EXR_CSS_CELL ? EXR_BOX_CELL : EXR_BOX_BLOCK);
        if (dstatus != EXR_OK)
          return failure(p, dstatus, dstatus == EXR_MEMORY ? "Block fragment allocation failed" :
                                                             "Border fragment exceeds the work budget");
      }
      {
        exr_style box = exr_flow_style(s, f->writing_mode);
        if(!(p->local && v->node==p->local_root && (p->local!=1 || s->display==EXR_CSS_CELL || s->float_side))) f->y += used(box.margin[2], v->old_width);
      }
      f->x = v->old_x;
      f->width = v->old_width;
      f->paragraph = v->old_paragraph;
      f->inline_end_inset = v->parent_inline_end;
      f->first_line = 1;
      f->intrinsic=v->old_intrinsic;
      if (s->after)
        f->force_break = 1;
      v->entered = 0;
      p->depth--;
      break;
    case 10:
      if(v->source.ready && v->position==v->source.start) {
        status=finish_run(p);if(status!=EXR_OK) return status;
        f->first_line=1;
        f->source_kind=v->source.kind;
        f->source_node=v->node;f->source_start=v->source.start;f->source_end=v->source.end;
        f->source_indented=v->source.indented ? (v->position==n->start ? 1 : 2) : 0;
        if(f->source_kind==EXR_BLOCK_TITLE) {
          f->chapter_index++;f->chapter_pending=1;
          if(f->layout->line_count || f->layout->box_count) f->force_break=1;
        }
        source_next(f->doc,n,&v->source);
      }
      if (v->position == n->end) {
        /* Finish synthetic title/decorative lines before returning to the
           containing HTML paragraph; a page pause retries this same phase. */
        if(f->source_kind) { status=finish_run(p);if(status!=EXR_OK) return status; }
        f->source_kind=EXR_BLOCK_BODY;
        p->depth--;
      } else {
        status = scalar(p, v);
        if (status != EXR_OK)
          return status;
      }
      break;
    case 11:
      status = finish_run(p);
      if (status != EXR_OK)
        return status;
      if(s->clear_side) {
        status=wait_floats(p,(unsigned)s->clear_side); if(status!=EXR_OK) return status;
        exr_flow_clear(f,(unsigned)s->clear_side);
      }
      p->depth--;
      break;
    case 50:
      status=floating(p,v); if(status!=EXR_OK) return status;
      break;
    case 60:
      status=table_beside(p,v); if(status!=EXR_OK) return status;
      break;
    case 30: {
      float height,slot_x=f->x,slot_width;
      int perpendicular = (s->writing_mode == EXR_WRITING_HORIZONTAL_TB) !=
                          (f->writing_mode == EXR_WRITING_HORIZONTAL_TB);
      if (!v->fragment) {
        v->context->config.control = p->config.control;
        status = next_page(v->context, &v->fragment, f->error);
        if (status != EXR_OK) return status;
        if (!v->fragment) {
          clear_frame(v); p->depth--; f->first_line = 1;
          if (s->after) f->force_break = 1;
          break;
        }
      }
      height = perpendicular ? v->fragment->flow_inline : v->fragment->flow_block;
      status = exr_flow_line_slot(f,height,perpendicular ? v->fragment->flow_block : v->fragment->flow_inline,
        v->fragment->pages[0].start,&slot_x,&slot_width);
      if (status != EXR_OK) return status;
      status = exr_flow_copy(f, v->fragment, v->node, slot_x, f->y, height,0);
      if (status != EXR_OK) return status;
      f->y += height; f->first_line = 1;
      if (v->context->position > p->position) p->position = v->context->position;
      exr_layout_free(v->fragment); v->fragment = NULL;
      break;
    }
    case 40: {
      exr_glyph item={0}; int done=0;
      if (!p->line.text.started && !p->bidi.prepared) {
        status=exr_inline_prepare(f,v->node,&p->bidi);
        if(status!=EXR_OK) return status;
      }
      status=resolve_plan(p);if(status!=EXR_OK) return status;
      status=resolve_auto(p,v->node,n->start);if(status!=EXR_OK) return status;
      status=exr_ruby_item(f,v->node,v->position,&item,&done);
      if(status!=EXR_OK) return status;
      if(done) { p->depth--; break; }
      v->position++; item.bidi_level=exr_inline_level(&p->bidi,item.start);
      if(++p->assets->work_glyphs>EXR_MAX_ITEMS) return failure(p,EXR_LIMIT,"Text work limit exceeded");
      p->position=item.end;
      status=exr_inline_feed(f,&p->line,item);
      if(status!=EXR_OK) return status;
      break;
    }
    default:
      return failure(p, EXR_FORMAT, "Invalid layout continuation");
    }
  }
  return EXR_OK;
}
static int box_order(const void *a, const void *b) {
  const exr_box *x = a, *y = b;
  int xb=!!(x->flags&EXR_BOX_BORDER),yb=!!(y->flags&EXR_BOX_BORDER);
  if(xb!=yb) return xb-yb;
  if (x->node != y->node)
    return x->node < y->node ? -1 : 1;
  if(xb) {
    float xw=fminf(x->width,x->height),yw=fminf(y->width,y->height);
    if(xw!=yw) return xw<yw ? -1 : 1;
    if(x->y!=y->y) return x->y<y->y ? -1 : 1;
    if(x->x!=y->x) return x->x<y->x ? -1 : 1;
    if(x->background!=y->background) return x->background<y->background ? -1 : 1;
  }
  return (int)x->kind - (int)y->kind;
}
static exr_status seal(exr_pager *p, int partial) {
  flow *f = &p->f;
  exr_layout *l = f->layout;
  size_t i, j;
  if (partial)
    for (i = 0; i < p->depth; i++) {
      frame *v = &p->frames[i];
      const exr_style *s = exr_doc_style(p->f.doc,p->styles,v->node);
      if (!v->entered)
        continue;
      if ((s->background & 255) || exr_border_any(s) || s->display == EXR_CSS_CELL) {
        float end = p->config.page.height - p->config.page.margin - v->parent_inset;
        exr_status dstatus = decorate(f, v->node, s, v->outer_x, v->first_y, v->outer_width,
                                      end - v->first_y,
                                      s->display == EXR_CSS_CELL ? EXR_BOX_CELL : EXR_BOX_BLOCK);
        if (dstatus != EXR_OK)
          return failure(p, dstatus, dstatus == EXR_MEMORY ? "Page fragment allocation failed" :
                                                             "Border fragment exceeds the work budget");
      }
      if(p->local==3 && v->node==p->local_root)
        v->block_consumed+=p->config.page.height-p->config.page.margin-v->parent_inset-v->first_y-v->pb;
      v->first_y = p->config.page.margin;
    }
  else
    l->pages[0].end = p->local ? exr_doc_node(p->f.doc,p->local_root).end : p->f.doc->size;
  /* A block decoration belongs to this fragment's source range, so the public
     arrays can be rebuilt through the same positioned-layout validation. */
  for (i = 0; i < l->box_count; i++) {
    exr_box *box = &l->boxes[i];
    if (box->start < l->pages[0].start) box->start = l->pages[0].start;
    if (box->start > l->pages[0].end) box->start = l->pages[0].end;
    if (box->end < box->start) box->end = box->start;
    if (box->end > l->pages[0].end) box->end = l->pages[0].end;
  }
  if (l->box_count)
    qsort(l->boxes, l->box_count, sizeof(*l->boxes), box_order);
  l->pages[0].box_count = l->box_count;
  /* Pages retain immutable image pixels without copying a full bitmap per page. */
  for (i = 0; i < p->assets->image_count; i++) {
    const exr_cached_image *source = &p->assets->images[i];
    exr_cached_image *copy;
    size_t size;
    for (j = 0; j < l->box_count; j++)
      if (l->boxes[j].kind == EXR_BOX_IMAGE && !l->boxes[j].flags &&
          l->boxes[j].resource == source->resource)
        break;
    if (j == l->box_count)
      continue;
    size = (size_t)source->bitmap.stride * source->bitmap.height;
    if (!exr_grow((void **)&l->images, &l->image_cap, l->image_count + 1, sizeof(*l->images)))
      return failure(p, EXR_MEMORY, "Page image allocation failed");
    copy = &l->images[l->image_count];
    if (*source->refs == SIZE_MAX)
      return failure(p, EXR_LIMIT, "Image reference limit exceeded");
    *copy = *source;
    ++*copy->refs;
    l->image_count++;
    l->image_bytes += size;
  }
  l->flow_inline = f->used_inline;
  l->flow_block = f->y;
  if(partial && p->local==3) l->flow_block=fmaxf(l->flow_block,p->config.page.height);
  /* Partial block backgrounds can fill the unused tail of a fragment. Their
     extent must travel with the fragment when an enclosing axis is different. */
  for (i = 0; i < l->box_count; i++) {
    const exr_box *box = &l->boxes[i];
    float end = f->writing_mode == EXR_WRITING_HORIZONTAL_TB ? box->y + box->height :
                f->writing_mode == EXR_WRITING_VERTICAL_RL ? f->origin_x - box->x : box->x + box->width;
    l->flow_block = fmaxf(l->flow_block, end);
  }
  l->writing_mode = f->writing_mode;
  l->options = p->physical_page;
  return EXR_OK;
}
/* Anonymous document/chapter wrappers follow their single visible block.
   An explicit outer declaration fixes the viewport, leaving inner changes local. */
static int substantive(const exr_pager *p, size_t node) {
  const exr_node *n = (const exr_node[]){exr_doc_node(p->f.doc,node)};
  size_t at;
  if ((*exr_doc_style(p->f.doc,p->styles,node)).display == EXR_CSS_NONE || n->start == SIZE_MAX) return 0;
  if(p->f.doc->view) return n->kind==EXR_NODE_IMAGE || n->end>n->start;
  if (n->kind != EXR_NODE_TEXT) return 1;
  for (at = n->start; at < n->end; at++) {
    unsigned char c = exr_doc_byte(p->f.doc,at);
    if (c != ' ' && c != '\t' && c != '\r' && c != '\n' && c != '\f') return 1;
  }
  return 0;
}
static exr_status writing_mode(exr_pager *p, exr_error *e) {
  size_t chapter, at, bytes = (p->style_count + CHAR_BIT - 1)/CHAR_BIT;
  unsigned char *visible = calloc(bytes ? bytes : 1, 1);
  int found = 0;
  if (!visible) return exr_fail(e, EXR_MEMORY, "Writing-mode visibility allocation failed");
  /* Parents precede children in the document model. One temporary bit per node
     identifies visible content without repeatedly walking every subtree. */
  for (at = p->style_count; at; at--) {
    size_t node = at-1, parent = exr_doc_node(p->f.doc,node).parent;
    const exr_node *n = (const exr_node[]){exr_doc_node(p->f.doc,node)};
    if (!(node & 255) && exr_control_cancel(&p->config.control, e) != EXR_OK) { free(visible); return EXR_CANCELLED; }
    if ((n->kind == EXR_NODE_TEXT || n->kind == EXR_NODE_IMAGE) && substantive(p,node))
      visible[node/CHAR_BIT] |= (unsigned char)(1u << (node%CHAR_BIT));
    if (parent != SIZE_MAX && (visible[node/CHAR_BIT] & (1u << (node%CHAR_BIT))))
      visible[parent/CHAR_BIT] |= (unsigned char)(1u << (parent%CHAR_BIT));
  }
  for (chapter = 0; chapter < p->f.doc->chapter_count; chapter++) {
    size_t chain[258], count = 0, node = p->f.doc->chapters[chapter].root, i;
    exr_writing_mode mode;
    if (!p->f.doc->chapters[chapter].in_spine || !p->f.doc->chapters[chapter].linear ||
        !(visible[node/CHAR_BIT] & (1u << (node%CHAR_BIT)))) continue;
    for (;;) {
      size_t child, single = SIZE_MAX;
      if (count == sizeof(chain)/sizeof(*chain)) {
        free(visible); return exr_fail(e, EXR_LIMIT, "Writing-mode viewport depth exceeded");
      }
      chain[count++] = node;
      if ((*exr_doc_style(p->f.doc,p->styles,node)).writing_declared) break;
      for (child = exr_doc_node(p->f.doc,node).first_child; child != SIZE_MAX;
           child = exr_doc_node(p->f.doc,child).next_sibling) {
        if (!(visible[child/CHAR_BIT] & (1u << (child%CHAR_BIT)))) continue;
        if (single != SIZE_MAX) { single = SIZE_MAX; break; }
        single = child;
      }
      if (single == SIZE_MAX || (*exr_doc_style(p->f.doc,p->styles,single)).display == EXR_CSS_INLINE ||
          exr_doc_node(p->f.doc,single).kind == EXR_NODE_IMAGE) break;
      node = single;
      if (exr_control_cancel(&p->config.control, e) != EXR_OK) { free(visible); return EXR_CANCELLED; }
    }
    mode = (*exr_doc_style(p->f.doc,p->styles,node)).writing_mode;
    for (i = 0; i < count; i++) {
      if(p->f.doc->view) {
        exr_status status=p->f.doc->view->writing(p->f.doc->view->context,chain[i],mode,e);
        if(status!=EXR_OK) { free(visible);return status; }
      } else p->styles[chain[i]].writing_mode = mode;
    }
    if (!found) { p->writing_mode = mode; found = 1; }
  }
  free(visible);
  if (p->writing_mode != EXR_WRITING_HORIZONTAL_TB) {
    float swap = p->config.page.width;
    p->config.page.width = p->config.page.height; p->config.page.height = swap;
  }
  p->f.writing_mode = p->writing_mode;
  p->f.origin_x = p->writing_mode == EXR_WRITING_VERTICAL_RL ? p->physical_page.width : 0;
  return EXR_OK;
}
/* A part document whose single reading chapter is EPUB pre-paginated gets one
   native viewport: content <meta name="viewport">, package rendition:viewport,
   first image intrinsic size, then the requested page. */
static int fixed_chapter(const exr_document *doc,size_t *chapter) {
  size_t i,found=SIZE_MAX;
  if(!doc->renditions || doc->view) return 0;
  for(i=0;i<doc->chapter_count;i++) if(doc->chapters[i].in_spine && doc->chapters[i].linear) {
    if(found!=SIZE_MAX) return 0;
    found=i;
  }
  if(found==SIZE_MAX || found>=doc->rendition_count || !doc->renditions[found].fixed) return 0;
  *chapter=found; return 1;
}
static void fixed_viewport(const exr_document *doc,size_t chapter,const exr_layout_options *target,
                           exr_fixed_viewport *out) {
  size_t i; float w=0,h=0;
  memset(out,0,sizeof(*out)); out->fixed=1;
  for(i=0;i<doc->node_count && !out->source;i++) {
    const exr_node *n=&doc->nodes[i]; const char *name,*content;
    if(n->chapter!=chapter || n->kind==EXR_NODE_TEXT || strcmp(exr_html_tag(doc,n),"meta")) continue;
    name=exr_node_attribute(n,"name"); content=exr_node_attribute(n,"content");
    if(name && content && !strcmp(name,"viewport") && exr_viewport_parse(content,&w,&h)) out->source=EXR_VIEWPORT_CONTENT;
  }
  if(!out->source && doc->renditions[chapter].viewport_width>0) {
    w=doc->renditions[chapter].viewport_width; h=doc->renditions[chapter].viewport_height; out->source=EXR_VIEWPORT_PACKAGE;
  }
  for(i=0;i<doc->node_count && !out->source;i++) {
    const exr_node *n=&doc->nodes[i]; const char *src; size_t resource=SIZE_MAX,target_node,size=0;
    void *data=NULL; uint32_t iw=0,ih=0; exr_error ignored={0};
    if(n->chapter!=chapter || n->kind!=EXR_NODE_IMAGE) continue;
    src=exr_image_uri(n);
    if(!src || exr_document_resolve(doc,chapter,src,&resource,&target_node,&ignored)!=EXR_OK || resource==SIZE_MAX) continue;
    if(exr_document_resource(doc,resource,&data,&size,&ignored)==EXR_OK &&
       exr_image_dimensions(data,size,&iw,&ih,&ignored)==EXR_OK && iw && ih) {
      w=(float)iw; h=(float)ih; out->source=EXR_VIEWPORT_IMAGE;
    }
    exr_free(data);
    break;
  }
  if(!out->source) { w=target->width; h=target->height; out->source=EXR_VIEWPORT_PAGE; }
  w=fminf(16384,fmaxf(32,w)); h=fminf(16384,fmaxf(32,h));
  out->width=w; out->height=h;
  out->scale=fminf(target->width/w,target->height/h);
  out->x=(target->width-w*out->scale)/2; out->y=(target->height-h*out->scale)/2;
}
/* Map a page laid out at the native viewport into the requested page. */
static void fixed_map(exr_layout *l,const exr_fixed_viewport *v,const exr_layout_options *target) {
  size_t i; float k=v->scale;
  for(i=0;i<l->glyph_count;i++) {
    exr_glyph *g=&l->glyphs[i]; int vertical=!!(g->flags&EXR_GLYPH_VERTICAL);
    g->x=g->x*k+v->x; g->baseline=g->baseline*k+v->y; g->advance*=k; g->size*=k; g->line_height*=k;
    g->offset_x*=k; g->offset_y*=k;
    g->clip_left=g->clip_left*k+(vertical ? v->y : v->x); g->clip_right=g->clip_right*k+(vertical ? v->y : v->x);
  }
  for(i=0;i<l->line_count;i++) {
    exr_line *n=&l->lines[i]; n->x=n->x*k+v->x; n->y=n->y*k+v->y; n->width*=k; n->height*=k;
  }
  for(i=0;i<l->box_count;i++) {
    exr_box *b=&l->boxes[i]; b->x=b->x*k+v->x; b->y=b->y*k+v->y; b->width*=k; b->height*=k; b->border_width*=k;
  }
  l->flow_inline*=k; l->flow_block*=k; l->first_baseline=l->first_baseline*k+v->y;
  l->options=*target; l->fixed=*v;
}
exr_status exr_pager_create(const exr_document *doc, exr_font *font,
                             const exr_layout_config *config, exr_pager **out, exr_error *e) {
  size_t fixed_part = SIZE_MAX;
  exr_layout_config defaults = exr_layout_config_defaults();
  exr_pager *p;
  exr_status status;
  size_t size = 0;
  exr_font_rule *font_rules = NULL;
  size_t font_count = 0;
  if (!out)
    return exr_fail(e, EXR_ARGUMENT, "Missing pager output");
  *out = NULL;
  if (!doc || !font)
    return exr_fail(e, EXR_ARGUMENT, "Missing pager document or font");
  if (!config)
    config = &defaults;
  status = exr_layout_validate(config, e);
  if (status != EXR_OK)
    return status;
  p = calloc(1, sizeof(*p));
  if (!p)
    return exr_fail(e, EXR_MEMORY, "Pager allocation failed");
  p->config = *config;
  p->f.floats=&p->floats;
  p->physical_page = config->page;
  p->f.doc = doc;
  p->style_count = doc->node_count;
  p->config.user_css = NULL;
  if (fixed_chapter(doc, &fixed_part)) {
    /* Publisher geometry is authoritative: CSS px at the native viewport, CSS
       initial font metrics, document CSS on, reader overrides off. */
    p->fixed_target = config->page;
    fixed_viewport(doc, fixed_part, &config->page, &p->fixed);
    p->config.page = (exr_layout_options){p->fixed.width, p->fixed.height, 0, 16, 1.2f, 0};
    p->config.document_css = 1;
    p->physical_page = p->config.page;
    p->f.fixed_layout = 1;
  }
  if (config->user_css && !p->fixed.fixed) {
    while (size <= 1024*1024 && config->user_css[size])
      size++;
    if (size > 1024*1024) {
      exr_pager_free(p);
      return exr_fail(e, EXR_LIMIT, "Pager CSS exceeds 1 MiB");
    }
    p->config.user_css = exr_copy(config->user_css, size);
    if (!p->config.user_css) {
      exr_pager_free(p);
      return exr_fail(e, EXR_MEMORY, "Pager CSS allocation failed");
    }
  }
  if(doc->view) { status=EXR_OK;font_rules=(exr_font_rule *)doc->view->font_rules;font_count=doc->view->font_count; }
  else status = exr_compute_styles(doc, &p->config, &p->styles, &font_rules, &font_count, e);
  if (status != EXR_OK) {
    exr_pager_free(p);
    return status;
  }
  status = writing_mode(p, e);
  if (status != EXR_OK) { if(!doc->view) free(font_rules); exr_pager_free(p); return status; }
  p->assets = calloc(1, sizeof(*p->assets));
  if (!p->assets) {
    if(!doc->view) free(font_rules);
    exr_pager_free(p);
    return exr_fail(e, EXR_MEMORY, "Pager asset allocation failed");
  }
  p->assets->options = p->config.page;
  status = exr_book_fonts(doc, font, p->styles, font_rules, font_count, &p->config.control,
                           &p->assets->font, e);
  if(!doc->view) free(font_rules);
  if (status != EXR_OK) { exr_pager_free(p); return status; }
  p->f.assets = p->assets;
  p->f.doc = doc;
  p->f.font = p->assets->font;
  p->f.config = &p->config;
  p->f.styles = p->styles;
  p->f.bidi = &p->bidi;p->f.plan_cursor=p;p->f.plan_resolve=resolve_plan;
  p->f.paragraph = exr_doc_style(p->f.doc,p->styles,0);
  p->f.paginate = p->f.page_limit = 1;
  p->f.x = p->f.y = p->config.page.margin;
  p->f.width = p->config.page.width - 2 * p->config.page.margin;
  p->cache_capacity = 1;
  p->checkpoint_capacity = 4;
  p->checkpoint_budget = 2*1024*1024;
  p->interval = 16;
  *out = p;
  return exr_fail(e, EXR_OK, "");
}
static exr_status next_page(exr_pager *p, exr_layout **out, exr_error *e) {
  exr_layout *l;
  exr_status status;
  size_t i;
  if (!out)
    return exr_fail(e, EXR_ARGUMENT, "Missing page output");
  *out = NULL;
  if (!p || p->busy || p->failed)
    return exr_fail(e, EXR_ARGUMENT, "Invalid, failed or reentrant pager");
  if (p->finished)
    return exr_fail(e, EXR_OK, "");
  /* Only a top-level page boundary can declare an image unused: unfinished
     pages have boxes but do not acquire their image references until seal(). */
  if (!p->local && !p->borrowed)
    for (i = 0; i < p->assets->image_count; i++)
      p->assets->images[i].evictable = *p->assets->images[i].refs == 1;
  /* Bounded readers budget one public page operation. Local speculative,
     float and table cursors share that budget and never reset it. */
  if(p->owned_chapter || p->owned_view) p->assets->work_glyphs=p->assets->shape_work=0;
  l = calloc(1, sizeof(*l));
  if (!l)
    return exr_fail(e, EXR_MEMORY, "Page allocation failed");
  l->options = p->config.page;
  l->font = p->assets->font;
  exr_font_ref(l->font);
  if (e)
    memset(e, 0, sizeof(*e));
  p->f.layout = l;
  p->f.error = e;
  p->f.y = p->config.page.margin;
  p->floats.count=0;
  exr_inline_rescan(&p->line);
  p->f.used_inline = 0;
  for (i = 0; i < p->depth; i++)
    if (p->frames[i].entered && p->frames[i].sized_inline)
      p->f.used_inline = fmaxf(p->f.used_inline, p->frames[i].min_inline);
  p->busy = 1;
  status = resume_floats(p);
  if(status==EXR_OK) status = advance(p);
  if(p->f.doc->view) {
    exr_status view_status=p->f.doc->view->status(p->f.doc->view->context,e);
    if(view_status!=EXR_OK) status=view_status;
  }
  if (status == EXR_OK && !l->page_count && !p->emitted && !p->local)
    status = failure(p, EXR_FORMAT, "No layout content");
  if((status==EXR_OK || status==EXR_PAUSE) && float_cursors(p)>EXR_MAX_FLOATS)
    status=failure(p,EXR_LIMIT,"More than 128 floating cursors in a pager tree");
  if ((status == EXR_OK || status == EXR_PAUSE) && l->page_count)
    status = seal(p, status == EXR_PAUSE);
  p->busy = 0;
  p->f.layout = NULL;
  p->f.error = NULL;
  if((status==EXR_BIDI_RESOLVED || status==EXR_BIDI_CUT) && (p->f.auto_probe || p->f.plan_probe)) { exr_layout_free(l);return status; }
  if (status != EXR_OK) {
    p->failed = 1;
    exr_layout_free(l);
    if (!e || !e->message[0])
      exr_fail(e, status, "Page layout failed");
    return status;
  }
  if (l->page_count && p->fixed.fixed && !p->local) {
    /* A pre-paginated part is exactly one page; overflow stays on it. */
    fixed_map(l, &p->fixed, &p->fixed_target);
    p->finished = 1; p->position = p->f.doc->size;
  }
  if (l->page_count) {
    p->emitted++;
    if (p->generated_pages < SIZE_MAX) p->generated_pages++;
    save_checkpoint(p);
    *out = l;
  } else
    exr_layout_free(l);
  return exr_fail(e, EXR_OK, "");
}
exr_status exr_flow_unit(flow *parent, size_t node, float width,
                          exr_layout **out, float *height) {
  exr_pager *p = NULL;
  exr_status status;
  *out = NULL; *height = 0;
  status = context_create(parent, node, width, exr_flow_room(parent),
                            parent->writing_mode, 2, &p);
  if (status != EXR_OK) return status;
  status = next_page(p, out, parent->error);
  if (status == EXR_OK) {
    *height = p->f.y;
    if (!*out) {
      *out = calloc(1, sizeof(**out));
      if (!*out) status = exr_fail(parent->error, EXR_MEMORY, "Empty flow unit allocation failed");
      else (*out)->writing_mode = parent->writing_mode;
    }
  }
  exr_pager_free(p); return status;
}
exr_status exr_flow_intrinsic(flow *parent,size_t node,float width,int mode,float *out) {
  flow measure=*parent; exr_pager *p=NULL; exr_layout *layout=NULL; exr_status status;
  *out=0; measure.intrinsic=mode; measure.intrinsic_extent=0;
  status=context_create(&measure,node,width,exr_flow_room(parent),parent->writing_mode,2,&p);
  if(status==EXR_OK) status=next_page(p,&layout,parent->error);
  if(status==EXR_OK) {
    if(!isfinite(p->f.intrinsic_extent) || p->f.intrinsic_extent>1e9) status=exr_fail(parent->error,EXR_LIMIT,"Intrinsic table width exceeds coordinate budget");
    else *out=(float)p->f.intrinsic_extent;
  }
  exr_layout_free(layout); exr_pager_free(p); return status;
}
exr_status exr_pager_next(exr_pager *p, exr_layout **out, exr_error *e) {
  exr_status status;
  if (!out)
    return exr_fail(e, EXR_ARGUMENT, "Missing page output");
  *out = NULL;
  if (!p || p->busy || p->mode == 2 || p->edit_state)
    return exr_fail(e, EXR_ARGUMENT, "Invalid, reentrant or cached-mode pager");
  p->mode = 1;
  status = next_page(p, out, e);
  if (status == EXR_OK && *out) { p->cache_requests++; p->cache_misses++; }
  return status;
}

static void reset_cursor(exr_pager *p) {
  const exr_document *doc = p->f.doc;
  exr_font *font = p->f.font;
  size_t i;
  for (i = 0; i < p->depth; i++)
    clear_frame(&p->frames[i]);
  streams_free(p->streams,p->stream_count); p->streams=NULL; p->stream_count=p->stream_capacity=0;
  memset(p->frames, 0, sizeof(p->frames));
  exr_inline_buffer_clear(&p->line);
  exr_inline_clear(&p->bidi);
  memset(&p->f, 0, sizeof(p->f));
  memset(&p->floats,0,sizeof(p->floats)); p->f.floats=&p->floats;
  p->f.writing_mode = p->writing_mode;
  p->f.fixed_layout = p->fixed.fixed;
  p->f.origin_x = p->writing_mode == EXR_WRITING_VERTICAL_RL ? p->physical_page.width : 0;
  p->f.doc = doc;
  p->f.font = font;
  p->f.hyphenator = p->hyphenator;
  p->f.assets = p->assets;
  p->f.config = &p->config;
  p->f.styles = p->styles;
  p->f.bidi = &p->bidi;p->f.plan_cursor=p;p->f.plan_resolve=resolve_plan;
  p->f.paragraph = exr_doc_style(p->f.doc,p->styles,0);
  p->f.paginate = p->f.page_limit = 1;
  p->f.x = p->f.y = p->config.page.margin;
  p->f.width = p->config.page.width - 2 * p->config.page.margin;
  p->assets->work_glyphs = p->assets->shape_work = 0;
  p->depth = p->chapter = p->position = p->emitted = 0;
  p->finished = p->failed = 0;
  p->resume_bidi = 0;p->auto_stable_end=0;
}
static void evict_page(exr_pager *p) {
  cached_page *entry = &p->cache[--p->cache_count];
  p->cache_bytes -= entry->bytes;
  exr_layout_free(entry->layout);
}
exr_status exr_pager_set_cache(exr_pager *p, size_t capacity, size_t bytes, exr_error *e) {
  if (!p || p->busy || p->mode == 1 || !capacity || capacity > 64)
    return exr_fail(e, EXR_ARGUMENT, "Invalid, reentrant or sequential-mode pager cache");
  p->mode = 2;
  p->cache_capacity = capacity;
  p->cache_budget = bytes;
  while (p->cache_count > capacity || (bytes && p->cache_bytes > bytes))
    evict_page(p);
  return exr_fail(e, EXR_OK, "");
}
exr_status exr_pager_get(exr_pager *p, size_t index, const exr_layout **out, exr_error *e) {
  cached_page entry = {0};
  exr_layout *page = NULL;
  exr_status status;
  size_t i;
  if (!out)
    return exr_fail(e, EXR_ARGUMENT, "Missing cached page output");
  *out = NULL;
  if (!p || p->busy || p->mode == 1)
    return exr_fail(e, EXR_ARGUMENT, "Invalid, reentrant or sequential-mode pager");
  p->mode = 2;
  p->cache_requests++;
  for (i = 0; i < p->cache_count; i++)
    if (p->cache[i].index == index) {
      p->cache_hits++;
      entry = p->cache[i];
      memmove(p->cache + 1, p->cache, i * sizeof(*p->cache));
      p->cache[0] = entry;
      *out = entry.layout;
      return exr_fail(e, EXR_OK, "");
    }
  p->cache_misses++;
  if(p->edit_page) {
    p->busy=1;
    status=p->edit_page(p->edit_state,index,&page,e);
    p->busy=0;
    if(status!=EXR_OK) return status;
    p->generated_pages++;
  } else {
    checkpoint *best = NULL;
    for (i = 0; i < p->checkpoint_count; i++) {
      checkpoint *c = p->checkpoints[i];
      if (c->emitted <= index && (!best || c->emitted > best->emitted)) best = c;
    }
    if (best && (p->failed || index < p->emitted || best->emitted > p->emitted)) {
      status = restore_checkpoint(p, best, e);
      if (status != EXR_OK) return status;
    } else if (p->failed || index < p->emitted) reset_cursor(p);
  }
  while (!p->edit_page && p->emitted <= index) {
    status = next_page(p, &page, e);
    if (status != EXR_OK) {
      p->failed = 1;
      return status;
    }
    if (!page)
      return exr_fail(e, EXR_ARGUMENT, "Page index is outside the document");
    if (p->emitted - 1 == index)
      break;
    exr_layout_free(page);
    page = NULL;
  }
  entry.bytes = exr_layout_memory_size(page);
  if (entry.bytes == SIZE_MAX || (p->cache_budget && entry.bytes > p->cache_budget)) {
    exr_layout_free(page);
    p->failed = 1;
    return exr_fail(e, EXR_LIMIT, "Page exceeds the pager cache byte budget");
  }
  while (p->cache_count &&
         (p->cache_count == p->cache_capacity || entry.bytes > SIZE_MAX - p->cache_bytes ||
          (p->cache_budget && entry.bytes > p->cache_budget - p->cache_bytes)))
    evict_page(p);
  memmove(p->cache + 1, p->cache, p->cache_count * sizeof(*p->cache));
  entry.index = index;
  entry.layout = page;
  p->cache[0] = entry;
  p->cache_count++;
  p->cache_bytes += entry.bytes;
  *out = page;
  return exr_fail(e, EXR_OK, "");
}
size_t exr_pager_cached_count(const exr_pager *p) { return p ? p->cache_count : 0; }
size_t exr_pager_cached_bytes(const exr_pager *p) { return p ? p->cache_bytes : 0; }
exr_status exr_pager_cache_stats_get(const exr_pager *p, exr_pager_cache_stats *out, exr_error *e) {
  if (!p || !out || out->struct_size != sizeof(*out))
    return exr_fail(e, EXR_ARGUMENT, "Invalid pager cache statistics output");
  *out = (exr_pager_cache_stats){sizeof(*out), p->cache_requests, p->cache_hits, p->cache_misses};
  return exr_fail(e, EXR_OK, "");
}
exr_pager_cache_stats exr_pager_cache_statistics(const exr_pager *p) {
  if (!p) return (exr_pager_cache_stats){sizeof(exr_pager_cache_stats), 0, 0, 0};
  return (exr_pager_cache_stats){sizeof(exr_pager_cache_stats), p->cache_requests, p->cache_hits, p->cache_misses};
}
exr_status exr_pager_set_checkpoints(exr_pager *p, size_t capacity, size_t budget,
                                      size_t interval, exr_error *e) {
  if (!p || p->busy || capacity > 64 || (capacity && (!budget || !interval)))
    return exr_fail(e, EXR_ARGUMENT, "Invalid or reentrant pagination checkpoint settings");
  p->checkpoint_capacity = capacity;
  p->checkpoint_budget = budget;
  p->interval = interval;
  while (p->checkpoint_count && (p->checkpoint_count > capacity ||
         p->checkpoint_bytes > budget)) evict_checkpoint(p);
  return exr_fail(e, EXR_OK, "");
}
exr_status exr_pager_set_control(exr_pager *p, const exr_control *control, exr_error *e) {
  if (!p || p->busy) return exr_fail(e, EXR_ARGUMENT, "Invalid or reentrant pager control");
  if (control) p->config.control = *control;
  else memset(&p->config.control, 0, sizeof(p->config.control));
  return exr_fail(e, EXR_OK, "");
}
exr_status exr_pager_set_hyphenator(exr_pager *p,exr_hyphenator *h,exr_error *e) {
  exr_status status;
  if(!p || p->busy || p->mode || p->local) return exr_fail(e,EXR_ARGUMENT,"Set hyphenation before requesting pages");
  if(h==p->hyphenator) return exr_fail(e,EXR_OK,"");
  if(h) { status=exr_hyphenator_ref(h,e); if(status!=EXR_OK) return status; }
  exr_hyphenator_free(p->hyphenator); p->hyphenator=h; p->f.hyphenator=h;
  return exr_fail(e,EXR_OK,"");
}
exr_pager_stats exr_pager_statistics(const exr_pager *p) {
  exr_pager_stats out = {0};
  if (p) out = (exr_pager_stats){p->generated_pages, p->checkpoint_count,
                                 p->checkpoint_bytes, p->restored_checkpoints};
  return out;
}
size_t exr_pager_position(const exr_pager *p) { return p ? p->position : 0; }
size_t exr_pager_continuation_bytes(const exr_pager *p) { return context_memory_size(p); }
void exr_pager_adopt_view(exr_pager *p,void *context,void (*release)(void *)) {
  p->owned_view=context;p->view_release=release;
}
void exr_pager_adopt_chapter(exr_pager *p,void *chapter,void (*release)(void *),
                            exr_chapter_stats (*statistics)(const void *)) {
  p->owned_chapter=chapter;p->chapter_release=release;p->chapter_statistics=statistics;
}
exr_chapter_stats exr_pager_chapter_statistics(const exr_pager *p) {
  exr_chapter_stats stats={0};
  if(p && p->owned_chapter) {
    stats=p->chapter_statistics(p->owned_chapter);
    if(stats.parse_workspace_bytes>stats.peak_parse_workspace_bytes)
      stats.peak_parse_workspace_bytes=stats.parse_workspace_bytes;
    stats.page_cache_bytes=p->cache_bytes;stats.checkpoint_bytes=p->checkpoint_bytes;
  }
  return stats;
}
static exr_status query_begin(exr_pager *p,const exr_control *control,exr_error *e) {
  exr_status status;
  if(!p || !p->owned_chapter || p->busy || p->failed)
    return exr_fail(e,EXR_ARGUMENT,"Invalid, failed or reentrant chapter pager query");
  p->busy=1;
  status=p->f.doc->view->prepare(p->f.doc->view->context,0,control ? control : &p->config.control,e);
  if(status!=EXR_OK) p->busy=0;
  return status;
}
static exr_status query_end(exr_pager *p,exr_status status,exr_error *e) {
  exr_status accessed=p->f.doc->view->status(p->f.doc->view->context,e);
  p->busy=0;
  return accessed==EXR_OK ? status : accessed;
}
exr_status exr_pager_cfi_create(exr_pager *p,const exr_cfi_point *point,size_t scalars,
  const exr_control *control,char **cfi,exr_error *e) {
  exr_status status;
  if(!cfi) return exr_fail(e,EXR_ARGUMENT,"Missing CFI output");
  *cfi=NULL;
  status=query_begin(p,control,e);if(status!=EXR_OK) return status;
  status=exr_chapter_cfi_create(p->owned_chapter,point,scalars,control,cfi,e);
  status=query_end(p,status,e);
  if(status!=EXR_OK) { free(*cfi);*cfi=NULL; }
  return status;
}
exr_status exr_pager_cfi_resolve(exr_pager *p,const char *cfi,const exr_control *control,
  exr_cfi_point *point,exr_error *e) {
  exr_status status;
  if(!point) return exr_fail(e,EXR_ARGUMENT,"Missing CFI point output");
  *point=(exr_cfi_point){SIZE_MAX,SIZE_MAX,0};
  status=query_begin(p,control,e);if(status!=EXR_OK) return status;
  status=exr_chapter_cfi_resolve(p->owned_chapter,cfi,control,point,e);
  status=query_end(p,status,e);
  if(status!=EXR_OK) *point=(exr_cfi_point){SIZE_MAX,SIZE_MAX,0};
  return status;
}
exr_status exr_pager_anchor_create(exr_pager *p,size_t start,size_t end,
  const exr_control *control,exr_anchor *anchor,exr_error *e) {
  exr_status status;
  if(!anchor) return exr_fail(e,EXR_ARGUMENT,"Missing anchor output");
  memset(anchor,0,sizeof(*anchor));
  status=query_begin(p,control,e);if(status!=EXR_OK) return status;
  status=exr_anchor_create(p->f.doc,start,end,anchor,e);
  status=query_end(p,status,e);
  if(status!=EXR_OK) exr_anchor_free(anchor);
  return status;
}
exr_status exr_pager_anchor_resolve(exr_pager *p,const exr_anchor *anchor,
  const exr_control *control,exr_anchor_match *match,exr_error *e) {
  exr_status status;
  if(!match) return exr_fail(e,EXR_ARGUMENT,"Missing anchor match output");
  *match=(exr_anchor_match){EXR_ANCHOR_MISSING,SIZE_MAX,SIZE_MAX};
  status=query_begin(p,control,e);if(status!=EXR_OK) return status;
  status=exr_anchor_resolve_ex(p->f.doc,anchor,control,match,e);
  status=query_end(p,status,e);
  if(status!=EXR_OK) *match=(exr_anchor_match){EXR_ANCHOR_MISSING,SIZE_MAX,SIZE_MAX};
  return status;
}
exr_status exr_pager_read_text(exr_pager *p,size_t start,size_t end,exr_text_sink_fn sink,
  void *context,const exr_control *control,exr_error *e) {
  exr_status status;
  size_t at=start;
  status=query_begin(p,control,e);if(status!=EXR_OK) return status;
  if(!sink || start>end || end>p->f.doc->size ||
     (start<p->f.doc->size && (exr_doc_byte(p->f.doc,start)&0xc0)==0x80) ||
     (end<p->f.doc->size && (exr_doc_byte(p->f.doc,end)&0xc0)==0x80))
    status=exr_fail(e,EXR_ARGUMENT,"Text selection must use chapter UTF-8 boundaries");
  while(status==EXR_OK && at<end) {
    size_t available,size;const char *text;
    status=exr_control_poll(control,EXR_STAGE_READ,at-start,end-start,e);
    if(status!=EXR_OK) break;
    text=exr_doc_span(p->f.doc,at,&available);
    status=p->f.doc->view->status(p->f.doc->view->context,e);
    if(status!=EXR_OK) break;
    if(!text || !available) { status=exr_fail(e,EXR_FORMAT,"Missing chapter text span");break; }
    size=end-at<available ? end-at : available;
    if(size>32768) size=32768;
    if(size<available) while(size && ((unsigned char)text[size]&0xc0)==0x80) size--;
    if(!size) { status=exr_fail(e,EXR_ENCODING,"Incomplete chapter UTF-8 span");break; }
    status=sink(context,text,size,e);at+=size;
  }
  if(status==EXR_OK) status=exr_control_cancel(control,e);
  return query_end(p,status,e);
}
void exr_pager_free(exr_pager *p) {
  size_t i;
  if (!p)
    return;
  for (i = 0; i < p->depth; i++)
    clear_frame(&p->frames[i]);
  streams_free(p->streams,p->stream_count);
  while (p->cache_count)
    evict_page(p);
  while (p->checkpoint_count) evict_checkpoint(p);
  exr_inline_buffer_clear(&p->line);
  exr_inline_clear(&p->bidi);
  if (!p->local && !p->borrowed) {
    exr_layout_free(p->assets);
    exr_styles_free(p->styles, p->style_count);
    exr_hyphenator_free(p->hyphenator);
  }
  free((void *)p->config.user_css);
  if(p->chapter_release) p->chapter_release(p->owned_chapter);
  if(p->view_release) p->view_release(p->owned_view);
  if(p->edit_free) p->edit_free(p->edit_state);
  free(p);
}
static exr_status append_page(exr_layout *all, exr_layout *page, exr_error *e) {
  size_t i, j, ng = all->glyph_count, nl = all->line_count, nb = all->box_count;
  size_t np = all->page_count;
  if (page->glyph_count > EXR_MAX_ITEMS - ng || page->line_count > EXR_MAX_ITEMS - nl ||
      page->box_count > EXR_MAX_ITEMS - nb || np >= EXR_MAX_ITEMS)
    return exr_fail(e, EXR_LIMIT, "Whole-document layout exceeds item limits");
  if (!exr_grow((void **)&all->glyphs, &all->glyph_cap, ng + page->glyph_count, sizeof(*all->glyphs)) ||
      !exr_grow((void **)&all->lines, &all->line_cap, nl + page->line_count, sizeof(*all->lines)) ||
      !exr_grow((void **)&all->boxes, &all->box_cap, nb + page->box_count, sizeof(*all->boxes)) ||
      !exr_grow((void **)&all->blocks, &all->block_cap, all->block_count+page->block_count, sizeof(*all->blocks)) ||
      !exr_grow((void **)&all->pages, &all->page_cap, np + 1, sizeof(*all->pages)))
    return exr_fail(e, EXR_MEMORY, "Whole-document layout allocation failed");
  for (i = 0; i < page->glyph_count; i++) {
    exr_glyph g = page->glyphs[i];
    g.page = np;
    all->glyphs[all->glyph_count++] = g;
  }
  for (i = 0; i < page->line_count; i++) {
    exr_line line = page->lines[i];
    line.page = np;
    line.glyph_start += ng;
    all->lines[all->line_count++] = line;
  }
  for (i = 0; i < page->box_count; i++) {
    exr_box b = page->boxes[i];
    b.page = np;
    all->boxes[all->box_count++] = b;
  }
  for(i=0;i<page->block_count;i++) {
    exr_layout_block b=page->blocks[i];b.page=np;b.line_start+=nl;
    all->blocks[all->block_count++]=b;
  }
  all->pages[np] = page->pages[0];
  if(np && all->pages[np].start<all->pages[np-1].end) all->source_overlaps=1;
  all->pages[np].line_start = nl;
  all->pages[np].box_start = nb;
  all->page_count++;
  for (i = 0; i < page->image_count; i++) {
    for (j = 0; j < all->image_count; j++)
      if (all->images[j].resource == page->images[i].resource)
        break;
    if (j < all->image_count)
      continue;
    if (!exr_grow((void **)&all->images, &all->image_cap, all->image_count + 1, sizeof(*all->images)))
      return exr_fail(e, EXR_MEMORY, "Image directory allocation failed");
    all->images[all->image_count++] = page->images[i];
    all->image_bytes += (size_t)page->images[i].bitmap.stride * page->images[i].bitmap.height;
    memset(&page->images[i].bitmap, 0, sizeof(page->images[i].bitmap));
    page->images[i].refs = NULL;
  }
  return EXR_OK;
}
exr_status exr_layout_create_hyphenated(const exr_document *doc, exr_font *font,
                            const exr_layout_config *config,exr_hyphenator *hyphenator,exr_layout **out, exr_error *e) {
  exr_pager *pager = NULL;
  exr_layout *all, *page = NULL;
  exr_status status;
  if (!out)
    return exr_fail(e, EXR_ARGUMENT, "Missing layout output");
  *out = NULL;
  status = exr_pager_create(doc, font, config, &pager, e);
  if (status != EXR_OK)
    return status;
  if(hyphenator) {
    status=exr_pager_set_hyphenator(pager,hyphenator,e);
    if(status!=EXR_OK) { exr_pager_free(pager); return status; }
  }
  all = calloc(1, sizeof(*all));
  if (!all) {
    exr_pager_free(pager);
    return exr_fail(e, EXR_MEMORY, "Whole-document layout allocation failed");
  }
  all->options = pager->physical_page;
  all->writing_mode = pager->writing_mode;
  all->font = pager->assets->font;
  exr_font_ref(all->font);
  while ((status = exr_pager_next(pager, &page, e)) == EXR_OK && page) {
    status = append_page(all, page, e);
    exr_layout_free(page);
    page = NULL;
    if (status != EXR_OK)
      break;
  }
  if (status == EXR_OK) {
    all->styles = pager->styles;
    all->style_count = doc->node_count;
    all->work_glyphs = pager->assets->work_glyphs;
    pager->styles = NULL;
    *out = all;
  } else
    exr_layout_free(all);
  exr_pager_free(pager);
  return status;
}
exr_status exr_flow_create(const exr_document *doc,exr_font *font,const exr_layout_config *config,exr_layout **out,exr_error *e) {
  return exr_layout_create_hyphenated(doc,font,config,NULL,out,e);
}

/* Editing pages share precisely the normal bounded page cache. The callback
   supplies native-shaped page payloads; snapshots/tokens have no glyph cache. */
exr_status exr_pager_edit_create(exr_font *font,const exr_layout_config *config,void *state,
  exr_edit_page_fn page,void (*release)(void *),exr_pager **out,exr_error *e) {
  exr_pager *p;
  exr_status status=exr_layout_validate(config,e);
  if(status!=EXR_OK) return status;
  p=calloc(1,sizeof(*p));
  if(!p) return exr_fail(e,EXR_MEMORY,"Editing pager allocation failed");
  p->config=*config;p->config.user_css=NULL;p->physical_page=config->page;
  p->cache_capacity=1;p->mode=2;
  p->edit_state=state;p->edit_page=page;p->edit_free=release;
  p->assets=calloc(1,sizeof(*p->assets));
  if(!p->assets) { free(p);return exr_fail(e,EXR_MEMORY,"Editing assets allocation failed"); }
  p->assets->font=font;exr_font_ref(font);
  *out=p;return EXR_OK;
}
void *exr_pager_edit_state(const exr_pager *p) { return p && !p->busy ? p->edit_state : NULL; }
void exr_pager_edit_busy(exr_pager *p,int busy) { p->busy=busy; }
const exr_layout_config *exr_pager_edit_config(const exr_pager *p) { return &p->config; }
static size_t rebase_offset(size_t value,size_t old_base,size_t new_base) {
  return value==SIZE_MAX ? value : new_base+(value-old_base);
}
size_t exr_pager_edit_commit(exr_pager *p,size_t first,size_t old_end,size_t new_end,
  size_t old_base,size_t new_base,size_t generated) {
  size_t i=0,removed=0,j;
  while(i<p->cache_count) {
    cached_page *c=&p->cache[i];exr_layout *l=c->layout;
    if(c->index>=first && c->index<old_end) {
      p->cache_bytes-=c->bytes;exr_layout_free(l);
      memmove(c,c+1,(--p->cache_count-i)*sizeof(*c));removed++;continue;
    }
    if(c->index>=old_end) {
      c->index=new_end+(c->index-old_end);
      for(j=0;j<l->glyph_count;j++) {
        exr_glyph *g=&l->glyphs[j];
        g->start=rebase_offset(g->start,old_base,new_base);g->end=rebase_offset(g->end,old_base,new_base);
        g->cluster_start=rebase_offset(g->cluster_start,old_base,new_base);
        g->cluster_end=rebase_offset(g->cluster_end,old_base,new_base);
      }
      for(j=0;j<l->line_count;j++) {
        l->lines[j].start=rebase_offset(l->lines[j].start,old_base,new_base);
        l->lines[j].end=rebase_offset(l->lines[j].end,old_base,new_base);
      }
      for(j=0;j<l->block_count;j++) {
        l->blocks[j].start=rebase_offset(l->blocks[j].start,old_base,new_base);
        l->blocks[j].end=rebase_offset(l->blocks[j].end,old_base,new_base);
      }
      l->pages[0].start=rebase_offset(l->pages[0].start,old_base,new_base);
      l->pages[0].end=rebase_offset(l->pages[0].end,old_base,new_base);
    }
    i++;
  }
  p->generated_pages+=generated;
  return removed;
}
exr_status exr_edit_shape(const exr_document *doc,exr_font *font,
  const exr_layout_config *config,exr_style *styles,exr_layout **out,exr_error *e) {
  flow parent={0};exr_layout viewport={0},assets={0};exr_float_state floats={0};
  float height=0;
  viewport.options=config->page;assets.font=font;
  parent.layout=&viewport;parent.assets=&assets;parent.doc=doc;parent.font=font;
  parent.config=config;parent.styles=styles;parent.paragraph=&styles[0];parent.error=e;
  parent.floats=&floats;parent.width=config->page.width-2*config->page.margin;
  return exr_flow_unit(&parent,2,parent.width,out,&height);
}
