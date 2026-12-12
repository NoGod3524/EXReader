/* SPDX-License-Identifier: MIT */
#include "document_internal.h"

/* Normalize the axes once. The rest of the algorithm always reads towards
   increasing inline (x) and block (y) coordinates. */
typedef struct {
  double left,right,y,height;
  size_t word,row;
} word_box;
typedef struct {
  double left,right,y;
  size_t begin,end,row,band,column;
} line_run;

static int compare_number(double a,double b) { return (a>b)-(a<b); }
static int compare_index(size_t a,size_t b) { return (a>b)-(a<b); }
static int by_height(const void *a,const void *b) {
  return compare_number(((const word_box *)a)->height,((const word_box *)b)->height);
}
static int by_position(const void *a,const void *b) {
  const word_box *x=a,*y=b;
  int c=compare_number(x->y,y->y);
  return c ? c : compare_index(x->word,y->word);
}
static int by_row(const void *a,const void *b) {
  const word_box *x=a,*y=b;
  int c=compare_index(x->row,y->row);
  if(!c) c=compare_number(x->left,y->left);
  return c ? c : compare_index(x->word,y->word);
}
static int by_start(const void *a,const void *b) {
  const line_run *x=a,*y=b;
  int c=compare_number(x->left,y->left);
  return c ? c : compare_index(x->begin,y->begin);
}
static int by_column(const void *a,const void *b) {
  const line_run *x=a,*y=b;
  int c=compare_index(x->band,y->band);
  if(!c) c=compare_index(x->column,y->column);
  return c ? c : compare_index(x->begin,y->begin);
}
static word_box project(const exr_text_region *word,size_t index,unsigned flags,int vertical) {
  double left=HUGE_VAL,right=-HUGE_VAL,top=HUGE_VAL,bottom=-HUGE_VAL;
  for(unsigned i=0;i<8;i+=2) {
    double x=word->quad[i]*(flags&EXR_READING_RTL ? -1 : 1);
    double y=word->quad[i+1]*(flags&EXR_READING_Y_DOWN ? 1 : -1);
    left=fmin(left,vertical ? y : x);
    right=fmax(right,vertical ? y : x);
    top=fmin(top,vertical ? x : y);
    bottom=fmax(bottom,vertical ? x : y);
  }
  return (word_box){left,right,(top+bottom)*.5,bottom-top,index,0};
}

/* Split very wide spaces provisionally. A space becomes a column break
   only when supported on other lines. Anchor rows to their first word to
   prevent a chain of overlapping boxes from fusing the entire page. */
static size_t make_runs(word_box *boxes,size_t count,line_run *runs,double em,int vertical) {
  size_t row=0,n=0;
  qsort(boxes,count,sizeof(*boxes),by_position);
  double y=boxes[0].y;
  for(size_t i=0;i<count;i++) {
    if(boxes[i].y-y>.55*em) { row++; y=boxes[i].y; }
    boxes[i].row=row;
  }
  qsort(boxes,count,sizeof(*boxes),by_row);
  for(size_t i=0;i<count;i++) {
    const word_box *b=boxes+i;
    if(!n || runs[n-1].row!=b->row || (!vertical && b->left-runs[n-1].right>1.25*em))
      runs[n++]=(line_run){b->left,b->right,b->y,i,i+1,b->row,0,0};
    else {
      runs[n-1].end=i+1;
      runs[n-1].right=fmax(runs[n-1].right,b->right);
    }
  }
  return n;
}

typedef struct { size_t begin,end; } cluster;
/* Repeated line starts survive ragged right edges and staggered baselines.
   Check only the strongest alignments, keeping the scan linear after sorting.
   A single wide line, e.g. a title, need not destroy a gutter. */
