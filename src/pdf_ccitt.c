/* SPDX-License-Identifier: MIT */
/* CCITT Group 3/4 fax decoding (ISO 32000-1 7.4.6). Row decoding follows the
   structure of the BSD-licensed Go x/image/ccitt reader: each row is decoded as
   changing elements against the previous row, then packed to one bit per pixel. */
#include "pdf_internal.h"
#include "pdf_ccitt_tables.h"

typedef struct { uint16_t code[2][256]; } fax_prefix;
typedef struct { const unsigned char *data; size_t size,bits; const fax_prefix *prefix; } fax_bits;

/* Populate complete prefixes from the same decode trees. Missing,
   longer or incomplete codes still pass through the bit reader. */
static void fax_prefix_build(fax_prefix *prefix) {
  for(int white=0;white<=1;white++) {
    const short (*table)[2]=white ? exr_ccitt_white_table : exr_ccitt_black_table;
    for(unsigned i=0;i<256;) {
      unsigned n=0;
      int node=1;
      while(n<8 && node>0) { node=table[node][(i>>(7-n))&1];n++; }
      uint16_t code=node<0 && (unsigned)~node<4096u ? (uint16_t)((n<<12)|(unsigned)~node) : 0;
      unsigned end=i+(1u<<(8-n));
      while(i<end) prefix->code[white][i++]=code;
    }
  }
}

static int fax_bit(fax_bits *r) {
  int value;
  if((r->bits>>3)>=r->size) return -1;
  value=(r->data[r->bits>>3]>>(7-(r->bits&7)))&1;
  r->bits++;
  return value;
}
static int fax_code(fax_bits *r,const short table[][2],unsigned *value) {
  int node=1;
  while(node>0) {
    int b=fax_bit(r);
    if(b<0) return 0;
    node=table[node][b];
  }
  if(!node) return 0;
  *value=(unsigned)~node;
  return 1;
}
/* Store only real colour changes. Zero-length runs still consume their
   codes and change the pen, but add no boundary to the next reference. */
typedef struct {
  unsigned char *pixels;
  uint16_t *changes;
  unsigned count;
} fax_line;
static inline void fax_write(fax_line *line,size_t x,size_t end,int white) {
  if(x==end) return;
  if(line->changes && (line->count&1u)!=(unsigned)!white)
    line->changes[line->count++]=(uint16_t)x;
  if(white) return;
  /* Accumulate black runs in a zeroed, MSB-first destination. */
  unsigned char *p=line->pixels;
  unsigned last=(unsigned)(-end)&7;
  if((x>>3)==((end-1)>>3)) {
    p[x>>3]|=(unsigned char)((255u>>(x&7))&(255u<<last));
    return;
  }
  if(x&7) {
    p[x>>3]|=(unsigned char)(255u>>(x&7));
    x=(x+7)&~(size_t)7;
  }
  size_t n=(end>>3)-(x>>3);
  if(n) memset(p+(x>>3),255,n);
  if(last) p[end>>3]=(unsigned char)(255u<<last);
}
/* The reference begins in white. Even indices change to black,
   odd indices to white. For b1 the change must be strictly after x,
   except for the imaginary white pixel preceding the first column. */
static inline int fax_transition(const uint16_t *prev,size_t *cursor,size_t x,int first,int white,int second) {
  if(!first) while(prev[*cursor]<=x) (*cursor)++;
  size_t i=*cursor;
  if((i&1)!=(size_t)!white) i++;
  return prev[i+(unsigned)second];
}
static int fax_run(fax_bits *r,int pen_white,size_t room,size_t *run) {
  size_t total=0;
  for(;;) {
    unsigned n;
    size_t i=r->bits>>3;
    if(r->prefix && i+1<r->size) {
      unsigned bits=((unsigned)r->data[i]<<8)|r->data[i+1];
      unsigned code=r->prefix->code[pen_white][(bits>>(8-(r->bits&7)))&255];
      if(code) { r->bits+=code>>12;n=code&4095; }
      else if(!fax_code(r,pen_white ? exr_ccitt_white_table : exr_ccitt_black_table,&n)) return 0;
    } else if(!fax_code(r,pen_white ? exr_ccitt_white_table : exr_ccitt_black_table,&n)) return 0;
    total+=n;
    if(n<=63) break;   /* makeup codes already carry their full length */
    if(total>room) return 0;
  }
  if(total>room) return 0;
  *run=total;
  return 1;
}
/* Decode the common Group 4 prefixes in one step. The tree handles
   longer prefixes and short buffers, including incomplete final bytes. */
