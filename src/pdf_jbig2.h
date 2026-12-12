/* SPDX-License-Identifier: MIT */
/* Private types shared by the T.88 segment, entropy, bitmap and symbol decoders. */
#ifndef EXR_PDF_JBIG2_H
#define EXR_PDF_JBIG2_H
#include "pdf_internal.h"

#define JB_MAX_SEGMENTS 65536u
#define JB_MAX_SYMBOLS 262144u
#define JB_MAX_INSTANCES 4194304u
#define JB_MAX_DIM 65535u
#define JB_OOB INT64_MIN

typedef struct jb_block jb_block;
typedef struct jb_huff jb_huff;
typedef struct jb_segment jb_segment;
typedef struct {
  unsigned w,h;
  size_t stride;
  unsigned char *data;
} jb_image;
typedef struct {
  unsigned templ,extended;
  int x[12],y[12];
} jb_template;
typedef struct {
  unsigned count;
  jb_image **symbols;
  unsigned char *gb,*gr;
  unsigned context_flags;
  unsigned char at[12];
} jb_dict;
struct jb_segment {
  uint32_t number,page;
  unsigned type,live;
  jb_image *image;                 /* Intermediate region or collective pattern bitmap */
  uint32_t x,y,op,patterns;
  jb_dict dict;
  jb_huff *table;
};
typedef struct {
  jb_block *blocks;
  size_t remaining,*work;
  const exr_control *control;
  exr_error *error;
  exr_status status;
  jb_huff *standard[16];
  jb_segment *segments;
  unsigned count,capacity,globals,symbols,instances;
  unsigned width,height,page_flags,unknown_height,stripe_size,next_row,painted,ended;
  uint32_t page_number;
  jb_image *page;
} jb_decoder;
typedef struct {
  jb_decoder *d;
  const unsigned char *p;
  size_t left;
  unsigned bit;
} jb_reader;
typedef struct {
  jb_segment **items;
  unsigned count;
} jb_refs;

int exr_jb_fail(jb_decoder *d,exr_status status,const char *reason);
int exr_jb_charge(jb_decoder *d,uint64_t amount);
void *exr_jb_alloc(jb_decoder *d,size_t n,size_t unit);
void exr_jb_release(jb_decoder *d,void *ptr);
void exr_jb_keep(void *ptr);
const unsigned char *exr_jb_take(jb_reader *r,size_t bytes);
uint32_t exr_jb_bits(jb_reader *r,unsigned n);
static inline void jb_align(jb_reader *r) {
  if(r->bit) { r->p++; r->left--; r->bit=0; }
}
static inline uint32_t jb_u32(const unsigned char *p) {
  return (uint32_t)p[0]<<24 | (uint32_t)p[1]<<16 | (uint32_t)p[2]<<8 | p[3];
}
static inline int64_t jb_signed(uint32_t value) {
  return (int64_t)value-((int64_t)(value>>31)<<32);
}
static inline unsigned jb_u16(const unsigned char *p) {
  return (unsigned)p[0]<<8 | p[1];
}
static inline int jb_s8(unsigned x) { return x<128 ? (int)x : (int)x-256; }
static inline unsigned jb_log2(unsigned n) {
  unsigned bits=0;
  for(unsigned v=n ? n-1 : 0;v;v>>=1) bits++;
  return bits;
}
/* Defined for negative offsets too (the standard uses arithmetic right shift). */
static inline int64_t jb_div_floor(int64_t n,int divisor) {
  return n/divisor-(n%divisor<0);
}

typedef struct {
  uint32_t a,c;
  unsigned ct;
  const unsigned char *p,*end;
} jb_mq;
typedef struct {
  int64_t low;
  unsigned char prefix;
  signed char range;                /* -32 means subtract, -1 means OOB */
} jb_line;
int exr_jb_mq_start(jb_reader *r,size_t bytes,jb_mq *mq);
unsigned exr_jb_bit(jb_mq *mq,unsigned char *cx);
int64_t exr_jb_integer(jb_mq *mq,unsigned char cx[512]);
unsigned exr_jb_id(jb_mq *mq,unsigned char *cx,unsigned bits);
jb_huff *exr_jb_huffman(jb_decoder *d,const jb_line *lines,unsigned n);
jb_huff *exr_jb_standard(jb_decoder *d,unsigned index);
jb_huff *exr_jb_table(jb_reader *r);
int exr_jb_has_oob(const jb_huff *table);
int64_t exr_jb_code(jb_reader *r,const jb_huff *table);

jb_image *exr_jb_image(jb_decoder *d,unsigned w,unsigned h,unsigned fill);
jb_image *exr_jb_mmr(jb_reader *r,unsigned w,unsigned h,int eofb);
int exr_jb_compose(jb_decoder *d,jb_image *dst,const jb_image *src,unsigned left,unsigned width,
                   int64_t x,int64_t y,unsigned op);
int exr_jb_at(jb_reader *r,jb_template *t,int refinement);
size_t exr_jb_context_size(unsigned templ,int refinement);
int exr_jb_generic(jb_decoder *d,jb_image *image,jb_mq *mq,unsigned char *cx,
                   const jb_template *t,int typical,const jb_image *skip);
int exr_jb_refine(jb_decoder *d,jb_image *image,jb_mq *mq,unsigned char *cx,
                  const jb_template *t,int typical,const jb_image *ref,int64_t dx,int64_t dy);
int exr_jb_pattern(jb_reader *r,jb_segment *s);
jb_image *exr_jb_region(jb_reader *r,jb_segment *s,jb_refs refs,unsigned w,unsigned h,int unknown);
int exr_jb_dictionary(jb_reader *r,jb_segment *s,jb_refs refs);
jb_image *exr_jb_text(jb_reader *r,jb_refs refs,unsigned w,unsigned h);
#endif