static size_t gutters(line_run *runs,size_t n,double em,double cuts[2]) {
  enum { candidates=12 };
  cluster best[candidates]={0};
  size_t used=0;
  qsort(runs,n,sizeof(*runs),by_start);
  for(size_t i=0,j;i<n;i=j) {
    for(j=i+1;j<n && runs[j].left-runs[i].left<=em;j++) {}
    if(j-i<2) continue;
    cluster c={i,j};
    for(size_t k=0;k<candidates;k++) if(c.end-c.begin>best[k].end-best[k].begin) {
      cluster swap=best[k]; best[k]=c; c=swap;
    }
  }
  for(size_t k=0;k<candidates && used<2 && best[k].end;k++) {
    size_t begin=best[k].begin,end=best[k].end;
    double edge=runs[begin].left,low=HUGE_VAL,high=-HUGE_VAL;
    if(edge-runs[0].left<2*em) continue;
    for(size_t i=begin;i<end;i++) {
      low=fmin(low,runs[i].y); high=fmax(high,runs[i].y);
    }
    size_t before=0,crossing=0;
    double last=-HUGE_VAL,first_y=HUGE_VAL,last_y=-HUGE_VAL;
    for(size_t i=0;i<begin;i++) {
      const line_run *r=runs+i;
      if(r->right<=edge-.6*em) {
        before++;
        first_y=fmin(first_y,r->y); last_y=fmax(last_y,r->y);
        if(r->y>=low-em && r->y<=high+em) last=fmax(last,r->right);
      } else if(r->y>=low && r->y<=high) crossing++;
    }
    if(before<2 || first_y>high || last_y<low || !isfinite(last) || crossing>1+(end-begin)/4) continue;
    /* Matching centered headers and footers alone don't form a column.
       At least one aligned start must belong to the adjacent body. */
    size_t body=begin;
    while(body<end && (runs[body].y<first_y-em || runs[body].y>last_y+em)) body++;
    if(body==end) continue;
    double cut=(last+edge)*.5;
    if(used && fabs(cuts[0]-cut)<2*em) continue;
    cuts[used++]=cut;
  }
  return used;
}
static void reflect_runs(line_run *runs,size_t count) {
  for(size_t i=0;i<count;i++) {
    double left=runs[i].left;
    runs[i].left=-runs[i].right;
    runs[i].right=-left;
  }
}
static void assign_columns(line_run *runs,size_t count,double em,int vertical) {
  double cuts[2];
  if(vertical) {
    for(size_t i=0;i<count;i++) runs[i].column=runs[i].row;
    return;
  }
  size_t n=gutters(runs,count,em,cuts),band=0;
  /* On a page aligned opposite the reading direction the line starts can
     be ragged. Look for the same evidence at the other edge instead. */
  if(!n && count>=4 && runs[count-1].left-runs[0].left>=2*em) {
    reflect_runs(runs,count);
    n=gutters(runs,count,em,cuts);
    reflect_runs(runs,count);
    for(size_t k=0;k<n;k++) cuts[k]=-cuts[k];
  }
  /* Initially all band and column fields are zero. Restore physical row
     order before isolating spanning rows between groups of columns. */
  qsort(runs,count,sizeof(*runs),by_column);
  if(!n) return;
  double left=runs[0].left,right=runs[0].right;
  for(size_t i=1;i<count;i++) {
    left=fmin(left,runs[i].left); right=fmax(right,runs[i].right);
  }
  for(size_t i=0,j;i<count;i=j) {
    int spans=0;
    for(j=i;j<count && runs[j].row==runs[i].row;j++) {
      for(size_t k=0;k<n;k++) {
        if(runs[j].left>=cuts[k]) runs[j].column++;
        else if(runs[j].right>cuts[k]) spans=1;
      }
    }
    /* A short running head or page number may lie wholly inside a column. */
    if(count>1 && j==i+1 && (i==0 || j==count)) {
      double gap=i ? runs[i].y-runs[i-1].y : runs[j].y-runs[i].y;
      double center=(runs[i].left+runs[i].right-left-right)*.5;
      if(gap>2.5*em || fabs(center)<em) spans=1;
    }
    if(spans) band++;
    for(size_t k=i;k<j;k++) {
      runs[k].band=band;
      if(spans) runs[k].column=SIZE_MAX;
    }
    if(spans) band++;
  }
  qsort(runs,count,sizeof(*runs),by_column);
}

exr_status exr_fixed_text_reading_order(const exr_fixed_text *text,unsigned flags,
  exr_reading_item **order,size_t *count,exr_error *error) {
  exr_text_region *words=NULL;
  size_t n=0,vertical_words=0;
  if(order) *order=NULL;
  if(count) *count=0;
  if(!order || !count || !text || (flags&~(unsigned)(EXR_READING_RTL|EXR_READING_VERTICAL|EXR_READING_Y_DOWN)))
    return exr_fail(error,EXR_ARGUMENT,"Invalid reading order arguments");
  exr_status status=exr_fixed_text_words(text,&words,&n,error);
  if(status!=EXR_OK || !n) return status;
  if(n>262144) { free(words); return exr_fail(error,EXR_LIMIT,"Reading order exceeds 262144 words"); }
  word_box *boxes=malloc(n*sizeof(*boxes));
  if(!boxes) { free(words); return exr_fail(error,EXR_MEMORY,"Reading order allocation failed"); }
  for(size_t i=0;i<n;i++) if(words[i].flags&EXR_REGION_VERTICAL) vertical_words++;
  int vertical=(flags&EXR_READING_VERTICAL) || vertical_words>n/2;
  for(size_t i=0;i<n;i++) boxes[i]=project(words+i,i,flags,vertical);
  free(words);
  line_run *runs=malloc(n*sizeof(*runs));
  exr_reading_item *out=malloc(n*sizeof(*out));
  if(!runs || !out) {
    free(boxes); free(runs); free(out);
    return exr_fail(error,EXR_MEMORY,"Reading order line allocation failed");
  }
  qsort(boxes,n,sizeof(*boxes),by_height);
  double em=boxes[n/2].height;
  if(!em) em=1;
  size_t lines=make_runs(boxes,n,runs,em,vertical),line=0,used=0;
  assign_columns(runs,lines,em,vertical);
  for(size_t i=0;i<lines;i++) {
    const line_run *r=runs+i;
    if(i && (r->row!=runs[i-1].row || r->column!=runs[i-1].column)) line++;
    for(size_t j=r->begin;j<r->end;j++) out[used++]=(exr_reading_item){boxes[j].word,line,r->column};
  }
  free(boxes); free(runs);
  *order=out; *count=used;
  return exr_fail(error,EXR_OK,"");
}