static inline int fax_mode(fax_bits *r,unsigned *mode) {
  size_t i=r->bits>>3;
  if(i+1<r->size) {
    unsigned word=((unsigned)r->data[i]<<8)|r->data[i+1];
    unsigned head=(word>>(12-(r->bits&7)))&15;
    if(head>=8) { *mode=2;r->bits++;return 1; }
    if(head) {
      *mode=head>=6 ? 3 : head>=4 ? 6 : head>=2 ? 1 : 0;
      r->bits+=head==1 ? 4 : 3;
      return 1;
    }
  }
  return fax_code(r,exr_ccitt_mode_table,mode);
}
static int fax_row(fax_bits *r,fax_line *curr,const uint16_t *prev,size_t width,int align) {
  size_t wi=0,cursor=0;
  int pen_white=1,at_start=1;
  if(align) r->bits=(r->bits+7)&~(size_t)7;
  while(wi<width) {
    unsigned mode;
    if(!fax_mode(r,&mode)) return 0;
    if(mode==0) {                       /* pass */
      int b2=fax_transition(prev,&cursor,wi,at_start,pen_white,1);
      if(b2<(int)wi || b2>(int)width) return 0;
      fax_write(curr,wi,(size_t)b2,pen_white); wi=(size_t)b2;
    } else if(mode==1) {                /* horizontal: two runs */
      size_t run;int k;
      for(k=0;k<2;k++) {
        if(!fax_run(r,pen_white,width-wi,&run) || wi+run>width) return 0;
        fax_write(curr,wi,wi+run,pen_white); wi+=run; pen_white=!pen_white;
      }
    } else if(mode>=2 && mode<=8) {     /* V0, VR1..3, VL1..3 */
      int delta=mode==2 ? 0 : (mode<=5 ? (int)(mode-2) : -(int)(mode-5));
      int b1=fax_transition(prev,&cursor,wi,at_start,pen_white,0);
      int a1=b1+delta;
      if(a1<(int)wi || a1>(int)width) return 0;
      fax_write(curr,wi,(size_t)a1,pen_white); wi=(size_t)a1; pen_white=!pen_white;
    } else return 0;                    /* extension or unknown */
    at_start=0;
  }
  return 1;
}
/* Consume an EOL (11+ consecutive zero bits immediately followed by 1) at r->bits.
   Restores r->bits on mismatch so valid 1D data bits are never skipped. */
static int fax_eol_here(fax_bits *r) {
  size_t saved=r->bits,zeros=0;
  for(;;) {
    int b=fax_bit(r);
    if(b<0) { r->bits=saved; return 0; }
    if(b) {
      if(zeros>=11) return 1;
      r->bits=saved; return 0;
    }
    if(++zeros>64) { r->bits=saved; return 0; }
  }
}
static int fax_row_1d(fax_bits *r,fax_line *curr,size_t width) {
  size_t wi=0;
  int pen_white=1;
  while(wi<width) {
    size_t run;
    if(!fax_run(r,pen_white,width-wi,&run) || wi+run>width) return 0;
    fax_write(curr,wi,wi+run,pen_white);
    wi+=run; pen_white=!pen_white;
  }
  return 1;
}
exr_status exr_pdf_ccitt_decode(const unsigned char *data,size_t size,int k,unsigned columns,unsigned rows,
                                int black_is_1,int byte_align,int end_of_line,int end_of_block,size_t *consumed,size_t *work,const exr_control *control,
                                unsigned char **out,size_t *out_size,exr_error *e) {
  fax_prefix prefix;
  fax_bits r={(const unsigned char *)data,size,0,NULL};
  size_t stride,y;
  unsigned char *image=NULL;
  uint16_t local[2*(256+3)],*heap=NULL,*prev=local,*curr=NULL;
  exr_status status=EXR_OK;
  int seen_eol=0;
  if(!out || !out_size) return exr_fail(e,EXR_ARGUMENT,"Missing CCITT output");
  *out=NULL;*out_size=0;
  if(!columns || columns>65535 || !rows || rows>65535) return exr_fail(e,EXR_FORMAT,"Invalid CCITT image dimensions");
  stride=((size_t)columns+7)/8;
  if(consumed) *consumed=0;
  if(exr_control_cancel(control,e)!=EXR_OK) return EXR_CANCELLED;
  size_t used=work ? *work : 0;
  if(rows>EXR_MAX_TEXT/stride || used>EXR_PDF_DECODE_WORK || rows>(EXR_PDF_DECODE_WORK-used)/columns)
    return exr_fail(e,EXR_LIMIT,"CCITT image exceeds decode budget");
  if(size>=512) { fax_prefix_build(&prefix);r.prefix=&prefix; }
  image=calloc(stride*rows,1);
  /* Only a two-dimensional row can read changing elements. A
     single-row strip needs just the initial three white sentinels. */
  if(k && rows>1) {
    size_t slots=(size_t)columns+3;
    if(columns>256) {
      heap=malloc(2*slots*sizeof(*heap));
      prev=heap;
    }
    if(prev) curr=prev+slots;
  }
  if(!image || !prev) { status=exr_fail(e,EXR_MEMORY,"CCITT image allocation failed"); goto fail; }
  prev[0]=prev[1]=prev[2]=(uint16_t)columns; /* the row above the first is white */
  for(y=0;y<rows;y++) {
    uint16_t *tmp;
    if(exr_control_cancel(control,e)!=EXR_OK) { status=EXR_CANCELLED; goto fail; }
    if(work) *work+=columns;
    fax_line line={image+y*stride,curr,0};
    if(k<0) {
      if(!fax_row(&r,&line,prev,columns,byte_align)) { status=exr_fail(e,EXR_FORMAT,"Invalid CCITT Group 4 data"); goto fail; }
    } else {
      /* Group 3: accept optional EOL at current bit position; require it when
         /EndOfLine is true; honor /EncodedByteAlign between non-EOL rows. */
      int has_eol=fax_eol_here(&r);
      if(has_eol) seen_eol=1;
      else {
        if(end_of_line && y) { status=exr_fail(e,EXR_FORMAT,"Invalid CCITT Group 3 data"); goto fail; }
        if(byte_align && y) r.bits=(r.bits+7)&~(size_t)7;
      }
      if(k>0) {
        int tag=fax_bit(&r);
        if(tag<0 || (!tag && !fax_row(&r,&line,prev,columns,0)) || (tag && !fax_row_1d(&r,&line,columns))) {
          status=exr_fail(e,EXR_FORMAT,"Invalid CCITT Group 3 data"); goto fail;
        }
      } else if(!fax_row_1d(&r,&line,columns)) { status=exr_fail(e,EXR_FORMAT,"Invalid CCITT Group 3 data"); goto fail; }
    }
    /* At most one change per column plus three sentinels covers a
       final search, its parity adjustment and the second transition. */
    if(curr) curr[line.count]=curr[line.count+1]=curr[line.count+2]=(uint16_t)columns;
    if(!black_is_1) {
      for(size_t x=0;x<stride;x++) line.pixels[x]^=255;
      if(columns&7) line.pixels[stride-1]&=(unsigned char)(255u<<(8-(columns&7)));
    }
    if(curr) { tmp=prev;prev=curr;curr=tmp; }
  }
  if(k>=0 && end_of_line && !seen_eol && !fax_eol_here(&r)) {
    status=exr_fail(e,EXR_FORMAT,"Invalid CCITT Group 3 data"); goto fail;
  }
  if(consumed) {
    /* Inline images have no Length. Count their RTC/EOFB when present by contract. */
    if(end_of_block) {
      unsigned markers=k<0 ? 2 : 6;
      for(unsigned i=0;i<markers;i++) {
        if(!fax_eol_here(&r) || (k>0 && fax_bit(&r)!=1)) {
          status=exr_fail(e,EXR_FORMAT,"Missing inline CCITT end marker"); goto fail;
        }
      }
    }
    *consumed=(r.bits+7)/8;
  }
  free(heap);
  *out=image;*out_size=stride*rows;
  return EXR_OK;
fail:
  free(image);free(heap);
  return status;
}
